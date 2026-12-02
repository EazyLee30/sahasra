//! L3 network isolation capability probing, deterministic cross-platform isolation plans,
//! and preflight invariant verification for Sahasra enclaves (ADR-007).
//!
//! This module preserves strict honesty about platform boundaries:
//! - On Linux, native kernel-enforced Fail-Closed isolation (`L3-Linux`) uses unprivileged
//!   user/network namespaces (`unshare --net`) paired with a default-drop `nftables` ruleset
//!   (or a scoped `CAP_NET_ADMIN` helper when unprivileged user namespaces are disabled).
//! - On macOS, Sahasra NEVER claims native kernel-level blocking is active without an
//!   Apple-entitled, notarized Network Extension (`NEFilterDataProvider` /
//!   `NETransparentProxyProvider`). Instead it surfaces honest capability probes, an advisory
//!   `NEFilterDataProvider` / `pf` anchor specification with leak-check assertions, and guides
//!   operators toward `l3_container` or explicit `l2` isolation.

use std::env;
use std::fmt;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use sahasra_core::{IsolationLevel, NetworkSection, RoutingMode, SahasraError, SahasraResult};
use serde::{Deserialize, Serialize};

use crate::policy::{
    HostIsolationReport, IsolationSupportStatus, NetworkPolicyEvaluator, chromium_network_args,
    domain_matches,
};

const CONTAINER_RUNTIME_CANDIDATES: [&str; 4] = ["orb", "colima", "docker", "podman"];
const REMOTE_DNS_HOST_RESOLVER_RULE: &str =
    "--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1";
const WEBRTC_IP_POLICY_FLAG: &str = "--force-webrtc-ip-handling-policy=disable_non_proxied_udp";
const WEBRTC_PERMISSION_FLAG: &str = "--enforce-webrtc-ip-permission-check";
const MACOS_NE_CLASS: &str = "NEFilterDataProvider";
const MAX_ENCLAVE_NAME_LEN: usize = 63;

/// Host operating-system backend strategy for L3 kernel/OS-level network isolation (ADR-007).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum L3IsolationBackend {
    /// Linux Network Namespace (`unshare --net`) paired with a default-drop `nftables` ruleset.
    LinuxNetNsNftables,
    /// macOS Apple Network Extension (`NEFilterDataProvider`) advisory path.
    ///
    /// Native kernel enforcement requires an Apple-entitled, notarized System Extension and is
    /// never falsely reported as active on stock macOS hosts.
    MacOsNetworkExtension,
    /// Windows Filtering Platform (WFP) advisory path requiring a signed WFP callout/sublayer driver.
    WindowsWfp,
    /// Host operating system without a supported native L3 kernel isolation backend.
    Unsupported,
}

impl L3IsolationBackend {
    /// Returns the canonical `snake_case` wire identifier for this backend.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LinuxNetNsNftables => "linux_net_ns_nftables",
            Self::MacOsNetworkExtension => "mac_os_network_extension",
            Self::WindowsWfp => "windows_wfp",
            Self::Unsupported => "unsupported",
        }
    }
}

impl fmt::Display for L3IsolationBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Maps a platform OS identifier (such as [`std::env::consts::OS`]) to its corresponding
/// [`L3IsolationBackend`].
pub fn backend_for_os(os: &str) -> L3IsolationBackend {
    match os.trim().to_ascii_lowercase().as_str() {
        "linux" => L3IsolationBackend::LinuxNetNsNftables,
        "macos" => L3IsolationBackend::MacOsNetworkExtension,
        "windows" => L3IsolationBackend::WindowsWfp,
        _ => L3IsolationBackend::Unsupported,
    }
}

/// Honest, unprivileged host capability probe for L3 kernel and container network isolation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct L3CapabilityProbe {
    pub os: String,
    pub arch: String,
    pub backend: L3IsolationBackend,
    pub kernel_enforcement_ready: bool,
    pub requires_privileged_helper: bool,
    pub unprivileged_userns_available: Option<bool>,
    pub nft_binary_available: bool,
    pub unshare_binary_available: bool,
    pub container_runtime_available: Option<String>,
    pub advisory_notes: Vec<String>,
}

impl L3CapabilityProbe {
    /// Returns `true` if a container runtime (`orb`, `colima`, `docker`, or `podman`) was
    /// detected in `PATH` to support `l3_container` isolation.
    pub const fn supports_l3_container(&self) -> bool {
        self.container_runtime_available.is_some()
    }
}

/// Probes current host L3 isolation capabilities honestly without requiring root or executing
/// privileged operations.
///
/// Inspects `PATH` for `nft`, `unshare`, and container runtimes (`orb`, `colima`, `docker`,
/// `podman`), and on Linux reads `/proc/sys/kernel/unprivileged_userns_clone` (with graceful
/// fallback to `/proc/sys/user/max_user_namespaces` when absent). On macOS this NEVER claims
/// native kernel enforcement without a notarized Apple Network Extension.
pub fn probe_l3_isolation_capabilities() -> L3CapabilityProbe {
    let os = env::consts::OS;
    let arch = env::consts::ARCH;
    let unprivileged_userns_available = probe_unprivileged_userns_for_os(os);
    let nft_binary_available = find_executable_in_path("nft");
    let unshare_binary_available = find_executable_in_path("unshare");
    let container_runtime_available = detect_container_runtime_in_path();

    probe_l3_isolation_capabilities_for_platform(
        os,
        arch,
        unprivileged_userns_available,
        nft_binary_available,
        unshare_binary_available,
        container_runtime_available,
    )
}

/// Builds a deterministic [`L3CapabilityProbe`] from explicit platform metadata and probe inputs.
///
/// Allows cross-platform unit and integration tests to validate Linux, macOS, Windows, and
/// unsupported host reporting identically on any build machine without root privileges.
pub fn probe_l3_isolation_capabilities_for_platform(
    os: impl Into<String>,
    arch: impl Into<String>,
    unprivileged_userns_available: Option<bool>,
    nft_binary_available: bool,
    unshare_binary_available: bool,
    container_runtime_available: Option<String>,
) -> L3CapabilityProbe {
    let os = os.into();
    let arch = arch.into();
    let backend = backend_for_os(&os);

    let mut advisory_notes = Vec::new();

    let (kernel_enforcement_ready, requires_privileged_helper, normalized_userns) = match backend {
        L3IsolationBackend::LinuxNetNsNftables => {
            let unprivileged_ready = unprivileged_userns_available == Some(true);
            let ready = nft_binary_available && unshare_binary_available && unprivileged_ready;
            let needs_helper = !unprivileged_ready;

            if ready {
                advisory_notes.push(
                    "Linux unprivileged user/network namespaces and `nft` are available for rootless L3-Linux Fail-Closed containment."
                        .to_owned(),
                );
            } else {
                if !unshare_binary_available {
                    advisory_notes.push(
                        "`unshare` binary not found in PATH (install `util-linux` for L3-Linux network namespace isolation)."
                            .to_owned(),
                    );
                }
                if !nft_binary_available {
                    advisory_notes.push(
                        "`nft` binary not found in PATH (install `nftables` for L3-Linux default-drop egress rules)."
                            .to_owned(),
                    );
                }
                match unprivileged_userns_available {
                    Some(false) => advisory_notes.push(
                        "Unprivileged Linux user namespaces are disabled; L3-Linux requires a scoped CAP_NET_ADMIN helper or `l3_container`."
                            .to_owned(),
                    ),
                    None => advisory_notes.push(
                        "Could not confirm unprivileged Linux user namespace availability via /proc; verify kernel userns policy or provision a scoped CAP_NET_ADMIN helper."
                            .to_owned(),
                    ),
                    Some(true) => {}
                }
            }

            (ready, needs_helper, unprivileged_userns_available)
        }
        L3IsolationBackend::MacOsNetworkExtension => {
            advisory_notes.push(
                "macOS has no unprivileged Linux network namespace equivalent; native kernel L3 enforcement requires an Apple-entitled, notarized Network Extension (NEFilterDataProvider / NETransparentProxyProvider) and is never claimed active without one."
                    .to_owned(),
            );
            advisory_notes.push(
                "Use `l3_container` (--network=none container/micro-VM with UDS proxy bridge) for hard egress containment on macOS, or explicitly run at `l2`."
                    .to_owned(),
            );
            (false, true, None)
        }
        L3IsolationBackend::WindowsWfp => {
            advisory_notes.push(
                "Native Windows kernel-level L3 egress enforcement requires a signed Windows Filtering Platform (WFP) callout driver or privileged WFP sublayer service."
                    .to_owned(),
            );
            advisory_notes.push(
                "Use `l3_container` (Docker/WSL2 --network=none bridge) or explicitly run at `l2` on Windows hosts."
                    .to_owned(),
            );
            (false, true, None)
        }
        L3IsolationBackend::Unsupported => {
            advisory_notes.push(format!(
                "Host OS `{os}` has no native Sahasra L3 kernel isolation backend; use `l3_container` when a container runtime is available or run explicitly at `l1`/`l2`."
            ));
            (false, true, None)
        }
    };

    if let Some(ref runtime) = container_runtime_available {
        advisory_notes.push(format!(
            "Container runtime `{runtime}` detected in PATH for `l3_container` (--network=none + proxy bridge) isolation."
        ));
    } else {
        advisory_notes.push(
            "No container runtime (`orb`, `colima`, `docker`, `podman`) detected in PATH for `l3_container` fallback."
                .to_owned(),
        );
    }

    L3CapabilityProbe {
        os,
        arch,
        backend,
        kernel_enforcement_ready,
        requires_privileged_helper,
        unprivileged_userns_available: normalized_userns,
        nft_binary_available,
        unshare_binary_available,
        container_runtime_available,
        advisory_notes,
    }
}

