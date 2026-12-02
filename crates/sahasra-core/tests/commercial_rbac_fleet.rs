//! End-to-end integration tests exercising Sahasra's commercial license keyring,
//! offline persistence, Team RBAC auth/policy hooks, and Cloud Hybrid fleet scheduler
//! exclusively through top-level `sahasra_core::*` re-exports.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration, Utc};
use ed25519_dalek::{SigningKey, VerifyingKey};
use sahasra_core::{
    ApiTokenRecord, AuthContext, AuthProvider, BearerTokenAuthProvider, BrowserEngine,
    CallerSource, CloudNodeHealth, CloudNodeSpec, CloudOverflowScheduler, CommercialFeature,
    DEFAULT_LICENSE_KEY_ID, DEFAULT_LICENSE_VERIFYING_KEY_BYTES, DefaultPolicyHook, Edition,
    EnclaveConfig, EnclavePolicyMode, EntitlementGate, ErrorCode, FleetPlacementDecision,
    FleetSnapshot, LICENSE_TEXT_PREFIX, LicenseClaims, LicenseKeyRing, MAX_LICENSE_FILE_BYTES,
    OverflowMode, OverflowScheduler, OverflowTarget, PlacementRequest, PolicyAction,
    PolicyDecision, PolicyEnforcementHook, RbacPermission, RbacPolicyHook, RbacRole, SignedLicense,
    ct_eq, load_license_file, required_permission_for_action, resolve_highest_role,
    save_license_file, sha256_bytes, sha256_hex, try_resolve_highest_role,
};

struct NoopWake;

impl Wake for NoopWake {
    fn wake(self: Arc<Self>) {}
}

fn poll_ready<F: Future>(future: F) -> F::Output {
    let waker = Waker::from(Arc::new(NoopWake));
    let mut cx = Context::from_waker(&waker);
    let mut pinned = pin!(future);
    match pinned.as_mut().poll(&mut cx) {
        Poll::Ready(out) => out,
        Poll::Pending => panic!("expected zero-IO future to resolve immediately"),
    }
}

struct TempTestDir {
    path: PathBuf,
}

impl TempTestDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("sahasra-int-test-{}", uuid::Uuid::new_v4()));
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn signing_key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn make_claims(
    license_id: &str,
    edition: Edition,
    holder: &str,
    seats: u32,
    now: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
) -> LicenseClaims {
    LicenseClaims {
        license_id: license_id.to_owned(),
        edition,
        holder: holder.to_owned(),
        seats,
        issued_at: now - Duration::minutes(5),
        expires_at,
        allowed_features: Vec::new(),
        major_version_cap: None,
    }
}

fn make_cloud_node(
    node_id: &str,
    region: &str,
    ram_mb: (u64, u64),
    hands: (u32, u32),
    health: CloudNodeHealth,
    timestamp: DateTime<Utc>,
) -> CloudNodeSpec {
    CloudNodeSpec {
        node_id: node_id.to_owned(),
        region: region.to_owned(),
        endpoint_url: format!("https://{node_id}.{region}.cloud.sahasra.internal:8443"),
        total_ram_mb: ram_mb.0,
        used_ram_mb: ram_mb.1,
        active_hands: hands.0,
        max_hands: hands.1,
        supported_engines: vec![BrowserEngine::Chromium],
        health,
        labels: BTreeMap::from([("pool".to_owned(), "elastic".to_owned())]),
        last_heartbeat_at: timestamp,
    }
}

fn issue_and_verify_gate(
    temp_dir: &TempTestDir,
    file_name: &str,
    key_id: &str,
    sk: &SigningKey,
    ring: &LicenseKeyRing,
    claims: &LicenseClaims,
    now: DateTime<Utc>,
) -> EntitlementGate {
    let signed = SignedLicense::sign_with_key(claims, sk, key_id).unwrap();
    let license_path = temp_dir.path().join("licenses").join(file_name);
    save_license_file(&license_path, &signed).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&license_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let loaded = load_license_file(&license_path).unwrap();
    assert_eq!(loaded, signed);
    assert!(loaded.to_license_text().starts_with(LICENSE_TEXT_PREFIX));

    let verified = ring.verify_signed(&loaded, now).unwrap();
    assert_eq!(verified, *claims);
    EntitlementGate::from_verified_claims(verified)
}

