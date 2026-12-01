//! Layered L1/L2/L3 network policy evaluation, honest host isolation reporting,
//! Chromium network flag generation, and CLI Hand proxy environment injection (ADR-007).

use std::net::SocketAddr;

use sahasra_core::{
    EnclaveConfig, IsolationLevel, NetworkSection, RoutingMode, SahasraError, SahasraResult,
};
use serde::{Deserialize, Serialize};

/// Canonical loopback exclusion list for `NO_PROXY` so local control-plane traffic
/// does not loop back through the enclave proxy.
pub const DEFAULT_NO_PROXY: &str = "127.0.0.1,localhost,::1";

/// Honest support status for an individual isolation layer on a given host OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IsolationSupportStatus {
    /// Supported out of the box with zero privileged kernel extensions.
    Supported,
    /// Available when host prerequisites (e.g. Linux `userns`/`nftables` or a container runtime) are present.
    Conditional,
    /// Not natively supported on this host OS; must never be silently faked or downgraded.
    Unsupported,
}

impl IsolationSupportStatus {
    /// Returns the canonical `snake_case` name of this support status.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Supported => "supported",
            Self::Conditional => "conditional",
            Self::Unsupported => "unsupported",
        }
    }
}

/// Honest capability descriptor for a single network isolation tier (`L1`, `L2`, `L3-Linux`, `L3-Container`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IsolationCapability {
    pub level: IsolationLevel,
    pub status: IsolationSupportStatus,
    pub kernel_enforced: bool,
    pub mechanism: String,
    pub guarantees: Vec<String>,
    pub limitations: Vec<String>,
}

/// Honest host OS isolation capability report (ADR-007).
///
/// Explicitly discloses what each isolation tier can and cannot enforce on the current host,
/// and never falsely claims native macOS kernel-level blocking without an Apple Network Extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostIsolationReport {
    pub os: String,
    pub arch: String,
    pub l1: IsolationCapability,
    pub l2: IsolationCapability,
    pub l3_linux: IsolationCapability,
    pub l3_container: IsolationCapability,
}

impl HostIsolationReport {
    /// Inspects the current host platform using [`std::env::consts::OS`] and [`std::env::consts::ARCH`].
    pub fn inspect_current_host() -> Self {
        Self::for_platform(std::env::consts::OS, std::env::consts::ARCH)
    }

    /// Builds an honest isolation capability report for the specified OS and architecture.
    pub fn for_platform(os: impl Into<String>, arch: impl Into<String>) -> Self {
        let os = os.into();
        let arch = arch.into();

        Self {
            l1: l1_capability(),
            l2: l2_capability(),
            l3_linux: l3_linux_capability(&os),
            l3_container: l3_container_capability(&os),
            os,
            arch,
        }
    }

    /// Looks up the honest [`IsolationCapability`] descriptor for a specific [`IsolationLevel`].
    pub const fn capability(&self, level: IsolationLevel) -> &IsolationCapability {
        match level {
            IsolationLevel::L1 => &self.l1,
            IsolationLevel::L2 => &self.l2,
            IsolationLevel::L3Linux => &self.l3_linux,
            IsolationLevel::L3Container => &self.l3_container,
        }
    }

    /// Returns all four isolation tier descriptors in ascending order (`L1`, `L2`, `L3-Linux`, `L3-Container`).
    pub const fn all_capabilities(&self) -> [&IsolationCapability; 4] {
        [&self.l1, &self.l2, &self.l3_linux, &self.l3_container]
    }

    /// Validates whether `level` can be honestly satisfied on this host without silent downgrade.
    pub fn validate_requested_level(
        &self,
        level: IsolationLevel,
    ) -> SahasraResult<&IsolationCapability> {
        let cap = self.capability(level);
        if cap.status == IsolationSupportStatus::Unsupported {
            return Err(SahasraError::InvalidConfig(format!(
                "isolation_level `{level}` is unsupported on `{}` ({}): {}",
                self.os,
                cap.mechanism,
                cap.limitations.join("; ")
            )));
        }
        Ok(cap)
    }
}