/// Declarative leak-check assertion documenting an expected fail-closed network boundary test.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeakCheckAssertion {
    /// Stable `snake_case` assertion identifier (e.g. `"dns_leak"`, `"webrtc_non_proxied_udp"`,
    /// `"ipv6_fallback"`, `"direct_egress_bypass"`).
    pub id: String,
    /// Human-readable description of the leak vector covered by this assertion.
    pub description: String,
    /// Expected fail-closed behavior when the containment boundary is active.
    pub expected_outcome: String,
    /// Concrete diagnostic probe command or check description for verification playbooks.
    pub verification_command: String,
    /// Whether enforcing this assertion against uncooperative processes requires a kernel or
    /// container boundary (as opposed to application-layer browser flags alone).
    pub requires_kernel_boundary: bool,
}

/// Honest macOS L3 advisory specification (`NEFilterDataProvider` + advisory `pf` anchor).
///
/// This specification is informational and auditable: Sahasra never auto-applies `pf` rules or
/// falsely claims native macOS kernel-level blocking without an Apple-entitled, notarized
/// Network Extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacOsAdvisorySpec {
    pub network_extension_class: String,
    pub requires_apple_entitlement: bool,
    pub pf_anchor_name: String,
    pub pf_anchor_rules: String,
    pub leak_check_assertions: Vec<LeakCheckAssertion>,
}

/// Deterministic cross-platform L3 network isolation plan for an enclave.
///
/// Always populates both the fail-closed Linux `nftables` + `unshare --net` configuration and
/// the honest macOS `NEFilterDataProvider` / `pf` anchor advisory specification so plans can be
/// inspected and verified consistently across any host OS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct L3IsolationPlan {
    pub enclave_name: String,
    pub isolation_level: IsolationLevel,
    pub routing_mode: RoutingMode,
    pub strict_isolation: bool,
    pub backend: L3IsolationBackend,
    pub loopback_proxy_addr: SocketAddr,
    pub linux_nftables_table: String,
    pub linux_nftables_ruleset: String,
    pub linux_unshare_args: Vec<String>,
    pub macos_advisory: MacOsAdvisorySpec,
    pub windows_wfp_advisory: Option<String>,
}

/// Generates a deterministic [`L3IsolationPlan`] targeting the current host OS backend
/// (`backend_for_os(std::env::consts::OS)`).
pub fn generate_l3_plan(
    enclave_name: &str,
    network: &NetworkSection,
    loopback_proxy_addr: SocketAddr,
) -> SahasraResult<L3IsolationPlan> {
    generate_l3_plan_for_backend(
        enclave_name,
        network,
        loopback_proxy_addr,
        backend_for_os(env::consts::OS),
    )
}

/// Generates a deterministic [`L3IsolationPlan`] for an explicit [`L3IsolationBackend`].
///
/// Validates that:
/// - `enclave_name` is non-empty, at most 63 bytes, starts with an ASCII alphanumeric character,
///   and contains only ASCII alphanumeric characters, `-`, or `_`.
/// - `loopback_proxy_addr` uses a loopback IP address (`127.0.0.0/8` or `::1`) and a non-zero port.
///
/// Regardless of `backend`, both the Linux `nftables` + `unshare --net` plan and the macOS
/// `NEFilterDataProvider` / `pf` anchor advisory spec are deterministically populated.
pub fn generate_l3_plan_for_backend(
    enclave_name: &str,
    network: &NetworkSection,
    loopback_proxy_addr: SocketAddr,
    backend: L3IsolationBackend,
) -> SahasraResult<L3IsolationPlan> {
    validate_enclave_name(enclave_name)?;
    validate_loopback_proxy_addr(loopback_proxy_addr)?;

    let sanitized = sanitize_enclave_identifier(enclave_name);
    let linux_nftables_table = format!("sahasra_{sanitized}");
    let linux_nftables_ruleset = build_linux_nftables_ruleset(
        enclave_name,
        &linux_nftables_table,
        network,
        loopback_proxy_addr,
    );
    let linux_unshare_args = vec![
        "--user".to_owned(),
        "--map-root-user".to_owned(),
        "--net".to_owned(),
        "--mount-proc".to_owned(),
        "--".to_owned(),
    ];
    let macos_advisory = build_macos_advisory(enclave_name, &sanitized, loopback_proxy_addr);
    let windows_wfp_advisory = Some(build_windows_wfp_advisory(
        enclave_name,
        loopback_proxy_addr,
    ));

    Ok(L3IsolationPlan {
        enclave_name: enclave_name.to_owned(),
        isolation_level: network.isolation_level,
        routing_mode: network.routing_mode,
        strict_isolation: network.strict_isolation,
        backend,
        loopback_proxy_addr,
        linux_nftables_table,
        linux_nftables_ruleset,
        linux_unshare_args,
        macos_advisory,
        windows_wfp_advisory,
    })
}

/// Severity / outcome of an individual enclave network preflight check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreflightCheckStatus {
    /// Invariant verified cleanly.
    Pass,
    /// Non-fatal advisory warning (discloses weaker guarantee without blocking launch).
    Warn,
    /// Hard policy or platform invariant violation (blocks launch; Fail-Closed).
    Fail,
}

impl PreflightCheckStatus {
    /// Returns the canonical `snake_case` status string (`"pass"`, `"warn"`, or `"fail"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Warn => "warn",
            Self::Fail => "fail",
        }
    }
}

