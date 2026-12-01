//! Global RAM Budget Governor combining OS RSS sampling (`sysinfo`) with tracked Hand
//! memory accounting, soft/hard watermarks, admission control, and LRU auto-hibernation.

use std::cmp::Reverse;
use std::fmt;

use sahasra_core::{HandId, SahasraError};
use serde::{Deserialize, Serialize};
use sysinfo::{MemoryRefreshKind, Pid, ProcessRefreshKind, ProcessesToUpdate, System};

/// Default soft memory pressure ratio (`70%` of global RAM budget).
pub const DEFAULT_SOFT_WATERMARK_RATIO: f64 = 0.70;

/// Default hard memory pressure ratio (`85%` of global RAM budget).
pub const DEFAULT_HARD_WATERMARK_RATIO: f64 = 0.85;

const BYTES_PER_MIB: u64 = 1024 * 1024;

/// Memory pressure watermark classification relative to the configured global RAM budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetWatermark {
    /// Below the soft watermark threshold.
    #[default]
    Normal,
    /// At or above the soft watermark threshold (default `70%`), below hard watermark.
    Soft,
    /// At or above the hard watermark threshold (default `85%`).
    Hard,
}

impl BudgetWatermark {
    /// Returns the canonical `snake_case` wire representation (`"normal"`, `"soft"`, `"hard"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Soft => "soft",
            Self::Hard => "hard",
        }
    }
}

impl fmt::Display for BudgetWatermark {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Point-in-time snapshot of global RAM budget utilization and Hand concurrency slots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetSnapshot {
    pub used_mb: u64,
    pub limit_mb: u64,
    pub system_available_mb: u64,
    pub active_hands: usize,
    pub max_hands: usize,
    pub watermark: BudgetWatermark,
}

/// Live Hand telemetry record evaluated during RAM budget accounting and LRU eviction selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvictionCandidate {
    pub hand_id: HandId,
    pub enclave: String,
    pub rss_mb: u64,
    pub idle_secs: u64,
    pub pinned: bool,
    pub in_takeover: bool,
}

/// Outcome returned by [`RamBudgetGovernor::evaluate_admission`].
#[derive(Debug)]
pub enum AdmissionDecision {
    /// Sufficient RAM and concurrency slots are available immediately.
    Admit,
    /// Launching the new Hand requires auto-hibernating the listed LRU idle Hands first.
    HibernateThenAdmit { candidates: Vec<HandId> },
    /// Admission cannot be satisfied even after considering all evictable Hands.
    Reject(SahasraError),
}

/// Global RAM budget & active-Hand slot governor enforcing admission control and LRU eviction.
#[derive(Debug, Clone)]
pub struct RamBudgetGovernor {
    limit_mb: u64,
    max_hands: usize,
    soft_ratio: f64,
    hard_ratio: f64,
}

impl RamBudgetGovernor {
    /// Creates a new [`RamBudgetGovernor`] with default soft (`0.70`) and hard (`0.85`) watermarks.
    pub const fn new(limit_mb: u64, max_hands: usize) -> Self {
        Self {
            limit_mb,
            max_hands,
            soft_ratio: DEFAULT_SOFT_WATERMARK_RATIO,
            hard_ratio: DEFAULT_HARD_WATERMARK_RATIO,
        }
    }

    /// Configures custom soft and hard watermark ratios (clamped to `(0.0, 1.0]` with `soft <= hard`).
    pub fn with_watermarks(mut self, soft_ratio: f64, hard_ratio: f64) -> Self {
        let clamped_hard = hard_ratio.clamp(0.05, 1.0);
        let clamped_soft = soft_ratio.clamp(0.01, clamped_hard);
        self.soft_ratio = clamped_soft;
        self.hard_ratio = clamped_hard;
        self
    }

    /// Returns the global RAM limit in MiB.
    pub const fn limit_mb(&self) -> u64 {
        self.limit_mb
    }

    /// Returns the maximum number of concurrently active Hands permitted.
    pub const fn max_hands(&self) -> usize {
        self.max_hands
    }

    /// Returns the soft watermark ratio (default `0.70`).
    pub const fn soft_ratio(&self) -> f64 {
        self.soft_ratio
    }

    /// Returns the hard watermark ratio (default `0.85`).
    pub const fn hard_ratio(&self) -> f64 {
        self.hard_ratio
    }

    /// Classifies `used_mb` into [`BudgetWatermark::Normal`], [`BudgetWatermark::Soft`],
    /// or [`BudgetWatermark::Hard`].
    #[allow(clippy::cast_precision_loss)]
    pub fn classify_watermark(&self, used_mb: u64) -> BudgetWatermark {
        if self.limit_mb == 0 {
            return if used_mb > 0 {
                BudgetWatermark::Hard
            } else {
                BudgetWatermark::Normal
            };
        }

        let ratio = (used_mb as f64) / (self.limit_mb as f64);
        if ratio >= self.hard_ratio {
            BudgetWatermark::Hard
        } else if ratio >= self.soft_ratio {
            BudgetWatermark::Soft
        } else {
            BudgetWatermark::Normal
        }
    }