fn build_sample_team_provider(now: DateTime<Utc>) -> BearerTokenAuthProvider {
    BearerTokenAuthProvider::team_strict(vec![
        ApiTokenRecord::from_plaintext_token(
            "tok_viewer",
            "viewer@example.com",
            RbacRole::Viewer,
            "shs_team_viewer_secret_v1",
            vec!["qa".to_owned()],
            now - Duration::hours(1),
            Some(now + Duration::hours(4)),
        ),
        ApiTokenRecord::from_plaintext_token(
            "tok_operator",
            "operator@example.com",
            RbacRole::Operator,
            "shs_team_operator_secret_v1",
            Vec::new(),
            now - Duration::hours(1),
            None,
        ),
        ApiTokenRecord::from_plaintext_token(
            "tok_admin",
            "admin@example.com",
            RbacRole::Admin,
            "shs_team_admin_secret_v1",
            Vec::new(),
            now - Duration::hours(1),
            None,
        ),
        ApiTokenRecord::from_plaintext_token(
            "tok_expired",
            "expired@example.com",
            RbacRole::Operator,
            "shs_team_expired_secret_v1",
            Vec::new(),
            now - Duration::hours(2),
            Some(now - Duration::seconds(1)),
        ),
    ])
}

fn register_multi_region_fleet(scheduler: &CloudOverflowScheduler, now: DateTime<Utc>) {
    let nodes = [
        // Degraded in preferred region (must lose to Healthy even in non-preferred region)
        make_cloud_node(
            "node-us-degraded",
            "us-east-1",
            (16_384, 0),
            (0, 16),
            CloudNodeHealth::Degraded,
            now,
        ),
        // Draining and Offline nodes must be ignored
        make_cloud_node(
            "node-us-draining",
            "us-east-1",
            (16_384, 0),
            (0, 16),
            CloudNodeHealth::Draining,
            now,
        ),
        make_cloud_node(
            "node-us-offline",
            "us-east-1",
            (16_384, 0),
            (0, 16),
            CloudNodeHealth::Offline,
            now,
        ),
        // Healthy in non-preferred region with very low utilization
        make_cloud_node(
            "node-eu-idle",
            "eu-west-1",
            (16_384, 1_024),
            (1, 16),
            CloudNodeHealth::Healthy,
            now,
        ),
        // Two Healthy nodes in preferred region with identical utilization -> lexicographical tie-break
        make_cloud_node(
            "node-us-b",
            "us-east-1",
            (16_384, 4_096),
            (2, 16),
            CloudNodeHealth::Healthy,
            now,
        ),
        make_cloud_node(
            "node-us-a",
            "us-east-1",
            (16_384, 4_096),
            (2, 16),
            CloudNodeHealth::Healthy,
            now,
        ),
    ];
    for node in nodes {
        scheduler.register_node(node).unwrap();
    }
}

