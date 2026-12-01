//! RAM pressure governor, process RSS sampling, watermark hysteresis, and LRU eviction planning.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use chrono::{DateTime, Utc};
use sahasra_core::{DaemonEvent, HandId, HandState, SahasraError, SahasraResult};
use serde::{Deserialize, Serialize};
use sysinfo::{MemoryRefreshKind, Pid, ProcessRefreshKind, ProcessesToUpdate, System};

const BYTES_PER_MIB: u64 = 1024 * 1024;
const MIN_MAX_RAM_MB: u64 = 128;
const DEFAULT_MAX_RAM_MB: u64 = 2048;
const DEFAULT_WARN_THRESHOLD_PCT: u8 = 75;
const DEFAULT_CRITICAL_THRESHOLD_PCT: u8 = 85;
const DEFAULT_HYSTERESIS_PCT: u8 = 5;
const DEFAULT_ESTIMATED_HAND_RAM_MB: u64 = 180;

/// Coarse RAM pressure state tracked by [`RamGovernor`].
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum RamWatermark {
    /// Tracked RSS is within normal operating bounds.
    #[default]
    Normal,
    /// Tracked RSS has reached or exceeded the warning threshold.
    Warn,
    /// Tracked RSS has reached or exceeded the critical threshold and eviction is recommended.
    Critical,
}

impl RamWatermark {
    /// Returns the canonical `snake_case` wire label for this watermark.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Warn => "warn",
            Self::Critical => "critical",
        }
    }
}

impl fmt::Display for RamWatermark {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Budget and hysteresis thresholds governing [`RamGovernor`] decisions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RamGovernorConfig {
    /// Total tracked Hand RSS budget in MiB.
    pub max_ram_mb: u64,
    /// Percentage of `max_ram_mb` at which the watermark enters `Warn` (default `75`).
    pub warn_threshold_pct: u8,
    /// Percentage of `max_ram_mb` at which the watermark enters `Critical` (default `85`).
    pub critical_threshold_pct: u8,
    /// Hysteresis band in percentage points required to step down a watermark (default `5`).
    pub hysteresis_pct: u8,
    /// Default estimated RSS footprint in MiB used during admission checks (default `180`).
    pub estimated_hand_ram_mb: u64,
}

impl Default for RamGovernorConfig {
    fn default() -> Self {
        Self {
            max_ram_mb: DEFAULT_MAX_RAM_MB,
            warn_threshold_pct: DEFAULT_WARN_THRESHOLD_PCT,
            critical_threshold_pct: DEFAULT_CRITICAL_THRESHOLD_PCT,
            hysteresis_pct: DEFAULT_HYSTERESIS_PCT,
            estimated_hand_ram_mb: DEFAULT_ESTIMATED_HAND_RAM_MB,
        }
    }
}

impl RamGovernorConfig {
    /// Validates budget and threshold invariants.
    pub fn validate(&self) -> SahasraResult<()> {
        if self.max_ram_mb < MIN_MAX_RAM_MB {
            return Err(SahasraError::InvalidConfig(format!(
                "max_ram_mb must be at least {MIN_MAX_RAM_MB} MiB (got {})",
                self.max_ram_mb
            )));
        }
        if self.warn_threshold_pct == 0 {
            return Err(SahasraError::InvalidConfig(
                "warn_threshold_pct must be greater than 0".to_owned(),
            ));
        }
        if self.warn_threshold_pct >= self.critical_threshold_pct {
            return Err(SahasraError::InvalidConfig(format!(
                "warn_threshold_pct ({}) must be strictly less than critical_threshold_pct ({})",
                self.warn_threshold_pct, self.critical_threshold_pct
            )));
        }
        if self.critical_threshold_pct > 100 {
            return Err(SahasraError::InvalidConfig(format!(
                "critical_threshold_pct must be <= 100 (got {})",
                self.critical_threshold_pct
            )));
        }
        if self.hysteresis_pct >= self.warn_threshold_pct {
            return Err(SahasraError::InvalidConfig(format!(
                "hysteresis_pct ({}) must be strictly less than warn_threshold_pct ({})",
                self.hysteresis_pct, self.warn_threshold_pct
            )));
        }
        Ok(())
    }
}

/// Point-in-time snapshot of host memory and per-PID tracked Hand RSS in MiB.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MemorySample {
    /// Host physical memory total in MiB.
    pub system_total_mb: u64,
    /// Host physical memory currently used in MiB.
    pub system_used_mb: u64,
    /// Host physical memory available in MiB.
    pub system_available_mb: u64,
    /// Resident memory per sampled PID in MiB.
    pub tracked_rss_mb: BTreeMap<u32, u64>,
    /// Saturated sum of [`Self::tracked_rss_mb`] across all sampled PIDs in MiB.
    pub total_tracked_rss_mb: u64,
}