impl fmt::Display for PreflightCheckStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Individual check outcome inside a [`PreflightCheckReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightCheckItem {
    pub id: String,
    pub status: PreflightCheckStatus,
    pub message: String,
    pub remediation: Option<String>,
}

/// Complete enclave network preflight verification report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightCheckReport {
    pub os: String,
    pub arch: String,
    pub isolation_level: IsolationLevel,
    pub routing_mode: RoutingMode,
    pub host_isolation: HostIsolationReport,
    pub items: Vec<PreflightCheckItem>,
}

impl PreflightCheckReport {
    /// Returns `true` if no preflight check recorded [`PreflightCheckStatus::Fail`].
    pub fn is_ok(&self) -> bool {
        self.items
            .iter()
            .all(|item| item.status != PreflightCheckStatus::Fail)
    }

    /// Returns all failing preflight check items in evaluation order.
    pub fn failures(&self) -> Vec<&PreflightCheckItem> {
        self.items
            .iter()
            .filter(|item| item.status == PreflightCheckStatus::Fail)
            .collect()
    }

    /// Returns all warning preflight check items in evaluation order.
    pub fn warnings(&self) -> Vec<&PreflightCheckItem> {
        self.items
            .iter()
            .filter(|item| item.status == PreflightCheckStatus::Warn)
            .collect()
    }

    /// Looks up a specific preflight check item by its stable identifier.
    pub fn item(&self, id: &str) -> Option<&PreflightCheckItem> {
        self.items.iter().find(|item| item.id == id)
    }

    /// Consumes this report, returning `Ok(self)` when [`Self::is_ok`] is `true` or
    /// [`SahasraError::InvalidConfig`] summarizing all failing invariants otherwise.
    pub fn into_result(self) -> SahasraResult<Self> {
        let failures = self.failures();
        if failures.is_empty() {
            return Ok(self);
        }
        let count = failures.len();
        let details = failures
            .into_iter()
            .map(|item| format!("[{}] {}", item.id, item.message))
            .collect::<Vec<_>>()
            .join("; ");
        Err(SahasraError::InvalidConfig(format!(
            "enclave network preflight failed ({count} failure(s)): {details}"
        )))
    }
}

/// Verifies enclave network configuration invariants for the current host platform.
pub fn verify_enclave_network_preflight(
    network: &NetworkSection,
    loopback_proxy_addr: Option<SocketAddr>,
) -> PreflightCheckReport {
    verify_enclave_network_preflight_for_platform(
        network,
        loopback_proxy_addr,
        env::consts::OS,
        env::consts::ARCH,
    )
}

/// Verifies enclave network configuration invariants for an explicit `(os, arch)` platform pair.
///
/// Checks:
/// 1. `host_isolation_level`: validates `network.isolation_level` against
///    [`HostIsolationReport::for_platform`] without silent downgrade (e.g. `L3Linux` on macOS fails).
/// 2. `strict_isolation_cache`: verifies `strict_isolation = true` unconditionally keeps
///    `effective_shared_asset_cache() == false`.
/// 3. `loopback_proxy_addr`: verifies any supplied address is loopback with non-zero port, and
///    requires one for `RoutingMode::Proxy`, `L2`/`L3Linux`/`L3Container`, or `strict_isolation`.
/// 4. `webrtc_non_proxied_udp`: checks `network.disable_non_proxied_udp` and Chromium flag
///    emission (fails at L2+/Proxy/`strict_isolation`, warns at L1 Direct).
/// 5. `remote_dns_safety`: checks Chromium `--host-resolver-rules` emission for remote DNS
///    (`remote_socks5h` / CONNECT hostname forwarding) and validates `upstream_proxy_ref` uses
///    `vault://` without plaintext credentials or local-DNS-leaking `socks5://`.
/// 6. `fail_closed_enforcement`: in [`RoutingMode::Proxy`], verifies valid `vault://`
///    `upstream_proxy_ref`, bound loopback proxy address, and fail-closed
///    [`NetworkPolicyEvaluator`] behavior when upstream is missing or unhealthy.
pub fn verify_enclave_network_preflight_for_platform(
    network: &NetworkSection,
    loopback_proxy_addr: Option<SocketAddr>,
    os: &str,
    arch: &str,
) -> PreflightCheckReport {
    let host_isolation = HostIsolationReport::for_platform(os, arch);
    let chromium_args = chromium_network_args(network, loopback_proxy_addr);
    let hardened = requires_hardened_controls(network);

    let items = vec![
        check_host_isolation_level(network, &host_isolation),
        check_strict_isolation_cache(network),
        check_loopback_proxy_addr(network, loopback_proxy_addr, hardened),
        check_webrtc_non_proxied_udp(network, &chromium_args, hardened),
        check_remote_dns_safety(network, loopback_proxy_addr, &chromium_args, hardened),
        check_fail_closed_enforcement(network, loopback_proxy_addr),
    ];

    PreflightCheckReport {
        os: os.to_owned(),
        arch: arch.to_owned(),
        isolation_level: network.isolation_level,
        routing_mode: network.routing_mode,
        host_isolation,
        items,
    }
}

const fn requires_hardened_controls(network: &NetworkSection) -> bool {
    !matches!(network.isolation_level, IsolationLevel::L1)
        || matches!(network.routing_mode, RoutingMode::Proxy)
        || network.strict_isolation
}

fn check_host_isolation_level(
    network: &NetworkSection,
    host_isolation: &HostIsolationReport,
) -> PreflightCheckItem {
    let id = "host_isolation_level".to_owned();
    match host_isolation.validate_requested_level(network.isolation_level) {
        Err(err) => PreflightCheckItem {
            id,
            status: PreflightCheckStatus::Fail,
            message: err.to_string(),
            remediation: Some(
                "Switch `network.isolation_level` to `l3_container` for hard egress containment on non-Linux hosts, or explicitly opt into `l2`."
                    .to_owned(),
            ),
        },
        Ok(cap) => {
            if network.strict_isolation && network.isolation_level == IsolationLevel::L1 {
                PreflightCheckItem {
                    id,
                    status: PreflightCheckStatus::Warn,
                    message: format!(
                        "strict_isolation = true with isolation_level `l1` on `{}` provides only application-layer loopback proxying ({})",
                        host_isolation.os, cap.mechanism
                    ),
                    remediation: Some(
                        "Raise `network.isolation_level` to `l2`, `l3_linux` (Linux), or `l3_container` for stronger containment."
                            .to_owned(),
                    ),
                }
            } else {
                let status_label = match cap.status {
                    IsolationSupportStatus::Supported => "supported",
                    IsolationSupportStatus::Conditional => "conditionally supported",
                    IsolationSupportStatus::Unsupported => "unsupported",
                };
                PreflightCheckItem {
                    id,
                    status: PreflightCheckStatus::Pass,
                    message: format!(
                        "isolation_level `{}` is {status_label} on `{}` (kernel_enforced={}): {}",
                        network.isolation_level,
                        host_isolation.os,
                        cap.kernel_enforced,
                        cap.mechanism
                    ),
                    remediation: None,
                }
            }
        }
    }
}

fn check_strict_isolation_cache(network: &NetworkSection) -> PreflightCheckItem {
    let id = "strict_isolation_cache".to_owned();
    let effective_cache = network.effective_shared_asset_cache();
    if network.strict_isolation {
        if effective_cache {
            PreflightCheckItem {
                id,
                status: PreflightCheckStatus::Fail,
                message: "strict_isolation = true violated: effective_shared_asset_cache() must be false"
                    .to_owned(),
                remediation: Some(
                    "Ensure `shared_asset_cache` is unconditionally bypassed whenever `strict_isolation = true`."
                        .to_owned(),
                ),
            }
        } else if network.shared_asset_cache {
            PreflightCheckItem {
                id,
                status: PreflightCheckStatus::Pass,
                message: "strict_isolation = true overrides shared_asset_cache = true; effective_shared_asset_cache() is false"
                    .to_owned(),
                remediation: None,
            }
        } else {
            PreflightCheckItem {
                id,
                status: PreflightCheckStatus::Pass,
                message:
                    "strict_isolation = true guarantees effective_shared_asset_cache() is false"
                        .to_owned(),
                remediation: None,
            }
        }
    } else {
        PreflightCheckItem {
            id,
            status: PreflightCheckStatus::Pass,
            message: format!(
                "strict_isolation = false; effective_shared_asset_cache() is {effective_cache}"
            ),
            remediation: None,
        }
    }
}

fn check_loopback_proxy_addr(
    network: &NetworkSection,
    loopback_proxy_addr: Option<SocketAddr>,
    hardened: bool,
) -> PreflightCheckItem {
    let id = "loopback_proxy_addr".to_owned();
    match loopback_proxy_addr {
        Some(addr) => match validate_loopback_proxy_addr(addr) {
            Ok(()) => PreflightCheckItem {
                id,
                status: PreflightCheckStatus::Pass,
                message: format!(
                    "loopback proxy endpoint `{addr}` is bound exclusively to a loopback interface on non-zero port {}",
                    addr.port()
                ),
                remediation: None,
            },
            Err(err) => PreflightCheckItem {
                id,
                status: PreflightCheckStatus::Fail,
                message: err.to_string(),
                remediation: Some(
                    "Bind `LoopbackProxyServer` to `127.0.0.1:<port>` (or `[::1]:<port>`) with a non-zero port."
                        .to_owned(),
                ),
            },
        },
        None => {
            if hardened {
                PreflightCheckItem {
                    id,
                    status: PreflightCheckStatus::Fail,
                    message: format!(
                        "loopback_proxy_addr is required for isolation_level `{}`, routing_mode `{}`, strict_isolation = {}",
                        network.isolation_level,
                        routing_mode_str(network.routing_mode),
                        network.strict_isolation
                    ),
                    remediation: Some(
                        "Bind an enclave `LoopbackProxyServer` on `127.0.0.1` and pass its `local_addr()` to preflight."
                            .to_owned(),
                    ),
                }
            } else {
                PreflightCheckItem {
                    id,
                    status: PreflightCheckStatus::Warn,
                    message: "no loopback_proxy_addr provided for L1 direct mode; loopback proxy multiplexing and policy telemetry are inactive"
                        .to_owned(),
                    remediation: Some(
                        "Bind a `LoopbackProxyServer` to enforce domain gates and record metadata-only audit telemetry."
                            .to_owned(),
                    ),
                }
            }
        }
    }
}

fn check_webrtc_non_proxied_udp(
    network: &NetworkSection,
    chromium_args: &[String],
    hardened: bool,
) -> PreflightCheckItem {
    let id = "webrtc_non_proxied_udp".to_owned();
    let has_policy = chromium_args.iter().any(|arg| arg == WEBRTC_IP_POLICY_FLAG);
    let has_perm = chromium_args
        .iter()
        .any(|arg| arg == WEBRTC_PERMISSION_FLAG);

    if network.disable_non_proxied_udp && has_policy && has_perm {
        PreflightCheckItem {
            id,
            status: PreflightCheckStatus::Pass,
            message: format!(
                "WebRTC non-proxied UDP is disabled; Chromium flags emit `{WEBRTC_IP_POLICY_FLAG}` and `{WEBRTC_PERMISSION_FLAG}`"
            ),
            remediation: None,
        }
    } else if hardened {
        PreflightCheckItem {
            id,
            status: PreflightCheckStatus::Fail,
            message: format!(
                "WebRTC non-proxied UDP protection must be enabled for isolation_level `{}`, routing_mode `{}`, strict_isolation = {}",
                network.isolation_level,
                routing_mode_str(network.routing_mode),
                network.strict_isolation
            ),
            remediation: Some(
                "Set `network.disable_non_proxied_udp = true` so Chromium enforces non-proxied UDP blocking."
                    .to_owned(),
            ),
        }
    } else {
        PreflightCheckItem {
            id,
            status: PreflightCheckStatus::Warn,
            message: "network.disable_non_proxied_udp is false in L1 direct mode; WebRTC UDP candidates may expose host network interfaces"
                .to_owned(),
            remediation: Some(
                "Set `network.disable_non_proxied_udp = true` to prevent WebRTC non-proxied UDP leaks."
                    .to_owned(),
            ),
        }
    }
}

fn check_remote_dns_safety(
    network: &NetworkSection,
    loopback_proxy_addr: Option<SocketAddr>,
    chromium_args: &[String],
    hardened: bool,
) -> PreflightCheckItem {
    let id = "remote_dns_safety".to_owned();

    if let Some(ref raw_ref) = network.upstream_proxy_ref
        && let Err(reason) = validate_upstream_proxy_ref(raw_ref)
    {
        return PreflightCheckItem {
            id,
            status: PreflightCheckStatus::Fail,
            message: reason,
            remediation: Some(
                "Store upstream proxy endpoints (HTTP CONNECT or remote-DNS `socks5h`) in Sahasra Vault and reference them via `vault://...`."
                    .to_owned(),
            ),
        };
    }

    let has_remote_dns_rule = chromium_args
        .iter()
        .any(|arg| arg == REMOTE_DNS_HOST_RESOLVER_RULE);

    if hardened {
        if !has_remote_dns_rule {
            return PreflightCheckItem {
                id,
                status: PreflightCheckStatus::Fail,
                message: format!(
                    "remote DNS safety (`remote_socks5h` / HTTP CONNECT hostname forwarding) requires `{REMOTE_DNS_HOST_RESOLVER_RULE}` in Chromium args, which is missing (loopback_proxy_addr absent)"
                ),
                remediation: Some(
                    "Provide a bound loopback_proxy_addr so Chromium enforces remote DNS via `--host-resolver-rules`."
                        .to_owned(),
                ),
            };
        }

        if let Some(addr) = loopback_proxy_addr
            && let Err(err) = validate_loopback_proxy_addr(addr)
        {
            return PreflightCheckItem {
                id,
                status: PreflightCheckStatus::Fail,
                message: format!(
                    "remote DNS rule cannot route safely through invalid loopback proxy address: {err}"
                ),
                remediation: Some(
                    "Bind the enclave loopback proxy to `127.0.0.1:<port>` or `[::1]:<port>`."
                        .to_owned(),
                ),
            };
        }

        PreflightCheckItem {
            id,
            status: PreflightCheckStatus::Pass,
            message: format!(
                "remote DNS safety verified: Chromium emits `{REMOTE_DNS_HOST_RESOLVER_RULE}` (preventing local DNS leaks in `remote_socks5h` / HTTP CONNECT flows) and upstream_proxy_ref uses safe `vault://` indirection"
            ),
            remediation: None,
        }
    } else {
        PreflightCheckItem {
            id,
            status: PreflightCheckStatus::Pass,
            message: "L1 direct mode permits local DNS resolution by design; upstream_proxy_ref contains no disallowed plaintext or `socks5://` scheme"
                .to_owned(),
            remediation: None,
        }
    }
}

fn check_fail_closed_enforcement(
    network: &NetworkSection,
    loopback_proxy_addr: Option<SocketAddr>,
) -> PreflightCheckItem {
    let id = "fail_closed_enforcement".to_owned();
    if network.routing_mode != RoutingMode::Proxy {
        return PreflightCheckItem {
            id,
            status: PreflightCheckStatus::Pass,
            message: "routing_mode is `direct`; upstream proxy Fail-Closed gate is not required"
                .to_owned(),
            remediation: None,
        };
    }

    let mut reasons = Vec::new();

    match network.upstream_proxy_ref.as_deref() {
        None => reasons.push(
            "routing_mode is `proxy` but `upstream_proxy_ref` is missing (silent direct fallback is forbidden)"
                .to_owned(),
        ),
        Some(raw) => {
            if let Err(err) = validate_upstream_proxy_ref(raw) {
                reasons.push(err);
            }
        }
    }

    match loopback_proxy_addr {
        None => reasons.push(
            "routing_mode is `proxy` requires a bound `loopback_proxy_addr` to enforce Fail-Closed multiplexing"
                .to_owned(),
        ),
        Some(addr) => {
            if let Err(err) = validate_loopback_proxy_addr(addr) {
                reasons.push(err.to_string());
            }
        }
    }

    if !verify_evaluator_fail_closed_probe(network) {
        reasons.push(
            "NetworkPolicyEvaluator failed to return a Fail-Closed block when upstream proxy is missing or unhealthy"
                .to_owned(),
        );
    }

    if reasons.is_empty() {
        PreflightCheckItem {
            id,
            status: PreflightCheckStatus::Pass,
            message: "Fail-Closed enforcement verified: valid `vault://` upstream_proxy_ref, bound loopback proxy, and NetworkPolicyEvaluator blocks Fail-Closed when upstream is missing or unhealthy"
                .to_owned(),
            remediation: None,
        }
    } else {
        PreflightCheckItem {
            id,
            status: PreflightCheckStatus::Fail,
            message: reasons.join("; "),
            remediation: Some(
                "Configure a valid `vault://...` `upstream_proxy_ref` and bind an enclave `LoopbackProxyServer` before launching in `proxy` mode."
                    .to_owned(),
            ),
        }
    }
}

fn verify_evaluator_fail_closed_probe(network: &NetworkSection) -> bool {
    const PROBE_HOST: &str = "example.com";
    const PROBE_PORT: u16 = 443;

    let domain_filters_intercept_probe = !network.allow_domains.is_empty()
        || network
            .deny_domains
            .iter()
            .any(|pattern| domain_matches(pattern, PROBE_HOST));

    if !domain_filters_intercept_probe {
        let evaluator = NetworkPolicyEvaluator::new(network.clone());
        return evaluator
            .evaluate_with_upstream(PROBE_HOST, PROBE_PORT, true, false)
            .is_fail_closed()
            && evaluator
                .evaluate_with_upstream(PROBE_HOST, PROBE_PORT, false, false)
                .is_fail_closed();
    }

    // When explicit domain allow/deny rules intercept `example.com`, confirm the actual
    // evaluator still blocks the request AND confirm the fail-closed upstream gate itself
    // triggers on an unblocked probe network with identical routing configuration.
    let actual_eval = NetworkPolicyEvaluator::new(network.clone());
    let actual_blocked = actual_eval
        .evaluate_with_upstream(PROBE_HOST, PROBE_PORT, true, false)
        .is_blocked();

    let mut probe_network = network.clone();
    probe_network.allow_domains.clear();
    probe_network.deny_domains.clear();
    let probe_eval = NetworkPolicyEvaluator::new(probe_network);

    actual_blocked
        && probe_eval
            .evaluate_with_upstream(PROBE_HOST, PROBE_PORT, true, false)
            .is_fail_closed()
        && probe_eval
            .evaluate_with_upstream(PROBE_HOST, PROBE_PORT, false, false)
            .is_fail_closed()
}

fn validate_enclave_name(name: &str) -> SahasraResult<()> {
    if name.is_empty() || name.len() > MAX_ENCLAVE_NAME_LEN {
        return Err(SahasraError::InvalidConfig(format!(
            "enclave name `{name}` must be 1..={MAX_ENCLAVE_NAME_LEN} ASCII characters"
        )));
    }
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return Err(SahasraError::InvalidConfig(
            "enclave name must not be empty".to_owned(),
        ));
    };
    if !first.is_ascii_alphanumeric()
        || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(SahasraError::InvalidConfig(format!(
            "enclave name `{name}` must start with an ASCII alphanumeric character and contain only ASCII alphanumeric, `-`, or `_`"
        )));
    }
    Ok(())
}

