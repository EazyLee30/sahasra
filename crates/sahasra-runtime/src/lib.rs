//! Hand lifecycle supervisor, Chromium process discovery/management,
//! CoW Enclave profile manager, RAM Budget Governor, and Session Resume for Sahasra.

pub mod budget;
pub mod chromium;
pub mod profile;
pub mod supervisor;

pub use budget::{
    AdmissionDecision, BudgetSnapshot, BudgetWatermark, DEFAULT_HARD_WATERMARK_RATIO,
    DEFAULT_SOFT_WATERMARK_RATIO, EvictionCandidate, RamBudgetGovernor,
};
pub use chromium::{
    ChromiumDriverFactory, ChromiumLaunchSpec, DEFAULT_CHROMIUM_STARTUP_TIMEOUT,
    DEFAULT_ESTIMATED_HAND_RSS_MB, DriverFactory, LaunchedDriver, ManagedChromiumProcess,
    MockDriverFactory, SAHASRA_CHROMIUM_BIN_ENV, build_chromium_args, discover_chromium_binary,
};
pub use profile::{CloneStrategy, ProfileManager, clone_profile_cow};
pub use supervisor::HandSupervisor;