/// Abstraction over OS memory and per-process RSS collection.
pub trait MemorySampler: Send + Sync + fmt::Debug {
    /// Collects host memory counters and RSS for each requested PID.
    fn sample(&self, pids: &[u32]) -> MemorySample;
}

/// Live OS memory sampler backed by [`sysinfo::System`].
///
/// Host memory values (`system_total_mb`, `system_used_mb`, `system_available_mb`) are converted
/// from bytes to MiB using floor division (`bytes / 1_048_576`). Per-process RSS values are
/// converted using ceiling division (`bytes.div_ceil(1_048_576)`) so any live process with
/// non-zero resident memory accounts for at least 1 MiB under the RAM budget while `0` bytes
/// maps to `0` MiB.
#[derive(Default)]
pub struct SysinfoMemorySampler {
    system: Mutex<System>,
}

impl SysinfoMemorySampler {
    /// Creates a new [`SysinfoMemorySampler`] with a lazily refreshed [`sysinfo::System`].
    pub fn new() -> Self {
        Self {
            system: Mutex::new(System::new()),
        }
    }
}

impl fmt::Debug for SysinfoMemorySampler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SysinfoMemorySampler")
            .finish_non_exhaustive()
    }
}

impl MemorySampler for SysinfoMemorySampler {
    fn sample(&self, pids: &[u32]) -> MemorySample {
        let mut sys = self.system.lock().unwrap_or_else(PoisonError::into_inner);
        sys.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());

        let mut tracked_rss_mb = BTreeMap::new();
        let mut total_tracked_rss_mb = 0_u64;

        if !pids.is_empty() {
            let sys_pids: Vec<Pid> = pids.iter().copied().map(Pid::from_u32).collect();
            sys.refresh_processes_specifics(
                ProcessesToUpdate::Some(&sys_pids),
                true,
                ProcessRefreshKind::nothing().with_memory(),
            );

            for &pid in pids {
                if tracked_rss_mb.contains_key(&pid) {
                    continue;
                }
                if let Some(process) = sys.process(Pid::from_u32(pid)) {
                    let rss_mb = bytes_to_mib_ceil(process.memory());
                    tracked_rss_mb.insert(pid, rss_mb);
                    total_tracked_rss_mb = total_tracked_rss_mb.saturating_add(rss_mb);
                }
            }
        }

        MemorySample {
            system_total_mb: bytes_to_mib_floor(sys.total_memory()),
            system_used_mb: bytes_to_mib_floor(sys.used_memory()),
            system_available_mb: bytes_to_mib_floor(sys.available_memory()),
            tracked_rss_mb,
            total_tracked_rss_mb,
        }
    }
}

#[derive(Debug, Default)]
struct FakeMemoryState {
    system_total: u64,
    system_used: u64,
    system_available: u64,
    rss_by_pid: BTreeMap<u32, u64>,
}

/// Deterministic in-memory [`MemorySampler`] for unit and integration tests.
#[derive(Debug, Clone, Default)]
pub struct FakeMemorySampler {
    state: Arc<Mutex<FakeMemoryState>>,
}

impl FakeMemorySampler {
    /// Creates an empty [`FakeMemorySampler`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Configures reported host memory totals in MiB.
    pub fn set_system_memory(&self, total_mb: u64, used_mb: u64, available_mb: u64) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.system_total = total_mb;
        state.system_used = used_mb;
        state.system_available = available_mb;
    }

    /// Sets the reported RSS in MiB for a single PID.
    pub fn set_pid_rss(&self, pid: u32, rss_mb: u64) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.rss_by_pid.insert(pid, rss_mb);
    }

    /// Removes a PID from the fake process table.
    pub fn remove_pid(&self, pid: u32) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.rss_by_pid.remove(&pid);
    }

    /// Clears all tracked PIDs from the fake process table.
    pub fn clear_pids(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.rss_by_pid.clear();
    }
}