fn validate_loopback_proxy_addr(addr: SocketAddr) -> SahasraResult<()> {
    if !addr.ip().is_loopback() {
        return Err(SahasraError::InvalidConfig(format!(
            "loopback_proxy_addr `{addr}` must use a loopback IP address (`127.0.0.0/8` or `::1`)"
        )));
    }
    if addr.port() == 0 {
        return Err(SahasraError::InvalidConfig(format!(
            "loopback_proxy_addr `{addr}` must specify a non-zero port"
        )));
    }
    Ok(())
}

/// Validates that `upstream_proxy_ref` uses the `vault://` scheme and never embeds plaintext
/// credentials or a local-DNS-leaking `socks5://` URL. Error messages deliberately avoid echoing
/// back the raw input so accidental plaintext secrets are never leaked into logs or reports.
fn validate_upstream_proxy_ref(raw: &str) -> Result<(), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("upstream_proxy_ref must not be empty".to_owned());
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("socks5://") {
        return Err(
            "upstream_proxy_ref uses local-DNS-leaking `socks5://` scheme; use remote-DNS `socks5h` or HTTP CONNECT stored inside Vault and referenced via `vault://...`"
                .to_owned(),
        );
    }

    let Some(vault_path) = trimmed.strip_prefix("vault://") else {
        return Err(
            "upstream_proxy_ref must use the `vault://` scheme; plaintext proxy URLs and inline credentials are forbidden"
                .to_owned(),
        );
    };

    if vault_path.is_empty() || vault_path.chars().any(char::is_whitespace) {
        return Err(
            "upstream_proxy_ref must specify a non-empty `vault://` path without whitespace"
                .to_owned(),
        );
    }

    if vault_path.contains('@') || vault_path.contains("://") {
        return Err(
            "upstream_proxy_ref must be a pure `vault://` key path without embedded URL schemes or plaintext credentials"
                .to_owned(),
        );
    }

    Ok(())
}