fn l1_capability() -> IsolationCapability {
    IsolationCapability {
        level: IsolationLevel::L1,
        status: IsolationSupportStatus::Supported,
        kernel_enforced: false,
        mechanism: "Per-enclave 127.0.0.1 loopback HTTP/CONNECT proxy multiplexer with Chromium --proxy-server and unified CLI proxy environment injection".to_owned(),
        guarantees: vec![
            "Routes proxy-aware browsers and standard CLI tools (curl, git, node, python, gh) through the enclave loopback proxy".to_owned(),
            "Enforces application-layer Fail-Closed blocking when routing_mode = proxy and the upstream proxy is missing or unhealthy".to_owned(),
        ],
        limitations: vec![
            "Not kernel-enforced: cannot block binaries that ignore proxy environment variables, open hardcoded direct sockets, or send raw UDP".to_owned(),
        ],
    }
}

fn l2_capability() -> IsolationCapability {
    IsolationCapability {
        level: IsolationLevel::L2,
        status: IsolationSupportStatus::Supported,
        kernel_enforced: false,
        mechanism: "L1 loopback proxy plus remote DNS rules (--host-resolver-rules), WebRTC non-proxied UDP restriction, upstream preflight checks, domain allow/deny gates, metadata-only audit log, and strict_isolation cache bypass".to_owned(),
        guarantees: vec![
            "Mitigates protocol-level local DNS and WebRTC IP leaks for proxy-aware Chromium sessions".to_owned(),
            "Enforces deny_domains and allow_domains gates and records metadata-only connection telemetry without HTTPS MITM decryption".to_owned(),
            "Unconditionally disables shared public asset caching when strict_isolation = true".to_owned(),
        ],
        limitations: vec![
            "Still application and proxy layer enforcement: cannot stop uncooperative native subprocesses from opening direct sockets or direct port-53 DNS".to_owned(),
        ],
    }
}

fn l3_linux_capability(os: &str) -> IsolationCapability {
    match os {
        "linux" => IsolationCapability {
            level: IsolationLevel::L3Linux,
            status: IsolationSupportStatus::Conditional,
            kernel_enforced: true,
            mechanism: "Linux Network Namespace (netns) + veth + nftables default-drop egress rules permitting only the Sahasra loopback proxy bridge".to_owned(),
            guarantees: vec![
                "Kernel-enforced Fail-Closed containment preventing direct TCP, raw UDP, and direct port-53 DNS bypasses (including curl --noproxy '*')".to_owned(),
            ],
            limitations: vec![
                "Requires Linux kernel network namespace and nftables support with unprivileged userns (slirp4netns) or a scoped CAP_NET_ADMIN helper".to_owned(),
            ],
        },
        "macos" => IsolationCapability {
            level: IsolationLevel::L3Linux,
            status: IsolationSupportStatus::Unsupported,
            kernel_enforced: false,
            mechanism: "Unavailable natively on macOS (no unprivileged Linux netns equivalent; native kernel interception requires an Apple-entitled, notarized Network Extension NETransparentProxyProvider)".to_owned(),
            guarantees: Vec::new(),
            limitations: vec![
                "macOS has no unprivileged Linux network namespace equivalent and Sahasra does not claim native macOS kernel-level blocking without a signed/notarized Apple Network Extension".to_owned(),
                "Use l3_container (--network=none container/micro-VM with UDS proxy bridge) for hard egress containment on macOS, or explicitly run at l2".to_owned(),
            ],
        },
        _ => IsolationCapability {
            level: IsolationLevel::L3Linux,
            status: IsolationSupportStatus::Unsupported,
            kernel_enforced: false,
            mechanism: format!(
                "Linux Network Namespace + nftables isolation is unavailable on host OS `{os}`"
            ),
            guarantees: Vec::new(),
            limitations: vec![
                "Requires Linux kernel netns + nftables; use l3_container or explicitly run at l1/l2 on non-Linux hosts".to_owned(),
            ],
        },
    }
}

