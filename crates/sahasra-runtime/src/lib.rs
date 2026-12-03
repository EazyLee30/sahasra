//! Hand lifecycle supervisor, process management, RAM governor, hibernation checkpoints,
//! zero-restart takeover coordination, multi-kind Hands (`ApiHand`, `McpHand`, `DesktopHand`),
//! and Phase 5 multi-engine capability matrix probing for Sahasra.

pub mod api_hand;
pub mod desktop_hand;
pub mod discovery;
pub mod eco_engine;
pub mod enclave;
pub mod engine_matrix;
pub mod governor;
pub mod hibernation;
pub mod launcher;
pub mod mcp_hand;
pub mod state_machine;
pub mod supervisor;
pub mod takeover;
pub mod traits;

pub use api_hand::{
    ApiHand, ApiHttpMethod, ApiRequestSpec, ApiResponseResult, DEFAULT_API_MAX_RESPONSE_BYTES,
    DEFAULT_API_TIMEOUT_MS, DomainFilter, HARD_CAP_API_MAX_RESPONSE_BYTES,
};
pub use desktop_hand::{
    DesktopAction, DesktopActionResult, DesktopBackend, DesktopHand, DesktopRect,
    DesktopWindowInfo, MockDesktopBackend, OsDesktopBackend, macos_keycode_for_name,
    macos_modifier_flags,
};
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
pub use engine_matrix::{
    EngineMatrixEntry, EngineMatrixReport, NATIVE_HTTP_ECO_ENGINE_ID, probe_engine_matrix,
    probe_engine_matrix_with,
};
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
pub use mcp_hand::{
    DEFAULT_MCP_REQUEST_TIMEOUT_MS, MAX_MCP_LINE_BYTES, McpHand, McpServerConfig,
    McpToolCallResult, McpToolInfo, McpTransport, MockMcpTransport, StdioMcpTransport,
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