fn sanitize_enclave_identifier(name: &str) -> String {
    name.bytes()
        .map(|b| {
            if b == b'-' {
                '_'
            } else {
                char::from(b.to_ascii_lowercase())
            }
        })
        .collect()
}

fn routing_mode_str(mode: RoutingMode) -> &'static str {
    match mode {
        RoutingMode::Direct => "direct",
        RoutingMode::Proxy => "proxy",
    }
}

fn build_linux_nftables_ruleset(
    enclave_name: &str,
    table_name: &str,
    network: &NetworkSection,
    loopback_proxy_addr: SocketAddr,
) -> String {
    let (loopback_allow_rule, cross_family_drop_rule, cross_family_comment) =
        match loopback_proxy_addr {
            SocketAddr::V4(v4) => (
                format!(
                    "oifname \"lo\" ip daddr {} tcp dport {} accept",
                    v4.ip(),
                    v4.port()
                ),
                "meta nfproto ipv6 drop",
                "Block IPv6 direct fallback while IPv4 loopback proxy is active",
            ),
            SocketAddr::V6(v6) => (
                format!(
                    "oifname \"lo\" ip6 daddr {} tcp dport {} accept",
                    v6.ip(),
                    v6.port()
                ),
                "meta nfproto ipv4 drop",
                "Block IPv4 direct fallback while IPv6 loopback proxy is active",
            ),
        };

    format!(
        "# Sahasra L3-Linux Fail-Closed nftables ruleset for enclave `{enclave_name}`\n\
         # Loopback proxy endpoint: {loopback_proxy_addr}\n\
         # Isolation level: {}, routing_mode: {}, strict_isolation: {}\n\
         table inet {table_name} {{\n\
         \x20   chain output {{\n\
         \x20       type filter hook output priority 0; policy drop;\n\
         \n\
         \x20       # Allow established loopback proxy sessions\n\
         \x20       ct state established,related accept\n\
         \n\
         \x20       # Explicitly drop direct DNS egress (UDP & TCP port 53)\n\
         \x20       udp dport 53 drop\n\
         \x20       tcp dport 53 drop\n\
         \n\
         \x20       # Allow ONLY loopback traffic targeting the exact Sahasra enclave proxy\n\
         \x20       {loopback_allow_rule}\n\
         \n\
         \x20       # Drop all remaining UDP (prevents raw UDP, QUIC, and WebRTC STUN leaks)\n\
         \x20       meta l4proto udp drop\n\
         \n\
         \x20       # {cross_family_comment}\n\
         \x20       {cross_family_drop_rule}\n\
         \n\
         \x20       # Explicitly drop all non-loopback egress before default policy drop\n\
         \x20       oifname != \"lo\" drop\n\
         \x20   }}\n\
         }}\n",
        network.isolation_level,
        routing_mode_str(network.routing_mode),
        network.strict_isolation,
    )
}

fn build_macos_advisory(
    enclave_name: &str,
    sanitized: &str,
    loopback_proxy_addr: SocketAddr,
) -> MacOsAdvisorySpec {
    let pf_anchor_name = format!("com.sahasra.enclave.{sanitized}");
    let (pf_allow_rule, pf_cross_family_drop, ipv6_description) = match loopback_proxy_addr {
        SocketAddr::V4(v4) => (
            format!(
                "pass out quick on lo0 inet proto tcp to {} port {} keep state",
                v4.ip(),
                v4.port()
            ),
            "block drop out quick inet6 all",
            "Direct IPv6 fallback egress must be blocked while the IPv4 loopback proxy is active.",
        ),
        SocketAddr::V6(v6) => (
            format!(
                "pass out quick on lo0 inet6 proto tcp to {} port {} keep state",
                v6.ip(),
                v6.port()
            ),
            "block drop out quick inet all",
            "Direct non-loopback IPv6 egress and IPv4 fallback must be blocked while the IPv6 loopback proxy is active.",
        ),
    };

    let pf_anchor_rules = format!(
        "# Advisory macOS pf anchor for enclave `{enclave_name}`\n\
         # Anchor: {pf_anchor_name}\n\
         # Loopback proxy endpoint: {loopback_proxy_addr}\n\
         # NOTE: Advisory specification only. Native macOS kernel enforcement requires an\n\
         # Apple-entitled, notarized Network Extension ({MACOS_NE_CLASS}) or `l3_container`.\n\
         block drop out quick proto {{ udp, tcp }} to any port 53\n\
         block drop out quick proto udp from any to any\n\
         {pf_allow_rule}\n\
         {pf_cross_family_drop}\n\
         block drop out all\n"
    );

    let leak_check_assertions = vec![
        LeakCheckAssertion {
            id: "dns_leak".to_owned(),
            description: "Direct UDP/TCP port-53 DNS egress must be blocked and hostnames must resolve remotely through the enclave proxy (`remote_socks5h` / HTTP CONNECT / `--host-resolver-rules`)."
                .to_owned(),
            expected_outcome: "Direct UDP and TCP port-53 queries fail closed; zero host-local DNS queries bypass the proxy."
                .to_owned(),
            verification_command: "dig +tries=1 +time=2 @1.1.1.1 example.com && dig +tcp +tries=1 +time=2 @1.1.1.1 example.com"
                .to_owned(),
            requires_kernel_boundary: true,
        },
        LeakCheckAssertion {
            id: "webrtc_non_proxied_udp".to_owned(),
            description: "WebRTC non-proxied UDP candidates and raw STUN/TURN sockets must be disabled."
                .to_owned(),
            expected_outcome: format!(
                "Chromium enforces `{WEBRTC_IP_POLICY_FLAG}` and `{WEBRTC_PERMISSION_FLAG}`, and L3 rules drop raw UDP egress."
            ),
            verification_command: "verify Chromium WebRTC flags and confirm UDP STUN probe to stun.l.google.com:19302 fails closed"
                .to_owned(),
            requires_kernel_boundary: false,
        },
        LeakCheckAssertion {
            id: "ipv6_fallback".to_owned(),
            description: ipv6_description.to_owned(),
            expected_outcome: "Direct IPv6 fallback connections (Happy Eyeballs AAAA sockets) are dropped fail-closed."
                .to_owned(),
            verification_command: "curl -6 --noproxy '*' --max-time 2 https://[2606:4700:4700::1111]/"
                .to_owned(),
            requires_kernel_boundary: true,
        },
        LeakCheckAssertion {
            id: "direct_egress_bypass".to_owned(),
            description: "Hardcoded direct outbound sockets and proxy-ignoring binaries (`curl --noproxy '*'`) must fail closed."
                .to_owned(),
            expected_outcome: "All outbound non-loopback TCP and UDP sockets bypassing the Sahasra loopback proxy are dropped with zero direct fallback."
                .to_owned(),
            verification_command: "curl --noproxy '*' --max-time 2 https://example.com".to_owned(),
            requires_kernel_boundary: true,
        },
    ];

    MacOsAdvisorySpec {
        network_extension_class: MACOS_NE_CLASS.to_owned(),
        requires_apple_entitlement: true,
        pf_anchor_name,
        pf_anchor_rules,
        leak_check_assertions,
    }
}

