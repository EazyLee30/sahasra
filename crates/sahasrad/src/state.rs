//! Shared Axum application state wrapping a dyn [`ControlPlaneBackend`].

use std::path::Path;
use std::sync::Arc;

use sahasra_core::{DaemonEvent, GlobalConfig, SahasraResult};
use tokio::sync::broadcast;

use crate::backend::{ControlPlaneBackend, LocalDaemonBackend};

/// Shared control-plane state injected into Axum HTTP and WebSocket handlers.
#[derive(Clone, Debug)]
pub struct AppState {
    backend: Arc<dyn ControlPlaneBackend>,
}

impl AppState {
    /// Creates an [`AppState`] backed by any [`ControlPlaneBackend`] implementation.
    pub fn new(backend: Arc<dyn ControlPlaneBackend>) -> Self {
        Self { backend }
    }

    /// Creates an [`AppState`] backed by a default [`LocalDaemonBackend`].
    pub fn local_default(config: GlobalConfig, socket_path: impl Into<String>) -> Self {
        Self::from_local(LocalDaemonBackend::new(config, socket_path))
    }

    /// Creates an [`AppState`] backed by a [`LocalDaemonBackend`] persisted in a file-backed
    /// SQLite WAL vault at `vault_path`.
    pub async fn local_with_vault(
        config: GlobalConfig,
        socket_path: impl Into<String>,
        vault_path: &Path,
    ) -> SahasraResult<Self> {
        let backend = LocalDaemonBackend::open_with_vault(config, socket_path, vault_path).await?;
        Ok(Self::from_local(backend))
    }

    /// Creates an [`AppState`] backed by a [`LocalDaemonBackend`] persisted in an in-memory
    /// SQLite vault.
    pub async fn local_in_memory_vault(
        config: GlobalConfig,
        socket_path: impl Into<String>,
    ) -> SahasraResult<Self> {
        let backend = LocalDaemonBackend::in_memory_with_vault(config, socket_path).await?;
        Ok(Self::from_local(backend))
    }

    /// Wraps a configured [`LocalDaemonBackend`] in an [`AppState`].
    pub fn from_local(backend: LocalDaemonBackend) -> Self {
        Self {
            backend: Arc::new(backend),
        }
    }

    /// Returns a trait-object reference to the underlying [`ControlPlaneBackend`].
    pub fn backend(&self) -> &dyn ControlPlaneBackend {
        self.backend.as_ref()
    }

    /// Subscribes to the live [`DaemonEvent`] broadcast channel.
    pub fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.backend.subscribe_events()
    }
}
