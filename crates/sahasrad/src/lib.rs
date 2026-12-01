//! Library entrypoint for `sahasrad` — the Sahasra local Runtime Supervisor / Control Plane daemon.
//!
//! Exposes [`config`], [`state`], [`routes`], and [`server`] so `main.rs` remains a thin CLI
//! wrapper and integration tests can spin up real [`DaemonServer`] instances backed by
//! [`sahasra_runtime::MockDriverFactory`].

pub mod config;
pub mod routes;
pub mod server;
pub mod state;

pub use config::{
    DaemonConfig, SAHASRA_DEBUG_HTTP_ENV, SAHASRA_DEBUG_TOKEN_ENV, generate_bearer_token,
    load_entitlement_gate, load_global_config, parse_debug_http_addr, parse_ram_budget_mb,
    resolve_debug_http_from_env, validate_debug_http_addr,
};
pub use routes::{
    ApiError, InteractionModeRequest, ListHandsQuery, ListSwarmsQuery, MAX_SCREENCAST_IN_FLIGHT,
    NavigateRequest, PauseRequest, ResumeRequest, ShutdownRequest, ShutdownResponse, StreamQuery,
    router,
};
pub use server::{DaemonServer, RunningDaemonHandle, constant_time_eq};
pub use state::{
    DaemonState, HEADER_SAHASRA_CALLER, HEADER_SAHASRA_CLIENT, resolve_caller_source,
    resolve_client_label,
};
