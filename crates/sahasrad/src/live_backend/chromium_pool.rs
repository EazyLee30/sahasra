//! The registry mutex protects only slot lookup and removal. The much longer
//! browser launch, liveness probe and CDP allocation serialize per enclave/mode.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, atomic::Ordering};

use sahasra_core::EngineMode;
use tokio::sync::{Mutex as AsyncMutex, MutexGuard};

use super::SharedChromiumHost;

type Key = (String, EngineMode);
type Host = Option<Arc<SharedChromiumHost>>;
type Slot = Arc<AsyncMutex<Host>>;

#[derive(Default)]
struct RegisteredSlot {
    slot: Slot,
    borrowers: usize,
}

#[derive(Default)]
pub(super) struct ChromiumPool {
    slots: Mutex<HashMap<Key, RegisteredSlot>>,
}

pub(super) struct HostSlot<'a> {
    pool: &'a ChromiumPool,
    key: Key,
    slot: Slot,
}

impl ChromiumPool {
    pub(super) fn slot(&self, key: &Key) -> HostSlot<'_> {
        let slot = {
            let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
            let entry = slots.entry(key.clone()).or_default();
            entry.borrowers += 1;
            Arc::clone(&entry.slot)
        };
        HostSlot {
            pool: self,
            key: key.clone(),
            slot,
        }
    }

    /// Called after admission closes. Any acquisition that has passed the
    /// shutdown check already owns its slot, so it cannot escape this snapshot.
    pub(super) async fn drain(&self) -> Vec<Arc<SharedChromiumHost>> {
        let keys: Vec<_> = self
            .slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect();
        let mut hosts = Vec::new();
        for key in keys {
            let slot = self.slot(&key);
            if let Some(host) = slot.lock().await.take() {
                // A page connection may still be in flight at shutdown. Transfer
                // shutdown ownership so its late release cannot terminate twice.
                host.active_hands.store(0, Ordering::SeqCst);
                hosts.push(host);
            }
        }
        hosts
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    }
}

impl HostSlot<'_> {
    pub(super) async fn lock(&self) -> MutexGuard<'_, Host> {
        self.slot.lock().await
    }
}

impl Drop for HostSlot<'_> {
    fn drop(&mut self) {
        let mut slots = self
            .pool
            .slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // Count borrowers under the registry lock, including queued tasks.
        // Arc counts could miss the final drop when two tasks are cancelled
        // concurrently, because fields are dropped after this method returns.
        if let Some(entry) = slots.get_mut(&self.key) {
            entry.borrowers -= 1;
            if entry.borrowers == 0 && self.slot.try_lock().is_ok_and(|host| host.is_none()) {
                slots.remove(&self.key);
            }
        }
    }
}

pub(super) fn evict_if_current(current: &mut Host, host: &Arc<SharedChromiumHost>) -> bool {
    if current
        .as_ref()
        .is_some_and(|cached| Arc::ptr_eq(cached, host))
    {
        *current = None;
        true
    } else {
        false
    }
}