#[test]
fn license_keyring_rotation_persistence_and_untrusted_rejection() {
    let temp_dir = TempTestDir::new();
    let now = Utc::now();

    let default_vk = VerifyingKey::from_bytes(&DEFAULT_LICENSE_VERIFYING_KEY_BYTES).unwrap();
    let default_ring = LicenseKeyRing::with_default_key();
    assert_eq!(
        default_ring.get_key(DEFAULT_LICENSE_KEY_ID),
        Some(&default_vk)
    );

    let sk_2026 = signing_key(11);
    let sk_2027 = signing_key(22);
    let sk_rogue = signing_key(99);

    let mut ring = LicenseKeyRing::with_default_key();
    ring.register_key("team-2026", sk_2026.verifying_key())
        .unwrap();
    let vk_2027_b64 = URL_SAFE_NO_PAD.encode(sk_2027.verifying_key().to_bytes());
    ring.register_key_b64("team-2027", &vk_2027_b64).unwrap();
    assert_eq!(ring.len(), 3);

    let claims_2026 = make_claims(
        "lic_team_2026",
        Edition::Team,
        "acme-team@example.com",
        25,
        now,
        Some(now + Duration::days(365)),
    );
    let gate_2026 = issue_and_verify_gate(
        &temp_dir,
        "team-2026.lic",
        "team-2026",
        &sk_2026,
        &ring,
        &claims_2026,
        now,
    );
    assert_eq!(gate_2026.edition(), Edition::Team);
    assert!(gate_2026.require(CommercialFeature::RbacIsolation).is_ok());
    assert_eq!(
        gate_2026
            .require(CommercialFeature::CloudHandPoolOverflow)
            .unwrap_err()
            .code(),
        ErrorCode::LicenseRequired
    );

    let claims_2027 = make_claims(
        "lic_team_2027",
        Edition::Team,
        "acme-team@example.com",
        50,
        now,
        Some(now + Duration::days(730)),
    );
    let signed_2027 = SignedLicense::sign_with_key(&claims_2027, &sk_2027, "team-2027").unwrap();
    assert_eq!(
        ring.verify_text(&signed_2027.to_license_text(), now)
            .unwrap(),
        claims_2027
    );

    let rogue_lic = SignedLicense::sign_with_key(&claims_2026, &sk_rogue, "untrusted-k").unwrap();
    assert_eq!(
        ring.verify_signed(&rogue_lic, now).unwrap_err().code(),
        ErrorCode::InvalidLicense
    );
    let forged_default =
        SignedLicense::sign_with_key(&claims_2026, &sk_rogue, DEFAULT_LICENSE_KEY_ID).unwrap();
    assert_eq!(
        ring.verify_signed(&forged_default, now).unwrap_err().code(),
        ErrorCode::InvalidLicense
    );

    assert!(ring.remove_key("team-2026").is_some());
    let loaded_2026 = load_license_file(&temp_dir.path().join("licenses/team-2026.lic")).unwrap();
    assert_eq!(
        ring.verify_signed(&loaded_2026, now).unwrap_err().code(),
        ErrorCode::InvalidLicense
    );
    assert_eq!(ring.verify_signed(&signed_2027, now).unwrap(), claims_2027);

    let oversized_path = temp_dir.path().join("oversized.lic");
    let oversized_len = usize::try_from(MAX_LICENSE_FILE_BYTES).unwrap() + 1;
    fs::write(&oversized_path, vec![b'X'; oversized_len]).unwrap();
    assert_eq!(
        load_license_file(&oversized_path).unwrap_err().code(),
        ErrorCode::InvalidLicense
    );
}

#[test]
fn team_edition_license_and_bearer_token_authentication_flow() {
    let temp_dir = TempTestDir::new();
    let now = Utc::now();
    let sk = signing_key(33);
    let mut ring = LicenseKeyRing::new();
    ring.register_key("team-k1", sk.verifying_key()).unwrap();

    let claims = make_claims(
        "lic_team_auth",
        Edition::Team,
        "secops@example.com",
        10,
        now,
        Some(now + Duration::days(90)),
    );
    let gate = issue_and_verify_gate(&temp_dir, "team.lic", "team-k1", &sk, &ring, &claims, now);
    assert!(gate.check(CommercialFeature::RbacIsolation).allowed);
    assert!(!gate.check(CommercialFeature::CloudHandPoolOverflow).allowed);

    // Community fallback when BearerTokenAuthProvider has no tokens
    let fallback_provider = BearerTokenAuthProvider::community_fallback();
    let local_ctx = poll_ready(fallback_provider.authenticate(None)).unwrap();
    assert_eq!(local_ctx.edition, Edition::Community);
    assert_eq!(local_ctx.highest_role(), RbacRole::Owner);

    // Authenticate Viewer, Operator, Admin via raw & Bearer prefix
    let provider = build_sample_team_provider(now);
    let viewer_ctx = poll_ready(provider.authenticate(Some("shs_team_viewer_secret_v1"))).unwrap();
    let operator_ctx =
        poll_ready(provider.authenticate(Some("Bearer shs_team_operator_secret_v1"))).unwrap();
    let admin_ctx =
        poll_ready(provider.authenticate(Some("bearer shs_team_admin_secret_v1"))).unwrap();

    assert_eq!(viewer_ctx.edition, Edition::Team);
    assert_eq!(viewer_ctx.highest_role(), RbacRole::Viewer);
    assert_eq!(operator_ctx.highest_role(), RbacRole::Operator);
    assert_eq!(admin_ctx.highest_role(), RbacRole::Admin);

    // Reject missing, empty, wrong, expired, and dynamically revoked tokens
    for bad in [
        None,
        Some(""),
        Some("Bearer wrong"),
        Some("shs_team_expired_secret_v1"),
        Some("raw-unknown"),
    ] {
        assert_eq!(
            provider.authenticate_at(bad, now).unwrap_err().code(),
            ErrorCode::PolicyDenied
        );
    }
    assert!(provider.revoke_token("tok_admin"));
    assert_eq!(
        provider
            .authenticate_at(Some("Bearer shs_team_admin_secret_v1"), now)
            .unwrap_err()
            .code(),
        ErrorCode::PolicyDenied
    );
}