    /// Computes a live [`BudgetSnapshot`] combining tracked Hand RSS with host available RAM.
    pub fn snapshot(&self, hands: &[EvictionCandidate]) -> BudgetSnapshot {
        let used_mb = sum_rss_mb(hands);
        let watermark = self.classify_watermark(used_mb);
        let system_available_mb = query_system_available_mb();

        BudgetSnapshot {
            used_mb,
            limit_mb: self.limit_mb,
            system_available_mb,
            active_hands: hands.len(),
            max_hands: self.max_hands,
            watermark,
        }
    }

    /// Evaluates whether a new Hand requiring `estimated_new_mb` MiB can be admitted given
    /// the currently active `hands`.
    ///
    /// - Respects both `limit_mb` and `max_hands`.
    /// - Never selects Hands with `pinned == true` or `in_takeover == true` for eviction.
    /// - Selects eligible Hands in strict LRU order (longest `idle_secs` first, breaking ties
    ///   by highest `rss_mb` descending, then `hand_id` ascending).
    /// - Returns [`AdmissionDecision::Reject`] carrying [`SahasraError::RamBudgetExceeded`]
    ///   when sufficient capacity cannot be reclaimed.
    pub fn evaluate_admission(
        &self,
        estimated_new_mb: u64,
        hands: &[EvictionCandidate],
    ) -> AdmissionDecision {
        let used_mb = sum_rss_mb(hands);
        let active_hands = hands.len();

        if self.max_hands == 0 || estimated_new_mb > self.limit_mb {
            return AdmissionDecision::Reject(SahasraError::RamBudgetExceeded {
                requested_mb: estimated_new_mb,
                used_mb,
                limit_mb: self.limit_mb,
            });
        }

        if used_mb.saturating_add(estimated_new_mb) <= self.limit_mb
            && active_hands < self.max_hands
        {
            return AdmissionDecision::Admit;
        }

        let mut eligible: Vec<&EvictionCandidate> = hands
            .iter()
            .filter(|hand| !hand.pinned && !hand.in_takeover)
            .collect();

        // Evict longest-idle first; break ties by reclaiming larger RSS first, then hand_id.
        eligible.sort_by(|a, b| {
            (Reverse(a.idle_secs), Reverse(a.rss_mb), &a.hand_id).cmp(&(
                Reverse(b.idle_secs),
                Reverse(b.rss_mb),
                &b.hand_id,
            ))
        });

        let mut remaining_used_mb = used_mb;
        let mut remaining_active = active_hands;
        let mut selected = Vec::new();

        for candidate in eligible {
            remaining_used_mb = remaining_used_mb.saturating_sub(candidate.rss_mb);
            remaining_active = remaining_active.saturating_sub(1);
            selected.push(candidate.hand_id.clone());

            if remaining_used_mb.saturating_add(estimated_new_mb) <= self.limit_mb
                && remaining_active < self.max_hands
            {
                return AdmissionDecision::HibernateThenAdmit {
                    candidates: selected,
                };
            }
        }

        AdmissionDecision::Reject(SahasraError::RamBudgetExceeded {
            requested_mb: estimated_new_mb,
            used_mb,
            limit_mb: self.limit_mb,
        })
    }

    /// Samples the live resident set size (RSS) in MiB for an OS process `pid` using `sysinfo`.
    ///
    /// Returns `None` if no process with `pid` currently exists.
    pub fn sample_process_rss_mb(pid: u32) -> Option<u64> {
        let target_pid = Pid::from_u32(pid);
        let mut sys = System::new();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[target_pid]),
            true,
            ProcessRefreshKind::nothing().with_memory(),
        );
        let proc_info = sys.process(target_pid)?;
        let bytes = proc_info.memory();
        let mib = bytes / BYTES_PER_MIB;
        Some(if bytes > 0 { mib.max(1) } else { 0 })
    }
}

fn sum_rss_mb(hands: &[EvictionCandidate]) -> u64 {
    hands
        .iter()
        .map(|h| h.rss_mb)
        .fold(0u64, u64::saturating_add)
}

