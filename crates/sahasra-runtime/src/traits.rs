//! Decoupled async integration traits bridging `sahasra-runtime` with protocol drivers,
//! state/vault persistence, and enclave network isolation layers.

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::path::Path;

use async_trait::async_trait;
use sahasra_core::{EnclaveConfig, HandId, HandSummary, SahasraResult};
use serde::{Deserialize, Serialize};

use crate::hibernation::{CookieManifestEntry, HandCheckpoint, StorageOriginManifest};

/// Serializable driver state captured before terminating a browser process for hibernation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverCheckpointState {
    /// Last known top-level page URL reported by the browser driver.
    pub url: Option<String>,
    /// Last known document title reported by the browser driver.
    pub title: Option<String>,
    /// Cookie metadata entries captured for session resume.
    pub cookies_manifest: Vec<CookieManifestEntry>,
    /// Origin-scoped web storage key manifests (`localStorage` / `sessionStorage`).
    pub storage_manifest: Vec<StorageOriginManifest>,
    /// Auxiliary driver-specific metadata persisted alongside the checkpoint.
    pub metadata: BTreeMap<String, String>,
}

/// Decoupled lifecycle hook implemented by protocol/driver layers (e.g. `sahasra-proto`).
#[async_trait]
pub trait RuntimeDriverHook: Send + Sync + Debug {
    /// Attaches the driver to a newly started browser process or session endpoint.
    async fn on_attach(
        &self,
        hand_id: &HandId,
        cdp_endpoint: Option<&str>,
        initial_url: Option<&str>,
    ) -> SahasraResult<()>;

    /// Detaches the driver cleanly prior to terminating or closing a Hand.
    async fn on_detach(&self, hand_id: &HandId) -> SahasraResult<()>;

    /// Captures serializable page, cookie, and storage manifests before hibernation.
    async fn capture_checkpoint_state(
        &self,
        hand_id: &HandId,
    ) -> SahasraResult<DriverCheckpointState>;

    /// Restores persisted checkpoint state into a freshly resumed browser process.
    async fn restore_checkpoint_state(
        &self,
        hand_id: &HandId,
        checkpoint: &HandCheckpoint,
    ) -> SahasraResult<()>;

    /// Refreshes the accessibility snapshot after takeover release or session resume.
    ///
    /// Returning `Ok(Some(url))` allows the supervisor to synchronize the Hand's recorded URL
    /// when bumping `snapshot_rev`.
    async fn refresh_snapshot_rev(&self, hand_id: &HandId) -> SahasraResult<Option<String>>;
}

/// Decoupled persistence hook implemented by state/vault layers (e.g. `sahasra-vault`).
#[async_trait]
pub trait RuntimeVaultHook: Send + Sync + Debug {
    /// Persists the latest canonical [`HandSummary`] snapshot.
    async fn persist_hand_summary(&self, summary: &HandSummary) -> SahasraResult<()>;

    /// Records that a Hand checkpoint was persisted to `checkpoint_path`.
    async fn record_checkpoint_saved(
        &self,
        hand_id: &HandId,
        checkpoint_path: &Path,
    ) -> SahasraResult<()>;

    /// Records that a Hand has reached the terminal `Closed` state.
    async fn record_hand_closed(&self, hand_id: &HandId) -> SahasraResult<()>;
}

/// Decoupled network hook implemented by enclave networking layers (e.g. `sahasra-net`).
#[async_trait]
pub trait RuntimeNetHook: Send + Sync + Debug {
    /// Prepares enclave-scoped networking and returns extra browser launch CLI arguments.
    async fn prepare_enclave_network(&self, enclave: &EnclaveConfig) -> SahasraResult<Vec<String>>;

    /// Releases enclave-scoped networking resources when no longer required.
    async fn release_enclave_network(&self, enclave_name: &str) -> SahasraResult<()>;
}

/// Default no-op [`RuntimeDriverHook`] performing zero external I/O.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopDriverHook;

#[async_trait]
impl RuntimeDriverHook for NoopDriverHook {
    async fn on_attach(
        &self,
        _hand_id: &HandId,
        _cdp_endpoint: Option<&str>,
        _initial_url: Option<&str>,
    ) -> SahasraResult<()> {
        Ok(())
    }