fn l3_container_capability(os: &str) -> IsolationCapability {
    match os {
        "macos" => IsolationCapability {
            level: IsolationLevel::L3Container,
            status: IsolationSupportStatus::Conditional,
            kernel_enforced: true,
            mechanism: "Lightweight container or micro-VM (OrbStack/Colima/Docker/Podman) started with --network=none and a mounted Unix Domain Socket proxy bridge".to_owned(),
            guarantees: vec![
                "Hard container/micro-VM network boundary blocking direct host egress, raw UDP, and direct DNS even for processes ignoring proxy env vars".to_owned(),
            ],
            limitations: vec![
                "Requires an external container/micro-VM runtime on macOS (OrbStack, Colima, Docker, or Podman)".to_owned(),
                "Higher startup overhead than native hands; interactive takeover is available only via Screencast".to_owned(),
            ],
        },
        "linux" => IsolationCapability {
            level: IsolationLevel::L3Container,
            status: IsolationSupportStatus::Conditional,
            kernel_enforced: true,
            mechanism: "Container/micro-VM (Docker/Podman/containerd) started with --network=none and a mounted Unix Domain Socket proxy bridge".to_owned(),
            guarantees: vec![
                "Hard container network boundary blocking direct host egress, raw UDP, and direct DNS".to_owned(),
            ],
            limitations: vec![
                "Requires an available container runtime; higher startup overhead than native l3_linux netns".to_owned(),
            ],
        },
        _ => IsolationCapability {
            level: IsolationLevel::L3Container,
            status: IsolationSupportStatus::Conditional,
            kernel_enforced: true,
            mechanism: format!(
                "Container runtime (--network=none + proxy bridge) on `{os}` when Docker/WSL2 or equivalent VM runtime is installed"
            ),
            guarantees: vec![
                "Hard container/VM network boundary preventing direct host egress when container runtime is active".to_owned(),
            ],
            limitations: vec![
                "Requires an external container/VM runtime and carries higher startup overhead than native hands".to_owned(),
            ],
        },
    }
}

/// Outcome returned by [`NetworkPolicyEvaluator::evaluate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum NetworkDecision {
    /// Outbound connection permitted under the active routing mode and effective cache policy.
    Allow {
        routing: RoutingMode,
        effective_cache: bool,
    },
    /// Outbound connection denied by domain policy or Fail-Closed upstream enforcement.
    Block { reason: String, rule: String },
}

impl NetworkDecision {
    /// Returns `true` when the outbound connection is permitted.
    pub const fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow { .. })
    }

    /// Returns `true` when the outbound connection is blocked.
    pub const fn is_blocked(&self) -> bool {
        matches!(self, Self::Block { .. })
    }

    /// Returns `true` when this decision is a Fail-Closed block (upstream missing or unhealthy).
    pub fn is_fail_closed(&self) -> bool {
        matches!(self, Self::Block { rule, .. } if rule.starts_with("fail_closed:"))
    }

    /// Returns `"allow"` or `"block"`.
    pub const fn as_outcome_str(&self) -> &'static str {
        match self {
            Self::Allow { .. } => "allow",
            Self::Block { .. } => "block",
        }
    }

    /// Returns the block reason, if blocked.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Allow { .. } => None,
            Self::Block { reason, .. } => Some(reason.as_str()),
        }
    }

    /// Returns the matching policy rule identifier, if blocked.
    pub fn rule(&self) -> Option<&str> {
        match self {
            Self::Allow { .. } => None,
            Self::Block { rule, .. } => Some(rule.as_str()),
        }
    }
}

/// Pure evaluator for Enclave outbound network policy rules and Fail-Closed proxy enforcement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkPolicyEvaluator {
    network: NetworkSection,
    upstream_configured: bool,
    upstream_healthy: bool,
}

impl NetworkPolicyEvaluator {
    /// Creates an evaluator for `network`.
    ///
    /// When `network.routing_mode == RoutingMode::Proxy`, upstream availability defaults to whether
    /// `network.upstream_proxy_ref` is non-empty; call [`Self::with_upstream_state`] or
    /// [`Self::set_upstream_state`] when a concrete resolved upstream endpoint is attached.
    pub fn new(network: NetworkSection) -> Self {
        let upstream_configured = network
            .upstream_proxy_ref
            .as_deref()
            .is_some_and(|raw| !raw.trim().is_empty());
        Self {
            network,
            upstream_configured,
            upstream_healthy: upstream_configured,
        }
    }