fn build_windows_wfp_advisory(enclave_name: &str, loopback_proxy_addr: SocketAddr) -> String {
    format!(
        "Advisory Windows Filtering Platform (WFP) boundary for enclave `{enclave_name}`: native Windows kernel egress containment requires a signed WFP callout/sublayer provider at FWPM_LAYER_ALE_AUTH_CONNECT_V4/V6 that blocks direct UDP/TCP port 53, drops raw UDP and non-loopback IPv4/IPv6 egress, and permits only loopback TCP to `{loopback_proxy_addr}`; use `l3_container` (Docker/WSL2) or explicit `l2` until a signed WFP driver is deployed."
    )
}

fn probe_unprivileged_userns_for_os(os: &str) -> Option<bool> {
    if os != "linux" {
        return None;
    }

    if let Ok(raw) = fs::read_to_string("/proc/sys/kernel/unprivileged_userns_clone")
        && let Some(allowed) = parse_linux_userns_clone(&raw)
    {
        if !allowed {
            return Some(false);
        }
        if let Ok(max_raw) = fs::read_to_string("/proc/sys/user/max_user_namespaces")
            && let Some(nonzero) = parse_linux_max_user_namespaces(&max_raw)
        {
            return Some(nonzero);
        }
        return Some(true);
    }

    if let Ok(max_raw) = fs::read_to_string("/proc/sys/user/max_user_namespaces") {
        return parse_linux_max_user_namespaces(&max_raw);
    }

    None
}

