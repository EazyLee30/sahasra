//! Integration tests for L3 network isolation capability probing, deterministic
//! cross-platform isolation plans, and enclave network preflight verification (ADR-007).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use sahasra_core::{IsolationLevel, NetworkSection, RoutingMode, SahasraError};
use sahasra_net::{
    L3IsolationBackend, LoopbackProxyConfig, LoopbackProxyServer, PreflightCheckStatus,
    backend_for_os, generate_l3_plan, generate_l3_plan_for_backend,
    probe_l3_isolation_capabilities, probe_l3_isolation_capabilities_for_platform,
    verify_enclave_network_preflight, verify_enclave_network_preflight_for_platform,
};

fn hardened_proxy_network(level: IsolationLevel) -> NetworkSection {
    NetworkSection {
        isolation_level: level,
        routing_mode: RoutingMode::Proxy,
        upstream_proxy_ref: Some("vault://proxy/eu-socks5h".to_owned()),
        strict_isolation: true,
        shared_asset_cache: true,
        disable_non_proxied_udp: true,
        preflight_check: true,
        ..NetworkSection::default()
    }
}

#[test]
fn probe_capabilities_runs_unprivileged_and_reports_honestly() {
    let live = probe_l3_isolation_capabilities();
    assert!(!live.os.is_empty());
    assert!(!live.arch.is_empty());
    assert_eq!(live.backend, backend_for_os(&live.os));
    assert!(!live.advisory_notes.is_empty());
    assert_eq!(
        live.supports_l3_container(),
        live.container_runtime_available.is_some()
    );

    if live.os == "macos" {
        assert_eq!(live.backend, L3IsolationBackend::MacOsNetworkExtension);
        assert!(!live.kernel_enforcement_ready);
        assert!(live.requires_privileged_helper);
        assert!(live.unprivileged_userns_available.is_none());
    }

    // Deterministic cross-platform matrix checks.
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
    assert!(macos.unprivileged_userns_available.is_none());
    assert!(macos.supports_l3_container());
    assert!(
        macos
            .advisory_notes
            .iter()
            .any(|note| note.contains("Network Extension"))
    );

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

    let linux_no_userns = probe_l3_isolation_capabilities_for_platform(
        "linux",
        "x86_64",
        Some(false),
        true,
        true,
        None,
    );
    assert!(!linux_no_userns.kernel_enforcement_ready);
    assert!(linux_no_userns.requires_privileged_helper);
    assert!(!linux_no_userns.supports_l3_container());

    let windows =
        probe_l3_isolation_capabilities_for_platform("windows", "x86_64", None, false, false, None);
    assert_eq!(windows.backend, L3IsolationBackend::WindowsWfp);
    assert!(!windows.kernel_enforcement_ready);
    assert!(windows.requires_privileged_helper);

    let unsupported =
        probe_l3_isolation_capabilities_for_platform("freebsd", "x86_64", None, false, false, None);
    assert_eq!(unsupported.backend, L3IsolationBackend::Unsupported);
    assert!(!unsupported.kernel_enforcement_ready);
    assert!(unsupported.requires_privileged_helper);
}