#[test]
fn team_edition_rbac_policy_hook_and_multi_cursor_delegation() {
    let now = Utc::now();
    let provider = build_sample_team_provider(now);
    let viewer_ctx = poll_ready(provider.authenticate(Some("shs_team_viewer_secret_v1"))).unwrap();
    let operator_ctx =
        poll_ready(provider.authenticate(Some("Bearer shs_team_operator_secret_v1"))).unwrap();

    let hook = RbacPolicyHook::new(DefaultPolicyHook);
    assert_eq!(
        required_permission_for_action(&PolicyAction::ListEnclave),
        RbacPermission::ReadEnclaves
    );
    assert_eq!(
        required_permission_for_action(&PolicyAction::CreateHand),
        RbacPermission::ManageHands
    );
    assert_eq!(
        required_permission_for_action(&PolicyAction::Takeover),
        RbacPermission::TakeoverHand
    );

    // Autonomous enclave: Viewer read-only, Operator gated by allow_multi_cursor
    let mut qa = EnclaveConfig::default_for("qa");
    qa.policy.allow_multi_cursor = false;

    assert_eq!(
        poll_ready(hook.evaluate(
            &viewer_ctx,
            CallerSource::HumanLocal,
            &qa,
            &PolicyAction::ListEnclave,
        ))
        .unwrap(),
        PolicyDecision::Allow
    );
    assert_eq!(
        poll_ready(hook.evaluate(
            &viewer_ctx,
            CallerSource::HumanLocal,
            &qa,
            &PolicyAction::CreateHand,
        ))
        .unwrap_err()
        .code(),
        ErrorCode::PolicyDenied
    );
    assert!(matches!(
        poll_ready(hook.evaluate(
            &operator_ctx,
            CallerSource::HumanLocal,
            &qa,
            &PolicyAction::MultiCursorSync,
        ))
        .unwrap(),
        PolicyDecision::Deny { .. }
    ));
    qa.policy.allow_multi_cursor = true;
    assert_eq!(
        poll_ready(hook.evaluate(
            &operator_ctx,
            CallerSource::HumanLocal,
            &qa,
            &PolicyAction::MultiCursorSync,
        ))
        .unwrap(),
        PolicyDecision::Allow
    );
}