    async fn on_detach(&self, _hand_id: &HandId) -> SahasraResult<()> {
        Ok(())
    }

    async fn capture_checkpoint_state(
        &self,
        _hand_id: &HandId,
    ) -> SahasraResult<DriverCheckpointState> {
        Ok(DriverCheckpointState::default())
    }

    async fn restore_checkpoint_state(
        &self,
        _hand_id: &HandId,
        _checkpoint: &HandCheckpoint,
    ) -> SahasraResult<()> {
        Ok(())
    }

    async fn refresh_snapshot_rev(&self, _hand_id: &HandId) -> SahasraResult<Option<String>> {
        Ok(None)
    }
}

/// Default no-op [`RuntimeVaultHook`] performing zero persistence I/O.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopVaultHook;

#[async_trait]
impl RuntimeVaultHook for NoopVaultHook {
    async fn persist_hand_summary(&self, _summary: &HandSummary) -> SahasraResult<()> {
        Ok(())
    }

    async fn record_checkpoint_saved(
        &self,
        _hand_id: &HandId,
        _checkpoint_path: &Path,
    ) -> SahasraResult<()> {
        Ok(())
    }

    async fn record_hand_closed(&self, _hand_id: &HandId) -> SahasraResult<()> {
        Ok(())
    }
}

/// Default no-op [`RuntimeNetHook`] returning no extra browser network flags.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopNetHook;

#[async_trait]
impl RuntimeNetHook for NoopNetHook {
    async fn prepare_enclave_network(
        &self,
        _enclave: &EnclaveConfig,
    ) -> SahasraResult<Vec<String>> {
        Ok(Vec::new())
    }

    async fn release_enclave_network(&self, _enclave_name: &str) -> SahasraResult<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use chrono::Utc;
    use sahasra_core::{
        BrowserEngine, EnclaveConfig, EngineMode, HandId, HandKind, HandState, HandSummary,
        InteractionMode, SahasraResult,
    };

    use super::{
        DriverCheckpointState, NoopDriverHook, NoopNetHook, NoopVaultHook, RuntimeDriverHook,
        RuntimeNetHook, RuntimeVaultHook,
    };
    use crate::hibernation::HandCheckpoint;

    #[tokio::test]
    async fn noop_hooks_succeed_with_default_outputs() -> SahasraResult<()> {
        let now = Utc::now();
        let hand_id = HandId::new("h1");

        let driver = NoopDriverHook;
        driver
            .on_attach(
                &hand_id,
                Some("ws://127.0.0.1:9222"),
                Some("https://example.com"),
            )
            .await?;
        let captured = driver.capture_checkpoint_state(&hand_id).await?;
        assert_eq!(captured, DriverCheckpointState::default());

        let checkpoint = HandCheckpoint::new(
            hand_id.clone(),
            "smoke",
            "default",
            EngineMode::Full,
            BrowserEngine::Chromium,
            now,
        );
        driver
            .restore_checkpoint_state(&hand_id, &checkpoint)
            .await?;
        assert_eq!(driver.refresh_snapshot_rev(&hand_id).await?, None);
        driver.on_detach(&hand_id).await?;

        let vault = NoopVaultHook;
        let summary = HandSummary {
            hand_id: hand_id.clone(),
            name: "smoke".to_owned(),
            enclave: "default".to_owned(),
            kind: HandKind::Browser,
            engine_mode: EngineMode::Full,
            engine: BrowserEngine::Chromium,
            interaction_mode: InteractionMode::Headless,
            state: HandState::Running,
            url: Some("https://example.com".to_owned()),
            title: None,
            rss_mb: 0,
            pid: Some(40_000),
            snapshot_rev: 0,
            created_at: now,
            updated_at: now,
        };
        vault.persist_hand_summary(&summary).await?;
        vault
            .record_checkpoint_saved(&hand_id, Path::new("/tmp/h1.checkpoint.json"))
            .await?;
        vault.record_hand_closed(&hand_id).await?;

        let net = NoopNetHook;
        let enclave = EnclaveConfig::default_for("default");
        assert!(net.prepare_enclave_network(&enclave).await?.is_empty());
        net.release_enclave_network("default").await?;

        Ok(())
    }
}
