//! Share one process-tree measurement across the live Hands on that host.
//! OS sampling can outlast a browser migration, hibernation or pool resize.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};

use sahasra_core::{HandId, HandSummary, SahasraResult};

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

    /// A single-Hand request restricts the OS probe to one PID, never to one
    /// member of the PID. Metadata-only callers must not trigger a probe.
    pub(super) async fn refresh_entries_rss(&self, only_pid: Option<u32>) -> (usize, u64) {
        // Older reads must not overwrite a newer reading for the same host.
        // No store, runtime or Hand lock is held while waiting on OS tools.
        let _refresh = self.rss_refresh.lock().await;
        let before = self.rss_members(only_pid).await;
        let pids = before.keys().copied().collect::<Vec<_>>();
        let sampled = self.sample_rss_for_pids(&pids).await;
        self.apply_rss_sample(&before, &sampled).await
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
        let store = self.store.read().await;
        if sampled.is_empty() {
            return active_hands_and_ram(&store).await;
        }

        // Revalidate and publish the shares together, in the store's stable
        // Hand ID order. A concurrent create/close invalidates only its host.
        let mut current = HostMembers::new();
        let mut locked = Vec::with_capacity(store.hands.len());
        for entry in store.hands.values() {
            let meta = entry.meta.write().await;
            record_member(&mut current, &meta, None);
            locked.push(meta);
        }

        current.retain(|pid, members| before.get(pid) == Some(members));
        let mut slots = HashMap::new();
        let mut active = 0;
        let mut total = 0_u64;
        for meta in &mut locked {
            if !meta.summary.state.is_live() {
                continue;
            }
            if let Some(pid) = meta.summary.pid
                && let Some(&rss) = sampled.get(&pid)
                && rss > 0
                && let Some(members) = current.get(&pid)
            {
                let slot = slots.entry(pid).or_insert(0);
                meta.summary.rss_mb = distribute_shared_rss_mb(rss, members.len(), *slot);
                *slot += 1;
            }
            active += 1;
            total = total.saturating_add(meta.summary.rss_mb);
        }
        (active, total)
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
}