fn query_system_available_mb() -> u64 {
    let mut sys = System::new();
    sys.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
    sys.available_memory() / BYTES_PER_MIB
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use sahasra_core::ErrorCode;

    use super::*;

    fn candidate(
        id: &str,
        rss_mb: u64,
        idle_secs: u64,
        pinned: bool,
        in_takeover: bool,
    ) -> EvictionCandidate {
        EvictionCandidate {
            hand_id: HandId::new(id),
            enclave: "default".to_owned(),
            rss_mb,
            idle_secs,
            pinned,
            in_takeover,
        }
    }

    #[test]
    fn watermarks_classify_normal_soft_and_hard_boundaries() {
        let gov = RamBudgetGovernor::new(1000, 8);
        assert_eq!(gov.classify_watermark(0), BudgetWatermark::Normal);
        assert_eq!(gov.classify_watermark(699), BudgetWatermark::Normal);
        assert_eq!(gov.classify_watermark(700), BudgetWatermark::Soft);
        assert_eq!(gov.classify_watermark(849), BudgetWatermark::Soft);
        assert_eq!(gov.classify_watermark(850), BudgetWatermark::Hard);
        assert_eq!(gov.classify_watermark(1000), BudgetWatermark::Hard);

        let custom = RamBudgetGovernor::new(1000, 8).with_watermarks(0.50, 0.80);
        assert_eq!(custom.classify_watermark(499), BudgetWatermark::Normal);
        assert_eq!(custom.classify_watermark(500), BudgetWatermark::Soft);
        assert_eq!(custom.classify_watermark(800), BudgetWatermark::Hard);
    }

    #[test]
    fn admission_evicts_lru_idle_hands_while_protecting_pinned_and_takeover() {
        let gov = RamBudgetGovernor::new(1000, 4);
        let hands = vec![
            candidate("h1", 300, 900, true, false), // pinned -> protected!
            candidate("h2", 300, 800, false, true), // takeover -> protected!
            candidate("h3", 200, 120, false, false), // less idle
            candidate("h4", 150, 600, false, false), // most idle eligible
        ];
        // Used = 950 MiB, active = 4 (at max_hands). Requesting 200 MiB needs >= 150 MiB freed AND 1 slot.
        // Evicting h4 frees 150 MiB -> remaining 800 + 200 = 1000 MiB <= 1000 AND 3 < 4.
        match gov.evaluate_admission(200, &hands) {
            AdmissionDecision::HibernateThenAdmit { candidates } => {
                assert_eq!(candidates, vec![HandId::new("h4")]);
            }
            other => panic!("expected HibernateThenAdmit, got {other:?}"),
        }

        // Requesting 350 MiB requires evicting both h4 (idle 600) and h3 (idle 120) in strict LRU order.
        match gov.evaluate_admission(350, &hands) {
            AdmissionDecision::HibernateThenAdmit { candidates } => {
                assert_eq!(candidates, vec![HandId::new("h4"), HandId::new("h3")]);
            }
            other => panic!("expected HibernateThenAdmit for 350 MiB, got {other:?}"),
        }

        // Requesting 500 MiB exceeds what's left after keeping protected h1 (300) + h2 (300) = 600 MiB -> Reject!
        match gov.evaluate_admission(500, &hands) {
            AdmissionDecision::Reject(err) => {
                assert_eq!(err.code(), ErrorCode::RamBudgetExceeded);
            }
            other => {
                panic!("expected Reject when protected hands leave insufficient RAM, got {other:?}")
            }
        }
    }

    #[test]
    fn admission_respects_max_hands_limit_even_when_ram_is_plentiful() {
        let gov = RamBudgetGovernor::new(4096, 2);
        let hands = vec![
            candidate("h1", 100, 30, false, false),
            candidate("h2", 100, 90, false, false),
        ];

        match gov.evaluate_admission(100, &hands) {
            AdmissionDecision::HibernateThenAdmit { candidates } => {
                assert_eq!(candidates, vec![HandId::new("h2")]);
            }
            other => panic!("expected slot-driven eviction of h2, got {other:?}"),
        }

        // If all slots are pinned/takeover, reject cleanly
        let locked = vec![
            candidate("h1", 100, 30, true, false),
            candidate("h2", 100, 90, false, true),
        ];
        assert!(matches!(
            gov.evaluate_admission(100, &locked),
            AdmissionDecision::Reject(SahasraError::RamBudgetExceeded { .. })
        ));
    }

    #[test]
    fn snapshot_and_process_rss_sampling_report_live_metrics() {
        let gov = RamBudgetGovernor::new(2048, 8);
        let hands = vec![
            candidate("h1", 700, 10, false, false),
            candidate("h2", 800, 20, false, false),
        ];
        let snap = gov.snapshot(&hands);
        assert_eq!(snap.used_mb, 1500);
        assert_eq!(snap.limit_mb, 2048);
        assert_eq!(snap.active_hands, 2);
        assert_eq!(snap.max_hands, 8);
        assert_eq!(snap.watermark, BudgetWatermark::Soft);

        // Sampling our own live test process returns Some(> 0)
        let own_rss = RamBudgetGovernor::sample_process_rss_mb(std::process::id()).unwrap();
        assert!(own_rss > 0);

        // Nonexistent PID returns None
        assert_eq!(RamBudgetGovernor::sample_process_rss_mb(u32::MAX), None);
    }
}