    /// Creates an evaluator with explicit runtime upstream presence and health state.
    pub const fn with_upstream_state(
        network: NetworkSection,
        upstream_configured: bool,
        upstream_healthy: bool,
    ) -> Self {
        Self {
            network,
            upstream_configured,
            upstream_healthy,
        }
    }

    /// Returns a reference to the underlying [`NetworkSection`].
    pub const fn network(&self) -> &NetworkSection {
        &self.network
    }

    /// Returns whether an upstream proxy is currently marked as configured.
    pub const fn upstream_configured(&self) -> bool {
        self.upstream_configured
    }

    /// Returns whether the upstream proxy is currently marked as healthy.
    pub const fn upstream_healthy(&self) -> bool {
        self.upstream_healthy
    }

    /// Updates both upstream presence and health state.
    pub const fn set_upstream_state(&mut self, configured: bool, healthy: bool) {
        self.upstream_configured = configured;
        self.upstream_healthy = healthy;
    }

    /// Updates the upstream health state.
    pub const fn set_upstream_healthy(&mut self, healthy: bool) {
        self.upstream_healthy = healthy;
    }

    /// Evaluates an outbound `(host, port)` request using the evaluator's stored upstream state.
    pub fn evaluate(&self, host: &str, port: u16) -> NetworkDecision {
        self.evaluate_with_upstream(host, port, self.upstream_configured, self.upstream_healthy)
    }

    /// Evaluates an outbound `(host, port)` request against `self.network` with explicit runtime
    /// upstream configuration and health flags.
    ///
    /// Precedence:
    /// 1. Invalid target (empty host or port `0`) -> `Block`.
    /// 2. `deny_domains` (case-insensitive exact & wildcard) -> `Block` (overrides `allow_domains`).
    /// 3. Non-empty `allow_domains` without a match -> `Block`.
    /// 4. `routing_mode == RoutingMode::Proxy` with missing or unhealthy upstream -> Fail-Closed `Block`
    ///    (never silently falls back to `RoutingMode::Direct`).
    /// 5. Otherwise -> `Allow { routing, effective_cache }`.
    pub fn evaluate_with_upstream(
        &self,
        host: &str,
        port: u16,
        upstream_configured: bool,
        upstream_healthy: bool,
    ) -> NetworkDecision {
        let normalized_host = normalize_host(host);
        if normalized_host.is_empty() || port == 0 {
            return NetworkDecision::Block {
                reason: format!("invalid outbound target `{host}:{port}`"),
                rule: "invalid_target".to_owned(),
            };
        }

        if let Some(pattern) = self
            .network
            .deny_domains
            .iter()
            .find(|pattern| domain_matches(pattern, &normalized_host))
        {
            return NetworkDecision::Block {
                reason: format!(
                    "host `{normalized_host}:{port}` denied by deny_domains rule `{pattern}`"
                ),
                rule: format!("deny_domains:{pattern}"),
            };
        }

        if !self.network.allow_domains.is_empty()
            && !self
                .network
                .allow_domains
                .iter()
                .any(|pattern| domain_matches(pattern, &normalized_host))
        {
            return NetworkDecision::Block {
                reason: format!(
                    "host `{normalized_host}:{port}` is not permitted by allow_domains"
                ),
                rule: "allow_domains:default_deny".to_owned(),
            };
        }

        if self.network.routing_mode == RoutingMode::Proxy {
            if !upstream_configured {
                return NetworkDecision::Block {
                    reason: format!(
                        "fail-closed: routing_mode is proxy for `{normalized_host}:{port}` but upstream proxy is not configured (direct fallback forbidden)"
                    ),
                    rule: "fail_closed:upstream_missing".to_owned(),
                };
            }
            if !upstream_healthy {
                return NetworkDecision::Block {
                    reason: format!(
                        "fail-closed: upstream proxy is unhealthy for `{normalized_host}:{port}` (direct fallback forbidden)"
                    ),
                    rule: "fail_closed:upstream_unhealthy".to_owned(),
                };
            }
        }

        NetworkDecision::Allow {
            routing: self.network.routing_mode,
            effective_cache: self.network.effective_shared_asset_cache(),
        }
    }

