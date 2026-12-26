//! Share one process-tree measurement across the live Hands on that host.
//! OS sampling can outlast a browser migration, hibernation or pool resize.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};

use sahasra_core::{HandId, HandState, HandSummary, InteractionMode, SahasraError, SahasraResult};
use sahasra_runtime::EvictionCandidate;

use super::{LiveChromiumBackend, LiveHandMeta, active_hands_and_ram, distribute_shared_rss_mb};

/// Distinguish two incarnations of a Hand even if the OS reused a PID.
pub(super) fn next_runtime_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

type HostMembers = BTreeMap<u32, Vec<(HandId, u64)>>;

fn record_member(hosts: &mut HostMembers, meta: &LiveHandMeta, only_pid: Option<u32>) {
    if meta.summary.state.is_live()
        && let Some(pid) = meta.summary.pid
        && only_pid.is_none_or(|target| pid == target)
    {
        hosts
            .entry(pid)
            .or_default()
            .push((meta.summary.hand_id.clone(), meta.runtime_id));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Decision {
    Admission,
    Governor,
}

#[derive(Default)]
pub(super) struct Usage {
    pub(super) active: usize,
    pub(super) used_mb: u64,
    pub(super) hibernated: usize,
    pub(super) candidates: Vec<EvictionCandidate>,
    eligible: BTreeMap<HandId, (u64, chrono::DateTime<chrono::Utc>)>,
}

fn in_takeover(meta: &LiveHandMeta) -> bool {
    meta.summary.interaction_mode == InteractionMode::Takeover
        || meta.takeover_token.is_some()
        || (meta.summary.state == HandState::Paused && meta.agent_queue_frozen)
}

impl Usage {
    const fn totals(&self) -> (usize, u64) {
        (self.active, self.used_mb)
    }

    /// Recheck under the Hand's operation lock. An earlier selection is stale
    /// after waking, migrating, human takeover, or intervening page activity.
    pub(super) fn can_still_evict(&self, meta: &LiveHandMeta) -> bool {
        !in_takeover(meta)
            && matches!(meta.summary.state, HandState::Running | HandState::Paused)
            && self.eligible.get(&meta.summary.hand_id)
                == Some(&(meta.runtime_id, meta.summary.updated_at))
    }

    fn include(&mut self, meta: &LiveHandMeta, collect_candidates: bool) {
        let summary = &meta.summary;
        if summary.state.is_live() {
            self.active += 1;
            self.used_mb = self.used_mb.saturating_add(summary.rss_mb);
        }
        if collect_candidates {
            self.hibernated += usize::from(summary.state == HandState::Hibernated);
            let protected = in_takeover(meta);
            if !protected && matches!(summary.state, HandState::Running | HandState::Paused) {
                self.eligible.insert(
                    summary.hand_id.clone(),
                    (meta.runtime_id, summary.updated_at),
                );
            }
            self.candidates.push(EvictionCandidate {
                hand_id: summary.hand_id.clone(),
                state: summary.state,
                rss_mb: summary.rss_mb,
                last_active_at: summary.updated_at,
                pinned: false,
                in_takeover: protected,
            });
        }
    }
}

impl LiveChromiumBackend {
    pub(super) async fn hand_summary(
        &self,
        hand_id: &HandId,
        fresh: bool,
    ) -> SahasraResult<HandSummary> {
        let auth = self.resolve_request_auth().await?;
        let entry = self.get_hand_entry(hand_id).await?;
        let summary = entry.meta.read().await.summary.clone();
        self.check_enclave_access(&auth, &summary.enclave, None)
            .await?;
        if fresh
            && summary.state.is_live()
            && let Some(pid) = summary.pid
        {
            self.refresh_entries_rss(Some(pid)).await;
            entry.ensure_open()?;
            return Ok(entry.meta.read().await.summary.clone());
        }
        Ok(summary)
    }

    /// Informational reads can use cached values for a host in transition.
    /// Never apply a lone Hand's PID measurement to just that Hand.
    pub(super) async fn refresh_entries_rss(&self, only_pid: Option<u32>) -> (usize, u64) {
        let _refresh = self.rss_refresh.lock().await;
        let before = self.rss_members(only_pid).await;
        let pids = before.keys().copied().collect::<Vec<_>>();
        let sampled = self.sample_rss_for_pids(&pids).await;
        self.apply_rss_sample(&before, &sampled).await
    }

    pub(super) async fn admission_usage(&self) -> SahasraResult<(usize, u64)> {
        let snapshot = self.decision_snapshot(Decision::Admission).await?;
        Ok(snapshot.totals())
    }

    pub(super) async fn collect_governor_snapshot(&self) -> SahasraResult<Usage> {
        self.decision_snapshot(Decision::Governor).await
    }

    async fn decision_snapshot(&self, decision: Decision) -> SahasraResult<Usage> {
        self.decision_snapshot_with(decision, |pids| async move {
            self.sample_rss_for_pids(&pids).await
        })
        .await
    }

    async fn decision_snapshot_with<F, Fut>(
        &self,
        decision: Decision,
        mut sample: F,
    ) -> SahasraResult<Usage>
    where
        F: FnMut(Vec<u32>) -> Fut,
        Fut: Future<Output = HashMap<u32, u64>>,
    {
        // Order refreshes without blocking lifecycle changes on an OS probe.
        let _refresh = self.rss_refresh.lock().await;
        let mut pending = BTreeSet::new();
        for _ in 0..3 {
            let before = self.rss_members(None).await;
            let sampled = sample(before.keys().copied().collect()).await;
            let usage = self
                .publish_usage(&before, &sampled, Some(decision), &mut pending)
                .await;
            if pending.is_empty() {
                return Ok(usage);
            }
        }
        Err(SahasraError::ProtocolError(
            "could not refresh memory for changing browser hosts, retry the request".to_owned(),
        ))
    }

    async fn rss_members(&self, only_pid: Option<u32>) -> HostMembers {
        let mut members = HostMembers::new();
        for entry in self.snapshot_live_entries().await {
            let meta = entry.meta.read().await;
            record_member(&mut members, &meta, only_pid);
        }
        members
    }

    async fn apply_rss_sample(
        &self,
        before: &HostMembers,
        sampled: &HashMap<u32, u64>,
    ) -> (usize, u64) {
        if sampled.is_empty() {
            let store = self.store.read().await;
            return active_hands_and_ram(&store).await;
        }
        self.publish_usage(before, sampled, None, &mut BTreeSet::new())
            .await
            .totals()
    }

    async fn publish_usage(
        &self,
        before: &HostMembers,
        sampled: &HashMap<u32, u64>,
        decision: Option<Decision>,
        pending: &mut BTreeSet<u32>,
    ) -> Usage {
        let store = self.store.read().await;
        // Revalidate and publish the shares together, in the store's stable
        // Hand ID order. A concurrent create/close invalidates only its host.
        let mut current = HostMembers::new();
        let mut locked = Vec::with_capacity(store.hands.len());
        for entry in store.hands.values() {
            let meta = entry.meta.write().await;
            record_member(&mut current, &meta, None);
            locked.push(meta);
        }

        if decision.is_some() {
            // A previously invalidated host needs a fresh measurement even
            // if the next attempt returns no data. Departed hosts cost zero.
            pending.retain(|pid| {
                current.contains_key(pid) && sampled.get(pid).is_none_or(|&v| v == 0)
            });
            for (pid, members) in &current {
                if before.get(pid) != Some(members) {
                    pending.insert(*pid);
                }
            }
        }
        current.retain(|pid, members| before.get(pid) == Some(members));
        let mut slots = HashMap::new();
        let mut usage = Usage::default();
        for meta in &mut locked {
            if meta.summary.state.is_live()
                && let Some(pid) = meta.summary.pid
                && let Some(&rss) = sampled.get(&pid)
                && rss > 0
                && let Some(members) = current.get(&pid)
            {
                let slot = slots.entry(pid).or_insert(0);
                meta.summary.rss_mb = distribute_shared_rss_mb(rss, members.len(), *slot);
                *slot += 1;
            }
            // Candidates and their total must describe this same locked view.
            usage.include(meta, decision == Some(Decision::Governor));
        }
        usage
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ControlPlaneBackend, LiveHandEntry};
    use super::*;
    use chrono::Utc;
    use sahasra_core::{
        BrowserEngine, EngineMode, GlobalConfig, HandKind, HandState, InteractionMode,
    };
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::{Mutex, RwLock};
    use tokio_util::sync::CancellationToken;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    async fn add(backend: &LiveChromiumBackend, id: &str, pid: u32) -> Arc<LiveHandEntry> {
        let hand_id = HandId::new(id);
        let now = Utc::now();
        let entry = Arc::new(LiveHandEntry {
            hand_id: hand_id.clone(),
            runtime: RwLock::new(None),
            op_lock: Mutex::new(()),
            cancel: CancellationToken::new(),
            meta: RwLock::new(LiveHandMeta {
                runtime_id: next_runtime_id(),
                summary: HandSummary {
                    hand_id: hand_id.clone(),
                    name: format!("pool-{id}"),
                    enclave: "default".to_owned(),
                    kind: HandKind::Browser,
                    engine_mode: EngineMode::Full,
                    engine: BrowserEngine::Chromium,
                    interaction_mode: InteractionMode::Headless,
                    state: HandState::Running,
                    url: None,
                    title: None,
                    rss_mb: 64,
                    pid: Some(pid),
                    snapshot_rev: 0,
                    created_at: now,
                    updated_at: now,
                },
                agent_queue_frozen: false,
                previous_interaction_mode: InteractionMode::Headless,
                takeover_token: None,
                human_note: None,
                hibernated_checkpoint: None,
            }),
        });
        backend
            .store
            .write()
            .await
            .hands
            .insert(hand_id, Arc::clone(&entry));
        entry
    }

    #[tokio::test]
    async fn single_host_inspection_preserves_sibling_shares_and_exact_total() {
        let backend = LiveChromiumBackend::new(GlobalConfig::default(), "");
        let b = add(&backend, "h2", 42).await;
        let a = add(&backend, "h1", 42).await;
        let other = add(&backend, "h3", 43).await;
        let before = backend.rss_members(Some(42)).await;
        assert_eq!(before.len(), 1);

        let totals = backend
            .apply_rss_sample(&before, &HashMap::from([(42, 201)]))
            .await;
        assert_eq!(totals, (3, 265));
        assert_eq!(a.meta.read().await.summary.rss_mb, 101);
        assert_eq!(b.meta.read().await.summary.rss_mb, 100);
        assert_eq!(other.meta.read().await.summary.rss_mb, 64);
        // One MiB shared by two Hands must not create an extra MiB.
        assert_eq!(
            backend
                .apply_rss_sample(&before, &HashMap::from([(42, 1)]))
                .await,
            (3, 65)
        );
    }

    #[tokio::test]
    async fn metadata_lookup_by_name_and_id_does_not_wait_for_a_resource_probe() -> TestResult {
        let backend = LiveChromiumBackend::new(GlobalConfig::default(), "");
        let entry = add(&backend, "h1", 42).await;
        let _sampling = backend.rss_refresh.lock().await;
        for key in ["h1", "pool-h1"] {
            let id = HandId::new(key);
            let summary =
                tokio::time::timeout(Duration::from_secs(2), backend.get_hand(&id)).await??;
            assert_eq!(summary.hand_id, entry.hand_id);
            assert_eq!(summary.rss_mb, 64);
        }
        Ok(())
    }

    #[tokio::test]
    async fn late_sample_does_not_charge_a_migrated_hand_or_its_former_peers() {
        let backend = LiveChromiumBackend::new(GlobalConfig::default(), "");
        let a = add(&backend, "h1", 42).await;
        let b = add(&backend, "h2", 42).await;
        let unaffected = add(&backend, "h3", 77).await;
        let before = backend.rss_members(None).await;
        // A migration finishes while the OS is measuring the old host.
        {
            let mut meta = b.meta.write().await;
            meta.runtime_id = next_runtime_id();
            meta.summary.pid = Some(55);
            meta.summary.rss_mb = 11;
        }
        let sample = HashMap::from([(42, 500), (77, 70)]);
        assert_eq!(backend.apply_rss_sample(&before, &sample).await, (3, 145));
        assert_eq!(a.meta.read().await.summary.rss_mb, 64);
        assert_eq!(b.meta.read().await.summary.rss_mb, 11);
        assert_eq!(unaffected.meta.read().await.summary.rss_mb, 70);

        // Returning to the same PID still does not restore the old runtime.
        b.meta.write().await.summary.pid = Some(42);
        assert_eq!(backend.apply_rss_sample(&before, &sample).await, (3, 145));
        let fresh = backend.rss_members(None).await;
        assert_eq!(backend.apply_rss_sample(&fresh, &sample).await, (3, 570));
    }

    #[tokio::test]
    async fn late_sample_ignores_a_join_leave_or_hibernation_during_the_probe() {
        let backend = LiveChromiumBackend::new(GlobalConfig::default(), "");
        let a = add(&backend, "h1", 42).await;
        let one = backend.rss_members(None).await;
        let b = add(&backend, "h2", 42).await;
        let sample = HashMap::from([(42, 500)]);
        assert_eq!(backend.apply_rss_sample(&one, &sample).await, (2, 128));
        let pair = backend.rss_members(None).await;
        backend.store.write().await.hands.remove(&b.hand_id);
        assert_eq!(backend.apply_rss_sample(&pair, &sample).await, (1, 64));
        {
            let mut meta = a.meta.write().await;
            meta.summary.state = HandState::Hibernated;
            meta.summary.pid = None;
            meta.summary.rss_mb = 0;
        }
        assert_eq!(backend.apply_rss_sample(&one, &sample).await, (0, 0));
        assert_eq!(a.meta.read().await.summary.rss_mb, 0);
    }

    #[tokio::test]
    async fn admission_rechecks_a_pooled_host_when_another_hand_joins() -> TestResult {
        let backend = LiveChromiumBackend::new(
            GlobalConfig {
                max_ram_mb: 512,
                ..GlobalConfig::default()
            },
            "",
        );
        let first = add(&backend, "h1", 42).await;
        let started = tokio::sync::Notify::new();
        let joined = tokio::sync::Notify::new();
        let mut probes = 0;
        let measure = backend.decision_snapshot_with(Decision::Admission, |pids| {
            let initial = probes == 0;
            probes += 1;
            let (started, joined) = (&started, &joined);
            async move {
                assert_eq!(pids, [42]);
                if initial {
                    started.notify_one();
                    joined.notified().await;
                }
                HashMap::from([(42, if initial { 700 } else { 701 })])
            }
        });
        let register = async {
            started.notified().await;
            let second = add(&backend, "h2", 42).await;
            second.meta.write().await.summary.rss_mb = 80;
            joined.notify_one();
            second
        };
        let (usage, second) = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(measure, register)
        })
        .await?;
        let (count, mb) = usage?.totals();
        assert_eq!(probes, 2);
        assert_eq!((count, mb), (2, 701));
        assert_eq!(first.meta.read().await.summary.rss_mb, 351);
        assert_eq!(second.meta.read().await.summary.rss_mb, 350);
        assert!(matches!(
            backend.check_capacity_limits(count, mb, 160, true),
            Err(SahasraError::RamBudgetExceeded {
                used_mb: 701,
                limit_mb: 512,
                ..
            })
        ));
        Ok(())
    }

    #[tokio::test]
    async fn governor_does_not_charge_a_replacement_for_a_departed_host() -> TestResult {
        let backend = &LiveChromiumBackend::new(GlobalConfig::default(), "");
        let old = add(backend, "h1", 42).await;
        old.meta.write().await.summary.rss_mb = 4096;
        let usage = backend
            .decision_snapshot_with(Decision::Governor, |pids| async move {
                if pids == [42] {
                    backend.store.write().await.hands.clear();
                    add(backend, "h2", 77).await;
                    HashMap::from([(42, 4096)])
                } else {
                    assert_eq!(pids, [77]);
                    HashMap::from([(77, 32)])
                }
            })
            .await?;
        assert_eq!(usage.totals(), (1, 32));
        assert_eq!(usage.candidates.len(), 1);
        assert_eq!(usage.candidates[0].hand_id, HandId::new("h2"));
        assert_eq!(usage.candidates[0].rss_mb, 32);
        // Another replacement after measurement must not enter this LRU set.
        backend.store.write().await.hands.clear();
        add(backend, "h3", 88).await;
        let selected = sahasra_runtime::RamGovernor::select_lru_evictions(&usage.candidates, 1);
        assert_eq!(selected, [HandId::new("h2")]);
        Ok(())
    }

    #[tokio::test]
    async fn a_human_takeover_invalidates_an_earlier_eviction_decision() -> TestResult {
        let mut backend = LiveChromiumBackend::new(GlobalConfig::default(), "");
        backend.probe_os_processes = false;
        let entry = add(&backend, "h1", 42).await;
        let decision = backend.collect_governor_snapshot().await?;
        assert!(decision.can_still_evict(&*entry.meta.read().await));
        let id = entry.hand_id.clone();
        let _takeover = backend.apply_takeover_state(&entry).await?;
        let result = backend
            .hibernate_hand_inner(
                id,
                super::super::HibernateRequest { reason: None },
                Some(&decision),
            )
            .await;
        assert!(matches!(result, Err(SahasraError::TargetNotActionable(_))));
        let meta = entry.meta.read().await;
        assert_eq!(meta.summary.interaction_mode, InteractionMode::Takeover);
        assert!(meta.takeover_token.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn stale_eviction_ignores_recent_activity_and_reused_pids() -> TestResult {
        let mut backend = LiveChromiumBackend::new(GlobalConfig::default(), "");
        backend.probe_os_processes = false;
        let entry = add(&backend, "h1", 42).await;
        let decision = backend.collect_governor_snapshot().await?;
        let mut meta = entry.meta.write().await;
        let previous = meta.summary.updated_at;
        meta.summary.updated_at += chrono::Duration::seconds(1);
        assert!(!decision.can_still_evict(&meta));
        meta.summary.updated_at = previous;
        meta.runtime_id = next_runtime_id();
        assert!(!decision.can_still_evict(&meta));
        Ok(())
    }

    #[tokio::test]
    async fn a_lost_remeasurement_does_not_silently_restore_stale_admission_values() {
        let backend = &LiveChromiumBackend::new(GlobalConfig::default(), "");
        add(backend, "h1", 42).await;
        let mut probes = 0;
        let result = backend
            .decision_snapshot_with(Decision::Admission, |_| {
                probes += 1;
                let initial = probes == 1;
                async move {
                    if initial {
                        add(backend, "h2", 42).await;
                        HashMap::from([(42, 4096)])
                    } else {
                        HashMap::new()
                    }
                }
            })
            .await;
        assert_eq!(probes, 3);
        assert!(matches!(result, Err(SahasraError::ProtocolError(_))));
        // A stable cohort without a reading still uses its saved estimates.
        let stable = backend
            .decision_snapshot_with(Decision::Admission, |_| async { HashMap::new() })
            .await;
        assert_eq!(stable.map(|v| v.totals()).ok(), Some((2, 128)));
    }
}