fn parse_linux_userns_clone(raw: &str) -> Option<bool> {
    match raw.trim() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

fn parse_linux_max_user_namespaces(raw: &str) -> Option<bool> {
    raw.trim().parse::<u64>().ok().map(|limit| limit > 0)
}

fn find_executable_in_path(binary: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    find_executable_in_paths(binary, env::split_paths(&path_var))
}

fn detect_container_runtime_in_path() -> Option<String> {
    let path_var = env::var_os("PATH")?;
    detect_container_runtime_in_paths(env::split_paths(&path_var))
}

fn detect_container_runtime_in_paths<I>(dirs: I) -> Option<String>
where
    I: IntoIterator<Item = PathBuf>,
{
    let dir_list: Vec<PathBuf> = dirs.into_iter().collect();
    CONTAINER_RUNTIME_CANDIDATES
        .iter()
        .find(|candidate| find_executable_in_paths(candidate, dir_list.iter().cloned()))
        .map(|candidate| (*candidate).to_owned())
}

fn find_executable_in_paths<I>(binary: &str, dirs: I) -> bool
where
    I: IntoIterator<Item = PathBuf>,
{
    for dir in dirs {
        let candidate = dir.join(binary);
        if is_executable_file(&candidate) {
            return true;
        }
        #[cfg(windows)]
        {
            let exe_candidate = dir.join(format!("{binary}.exe"));
            if is_executable_file(&exe_candidate) {
                return true;
            }
        }
    }
    false
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (metadata.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    use sahasra_core::ErrorCode;

    use super::*;

    fn loopback_v4(port: u16) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)
    }

    fn loopback_v6(port: u16) -> SocketAddr {
        SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port)
    }

    #[test]
    fn backend_enum_wire_names_display_and_os_mapping_are_consistent() {
        let all = [
            L3IsolationBackend::LinuxNetNsNftables,
            L3IsolationBackend::MacOsNetworkExtension,
            L3IsolationBackend::WindowsWfp,
            L3IsolationBackend::Unsupported,
        ];

        for backend in all {
            let encoded = serde_json::to_string(&backend).unwrap();
            assert_eq!(encoded, format!("\"{}\"", backend.as_str()));
            assert_eq!(backend.to_string(), backend.as_str());
            let decoded: L3IsolationBackend = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, backend);
        }

        assert_eq!(
            backend_for_os("linux"),
            L3IsolationBackend::LinuxNetNsNftables
        );
        assert_eq!(
            backend_for_os("Linux"),
            L3IsolationBackend::LinuxNetNsNftables
        );
        assert_eq!(
            backend_for_os("macos"),
            L3IsolationBackend::MacOsNetworkExtension
        );
        assert_eq!(
            backend_for_os("MACOS"),
            L3IsolationBackend::MacOsNetworkExtension
        );
        assert_eq!(backend_for_os("windows"), L3IsolationBackend::WindowsWfp);
        assert_eq!(backend_for_os("freebsd"), L3IsolationBackend::Unsupported);
        assert_eq!(backend_for_os(""), L3IsolationBackend::Unsupported);
    }

    #[test]
    fn capability_probe_reports_all_platforms_honestly() {
        // Ready Linux host with rootless userns + nft + unshare
        let linux_ready = probe_l3_isolation_capabilities_for_platform(
            "linux",
            "x86_64",
            Some(true),
            true,
            true,
            Some("docker".to_owned()),
        );
        assert_eq!(linux_ready.backend, L3IsolationBackend::LinuxNetNsNftables);
        assert!(linux_ready.kernel_enforcement_ready);
        assert!(!linux_ready.requires_privileged_helper);
        assert_eq!(linux_ready.unprivileged_userns_available, Some(true));
        assert!(linux_ready.supports_l3_container());

        // Restricted Linux host without unprivileged userns or nft
        let linux_restricted = probe_l3_isolation_capabilities_for_platform(
            "linux",
            "aarch64",
            Some(false),
            false,
            true,
            None,
        );
        assert!(!linux_restricted.kernel_enforcement_ready);
        assert!(linux_restricted.requires_privileged_helper);
        assert!(!linux_restricted.supports_l3_container());
        assert!(
            linux_restricted
                .advisory_notes
                .iter()
                .any(|note| note.contains("CAP_NET_ADMIN"))
        );

        // macOS NEVER falsely claims native kernel enforcement even if binaries exist
        let macos = probe_l3_isolation_capabilities_for_platform(
            "macos",
            "aarch64",
            Some(true),
            true,
            true,
            Some("orb".to_owned()),
        );
        assert_eq!(macos.backend, L3IsolationBackend::MacOsNetworkExtension);
        assert!(!macos.kernel_enforcement_ready);
        assert!(macos.requires_privileged_helper);
        assert_eq!(macos.unprivileged_userns_available, None);
        assert!(macos.supports_l3_container());
        assert!(
            macos
                .advisory_notes
                .iter()
                .any(|note| note.contains("Network Extension"))
        );

        // Windows WFP advisory
        let windows = probe_l3_isolation_capabilities_for_platform(
            "windows",
            "x86_64",
            None,
            false,
            false,
            Some("docker".to_owned()),
        );
        assert_eq!(windows.backend, L3IsolationBackend::WindowsWfp);
        assert!(!windows.kernel_enforcement_ready);
        assert!(windows.requires_privileged_helper);

        // Unsupported OS
        let freebsd = probe_l3_isolation_capabilities_for_platform(
            "freebsd", "x86_64", None, false, false, None,
        );
        assert_eq!(freebsd.backend, L3IsolationBackend::Unsupported);
        assert!(!freebsd.kernel_enforcement_ready);
        assert!(freebsd.requires_privileged_helper);

        // Current host live unprivileged probe
        let current = probe_l3_isolation_capabilities();
        assert_eq!(current.os, env::consts::OS);
        assert_eq!(current.arch, env::consts::ARCH);
        assert_eq!(current.backend, backend_for_os(env::consts::OS));
        assert!(!current.advisory_notes.is_empty());
        if current.os == "macos" {
            assert!(!current.kernel_enforcement_ready);
            assert!(current.requires_privileged_helper);
            assert_eq!(current.unprivileged_userns_available, None);
        }

        // JSON serialization roundtrip
        let json = serde_json::to_string(&macos).unwrap();
        let decoded: L3CapabilityProbe = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, macos);
    }

    #[test]
    fn linux_sysctl_parsers_and_empty_path_probe_behave_gracefully() {
        assert_eq!(parse_linux_userns_clone("1\n"), Some(true));
        assert_eq!(parse_linux_userns_clone("0\n"), Some(false));
        assert_eq!(parse_linux_userns_clone("unexpected"), None);
        assert_eq!(parse_linux_max_user_namespaces("65536\n"), Some(true));
        assert_eq!(parse_linux_max_user_namespaces("0\n"), Some(false));
        assert_eq!(parse_linux_max_user_namespaces("invalid"), None);
        assert_eq!(probe_unprivileged_userns_for_os("macos"), None);
        assert!(!find_executable_in_paths("nft", Vec::<PathBuf>::new()));
        assert_eq!(
            detect_container_runtime_in_paths(Vec::<PathBuf>::new()),
            None
        );
    }

    #[test]
    fn generate_l3_plan_builds_deterministic_linux_nftables_and_unshare_args() {
        let network = NetworkSection {
            isolation_level: IsolationLevel::L3Linux,
            routing_mode: RoutingMode::Proxy,
            upstream_proxy_ref: Some("vault://proxies/eu-corp".to_owned()),
            strict_isolation: true,
            ..NetworkSection::default()
        };
        let proxy = loopback_v4(43210);

        let plan_a = generate_l3_plan_for_backend(
            "Corp-EU_01",
            &network,
            proxy,
            L3IsolationBackend::LinuxNetNsNftables,
        )
        .unwrap();
        let plan_b = generate_l3_plan_for_backend(
            "Corp-EU_01",
            &network,
            proxy,
            L3IsolationBackend::LinuxNetNsNftables,
        )
        .unwrap();
        assert_eq!(plan_a, plan_b);
        assert_eq!(plan_a.backend, L3IsolationBackend::LinuxNetNsNftables);
        assert_eq!(plan_a.linux_nftables_table, "sahasra_corp_eu_01");

        let nft = &plan_a.linux_nftables_ruleset;
        assert!(nft.contains("table inet sahasra_corp_eu_01 {"));
        assert!(nft.contains("type filter hook output priority 0; policy drop;"));
        assert!(nft.contains("ct state established,related accept"));
        assert!(nft.contains("udp dport 53 drop"));
        assert!(nft.contains("tcp dport 53 drop"));
        assert!(nft.contains("oifname \"lo\" ip daddr 127.0.0.1 tcp dport 43210 accept"));
        assert!(nft.contains("meta l4proto udp drop"));
        assert!(nft.contains("meta nfproto ipv6 drop"));
        assert!(nft.contains("oifname != \"lo\" drop"));

        assert_eq!(
            plan_a.linux_unshare_args,
            vec!["--user", "--map-root-user", "--net", "--mount-proc", "--"]
        );

        let json = serde_json::to_string(&plan_a).unwrap();
        let decoded: L3IsolationPlan = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, plan_a);
    }

    #[test]
    fn generate_l3_plan_builds_macos_advisory_wfp_and_ipv6_rules() {
        let network = NetworkSection {
            isolation_level: IsolationLevel::L3Container,
            routing_mode: RoutingMode::Proxy,
            upstream_proxy_ref: Some("vault://proxies/eu-corp".to_owned()),
            strict_isolation: true,
            ..NetworkSection::default()
        };

        let plan_v4 = generate_l3_plan_for_backend(
            "Corp-EU_01",
            &network,
            loopback_v4(43210),
            L3IsolationBackend::MacOsNetworkExtension,
        )
        .unwrap();
        assert_eq!(plan_v4.backend, L3IsolationBackend::MacOsNetworkExtension);
        assert_eq!(
            plan_v4.macos_advisory.network_extension_class,
            "NEFilterDataProvider"
        );
        assert!(plan_v4.macos_advisory.requires_apple_entitlement);
        assert_eq!(
            plan_v4.macos_advisory.pf_anchor_name,
            "com.sahasra.enclave.corp_eu_01"
        );
        assert!(
            plan_v4
                .macos_advisory
                .pf_anchor_rules
                .contains("to any port 53")
        );
        assert!(
            plan_v4.macos_advisory.pf_anchor_rules.contains(
                "pass out quick on lo0 inet proto tcp to 127.0.0.1 port 43210 keep state"
            )
        );
        assert!(
            plan_v4
                .macos_advisory
                .pf_anchor_rules
                .contains("block drop out quick inet6 all")
        );
        assert!(
            plan_v4
                .macos_advisory
                .pf_anchor_rules
                .contains("block drop out all")
        );

        let assertion_ids: Vec<&str> = plan_v4
            .macos_advisory
            .leak_check_assertions
            .iter()
            .map(|a| a.id.as_str())
            .collect();
        assert!(assertion_ids.contains(&"dns_leak"));
        assert!(assertion_ids.contains(&"webrtc_non_proxied_udp"));
        assert!(assertion_ids.contains(&"ipv6_fallback"));
        assert!(assertion_ids.contains(&"direct_egress_bypass"));
        assert!(
            plan_v4
                .windows_wfp_advisory
                .as_deref()
                .is_some_and(|wfp| wfp.contains("WFP"))
        );

        // IPv6 loopback proxy generates IPv6 allow rules and blocks IPv4 fallback
        let plan_v6 = generate_l3_plan("ipv6-enclave", &network, loopback_v6(44444)).unwrap();
        assert_eq!(plan_v6.backend, backend_for_os(env::consts::OS));
        assert!(
            plan_v6
                .linux_nftables_ruleset
                .contains("oifname \"lo\" ip6 daddr ::1 tcp dport 44444 accept")
        );
        assert!(
            plan_v6
                .linux_nftables_ruleset
                .contains("meta nfproto ipv4 drop")
        );
        assert!(
            plan_v6
                .macos_advisory
                .pf_anchor_rules
                .contains("pass out quick on lo0 inet6 proto tcp to ::1 port 44444 keep state")
        );
    }

    #[test]
    fn generate_l3_plan_rejects_invalid_enclave_names_and_non_loopback_or_zero_port() {
        let network = NetworkSection::default();
        let valid_proxy = loopback_v4(41000);
        let too_long = "a".repeat(64);

        for invalid_name in [
            "",
            "-leading-dash",
            "_leading_underscore",
            "../escape",
            "bad name",
            "bad;nft",
            too_long.as_str(),
        ] {
            let err = generate_l3_plan(invalid_name, &network, valid_proxy).unwrap_err();
            assert_eq!(
                err.code(),
                ErrorCode::InvalidConfig,
                "expected InvalidConfig for enclave `{invalid_name}`"
            );
        }

        // Non-loopback IPv4 / IPv6 rejected
        for non_loopback in [
            SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 41000),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)), 41000),
            SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 41000),
        ] {
            let err = generate_l3_plan("valid-enclave", &network, non_loopback).unwrap_err();
            assert_eq!(err.code(), ErrorCode::InvalidConfig);
        }

        // Port 0 rejected for both IPv4 and IPv6 loopback
        assert_eq!(
            generate_l3_plan("valid-enclave", &network, loopback_v4(0))
                .unwrap_err()
                .code(),
            ErrorCode::InvalidConfig
        );
        assert_eq!(
            generate_l3_plan("valid-enclave", &network, loopback_v6(0))
                .unwrap_err()
                .code(),
            ErrorCode::InvalidConfig
        );
    }

    #[test]
    fn preflight_enforces_platform_isolation_levels_and_strict_cache_invariants() {
        let proxy = loopback_v4(42000);

        // L3Linux on macOS FAILS preflight honestly without silent downgrade
        let l3_linux = NetworkSection {
            isolation_level: IsolationLevel::L3Linux,
            strict_isolation: true,
            shared_asset_cache: true,
            ..NetworkSection::default()
        };
        let mac_report =
            verify_enclave_network_preflight_for_platform(&l3_linux, Some(proxy), "macos", "arm64");
        assert!(!mac_report.is_ok());
        assert_eq!(
            mac_report.item("host_isolation_level").unwrap().status,
            PreflightCheckStatus::Fail
        );
        assert_eq!(
            mac_report.item("strict_isolation_cache").unwrap().status,
            PreflightCheckStatus::Pass
        );
        assert_eq!(
            mac_report.into_result().unwrap_err().code(),
            ErrorCode::InvalidConfig
        );

        // Same L3Linux config on Linux passes preflight
        let linux_report = verify_enclave_network_preflight_for_platform(
            &l3_linux,
            Some(proxy),
            "linux",
            "x86_64",
        );
        assert!(linux_report.is_ok());
        assert!(linux_report.failures().is_empty());
        assert!(linux_report.into_result().is_ok());

        // L3Container on macOS passes preflight
        let l3_container = NetworkSection {
            isolation_level: IsolationLevel::L3Container,
            strict_isolation: true,
            ..NetworkSection::default()
        };
        let container_report = verify_enclave_network_preflight_for_platform(
            &l3_container,
            Some(proxy),
            "macos",
            "aarch64",
        );
        assert!(container_report.is_ok());
    }

    #[test]
    fn preflight_enforces_webrtc_and_loopback_address_rules() {
        let proxy = loopback_v4(45000);

        // L1 Direct with disable_non_proxied_udp = false -> WARN (still is_ok)
        let l1_warn = NetworkSection {
            isolation_level: IsolationLevel::L1,
            routing_mode: RoutingMode::Direct,
            disable_non_proxied_udp: false,
            ..NetworkSection::default()
        };
        let l1_report = verify_enclave_network_preflight_for_platform(
            &l1_warn,
            Some(proxy),
            "macos",
            "aarch64",
        );
        assert!(l1_report.is_ok());
        assert_eq!(
            l1_report.item("webrtc_non_proxied_udp").unwrap().status,
            PreflightCheckStatus::Warn
        );
        assert_eq!(l1_report.warnings().len(), 1);

        // L1 Direct with no loopback proxy -> WARN (still is_ok)
        let l1_no_proxy = verify_enclave_network_preflight_for_platform(
            &NetworkSection::default(),
            None,
            "macos",
            "aarch64",
        );
        assert!(l1_no_proxy.is_ok());
        assert_eq!(
            l1_no_proxy.item("loopback_proxy_addr").unwrap().status,
            PreflightCheckStatus::Warn
        );

        // L2 Direct with disable_non_proxied_udp = false -> FAIL
        let l2_webrtc_off = NetworkSection {
            isolation_level: IsolationLevel::L2,
            routing_mode: RoutingMode::Direct,
            disable_non_proxied_udp: false,
            ..NetworkSection::default()
        };
        let l2_report = verify_enclave_network_preflight_for_platform(
            &l2_webrtc_off,
            Some(proxy),
            "macos",
            "aarch64",
        );
        assert!(!l2_report.is_ok());
        assert_eq!(
            l2_report.item("webrtc_non_proxied_udp").unwrap().status,
            PreflightCheckStatus::Fail
        );

        // Non-loopback or port-0 proxy address -> FAIL
        let bad_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)), 8080);
        let bad_addr_report = verify_enclave_network_preflight_for_platform(
            &NetworkSection {
                isolation_level: IsolationLevel::L2,
                ..NetworkSection::default()
            },
            Some(bad_addr),
            "linux",
            "x86_64",
        );
        assert!(!bad_addr_report.is_ok());
        assert_eq!(
            bad_addr_report.item("loopback_proxy_addr").unwrap().status,
            PreflightCheckStatus::Fail
        );
        assert_eq!(
            bad_addr_report.item("remote_dns_safety").unwrap().status,
            PreflightCheckStatus::Fail
        );
    }

    #[test]
    fn preflight_enforces_remote_dns_vault_ref_and_fail_closed_proxy_rules() {
        let proxy = loopback_v4(45000);

        // Proxy mode with plaintext credentials -> FAIL without leaking secret in message
        let secret = "SuperSecretProxyPass999";
        let plaintext_proxy = NetworkSection {
            isolation_level: IsolationLevel::L2,
            routing_mode: RoutingMode::Proxy,
            upstream_proxy_ref: Some(format!("http://alice:{secret}@proxy.example.com:8080")),
            ..NetworkSection::default()
        };
        let plain_report = verify_enclave_network_preflight_for_platform(
            &plaintext_proxy,
            Some(proxy),
            "linux",
            "x86_64",
        );
        assert!(!plain_report.is_ok());
        assert_eq!(
            plain_report.item("remote_dns_safety").unwrap().status,
            PreflightCheckStatus::Fail
        );
        assert_eq!(
            plain_report.item("fail_closed_enforcement").unwrap().status,
            PreflightCheckStatus::Fail
        );
        for item in &plain_report.items {
            assert!(!item.message.contains(secret));
        }

        // Local-DNS-leaking socks5:// scheme -> FAIL
        let socks5_leak = NetworkSection {
            isolation_level: IsolationLevel::L2,
            routing_mode: RoutingMode::Proxy,
            upstream_proxy_ref: Some("socks5://127.0.0.1:1080".to_owned()),
            ..NetworkSection::default()
        };
        let socks5_report = verify_enclave_network_preflight_for_platform(
            &socks5_leak,
            Some(proxy),
            "linux",
            "x86_64",
        );
        assert!(!socks5_report.is_ok());
        assert!(
            socks5_report
                .item("remote_dns_safety")
                .unwrap()
                .message
                .contains("socks5://")
        );

        // Proxy mode missing upstream_proxy_ref -> FAIL fail_closed_enforcement
        let missing_upstream = NetworkSection {
            isolation_level: IsolationLevel::L2,
            routing_mode: RoutingMode::Proxy,
            upstream_proxy_ref: None,
            ..NetworkSection::default()
        };
        let missing_report = verify_enclave_network_preflight_for_platform(
            &missing_upstream,
            Some(proxy),
            "linux",
            "x86_64",
        );
        assert!(!missing_report.is_ok());
        assert_eq!(
            missing_report
                .item("fail_closed_enforcement")
                .unwrap()
                .status,
            PreflightCheckStatus::Fail
        );
    }

    #[test]
    fn preflight_verifies_valid_proxy_report_and_serde_roundtrip() {
        let proxy = loopback_v4(45000);
        let valid_proxy_net = NetworkSection {
            isolation_level: IsolationLevel::L2,
            routing_mode: RoutingMode::Proxy,
            upstream_proxy_ref: Some("vault://proxies/eu-corp".to_owned()),
            allow_domains: vec!["*.corp.internal".to_owned()],
            ..NetworkSection::default()
        };

        // Missing loopback proxy in proxy mode -> FAIL loopback, remote_dns, fail_closed
        let no_loopback = verify_enclave_network_preflight_for_platform(
            &valid_proxy_net,
            None,
            "macos",
            "aarch64",
        );
        assert!(!no_loopback.is_ok());
        assert_eq!(
            no_loopback.item("loopback_proxy_addr").unwrap().status,
            PreflightCheckStatus::Fail
        );
        assert_eq!(
            no_loopback.item("remote_dns_safety").unwrap().status,
            PreflightCheckStatus::Fail
        );
        assert_eq!(
            no_loopback.item("fail_closed_enforcement").unwrap().status,
            PreflightCheckStatus::Fail
        );

        // Valid L2 Proxy with allow_domains + vault:// + bound loopback -> PASS cleanly
        let ok_report = verify_enclave_network_preflight(&valid_proxy_net, Some(proxy));
        assert!(ok_report.is_ok());
        assert!(ok_report.failures().is_empty());
        assert!(ok_report.warnings().is_empty());

        for status in [
            PreflightCheckStatus::Pass,
            PreflightCheckStatus::Warn,
            PreflightCheckStatus::Fail,
        ] {
            let encoded = serde_json::to_string(&status).unwrap();
            assert_eq!(encoded, format!("\"{}\"", status.as_str()));
            assert_eq!(status.to_string(), status.as_str());
        }
        let encoded_report = serde_json::to_string(&ok_report).unwrap();
        let decoded_report: PreflightCheckReport = serde_json::from_str(&encoded_report).unwrap();
        assert_eq!(decoded_report, ok_report);
    }

    #[test]
    fn preflight_handles_strict_l1_warning_denied_probe_host_and_malformed_vault_refs() {
        let proxy = loopback_v4(45100);

        // L1 with strict_isolation = true warns honestly about application-layer boundary
        let strict_l1 = NetworkSection {
            isolation_level: IsolationLevel::L1,
            strict_isolation: true,
            ..NetworkSection::default()
        };
        let strict_l1_report = verify_enclave_network_preflight_for_platform(
            &strict_l1,
            Some(proxy),
            "linux",
            "x86_64",
        );
        assert!(strict_l1_report.is_ok());
        assert_eq!(
            strict_l1_report
                .item("host_isolation_level")
                .unwrap()
                .status,
            PreflightCheckStatus::Warn
        );

        // Explicit deny_domains matching example.com still verifies fail-closed proxy enforcement
        let deny_probe_host = NetworkSection {
            isolation_level: IsolationLevel::L2,
            routing_mode: RoutingMode::Proxy,
            upstream_proxy_ref: Some("vault://proxies/eu-corp".to_owned()),
            deny_domains: vec!["example.com".to_owned()],
            ..NetworkSection::default()
        };
        let deny_report = verify_enclave_network_preflight_for_platform(
            &deny_probe_host,
            Some(proxy),
            "macos",
            "aarch64",
        );
        assert!(deny_report.is_ok());
        assert_eq!(
            deny_report.item("fail_closed_enforcement").unwrap().status,
            PreflightCheckStatus::Pass
        );

        // All malformed / non-vault upstream references are rejected cleanly
        for bad_ref in [
            "",
            "   ",
            "vault://",
            "vault://proxies/has space",
            "vault://user:secret@proxy:8080",
            "vault://proxies/http://nested",
            "socks5h://proxy.internal:1080",
        ] {
            assert!(
                validate_upstream_proxy_ref(bad_ref).is_err(),
                "expected `{bad_ref}` to be rejected"
            );
        }

        // WindowsWfp and Unsupported backends still produce complete cross-platform plans
        let net = NetworkSection::default();
        for backend in [
            L3IsolationBackend::WindowsWfp,
            L3IsolationBackend::Unsupported,
        ] {
            let plan = generate_l3_plan_for_backend("cross-plat", &net, proxy, backend).unwrap();
            assert_eq!(plan.backend, backend);
            assert!(plan.linux_nftables_ruleset.contains("policy drop;"));
            assert!(!plan.macos_advisory.leak_check_assertions.is_empty());
            assert!(plan.windows_wfp_advisory.is_some());
        }
    }
}