impl MemorySampler for FakeMemorySampler {
    fn sample(&self, pids: &[u32]) -> MemorySample {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut tracked_rss_mb = BTreeMap::new();
        let mut total_tracked_rss_mb = 0_u64;

        for &pid in pids {
            if tracked_rss_mb.contains_key(&pid) {
                continue;
            }
            if let Some(&rss_mb) = state.rss_by_pid.get(&pid) {
                tracked_rss_mb.insert(pid, rss_mb);
                total_tracked_rss_mb = total_tracked_rss_mb.saturating_add(rss_mb);
            }
        }

        MemorySample {
            system_total_mb: state.system_total,
            system_used_mb: state.system_used,
            system_available_mb: state.system_available,
            tracked_rss_mb,
            total_tracked_rss_mb,
        }
    }
}

/// Candidate Hand metadata inspected during LRU eviction selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvictionCandidate {
    /// Identifier of the Hand under consideration.
    pub hand_id: HandId,
    /// Current lifecycle state of the Hand.
    pub state: HandState,
    /// Last sampled resident memory of the Hand in MiB.
    pub rss_mb: u64,
    /// Timestamp of the Hand's most recent activity (oldest idle evicted first).
    pub last_active_at: DateTime<Utc>,
    /// Whether the Hand is pinned against automatic eviction.
    pub pinned: bool,
    /// Whether the Hand currently holds an active human takeover lock.
    pub in_takeover: bool,
}

/// Result of a single [`RamGovernor::evaluate`] pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RamAssessment {
    /// Total tracked Hand RSS in MiB.
    pub used_mb: u64,
    /// Configured RAM budget limit in MiB.
    pub limit_mb: u64,
    /// Integer percentage utilization (`floor(used_mb * 100 / limit_mb)`, saturating at `u16::MAX`).
    pub utilization_pct: u16,
    /// Effective watermark after applying hysteresis.
    pub watermark: RamWatermark,
    /// Watermark prior to this evaluation.
    pub previous_watermark: RamWatermark,
    /// `true` if `watermark != previous_watermark`.
    pub watermark_changed: bool,
    /// Ordered list of Hands recommended for hibernation when `watermark == Critical`.
    pub recommended_evictions: Vec<HandId>,
    /// Underlying raw memory sample collected during evaluation.
    pub sample: MemorySample,
}

/// Stateful RAM budget enforcer with watermark hysteresis and LRU eviction selection.
#[derive(Debug)]
pub struct RamGovernor {
    config: RamGovernorConfig,
    sampler: Arc<dyn MemorySampler>,
    watermark: Mutex<RamWatermark>,
}

impl RamGovernor {
    /// Constructs a validated [`RamGovernor`] using the provided [`MemorySampler`].
    pub fn new(config: RamGovernorConfig, sampler: Arc<dyn MemorySampler>) -> SahasraResult<Self> {
        config.validate()?;
        Ok(Self {
            config,
            sampler,
            watermark: Mutex::new(RamWatermark::Normal),
        })
    }

    /// Constructs a validated [`RamGovernor`] backed by [`SysinfoMemorySampler`].
    pub fn with_sysinfo(config: RamGovernorConfig) -> SahasraResult<Self> {
        Self::new(config, Arc::new(SysinfoMemorySampler::new()))
    }

    /// Returns the immutable configuration for this governor.
    pub const fn config(&self) -> &RamGovernorConfig {
        &self.config
    }