    /// Convenience alias for [`chromium_network_args`].
    pub fn chromium_network_args(
        network: &NetworkSection,
        proxy_addr: Option<SocketAddr>,
    ) -> Vec<String> {
        chromium_network_args(network, proxy_addr)
    }

    /// Convenience alias for [`cli_proxy_env`].
    pub fn cli_proxy_env(proxy_addr: SocketAddr, enclave: &EnclaveConfig) -> Vec<(String, String)> {
        cli_proxy_env(proxy_addr, enclave)
    }
}

/// Generates honest Chromium command-line flags for an Enclave's network policy.
///
/// - Emits `--proxy-server=http://<addr>` when `proxy_addr` is provided.
/// - Emits `--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1` when a loopback proxy is
///   active and remote DNS / L2+ protection is enabled (`isolation_level != L1`, `routing_mode == Proxy`,
///   or `strict_isolation == true`), preventing local DNS resolution leaks.
/// - Emits `--force-webrtc-ip-handling-policy=disable_non_proxied_udp` and
///   `--enforce-webrtc-ip-permission-check` when `network.disable_non_proxied_udp` is `true`.
pub fn chromium_network_args(
    network: &NetworkSection,
    proxy_addr: Option<SocketAddr>,
) -> Vec<String> {
    let mut args = Vec::new();

    if let Some(addr) = proxy_addr {
        args.push(format!("--proxy-server=http://{addr}"));

        let remote_dns_active = network.isolation_level != IsolationLevel::L1
            || network.routing_mode == RoutingMode::Proxy
            || network.strict_isolation;
        if remote_dns_active {
            args.push("--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1".to_owned());
        }
    }

    if network.disable_non_proxied_udp {
        args.push("--force-webrtc-ip-handling-policy=disable_non_proxied_udp".to_owned());
        args.push("--enforce-webrtc-ip-permission-check".to_owned());
    }

    args
}

/// Generates unified proxy and enclave environment variable pairs for CLI Hands (`sahasra exec` / `env`).
///
/// Emits `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY` (plus lowercase equivalents to avoid
/// shadowing by host shell variables), `SAHASRA_ENCLAVE`, and `SAHASRA_ISOLATION_LEVEL`.
pub fn cli_proxy_env(proxy_addr: SocketAddr, enclave: &EnclaveConfig) -> Vec<(String, String)> {
    let proxy_url = format!("http://{proxy_addr}");
    vec![
        ("HTTP_PROXY".to_owned(), proxy_url.clone()),
        ("HTTPS_PROXY".to_owned(), proxy_url.clone()),
        ("ALL_PROXY".to_owned(), proxy_url.clone()),
        ("NO_PROXY".to_owned(), DEFAULT_NO_PROXY.to_owned()),
        ("http_proxy".to_owned(), proxy_url.clone()),
        ("https_proxy".to_owned(), proxy_url.clone()),
        ("all_proxy".to_owned(), proxy_url),
        ("no_proxy".to_owned(), DEFAULT_NO_PROXY.to_owned()),
        ("SAHASRA_ENCLAVE".to_owned(), enclave.enclave.name.clone()),
        (
            "SAHASRA_ISOLATION_LEVEL".to_owned(),
            enclave.network.isolation_level.as_str().to_owned(),
        ),
    ]
}

/// Formats environment key-value pairs as POSIX shell `export KEY='VALUE'` lines for `eval "$(sahasra env <enclave>)"`.
pub fn format_shell_exports(env_vars: &[(String, String)]) -> String {
    let mut out = String::new();
    for (key, value) in env_vars {
        let escaped = value.replace('\'', "'\\''");
        out.push_str("export ");
        out.push_str(key);
        out.push_str("='");
        out.push_str(&escaped);
        out.push_str("'\n");
    }
    out
}