#[test]
fn generate_l3_plan_is_deterministic_and_enforces_fail_closed_invariants() {
    let network = hardened_proxy_network(IsolationLevel::L3Linux);
    let ipv4_proxy = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 18443);

    let plan_a = generate_l3_plan_for_backend(
        "staging-qa-01",
        &network,
        ipv4_proxy,
        L3IsolationBackend::LinuxNetNsNftables,
    )
    .unwrap();
    let plan_b = generate_l3_plan_for_backend(
        "staging-qa-01",
        &network,
        ipv4_proxy,
        L3IsolationBackend::LinuxNetNsNftables,
    )
    .unwrap();
    assert_eq!(plan_a, plan_b);
    assert_eq!(plan_a.backend, L3IsolationBackend::LinuxNetNsNftables);
    assert_eq!(plan_a.linux_nftables_table, "sahasra_staging_qa_01");

    // Verify Linux nftables fail-closed invariants.
    let nft = &plan_a.linux_nftables_ruleset;
    assert!(nft.contains("table inet sahasra_staging_qa_01"));
    assert!(nft.contains("type filter hook output priority 0; policy drop;"));
    assert!(nft.contains("ct state established,related accept"));
    assert!(nft.contains("udp dport 53 drop"));
    assert!(nft.contains("tcp dport 53 drop"));
    assert!(nft.contains("oifname \"lo\" ip daddr 127.0.0.1 tcp dport 18443 accept"));
    assert!(nft.contains("meta l4proto udp drop"));
    assert!(nft.contains("meta nfproto ipv6 drop"));
    assert!(nft.contains("oifname != \"lo\" drop"));

    // Verify unshare --net wrapper arguments.
    assert_eq!(
        plan_a.linux_unshare_args,
        vec!["--user", "--map-root-user", "--net", "--mount-proc", "--"]
    );

    // Verify macOS NEFilterDataProvider / pf anchor advisory & leak assertions.
    let mac = &plan_a.macos_advisory;
    assert_eq!(mac.network_extension_class, "NEFilterDataProvider");
    assert!(mac.requires_apple_entitlement);
    assert_eq!(mac.pf_anchor_name, "com.sahasra.enclave.staging_qa_01");
    assert!(mac.pf_anchor_rules.contains("port 53"));
    assert!(
        mac.pf_anchor_rules
            .contains("pass out quick on lo0 inet proto tcp to 127.0.0.1 port 18443 keep state")
    );
    assert!(mac.pf_anchor_rules.contains("block drop out all"));

    let assertion_ids: Vec<&str> = mac
        .leak_check_assertions
        .iter()
        .map(|item| item.id.as_str())
        .collect();
    assert!(assertion_ids.contains(&"dns_leak"));
    assert!(assertion_ids.contains(&"webrtc_non_proxied_udp"));
    assert!(assertion_ids.contains(&"ipv6_fallback"));
    assert!(assertion_ids.contains(&"direct_egress_bypass"));
    for assertion in &mac.leak_check_assertions {
        assert!(!assertion.description.is_empty());
        assert!(!assertion.expected_outcome.is_empty());
        assert!(!assertion.verification_command.is_empty());
    }
    assert!(plan_a.windows_wfp_advisory.is_some());

    // Verify IPv6 loopback proxy ruleset and host-default generate_l3_plan.
    let ipv6_proxy = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 19443);
    let host_plan = generate_l3_plan("ipv6_enclave", &network, ipv6_proxy).unwrap();
    assert_eq!(host_plan.backend, backend_for_os(std::env::consts::OS));
    assert!(
        host_plan
            .linux_nftables_ruleset
            .contains("oifname \"lo\" ip6 daddr ::1 tcp dport 19443 accept")
    );
    assert!(
        host_plan
            .linux_nftables_ruleset
            .contains("meta nfproto ipv4 drop")
    );
}

#[test]
fn generate_l3_plan_rejects_invalid_enclave_names_non_loopback_and_port_zero() {
    let network = hardened_proxy_network(IsolationLevel::L2);
    let valid_proxy = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 18080);

    let too_long = "a".repeat(64);
    let invalid_names = ["", "-leading-dash", "has space", "../escape", &too_long];
    for name in invalid_names {
        let err = generate_l3_plan(name, &network, valid_proxy).unwrap_err();
        assert!(
            matches!(err, SahasraError::InvalidConfig(_)),
            "expected InvalidConfig for enclave name `{name}`, got {err:?}"
        );
    }

    let invalid_addrs = [
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)), 8080),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 8080),
        SocketAddr::new(
            IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1)),
            8080,
        ),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 0),
    ];
    for addr in invalid_addrs {
        let err = generate_l3_plan("valid-enclave", &network, addr).unwrap_err();
        assert!(
            matches!(err, SahasraError::InvalidConfig(_)),
            "expected InvalidConfig for proxy addr `{addr}`, got {err:?}"
        );
    }
}