#[test]
fn team_edition_rbac_delegates_human_only_and_supervised_policies() {
    let now = Utc::now();
    let provider = build_sample_team_provider(now);
    let viewer_ctx = poll_ready(provider.authenticate(Some("shs_team_viewer_secret_v1"))).unwrap();
    let operator_ctx =
        poll_ready(provider.authenticate(Some("Bearer shs_team_operator_secret_v1"))).unwrap();
    let admin_ctx =
        poll_ready(provider.authenticate(Some("Bearer shs_team_admin_secret_v1"))).unwrap();
    let hook = RbacPolicyHook::new(DefaultPolicyHook);

    // human_only enclave: invisible and denied to MCP even for Admin
    let mut human_only = EnclaveConfig::default_for("vault-bank");
    human_only.policy.mode = EnclavePolicyMode::HumanOnly;
    assert!(!hook.is_enclave_visible(CallerSource::McpAgent, &human_only));
    assert!(hook.is_enclave_visible(CallerSource::HumanLocal, &human_only));
    assert_eq!(
        poll_ready(hook.enforce(
            &admin_ctx,
            CallerSource::McpAgent,
            &human_only,
            &PolicyAction::CreateHand,
        ))
        .unwrap_err()
        .code(),
        ErrorCode::PolicyDenied
    );

    // supervised enclave: Operator triggers RequireApproval; Viewer blocked by RBAC first
    let mut supervised = EnclaveConfig::default_for("prod-billing");
    supervised.policy.mode = EnclavePolicyMode::Supervised;
    supervised.policy.pause_on_urls = vec!["*/billing*".to_owned()];
    supervised.policy.pause_on_actions = vec!["wire_transfer".to_owned()];

    let billing_nav = PolicyAction::Navigate {
        url: "https://erp.example.com/org/billing/payouts".to_owned(),
    };
    assert!(matches!(
        poll_ready(hook.evaluate(
            &operator_ctx,
            CallerSource::McpAgent,
            &supervised,
            &billing_nav,
        ))
        .unwrap(),
        PolicyDecision::RequireApproval { .. }
    ));
    assert_eq!(
        poll_ready(hook.evaluate(
            &viewer_ctx,
            CallerSource::McpAgent,
            &supervised,
            &billing_nav,
        ))
        .unwrap_err()
        .code(),
        ErrorCode::PolicyDenied
    );
}

#[test]
fn cloud_hybrid_license_overflow_ranking_and_heartbeat_failover() {
    let temp_dir = TempTestDir::new();
    let now = Utc::now();
    let sk = signing_key(44);
    let mut ring = LicenseKeyRing::new();
    ring.register_key("cloud-2026", sk.verifying_key()).unwrap();

    let cloud_claims = make_claims(
        "lic_cloud_hybrid",
        Edition::CloudHybrid,
        "fleet-ops@example.com",
        100,
        now,
        Some(now + Duration::days(180)),
    );
    let cloud_gate = issue_and_verify_gate(
        &temp_dir,
        "cloud.lic",
        "cloud-2026",
        &sk,
        &ring,
        &cloud_claims,
        now,
    );
    assert!(
        cloud_gate
            .require(CommercialFeature::CloudHandPoolOverflow)
            .is_ok()
    );

    let scheduler = CloudOverflowScheduler::new().with_preferred_region("us-east-1");
    register_multi_region_fleet(&scheduler, now);

    let snap: FleetSnapshot = scheduler.snapshot(OverflowMode::CloudOnPressure);
    assert_eq!(snap.total_nodes, 6);
    assert_eq!(snap.healthy_nodes, 3);
    assert_eq!(snap.total_active_hands, 5);

    // Local pressure overflows deterministically: Healthy > preferred region > lowest util > lex node_id
    let pressured = PlacementRequest {
        enclave: "research".to_owned(),
        estimated_ram_mb: 512,
        current_ram_mb: 1_800,
        max_ram_mb: 2_048,
        mode: OverflowMode::CloudOnPressure,
    };
    let first: FleetPlacementDecision = scheduler
        .plan_placement(&cloud_gate, &pressured, Some("us-east-1"))
        .unwrap();
    assert_eq!(first.target, OverflowTarget::Cloud);
    assert_eq!(first.selected_node_id.as_deref(), Some("node-us-a"));
    assert_eq!(
        first.selected_endpoint.as_deref(),
        Some("https://node-us-a.us-east-1.cloud.sahasra.internal:8443")
    );
    assert_eq!(
        poll_ready(scheduler.schedule(&cloud_gate, &pressured)).unwrap(),
        first.target
    );

    // Heartbeat raises load on node-us-a -> shifts deterministically to node-us-b
    let hb_time = now + Duration::seconds(15);
    scheduler
        .heartbeat_node("node-us-a", 12_288, 12, CloudNodeHealth::Healthy, hb_time)
        .unwrap();
    let second = scheduler
        .plan_placement(&cloud_gate, &pressured, Some("us-east-1"))
        .unwrap();
    assert_eq!(second.selected_node_id.as_deref(), Some("node-us-b"));

    // Heartbeat drains both preferred-region healthy nodes -> Healthy node-eu-idle beats Degraded node-us-degraded
    scheduler
        .heartbeat_node("node-us-a", 12_288, 12, CloudNodeHealth::Draining, hb_time)
        .unwrap();
    scheduler
        .heartbeat_node("node-us-b", 4_096, 2, CloudNodeHealth::Draining, hb_time)
        .unwrap();
    let third = scheduler
        .plan_placement(&cloud_gate, &pressured, Some("us-east-1"))
        .unwrap();
    assert_eq!(third.selected_node_id.as_deref(), Some("node-eu-idle"));
    assert_eq!(
        poll_ready(scheduler.schedule(&cloud_gate, &pressured)).unwrap(),
        third.target
    );
}

