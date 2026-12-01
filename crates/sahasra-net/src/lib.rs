//! Layered L1/L2/L3 network enclave policies, metadata-only audit telemetry,
//! and Fail-Closed loopback HTTP/CONNECT proxy multiplexing for Sahasra.

pub mod audit;
pub mod policy;
pub mod proxy;

pub use audit::{
    DEFAULT_AUDIT_ACTOR, DEFAULT_AUDIT_CAPACITY, NetworkAuditDecision, NetworkAuditEvent,
    NetworkAuditLog,
};
pub use policy::{
    DEFAULT_NO_PROXY, HostIsolationReport, IsolationCapability, IsolationSupportStatus,
    NetworkDecision, NetworkPolicyEvaluator, chromium_network_args, cli_proxy_env, domain_matches,
    format_shell_exports,
};
pub use proxy::{
    LoopbackProxyConfig, LoopbackProxyServer, PreflightResult, ProxyBasicAuth, ProxyStats,
    UpstreamProxyConfig, preflight_check_upstream,
};