#[test]
fn preflight_enforces_platform_isolation_tiers_without_silent_downgrade() {
    let proxy_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 18080);

    // macOS MUST honestly fail L3Linux (no silent downgrade).
    let l3_linux_net = hardened_proxy_network(IsolationLevel::L3Linux);
    let macos_l3 = verify_enclave_network_preflight_for_platform(
        &l3_linux_net,
        Some(proxy_addr),
        "macos",
        "aarch64",
    );
    assert!(!macos_l3.is_ok());
    assert_eq!(
        macos_l3.item("host_isolation_level").unwrap().status,
        PreflightCheckStatus::Fail
    );
    assert!(matches!(
        macos_l3.into_result(),
        Err(SahasraError::InvalidConfig(_))
    ));

    // Linux accepts L3Linux with valid config and bound loopback proxy.
    let linux_l3 = verify_enclave_network_preflight_for_platform(
        &l3_linux_net,
        Some(proxy_addr),
        "linux",
        "x86_64",
    );
    assert!(linux_l3.is_ok());
    assert_eq!(
        linux_l3.item("strict_isolation_cache").unwrap().status,
        PreflightCheckStatus::Pass
    );
    assert!(linux_l3.into_result().is_ok());

    // macOS accepts L3Container and L2 with valid hardened settings.
    let l3_container_net = hardened_proxy_network(IsolationLevel::L3Container);
    let macos_container = verify_enclave_network_preflight_for_platform(
        &l3_container_net,
        Some(proxy_addr),
        "macos",
        "aarch64",
    );
    assert!(macos_container.is_ok());

    let l2_net = hardened_proxy_network(IsolationLevel::L2);
    let macos_l2 = verify_enclave_network_preflight_for_platform(
        &l2_net,
        Some(proxy_addr),
        "macos",
        "aarch64",
    );
    assert!(macos_l2.is_ok());

    // L1 Direct without loopback proxy warns rather than fails.
    let l1_direct = NetworkSection::default();
    let l1_report =
        verify_enclave_network_preflight_for_platform(&l1_direct, None, "macos", "aarch64");
    assert!(l1_report.is_ok());
    assert_eq!(
        l1_report.item("loopback_proxy_addr").unwrap().status,
        PreflightCheckStatus::Warn
    );
}

#[test]
fn preflight_enforces_webrtc_udp_and_remote_dns_safety() {
    let proxy_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 18080);

    // WebRTC non-proxied UDP: fail at L2+, warn at L1 Direct.
    let mut l2_udp_leaking = hardened_proxy_network(IsolationLevel::L2);
    l2_udp_leaking.disable_non_proxied_udp = false;
    let udp_fail = verify_enclave_network_preflight_for_platform(
        &l2_udp_leaking,
        Some(proxy_addr),
        "linux",
        "x86_64",
    );
    assert!(!udp_fail.is_ok());
    assert_eq!(
        udp_fail.item("webrtc_non_proxied_udp").unwrap().status,
        PreflightCheckStatus::Fail
    );

    let l1_udp_open = NetworkSection {
        disable_non_proxied_udp: false,
        ..NetworkSection::default()
    };
    let udp_warn = verify_enclave_network_preflight_for_platform(
        &l1_udp_open,
        Some(proxy_addr),
        "linux",
        "x86_64",
    );
    assert!(udp_warn.is_ok());
    assert_eq!(
        udp_warn.item("webrtc_non_proxied_udp").unwrap().status,
        PreflightCheckStatus::Warn
    );

    // Remote DNS safety: reject plaintext credentials and local-DNS socks5:// without leaking secret.
    let mut plaintext_ref = hardened_proxy_network(IsolationLevel::L2);
    let leaked_secret = "s3cr3t-upstream-pass-999";
    plaintext_ref.upstream_proxy_ref =
        Some(format!("http://user:{leaked_secret}@proxy.local:8080"));
    let plaintext_report = verify_enclave_network_preflight_for_platform(
        &plaintext_ref,
        Some(proxy_addr),
        "linux",
        "x86_64",
    );
    assert!(!plaintext_report.is_ok());
    assert_eq!(
        plaintext_report.item("remote_dns_safety").unwrap().status,
        PreflightCheckStatus::Fail
    );
    assert_eq!(
        plaintext_report
            .item("fail_closed_enforcement")
            .unwrap()
            .status,
        PreflightCheckStatus::Fail
    );
    let report_json = serde_json::to_string(&plaintext_report).unwrap();
    assert!(!report_json.contains(leaked_secret));

    let mut socks5_local = hardened_proxy_network(IsolationLevel::L2);
    socks5_local.upstream_proxy_ref = Some("socks5://10.0.0.5:1080".to_owned());
    let socks5_report = verify_enclave_network_preflight_for_platform(
        &socks5_local,
        Some(proxy_addr),
        "linux",
        "x86_64",
    );
    assert!(!socks5_report.is_ok());
    assert_eq!(
        socks5_report.item("remote_dns_safety").unwrap().status,
        PreflightCheckStatus::Fail
    );
}

