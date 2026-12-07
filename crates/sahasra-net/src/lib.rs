//! Layered L1/L2/L3 network enclave policies, metadata-only audit telemetry,
//! L3 isolation capability probing & preflight verification, and Fail-Closed
//! loopback HTTP/CONNECT proxy multiplexing for Sahasra.

pub mod audit;
pub mod env_proxy;
pub mod l3_isolation;
pub mod policy;
pub mod proxy;

pub use audit::{
    DEFAULT_AUDIT_ACTOR, DEFAULT_AUDIT_CAPACITY, NetworkAuditDecision, NetworkAuditEvent,
    NetworkAuditLog,
};
pub use env_proxy::{
    EnvProxyConfig, EnvProxyConnector, EnvProxyHttpsClient, EnvProxyProtocol, EnvProxyStream,
    ParsedEnvProxy, apply_http_proxy_auth_if_needed, build_env_proxy_https_client,
    build_env_proxy_https_client_with_config, build_root_cert_store, format_error_chain,
    host_matches_no_proxy,
};
pub use l3_isolation::{
    L3CapabilityProbe, L3IsolationBackend, L3IsolationPlan, LeakCheckAssertion, MacOsAdvisorySpec,
    PreflightCheckItem, PreflightCheckReport, PreflightCheckStatus, backend_for_os,
    generate_l3_plan, generate_l3_plan_for_backend, probe_l3_isolation_capabilities,
    probe_l3_isolation_capabilities_for_platform, verify_enclave_network_preflight,
    verify_enclave_network_preflight_for_platform,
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
