//! Shared Axum application state wrapping a dyn [`ControlPlaneBackend`].

use std::path::Path;
use std::sync::Arc;

use sahasra_core::{DaemonEvent, GlobalConfig, SahasraResult};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::backend::{ControlPlaneBackend, LocalDaemonBackend};
use crate::scheduler::ScheduleManager;

/// Shared control-plane state injected into Axum HTTP and WebSocket handlers.
#[derive(Clone, Debug)]
pub struct AppState {
    backend: Arc<dyn ControlPlaneBackend>,
    scheduler: Arc<ScheduleManager>,
    shutdown_token: Option<CancellationToken>,
}

impl AppState {
    /// Creates an [`AppState`] backed by any [`ControlPlaneBackend`] implementation.
    pub fn new(backend: Arc<dyn ControlPlaneBackend>) -> Self {
        let scheduler = Arc::new(ScheduleManager::new(Arc::clone(&backend)));
        Self {
            backend,
            scheduler,
            shutdown_token: None,
        }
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
        Self::new(Arc::new(backend))
    }

    /// Attaches a shutdown [`CancellationToken`] cancelled when `POST /v1/shutdown` succeeds.
    pub fn with_shutdown_token(mut self, token: CancellationToken) -> Self {
        self.shutdown_token = Some(token);
        self
    }

    /// Returns the attached shutdown [`CancellationToken`], if configured.
    pub const fn shutdown_token(&self) -> Option<&CancellationToken> {
        self.shutdown_token.as_ref()
    }

    /// Cancels the attached shutdown [`CancellationToken`], if configured.
    pub fn trigger_shutdown(&self) {
        if let Some(token) = &self.shutdown_token {
            token.cancel();
        }
    }

    /// Returns a trait-object reference to the underlying [`ControlPlaneBackend`].
    pub fn backend(&self) -> &dyn ControlPlaneBackend {
        self.backend.as_ref()
    }

    /// Returns the daemon's [`ScheduleManager`] supervising scheduled watch-and-order tasks.
    pub fn scheduler(&self) -> &ScheduleManager {
        self.scheduler.as_ref()
    }

    /// Subscribes to the live [`DaemonEvent`] broadcast channel.
    pub fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.backend.subscribe_events()
    }
}