    /// Returns the most recently evaluated [`RamWatermark`].
    pub fn current_watermark(&self) -> RamWatermark {
        *self
            .watermark
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Samples tracked process RSS, updates the hysteresis-protected watermark, and computes
    /// recommended LRU evictions when pressure is [`RamWatermark::Critical`].
    pub fn evaluate(&self, pids: &[u32], candidates: &[EvictionCandidate]) -> RamAssessment {
        let sample = self.sampler.sample(pids);
        let used_mb = sample.total_tracked_rss_mb;
        let limit_mb = self.config.max_ram_mb;
        let utilization_pct = compute_utilization_pct(used_mb, limit_mb);

        let (previous_watermark, watermark) = {
            let mut guard = self
                .watermark
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let prev = *guard;
            let next = next_watermark(prev, used_mb, &self.config);
            *guard = next;
            (prev, next)
        };

        let watermark_changed = watermark != previous_watermark;

        let recommended_evictions = if watermark == RamWatermark::Critical {
            let target_mb = max_mb_strictly_below_pct(limit_mb, self.config.warn_threshold_pct);
            let target_reclaim_mb = used_mb.saturating_sub(target_mb);
            Self::select_lru_evictions(candidates, target_reclaim_mb)
        } else {
            Vec::new()
        };

        if watermark_changed {
            tracing::warn!(
                used_mb,
                limit_mb,
                utilization_pct,
                from = previous_watermark.as_str(),
                to = watermark.as_str(),
                recommended_evictions = recommended_evictions.len(),
                "RAM governor watermark transitioned"
            );
        }

        RamAssessment {
            used_mb,
            limit_mb,
            utilization_pct,
            watermark,
            previous_watermark,
            watermark_changed,
            recommended_evictions,
            sample,
        }
    }

    /// Selects eligible Hands to hibernate in least-recently-used order until at least
    /// `target_reclaim_mb` MiB can be reclaimed.
    ///
    /// Hands that are `pinned`, `in_takeover`, or not in [`HandState::Running`] /
    /// [`HandState::Paused`] are always excluded. Remaining candidates are ordered by
    /// `last_active_at` ascending (oldest idle first), tie-broken by `rss_mb` descending,
    /// then `hand_id` ascending. When `target_reclaim_mb > 0` and at least one eligible
    /// candidate exists, at least one candidate is returned.
    pub fn select_lru_evictions(
        candidates: &[EvictionCandidate],
        target_reclaim_mb: u64,
    ) -> Vec<HandId> {
        if target_reclaim_mb == 0 {
            return Vec::new();
        }

        let mut eligible: Vec<&EvictionCandidate> = candidates
            .iter()
            .filter(|candidate| {
                !candidate.pinned
                    && !candidate.in_takeover
                    && matches!(candidate.state, HandState::Running | HandState::Paused)
            })
            .collect();

        eligible.sort_by(|left, right| {
            left.last_active_at
                .cmp(&right.last_active_at)
                .then_with(|| right.rss_mb.cmp(&left.rss_mb))
                .then_with(|| left.hand_id.cmp(&right.hand_id))
        });

        let mut selected = Vec::new();
        let mut reclaimed_mb = 0_u64;

        for candidate in eligible {
            selected.push(candidate.hand_id.clone());
            reclaimed_mb = reclaimed_mb.saturating_add(candidate.rss_mb);
            if reclaimed_mb >= target_reclaim_mb {
                break;
            }
        }

        selected
    }

    /// Checks whether admitting a new Hand estimated at `requested_mb` (or
    /// `config.estimated_hand_ram_mb` when `None`) stays within `config.max_ram_mb`.
    ///
    /// Returns the currently observed tracked RSS in MiB on success, or
    /// [`SahasraError::RamBudgetExceeded`] if projected usage would exceed the budget.
    pub fn check_admission(&self, pids: &[u32], requested_mb: Option<u64>) -> SahasraResult<u64> {
        let sample = self.sampler.sample(pids);
        let used_mb = sample.total_tracked_rss_mb;
        let requested = requested_mb.unwrap_or(self.config.estimated_hand_ram_mb);
        let projected = used_mb.saturating_add(requested);

        if projected > self.config.max_ram_mb {
            return Err(SahasraError::RamBudgetExceeded {
                requested_mb: requested,
                used_mb,
                limit_mb: self.config.max_ram_mb,
            });
        }

        Ok(used_mb)
    }

    /// Converts an elevated [`RamAssessment`] (`Warn` or `Critical`) into a
    /// [`DaemonEvent::RamPressureWarning`]. Returns `None` when the watermark is `Normal`.
    #[allow(clippy::unused_self)]
    pub fn to_pressure_event(
        &self,
        assessment: &RamAssessment,
        active_hands: usize,
        now: DateTime<Utc>,
    ) -> Option<DaemonEvent> {
        if assessment.watermark < RamWatermark::Warn {
            return None;
        }

        Some(DaemonEvent::RamPressureWarning {
            used_mb: assessment.used_mb,
            limit_mb: assessment.limit_mb,
            active_hands,
            watermark: assessment.watermark.as_str().to_owned(),
            affected_hands: assessment.recommended_evictions.clone(),
            timestamp: now,
        })
    }
}

const fn bytes_to_mib_floor(bytes: u64) -> u64 {
    bytes / BYTES_PER_MIB
}

const fn bytes_to_mib_ceil(bytes: u64) -> u64 {
    bytes.div_ceil(BYTES_PER_MIB)
}

fn at_or_above_pct(used_mb: u64, limit_mb: u64, threshold_pct: u8) -> bool {
    u128::from(used_mb) * 100 >= u128::from(limit_mb) * u128::from(threshold_pct)
}

fn compute_utilization_pct(used_mb: u64, limit_mb: u64) -> u16 {
    if limit_mb == 0 {
        return u16::MAX;
    }
    let pct = (u128::from(used_mb) * 100) / u128::from(limit_mb);
    u16::try_from(pct).unwrap_or(u16::MAX)
}

fn max_mb_strictly_below_pct(limit_mb: u64, threshold_pct: u8) -> u64 {
    let numerator = u128::from(limit_mb) * u128::from(threshold_pct);
    if numerator == 0 {
        return 0;
    }
    u64::try_from((numerator - 1) / 100).unwrap_or(u64::MAX)
}

fn next_watermark(
    previous: RamWatermark,
    used_mb: u64,
    config: &RamGovernorConfig,
) -> RamWatermark {
    let limit_mb = config.max_ram_mb;
    let warn = config.warn_threshold_pct;
    let critical = config.critical_threshold_pct;
    let warn_exit = warn.saturating_sub(config.hysteresis_pct);
    let critical_exit = critical.saturating_sub(config.hysteresis_pct);

    match previous {
        RamWatermark::Normal => {
            if at_or_above_pct(used_mb, limit_mb, critical) {
                RamWatermark::Critical
            } else if at_or_above_pct(used_mb, limit_mb, warn) {
                RamWatermark::Warn
            } else {
                RamWatermark::Normal
            }
        }
        RamWatermark::Warn => {
            if at_or_above_pct(used_mb, limit_mb, critical) {
                RamWatermark::Critical
            } else if !at_or_above_pct(used_mb, limit_mb, warn_exit) {
                RamWatermark::Normal
            } else {
                RamWatermark::Warn
            }
        }
        RamWatermark::Critical => {
            if at_or_above_pct(used_mb, limit_mb, critical_exit) {
                RamWatermark::Critical
            } else if !at_or_above_pct(used_mb, limit_mb, warn_exit) {
                RamWatermark::Normal
            } else {
                RamWatermark::Warn
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use sahasra_core::ErrorCode;

    fn candidate(
        id: &str,
        state: HandState,
        rss_mb: u64,
        last_active_at: DateTime<Utc>,
        pinned: bool,
        in_takeover: bool,
    ) -> EvictionCandidate {
        EvictionCandidate {
            hand_id: HandId::new(id),
            state,
            rss_mb,
            last_active_at,
            pinned,
            in_takeover,
        }
    }

    #[test]
    fn watermark_display_and_serde_roundtrip() {
        assert_eq!(RamWatermark::default(), RamWatermark::Normal);
        assert_eq!(RamWatermark::Normal.as_str(), "normal");
        assert_eq!(RamWatermark::Warn.as_str(), "warn");
        assert_eq!(RamWatermark::Critical.as_str(), "critical");
        assert_eq!(RamWatermark::Critical.to_string(), "critical");
        assert!(RamWatermark::Normal < RamWatermark::Warn);
        assert!(RamWatermark::Warn < RamWatermark::Critical);

        let Ok(encoded) = serde_json::to_string(&RamWatermark::Warn) else {
            panic!("failed to serialize RamWatermark");
        };
        assert_eq!(encoded, "\"warn\"");
        let Ok(decoded) = serde_json::from_str::<RamWatermark>(&encoded) else {
            panic!("failed to deserialize RamWatermark");
        };
        assert_eq!(decoded, RamWatermark::Warn);
    }

    #[test]
    fn config_validation_rules() -> SahasraResult<()> {
        let valid = RamGovernorConfig::default();
        valid.validate()?;

        let mut too_small_ram = RamGovernorConfig {
            max_ram_mb: 127,
            ..RamGovernorConfig::default()
        };
        let Err(err) = too_small_ram.validate() else {
            panic!("expected InvalidConfig for max_ram_mb < 128");
        };
        assert_eq!(err.code(), ErrorCode::InvalidConfig);
        too_small_ram.max_ram_mb = 128;
        too_small_ram.validate()?;

        let zero_warn = RamGovernorConfig {
            warn_threshold_pct: 0,
            hysteresis_pct: 0,
            ..RamGovernorConfig::default()
        };
        assert!(zero_warn.validate().is_err());

        let inverted = RamGovernorConfig {
            warn_threshold_pct: 85,
            critical_threshold_pct: 85,
            ..RamGovernorConfig::default()
        };
        assert!(inverted.validate().is_err());

        let over_100 = RamGovernorConfig {
            critical_threshold_pct: 101,
            ..RamGovernorConfig::default()
        };
        assert!(over_100.validate().is_err());

        let bad_hysteresis = RamGovernorConfig {
            warn_threshold_pct: 75,
            hysteresis_pct: 75,
            ..RamGovernorConfig::default()
        };
        assert!(bad_hysteresis.validate().is_err());

        Ok(())
    }

    #[test]
    fn exact_thresholds_and_over_100_utilization() -> SahasraResult<()> {
        let sampler = Arc::new(FakeMemorySampler::new());
        let config = RamGovernorConfig {
            max_ram_mb: 1000,
            warn_threshold_pct: 75,
            critical_threshold_pct: 85,
            hysteresis_pct: 5,
            estimated_hand_ram_mb: 180,
        };
        let governor = RamGovernor::new(config, sampler.clone())?;

        // 749 / 1000 = 74.9% -> Normal
        sampler.set_pid_rss(10, 749);
        let a1 = governor.evaluate(&[10], &[]);
        assert_eq!(a1.watermark, RamWatermark::Normal);
        assert_eq!(a1.utilization_pct, 74);
        assert!(!a1.watermark_changed);

        // 750 / 1000 = 75.0% -> Warn
        sampler.set_pid_rss(10, 750);
        let a2 = governor.evaluate(&[10], &[]);
        assert_eq!(a2.previous_watermark, RamWatermark::Normal);
        assert_eq!(a2.watermark, RamWatermark::Warn);
        assert_eq!(a2.utilization_pct, 75);
        assert!(a2.watermark_changed);

        // 849 / 1000 = 84.9% -> still Warn
        sampler.set_pid_rss(10, 849);
        let a3 = governor.evaluate(&[10], &[]);
        assert_eq!(a3.watermark, RamWatermark::Warn);
        assert_eq!(a3.utilization_pct, 84);
        assert!(!a3.watermark_changed);

        // 850 / 1000 = 85.0% -> Critical
        sampler.set_pid_rss(10, 850);
        let a4 = governor.evaluate(&[10], &[]);
        assert_eq!(a4.previous_watermark, RamWatermark::Warn);
        assert_eq!(a4.watermark, RamWatermark::Critical);
        assert_eq!(a4.utilization_pct, 85);
        assert!(a4.watermark_changed);

        // 1200 / 1000 = 120% represented cleanly in u16 without truncation
        sampler.set_pid_rss(10, 1200);
        let a5 = governor.evaluate(&[10], &[]);
        assert_eq!(a5.watermark, RamWatermark::Critical);
        assert_eq!(a5.utilization_pct, 120);
        assert!(!a5.watermark_changed);

        Ok(())
    }

    #[test]
    fn watermark_hysteresis_prevents_flapping() -> SahasraResult<()> {
        let sampler = Arc::new(FakeMemorySampler::new());
        let config = RamGovernorConfig {
            max_ram_mb: 1000,
            warn_threshold_pct: 75,
            critical_threshold_pct: 85,
            hysteresis_pct: 5,
            estimated_hand_ram_mb: 180,
        };
        let governor = RamGovernor::new(config, sampler.clone())?;

        // Enter Warn at 76%
        sampler.set_pid_rss(1, 760);
        let w1 = governor.evaluate(&[1], &[]);
        assert_eq!(w1.watermark, RamWatermark::Warn);

        // Drop to 70% (at warn - hysteresis) -> remains Warn
        sampler.set_pid_rss(1, 700);
        let w2 = governor.evaluate(&[1], &[]);
        assert_eq!(w2.watermark, RamWatermark::Warn);
        assert!(!w2.watermark_changed);

        // Drop to 69.9% (699 MiB) -> exits Warn to Normal
        sampler.set_pid_rss(1, 699);
        let w3 = governor.evaluate(&[1], &[]);
        assert_eq!(w3.watermark, RamWatermark::Normal);
        assert!(w3.watermark_changed);

        // Rise to 74% -> stays Normal (no flapping back to Warn)
        sampler.set_pid_rss(1, 740);
        let w4 = governor.evaluate(&[1], &[]);
        assert_eq!(w4.watermark, RamWatermark::Normal);

        // Jump straight to Critical at 90%
        sampler.set_pid_rss(1, 900);
        let c1 = governor.evaluate(&[1], &[]);
        assert_eq!(c1.watermark, RamWatermark::Critical);
        assert!(c1.watermark_changed);

        // Drop to 80% (at critical - hysteresis) -> remains Critical
        sampler.set_pid_rss(1, 800);
        let c2 = governor.evaluate(&[1], &[]);
        assert_eq!(c2.watermark, RamWatermark::Critical);
        assert!(!c2.watermark_changed);

        // Drop to 79.9% (799 MiB) -> steps down to Warn
        sampler.set_pid_rss(1, 799);
        let c3 = governor.evaluate(&[1], &[]);
        assert_eq!(c3.watermark, RamWatermark::Warn);
        assert!(c3.watermark_changed);

        // Rise to 84% -> stays Warn (no flapping back to Critical)
        sampler.set_pid_rss(1, 840);
        let c4 = governor.evaluate(&[1], &[]);
        assert_eq!(c4.watermark, RamWatermark::Warn);

        // Jump to Critical again, then drop sharply below warn_exit -> directly to Normal
        sampler.set_pid_rss(1, 880);
        assert_eq!(
            governor.evaluate(&[1], &[]).watermark,
            RamWatermark::Critical
        );
        sampler.set_pid_rss(1, 500);
        let direct = governor.evaluate(&[1], &[]);
        assert_eq!(direct.previous_watermark, RamWatermark::Critical);
        assert_eq!(direct.watermark, RamWatermark::Normal);
        assert!(direct.watermark_changed);
        assert_eq!(governor.current_watermark(), RamWatermark::Normal);

        Ok(())
    }

    #[test]
    fn lru_eviction_excludes_pinned_takeover_and_non_evictable_states() {
        let base = Utc::now();
        let candidates = vec![
            candidate(
                "h-pinned",
                HandState::Running,
                500,
                base - Duration::minutes(30),
                true,
                false,
            ),
            candidate(
                "h-takeover",
                HandState::Paused,
                500,
                base - Duration::minutes(25),
                false,
                true,
            ),
            candidate(
                "h-hibernated",
                HandState::Hibernated,
                200,
                base - Duration::minutes(40),
                false,
                false,
            ),
            candidate(
                "h-starting",
                HandState::Starting,
                200,
                base - Duration::minutes(35),
                false,
                false,
            ),
            candidate(
                "h-closed",
                HandState::Closed,
                200,
                base - Duration::minutes(50),
                false,
                false,
            ),
            candidate(
                "h-failed",
                HandState::Failed,
                200,
                base - Duration::minutes(45),
                false,
                false,
            ),
            candidate(
                "h-eligible",
                HandState::Running,
                120,
                base - Duration::minutes(5),
                false,
                false,
            ),
        ];

        assert!(RamGovernor::select_lru_evictions(&candidates, 0).is_empty());
        assert_eq!(
            RamGovernor::select_lru_evictions(&candidates, 500),
            vec![HandId::new("h-eligible")]
        );

        // When candidate RSS is 0 and target_reclaim_mb > 0, at least 1 eligible candidate is picked
        let zero_rss = vec![candidate(
            "h-zero",
            HandState::Running,
            0,
            base,
            false,
            false,
        )];
        assert_eq!(
            RamGovernor::select_lru_evictions(&zero_rss, 50),
            vec![HandId::new("h-zero")]
        );
    }

    #[test]
    fn lru_eviction_orders_by_last_active_then_rss_desc_then_id_asc() {
        let base = Utc::now();
        let oldest = base - Duration::minutes(20);
        let candidates = vec![
            candidate(
                "h-recent",
                HandState::Running,
                300,
                base - Duration::minutes(5),
                false,
                false,
            ),
            candidate("h-tie-small", HandState::Running, 100, oldest, false, false),
            candidate("h-tie-big-b", HandState::Running, 200, oldest, false, false),
            candidate("h-tie-big-a", HandState::Paused, 200, oldest, false, false),
        ];

        // Need 350 MiB: picks h-tie-big-a (200) + h-tie-big-b (200) = 400 >= 350
        assert_eq!(
            RamGovernor::select_lru_evictions(&candidates, 350),
            vec![HandId::new("h-tie-big-a"), HandId::new("h-tie-big-b")]
        );

        // Need 450 MiB: adds h-tie-small (100) => 500 >= 450
        assert_eq!(
            RamGovernor::select_lru_evictions(&candidates, 450),
            vec![
                HandId::new("h-tie-big-a"),
                HandId::new("h-tie-big-b"),
                HandId::new("h-tie-small"),
            ]
        );
    }

    #[test]
    fn critical_evaluate_recommends_evictions_and_emits_pressure_event() -> SahasraResult<()> {
        let sampler = Arc::new(FakeMemorySampler::new());
        sampler.set_system_memory(16_384, 8_192, 8_192);
        sampler.set_pid_rss(101, 450);
        sampler.set_pid_rss(102, 450);

        let config = RamGovernorConfig {
            max_ram_mb: 1000,
            warn_threshold_pct: 75,
            critical_threshold_pct: 85,
            hysteresis_pct: 5,
            estimated_hand_ram_mb: 180,
        };
        let governor = RamGovernor::new(config, sampler.clone())?;

        let now = Utc::now();
        let candidates = vec![
            candidate(
                "h-old",
                HandState::Running,
                450,
                now - Duration::minutes(10),
                false,
                false,
            ),
            candidate(
                "h-new",
                HandState::Running,
                450,
                now - Duration::minutes(1),
                false,
                false,
            ),
        ];

        // 900 / 1000 = 90% (Critical); need to drop below 75% (<= 749 MiB) => reclaim >= 151 MiB
        let assessment = governor.evaluate(&[101, 102, 102], &candidates);
        assert_eq!(assessment.used_mb, 900);
        assert_eq!(assessment.watermark, RamWatermark::Critical);
        assert_eq!(assessment.recommended_evictions, vec![HandId::new("h-old")]);
        assert_eq!(assessment.sample.system_total_mb, 16_384);

        let Some(DaemonEvent::RamPressureWarning {
            used_mb,
            limit_mb,
            active_hands,
            watermark,
            affected_hands,
            timestamp,
        }) = governor.to_pressure_event(&assessment, 2, now)
        else {
            panic!("expected DaemonEvent::RamPressureWarning");
        };
        assert_eq!(used_mb, 900);
        assert_eq!(limit_mb, 1000);
        assert_eq!(active_hands, 2);
        assert_eq!(watermark, "critical");
        assert_eq!(affected_hands, vec![HandId::new("h-old")]);
        assert_eq!(timestamp, now);

        // Dropping to Normal yields None for pressure event
        sampler.remove_pid(101);
        let normal = governor.evaluate(&[102], &candidates);
        assert_eq!(normal.watermark, RamWatermark::Normal);
        assert!(governor.to_pressure_event(&normal, 1, now).is_none());

        sampler.clear_pids();
        assert_eq!(governor.evaluate(&[102], &[]).used_mb, 0);

        Ok(())
    }

    #[test]
    fn admission_control_checks_projected_ram() -> SahasraResult<()> {
        let sampler = Arc::new(FakeMemorySampler::new());
        sampler.set_pid_rss(10, 820);

        let config = RamGovernorConfig {
            max_ram_mb: 1000,
            estimated_hand_ram_mb: 180,
            ..RamGovernorConfig::default()
        };
        let governor = RamGovernor::new(config, sampler.clone())?;

        // 820 + 180 == 1000 -> allowed
        assert_eq!(governor.check_admission(&[10], None)?, 820);

        // 820 + 181 == 1001 -> denied
        let Err(err) = governor.check_admission(&[10], Some(181)) else {
            panic!("expected RamBudgetExceeded");
        };
        assert_eq!(err.code(), ErrorCode::RamBudgetExceeded);
        assert!(matches!(
            err,
            SahasraError::RamBudgetExceeded {
                requested_mb: 181,
                used_mb: 820,
                limit_mb: 1000
            }
        ));

        // 821 + default 180 == 1001 -> denied
        sampler.set_pid_rss(10, 821);
        let Err(default_err) = governor.check_admission(&[10], None) else {
            panic!("expected RamBudgetExceeded using default estimate");
        };
        assert!(matches!(
            default_err,
            SahasraError::RamBudgetExceeded {
                requested_mb: 180,
                used_mb: 821,
                limit_mb: 1000
            }
        ));

        Ok(())
    }

    #[test]
    fn sysinfo_memory_sampler_smoke_test_current_process() -> SahasraResult<()> {
        let governor = RamGovernor::with_sysinfo(RamGovernorConfig::default())?;
        let current_pid = std::process::id();
        let assessment = governor.evaluate(&[current_pid], &[]);

        assert!(assessment.sample.system_total_mb > 0);
        let Some(&self_rss_mb) = assessment.sample.tracked_rss_mb.get(&current_pid) else {
            panic!("expected current process PID {current_pid} in sysinfo memory sample");
        };
        assert!(self_rss_mb > 0);
        assert_eq!(assessment.sample.total_tracked_rss_mb, self_rss_mb);

        Ok(())
    }
}