#[test]
fn cloud_hybrid_cloud_only_and_community_local_budget_semantics() {
    let now = Utc::now();
    let community_gate = EntitlementGate::community();
    let team_gate = EntitlementGate::from_verified_claims(make_claims(
        "lic_team_only",
        Edition::Team,
        "team@example.com",
        5,
        now,
        None,
    ));
    let cloud_gate = EntitlementGate::from_verified_claims(make_claims(
        "lic_cloud_only",
        Edition::CloudHybrid,
        "ops@example.com",
        50,
        now,
        None,
    ));

    let scheduler = CloudOverflowScheduler::new().with_preferred_region("eu-west-1");

    // CloudOnPressure stays Local when local budget permits (even on Community)
    let fits_local = PlacementRequest {
        enclave: "local-dev".to_owned(),
        estimated_ram_mb: 512,
        current_ram_mb: 1_024,
        max_ram_mb: 2_048,
        mode: OverflowMode::CloudOnPressure,
    };
    let local_plan = scheduler
        .plan_placement(&community_gate, &fits_local, Some("eu-west-1"))
        .unwrap();
    assert_eq!(local_plan.target, OverflowTarget::Local);
    assert!(local_plan.selected_node_id.is_none());
    assert_eq!(
        poll_ready(scheduler.schedule(&community_gate, &fits_local)).unwrap(),
        local_plan.target
    );

    // CloudOnly rejects Community & Team with LicenseRequired
    let cloud_only_req = PlacementRequest {
        enclave: "burst-crawl".to_owned(),
        estimated_ram_mb: 512,
        current_ram_mb: 256,
        max_ram_mb: 2_048,
        mode: OverflowMode::CloudOnly,
    };
    for denied in [&community_gate, &team_gate] {
        assert_eq!(
            scheduler
                .plan_placement(denied, &cloud_only_req, Some("eu-west-1"))
                .unwrap_err()
                .code(),
            ErrorCode::LicenseRequired
        );
        assert_eq!(
            poll_ready(scheduler.schedule(denied, &cloud_only_req))
                .unwrap_err()
                .code(),
            ErrorCode::LicenseRequired
        );
    }

    // CloudOnly rejects empty fleet with InvalidConfig
    assert_eq!(
        scheduler
            .plan_placement(&cloud_gate, &cloud_only_req, Some("eu-west-1"))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidConfig
    );
    assert_eq!(
        poll_ready(scheduler.schedule(&cloud_gate, &cloud_only_req))
            .unwrap_err()
            .code(),
        ErrorCode::InvalidConfig
    );
}