#[test]
fn preflight_enforces_fail_closed_proxy_mode_requirements() {
    let proxy_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 18080);

    // Proxy mode missing upstream_proxy_ref must fail closed.
    let mut missing_upstream = hardened_proxy_network(IsolationLevel::L2);
    missing_upstream.upstream_proxy_ref = None;
    let missing_up_report = verify_enclave_network_preflight_for_platform(
        &missing_upstream,
        Some(proxy_addr),
        "linux",
        "x86_64",
    );
    assert!(!missing_up_report.is_ok());
    assert_eq!(
        missing_up_report
            .item("fail_closed_enforcement")
            .unwrap()
            .status,
        PreflightCheckStatus::Fail
    );

    // Proxy mode missing loopback_proxy_addr must fail loopback, remote DNS, and fail-closed checks.
    let missing_loopback = verify_enclave_network_preflight_for_platform(
        &hardened_proxy_network(IsolationLevel::L2),
        None,
        "linux",
        "x86_64",
    );
    assert!(!missing_loopback.is_ok());
    assert_eq!(
        missing_loopback.item("loopback_proxy_addr").unwrap().status,
        PreflightCheckStatus::Fail
    );
    assert_eq!(
        missing_loopback.item("remote_dns_safety").unwrap().status,
        PreflightCheckStatus::Fail
    );
    assert_eq!(
        missing_loopback
            .item("fail_closed_enforcement")
            .unwrap()
            .status,
        PreflightCheckStatus::Fail
    );
}

#[tokio::test]
async fn live_loopback_proxy_integrates_with_preflight_and_l3_plan() {
    let mut network = hardened_proxy_network(IsolationLevel::L2);
    network.allow_domains = vec!["*.example.org".to_owned()];

    let server =
        LoopbackProxyServer::bind(LoopbackProxyConfig::new("live-enclave", network.clone()))
            .await
            .unwrap();
    let local_addr = server.local_addr();
    assert!(local_addr.ip().is_loopback());
    assert_ne!(local_addr.port(), 0);

    let report = verify_enclave_network_preflight(&network, Some(local_addr));
    assert!(
        report.is_ok(),
        "expected live L2 proxy preflight to pass, failures: {:?}",
        report.failures()
    );
    assert!(report.warnings().is_empty());
    assert!(report.into_result().is_ok());

    let plan = generate_l3_plan("live-enclave", &network, local_addr).unwrap();
    assert_eq!(plan.loopback_proxy_addr, local_addr);
    let expected_nft_allow = format!(
        "oifname \"lo\" ip daddr {} tcp dport {} accept",
        local_addr.ip(),
        local_addr.port()
    );
    let expected_pf_allow = format!(
        "pass out quick on lo0 inet proto tcp to {} port {} keep state",
        local_addr.ip(),
        local_addr.port()
    );
    assert!(plan.linux_nftables_ruleset.contains(&expected_nft_allow));
    assert!(
        plan.macos_advisory
            .pf_anchor_rules
            .contains(&expected_pf_allow)
    );

    let stats = server.shutdown().await.unwrap();
    assert_eq!(stats.active_tunnels, 0);
}
