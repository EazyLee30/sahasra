//! Hand lifecycle supervisor, process management, RAM governor, hibernation checkpoints,
//! and zero-restart takeover coordination for Sahasra.

pub mod discovery;
pub mod eco_engine;
pub mod enclave;
pub mod governor;
pub mod hibernation;
pub mod launcher;
pub mod state_machine;
pub mod supervisor;
pub mod takeover;
pub mod traits;

pub use discovery::{
    DiscoveredBrowser, DiscoverySource, SAHASRA_CHROMIUM_BIN_ENV, discover_chromium,
    discover_chromium_with, standard_chromium_candidates,
};
pub use eco_engine::{
    DiscoveredEcoBinary, EcoDiscoveryEnv, ResolvedEcoEngineTarget, SAHASRA_LIGHTPANDA_BIN_ENV,
    SAHASRA_MOLI_BIN_ENV, SAHASRA_OBSCURA_BIN_ENV, discover_eco_binary, discover_eco_binary_with,
    resolve_eco_engine_target, resolve_eco_engine_target_with,
};
pub use enclave::{EnclaveLayout, EnclaveManager};
pub use governor::{
    EvictionCandidate, FakeMemorySampler, MemorySample, MemorySampler, RamAssessment, RamGovernor,
    RamGovernorConfig, RamWatermark, SysinfoMemorySampler,
};
pub use hibernation::{
    CHECKPOINT_SCHEMA_VERSION, CookieManifestEntry, HandCheckpoint, HibernationManager,
    StorageOriginManifest,
};
pub use launcher::{
    BrowserLaunchSpec, FakeManagedProcess, FakeProcessLauncher, ManagedBrowserProcess,
    ProcessExitStatus, ProcessLauncher, TokioProcessLauncher,
};
pub use state_machine::{HandLifecycle, PauseReason, StateTransitionRecord};
pub use supervisor::{RuntimeSupervisor, RuntimeSupervisorBuilder, RuntimeSupervisorConfig};
pub use takeover::{
    QueuedAgentCommand, TakeoverCoordinator, TakeoverLease, TakeoverQueueStatus,
    TakeoverReleaseResult, TakeoverToken,
};
pub use traits::{
    DriverCheckpointState, NoopDriverHook, NoopNetHook, NoopVaultHook, RuntimeDriverHook,
    RuntimeNetHook, RuntimeVaultHook,
};