#[test]
fn cloud_hybrid_cloud_only_rejects_full_fleet_and_recovers_on_heartbeat() {
    let now = Utc::now();
    let cloud_gate = EntitlementGate::from_verified_claims(make_claims(
        "lic_cloud_recovery",
        Edition::CloudHybrid,
        "ops@example.com",
        50,
        now,
        None,
    ));
    let scheduler = CloudOverflowScheduler::new().with_preferred_region("eu-west-1");
    let cloud_only_req = PlacementRequest {
        enclave: "burst-crawl".to_owned(),
        estimated_ram_mb: 512,
        current_ram_mb: 256,
        max_ram_mb: 2_048,
        mode: OverflowMode::CloudOnly,
    };

    // CloudOnly rejects full fleet with RamBudgetExceeded, then succeeds after heartbeat frees RAM
    scheduler
        .register_node(make_cloud_node(
            "node-eu-1",
            "eu-west-1",
            (4_096, 4_096),
            (8, 8),
            CloudNodeHealth::Healthy,
            now,
        ))
        .unwrap();
    assert_eq!(
        scheduler
            .plan_placement(&cloud_gate, &cloud_only_req, Some("eu-west-1"))
            .unwrap_err()
            .code(),
        ErrorCode::RamBudgetExceeded
    );
    assert_eq!(
        poll_ready(scheduler.schedule(&cloud_gate, &cloud_only_req))
            .unwrap_err()
            .code(),
        ErrorCode::RamBudgetExceeded
    );

    scheduler
        .heartbeat_node(
            "node-eu-1",
            1_024,
            2,
            CloudNodeHealth::Healthy,
            now + Duration::seconds(10),
        )
        .unwrap();
    let placed = scheduler
        .plan_placement(&cloud_gate, &cloud_only_req, Some("eu-west-1"))
        .unwrap();
    assert_eq!(placed.target, OverflowTarget::Cloud);
    assert_eq!(placed.selected_node_id.as_deref(), Some("node-eu-1"));
    assert_eq!(
        poll_ready(scheduler.schedule(&cloud_gate, &cloud_only_req)).unwrap(),
        placed.target
    );
}

#[test]
fn pure_rust_sha256_ct_eq_role_resolution_and_token_secret_hygiene() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let abc_bytes = sha256_bytes(b"abc");
    assert_eq!(abc_bytes[0], 0xba);
    assert_eq!(abc_bytes[31], 0xad);

    assert!(ct_eq(b"digest-equal", b"digest-equal"));
    assert!(!ct_eq(b"digest-equal", b"digest-equaL"));
    assert!(!ct_eq(b"short", b"longer"));

    let mixed_auth = AuthContext {
        principal: "lead@example.com".to_owned(),
        roles: vec![
            "unknown-role".to_owned(),
            " viewer ".to_owned(),
            "ADMIN".to_owned(),
            "operator".to_owned(),
        ],
        edition: Edition::Team,
    };
    assert_eq!(try_resolve_highest_role(&mixed_auth), Some(RbacRole::Admin));
    assert_eq!(resolve_highest_role(&mixed_auth), RbacRole::Admin);
    assert_eq!(mixed_auth.highest_role(), RbacRole::Admin);

    let empty_auth = AuthContext {
        principal: "guest".to_owned(),
        roles: Vec::new(),
        edition: Edition::Team,
    };
    assert_eq!(try_resolve_highest_role(&empty_auth), None);
    assert_eq!(resolve_highest_role(&empty_auth), RbacRole::Viewer);
    assert_eq!(empty_auth.highest_role(), RbacRole::Viewer);

    let plaintext_secret = "shs_live_never_serialize_me_0123456789abcdef";
    let now = Utc::now();
    let record = ApiTokenRecord::from_plaintext_token(
        "tok_hygiene",
        "ci-bot@example.com",
        RbacRole::Operator,
        plaintext_secret,
        vec!["staging".to_owned()],
        now,
        Some(now + Duration::hours(12)),
    );

    assert_eq!(
        record.token_sha256_hex,
        sha256_hex(plaintext_secret.as_bytes())
    );
    assert!(record.matches_plaintext(plaintext_secret));
    assert!(!record.matches_plaintext("shs_live_wrong_secret"));
    assert!(record.allows_enclave("staging"));
    assert!(!record.allows_enclave("production"));
    assert!(record.is_active_at(now));
    assert!(record.is_expired_at(now + Duration::hours(12)));

    let serialized = serde_json::to_string(&record).unwrap();
    assert!(!serialized.contains(plaintext_secret));
    assert!(serialized.contains(&record.token_sha256_hex));
    assert!(!format!("{record:?}").contains(plaintext_secret));

    let deserialized: ApiTokenRecord = serde_json::from_str(&serialized).unwrap();
    assert_eq!(deserialized, record);
    assert!(deserialized.matches_plaintext(plaintext_secret));
}
