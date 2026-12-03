//! Shared Axum application state wrapping a dyn [`ControlPlaneBackend`],
//! [`ScheduleManager`], [`ScriptManager`], and [`OtaManager`].

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use sahasra_core::{DaemonEvent, GlobalConfig, SahasraResult};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::backend::{ControlPlaneBackend, LocalDaemonBackend};
use crate::ota::OtaManager;
use crate::scheduler::ScheduleManager;
use crate::scripts::ScriptManager;

static EPHEMERAL_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// Shared control-plane state injected into Axum HTTP and WebSocket handlers.
#[derive(Clone, Debug)]
pub struct AppState {
    backend: Arc<dyn ControlPlaneBackend>,
    scheduler: Arc<ScheduleManager>,
    scripts: Arc<ScriptManager>,
    ota: Arc<OtaManager>,
    shutdown_token: Option<CancellationToken>,
}

impl AppState {
    /// Creates an [`AppState`] backed by any [`ControlPlaneBackend`] implementation.
    pub fn new(backend: Arc<dyn ControlPlaneBackend>) -> Self {
        let seq = EPHEMERAL_DIR_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
        let pid = std::process::id();
        let scripts_dir = std::env::temp_dir().join(format!("sahasra-scripts-{pid}-{seq}"));
        let ota_dir = std::env::temp_dir().join(format!("sahasra-ota-{pid}-{seq}"));
        let scripts = Arc::new(ScriptManager::new(Arc::clone(&backend), scripts_dir));
        let scheduler =
            Arc::new(ScheduleManager::new(Arc::clone(&backend)).with_scripts(Arc::clone(&scripts)));
        let ota = Arc::new(
            OtaManager::new(Arc::clone(&backend), Arc::clone(&scheduler), ota_dir)
                .with_scripts(Arc::clone(&scripts)),
        );
        Self {
            backend,
            scheduler,
            scripts,
            ota,
            shutdown_token: None,
        }
    }

    /// Creates an [`AppState`] with persistent schedule storage (`<base_dir>/schedules_state.json`),
    /// hot-reloadable scripts (`<base_dir>/scripts`), and OTA state/staging (`<base_dir>/ota`)
    /// wired to `config_path` and `enclaves_dir`.
    pub fn with_runtime_dirs(
        backend: Arc<dyn ControlPlaneBackend>,
        base_dir: &Path,
        config_path: Option<PathBuf>,
        enclaves_dir: Option<PathBuf>,
    ) -> Self {
        let scripts = Arc::new(ScriptManager::new(
            Arc::clone(&backend),
            base_dir.join("scripts"),
        ));
        let scheduler = Arc::new(
            ScheduleManager::with_state_path(
                Arc::clone(&backend),
                base_dir.join("schedules_state.json"),
            )
            .with_scripts(Arc::clone(&scripts)),
        );
        let ota = Arc::new(
            OtaManager::new(
                Arc::clone(&backend),
                Arc::clone(&scheduler),
                base_dir.join("ota"),
            )
            .with_reload_paths(config_path, enclaves_dir)
            .with_scripts(Arc::clone(&scripts)),
        );
        Self {
            backend,
            scheduler,
            scripts,
            ota,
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

    /// Replaces the attached [`ScheduleManager`] (also rebinding a default [`OtaManager`] to it).
    pub fn with_scheduler(mut self, scheduler: Arc<ScheduleManager>) -> Self {
        let seq = EPHEMERAL_DIR_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
        let ota_dir =
            std::env::temp_dir().join(format!("sahasra-ota-{}-{seq}", std::process::id()));
        self.ota = Arc::new(
            OtaManager::new(Arc::clone(&self.backend), Arc::clone(&scheduler), ota_dir)
                .with_scripts(Arc::clone(&self.scripts)),
        );
        self.scheduler = scheduler;
        self
    }

    /// Replaces the attached [`ScriptManager`].
    pub fn with_scripts(mut self, scripts: Arc<ScriptManager>) -> Self {
        self.scripts = scripts;
        self
    }

    /// Replaces the attached [`OtaManager`].
    pub fn with_ota_manager(mut self, ota: Arc<OtaManager>) -> Self {
        self.ota = ota;
        self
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

    /// Returns a cloned [`Arc`] handle to the underlying [`ControlPlaneBackend`].
    pub fn backend_arc(&self) -> Arc<dyn ControlPlaneBackend> {
        Arc::clone(&self.backend)
    }

    /// Returns the daemon's [`ScheduleManager`] supervising scheduled watch-and-order tasks.
    pub fn scheduler(&self) -> &ScheduleManager {
        self.scheduler.as_ref()
    }

    /// Returns a cloned [`Arc`] handle to the daemon's [`ScheduleManager`].
    pub fn scheduler_arc(&self) -> Arc<ScheduleManager> {
        Arc::clone(&self.scheduler)
    }

    /// Returns the daemon's [`ScriptManager`] supervising zero-browser pipelines & scripts.
    pub fn scripts(&self) -> &ScriptManager {
        self.scripts.as_ref()
    }

    /// Returns a cloned [`Arc`] handle to the daemon's [`ScriptManager`].
    pub fn scripts_arc(&self) -> Arc<ScriptManager> {
        Arc::clone(&self.scripts)
    }

    /// Returns the daemon's [`OtaManager`] coordinating verified updates and live hot-reload.
    pub const fn ota(&self) -> &Arc<OtaManager> {
        &self.ota
    }

    /// Subscribes to the live [`DaemonEvent`] broadcast channel.
    pub fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.backend.subscribe_events()
    }
}