/// Normalizes a hostname for policy evaluation (trim, strip optional IPv6 brackets and trailing FQDN dot, lowercase).
pub(crate) fn normalize_host(raw: &str) -> String {
    let trimmed = raw.trim();
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(trimmed);
    let without_trailing_dot = unbracketed.trim_end_matches('.');
    without_trailing_dot.to_ascii_lowercase()
}

/// Case-insensitive exact and glob (`*` / `?`) domain matcher.
pub fn domain_matches(pattern: &str, host: &str) -> bool {
    let norm_pattern = normalize_host(pattern);
    let norm_host = normalize_host(host);
    if norm_pattern.is_empty() || norm_host.is_empty() {
        return false;
    }
    wildcard_match(&norm_pattern, &norm_host)
}

/// Pure `*` / `?` glob matcher operating on pre-normalized lowercase strings.
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(star) = star_idx {
            pi = star + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }

    pi == p.len()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use sahasra_core::ErrorCode;

    use super::*;

    #[test]
    fn deny_domains_takes_precedence_over_allow_domains_case_insensitively() {
        let net = NetworkSection {
            allow_domains: vec!["*.example.com".to_owned(), "example.com".to_owned()],
            deny_domains: vec![
                "secret.example.com".to_owned(),
                "*INTERNAL*".to_owned(),
                "*.blocked.example.com".to_owned(),
            ],
            ..NetworkSection::default()
        };
        let eval = NetworkPolicyEvaluator::new(net);

        // Allowed subdomain succeeds (case-insensitive & trailing FQDN dot normalized)
        assert_eq!(
            eval.evaluate("API.Example.COM.", 443),
            NetworkDecision::Allow {
                routing: RoutingMode::Direct,
                effective_cache: false,
            }
        );

        // Exact apex in allow_domains succeeds
        assert!(eval.evaluate("example.com", 443).is_allowed());

        // Specific deny overrides wildcard allow
        let secret = eval.evaluate("SECRET.example.com", 443);
        assert!(secret.is_blocked());
        assert_eq!(secret.rule(), Some("deny_domains:secret.example.com"));

        // Substring wildcard *internal* overrides allow_domains
        let internal = eval.evaluate("billing-internal.example.com", 443);
        assert!(internal.is_blocked());
        assert_eq!(internal.rule(), Some("deny_domains:*INTERNAL*"));

        // Nested wildcard deny
        let blocked_sub = eval.evaluate("a.b.blocked.example.com", 443);
        assert!(blocked_sub.is_blocked());
        assert_eq!(
            blocked_sub.rule(),
            Some("deny_domains:*.blocked.example.com")
        );

        // Host outside allow_domains is blocked
        let outsider = eval.evaluate("unlisted.org", 443);
        assert!(outsider.is_blocked());
        assert_eq!(outsider.rule(), Some("allow_domains:default_deny"));

        // Invalid empty host or port 0 is blocked
        assert_eq!(eval.evaluate("", 443).rule(), Some("invalid_target"));
        assert_eq!(
            eval.evaluate("example.com", 0).rule(),
            Some("invalid_target")
        );
    }

    #[test]
    fn wildcard_subdomain_does_not_match_apex_or_suffix_spoof() {
        assert!(domain_matches("*.example.com", "sub.example.com"));
        assert!(domain_matches("*.example.com", "a.b.example.com"));
        assert!(!domain_matches("*.example.com", "example.com"));
        assert!(!domain_matches("*.example.com", "notexample.com"));
        assert!(domain_matches("*internal*", "corp-internal.local"));
        assert!(domain_matches("*internal*", "internal"));
        assert!(!domain_matches("", "example.com"));
    }

    #[test]
    fn strict_isolation_unconditionally_disables_shared_asset_cache() {
        let mut net = NetworkSection {
            shared_asset_cache: true,
            strict_isolation: false,
            ..NetworkSection::default()
        };
        let permissive_eval = NetworkPolicyEvaluator::new(net.clone());
        assert_eq!(
            permissive_eval.evaluate("cdn.example.com", 443),
            NetworkDecision::Allow {
                routing: RoutingMode::Direct,
                effective_cache: true,
            }
        );

        net.strict_isolation = true;
        let strict_eval = NetworkPolicyEvaluator::new(net);
        assert_eq!(
            strict_eval.evaluate("cdn.example.com", 443),
            NetworkDecision::Allow {
                routing: RoutingMode::Direct,
                effective_cache: false,
            }
        );
    }

    #[test]
    fn proxy_mode_enforces_fail_closed_when_upstream_missing_or_unhealthy() {
        // Missing upstream_proxy_ref -> Fail-Closed block (never Direct)
        let missing_upstream = NetworkSection {
            routing_mode: RoutingMode::Proxy,
            upstream_proxy_ref: None,
            ..NetworkSection::default()
        };
        let eval_missing = NetworkPolicyEvaluator::new(missing_upstream);
        let decision_missing = eval_missing.evaluate("example.com", 443);
        assert!(decision_missing.is_blocked());
        assert!(decision_missing.is_fail_closed());
        assert_eq!(
            decision_missing.rule(),
            Some("fail_closed:upstream_missing")
        );

        // Configured upstream healthy -> Allow with RoutingMode::Proxy
        let configured = NetworkSection {
            routing_mode: RoutingMode::Proxy,
            upstream_proxy_ref: Some("vault://proxies/eu-corp".to_owned()),
            ..NetworkSection::default()
        };
        let mut eval = NetworkPolicyEvaluator::new(configured);
        assert_eq!(
            eval.evaluate("example.com", 443),
            NetworkDecision::Allow {
                routing: RoutingMode::Proxy,
                effective_cache: false,
            }
        );

        // Marked unhealthy -> Fail-Closed block
        eval.set_upstream_healthy(false);
        let decision_unhealthy = eval.evaluate("example.com", 443);
        assert!(decision_unhealthy.is_blocked());
        assert!(decision_unhealthy.is_fail_closed());
        assert_eq!(
            decision_unhealthy.rule(),
            Some("fail_closed:upstream_unhealthy")
        );
    }

    #[test]
    fn chromium_network_args_respects_proxy_remote_dns_and_webrtc_flags() {
        let proxy = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 41234);

        // L1 Direct with WebRTC protection enabled (default) -> proxy + WebRTC, no host-resolver-rules
        let l1_direct = NetworkSection::default();
        let args_l1 = chromium_network_args(&l1_direct, Some(proxy));
        assert!(args_l1.contains(&"--proxy-server=http://127.0.0.1:41234".to_owned()));
        assert!(
            !args_l1
                .iter()
                .any(|arg| arg.starts_with("--host-resolver-rules="))
        );
        assert!(
            args_l1
                .contains(&"--force-webrtc-ip-handling-policy=disable_non_proxied_udp".to_owned())
        );
        assert!(args_l1.contains(&"--enforce-webrtc-ip-permission-check".to_owned()));

        // L2 with proxy -> adds remote DNS --host-resolver-rules
        let l2_net = NetworkSection {
            isolation_level: IsolationLevel::L2,
            ..NetworkSection::default()
        };
        let args_l2 = NetworkPolicyEvaluator::chromium_network_args(&l2_net, Some(proxy));
        assert!(
            args_l2
                .contains(&"--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1".to_owned())
        );

        // L1 Proxy mode also activates remote DNS rules to prevent local DNS leaks
        let l1_proxy = NetworkSection {
            isolation_level: IsolationLevel::L1,
            routing_mode: RoutingMode::Proxy,
            disable_non_proxied_udp: false,
            ..NetworkSection::default()
        };
        let args_proxy = chromium_network_args(&l1_proxy, Some(proxy));
        assert!(
            args_proxy
                .contains(&"--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1".to_owned())
        );
        assert!(!args_proxy.iter().any(|arg| arg.contains("webrtc")));

        // No proxy and WebRTC disabled -> empty flags
        assert!(chromium_network_args(&l1_proxy, None).is_empty());
    }

    #[test]
    fn cli_proxy_env_generates_unified_proxy_and_enclave_variables() {
        let proxy = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 45555);
        let mut enclave = EnclaveConfig::default_for("corp-eu");
        enclave.network.isolation_level = IsolationLevel::L2;

        let env = cli_proxy_env(proxy, &enclave);
        let lookup = |key: &str| env.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());

        assert_eq!(lookup("HTTP_PROXY"), Some("http://127.0.0.1:45555"));
        assert_eq!(lookup("HTTPS_PROXY"), Some("http://127.0.0.1:45555"));
        assert_eq!(lookup("ALL_PROXY"), Some("http://127.0.0.1:45555"));
        assert_eq!(lookup("NO_PROXY"), Some(DEFAULT_NO_PROXY));
        assert_eq!(lookup("http_proxy"), Some("http://127.0.0.1:45555"));
        assert_eq!(lookup("https_proxy"), Some("http://127.0.0.1:45555"));
        assert_eq!(lookup("SAHASRA_ENCLAVE"), Some("corp-eu"));
        assert_eq!(lookup("SAHASRA_ISOLATION_LEVEL"), Some("l2"));

        let exports = format_shell_exports(&env);
        assert!(exports.contains("export HTTP_PROXY='http://127.0.0.1:45555'\n"));
        assert!(exports.contains("export SAHASRA_ENCLAVE='corp-eu'\n"));
        assert!(exports.contains("export SAHASRA_ISOLATION_LEVEL='l2'\n"));
    }

    #[test]
    fn host_isolation_report_is_honest_about_macos_vs_linux_boundaries() {
        let mac = HostIsolationReport::for_platform("macos", "aarch64");
        assert_eq!(mac.l1.status, IsolationSupportStatus::Supported);
        assert!(!mac.l1.kernel_enforced);
        assert_eq!(mac.l2.status, IsolationSupportStatus::Supported);
        assert!(!mac.l2.kernel_enforced);
        assert_eq!(mac.l3_linux.status, IsolationSupportStatus::Unsupported);
        assert!(!mac.l3_linux.kernel_enforced);
        assert!(mac.l3_linux.mechanism.contains("Network Extension"));
        assert_eq!(mac.l3_container.status, IsolationSupportStatus::Conditional);
        assert!(mac.l3_container.kernel_enforced);

        // Requesting L3Linux on macOS fails fast rather than silently downgrading
        let err = mac
            .validate_requested_level(IsolationLevel::L3Linux)
            .unwrap_err();
        assert_eq!(err.code(), ErrorCode::InvalidConfig);
        assert!(mac.validate_requested_level(IsolationLevel::L2).is_ok());
        assert!(
            mac.validate_requested_level(IsolationLevel::L3Container)
                .is_ok()
        );

        let linux = HostIsolationReport::for_platform("linux", "x86_64");
        assert_eq!(linux.l3_linux.status, IsolationSupportStatus::Conditional);
        assert!(linux.l3_linux.kernel_enforced);
        assert!(
            linux
                .validate_requested_level(IsolationLevel::L3Linux)
                .is_ok()
        );

        let current = HostIsolationReport::inspect_current_host();
        assert_eq!(current.os, std::env::consts::OS);
        assert_eq!(current.arch, std::env::consts::ARCH);
        assert_eq!(current.all_capabilities().len(), 4);

        // JSON serialization roundtrip for report and decision
        let encoded_report = serde_json::to_string(&mac).unwrap();
        let decoded_report: HostIsolationReport = serde_json::from_str(&encoded_report).unwrap();
        assert_eq!(decoded_report, mac);

        let decision = NetworkDecision::Allow {
            routing: RoutingMode::Proxy,
            effective_cache: false,
        };
        let encoded_decision = serde_json::to_string(&decision).unwrap();
        let decoded_decision: NetworkDecision = serde_json::from_str(&encoded_decision).unwrap();
        assert_eq!(decoded_decision, decision);
    }
}
