//! Cloud Hybrid fleet registry, node health telemetry, and deterministic overflow placement.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::commercial::{CommercialFeature, EntitlementGate};
use crate::domain::BrowserEngine;
use crate::error::SahasraError;
use crate::ext::{OverflowMode, OverflowScheduler, OverflowTarget, PlacementRequest};

/// Health and schedulability status of a remote Cloud Hybrid worker node.
///
/// Ordered from healthiest to least available (`Healthy < Degraded < Draining < Offline`)
/// so placement selection naturally prioritizes healthier nodes.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum CloudNodeHealth {
    /// Node is healthy and accepting new Hands normally.
    #[default]
    Healthy,
    /// Node is experiencing elevated latency or partial issues, but can still accept Hands.
    Degraded,
    /// Node is draining existing Hands and refuses new placements.
    Draining,
    /// Node is unreachable or shut down and refuses new placements.
    Offline,
}

impl CloudNodeHealth {
    /// Returns the canonical `snake_case` identifier of this health state.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Degraded => "degraded",
            Self::Draining => "draining",
            Self::Offline => "offline",
        }
    }

    /// Returns `true` when this node health state permits scheduling new Hands.
    pub const fn is_schedulable(self) -> bool {
        matches!(self, Self::Healthy | Self::Degraded)
    }
}

impl fmt::Display for CloudNodeHealth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Capacity, telemetry, and routing metadata for a registered Cloud Hybrid worker node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudNodeSpec {
    pub node_id: String,
    pub region: String,
    pub endpoint_url: String,
    pub total_ram_mb: u64,
    pub used_ram_mb: u64,
    pub active_hands: u32,
    pub max_hands: u32,
    #[serde(default)]
    pub supported_engines: Vec<BrowserEngine>,
    #[serde(default)]
    pub health: CloudNodeHealth,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    pub last_heartbeat_at: DateTime<Utc>,
}

impl CloudNodeSpec {
    /// Returns remaining free RAM capacity in MiB, saturating at zero if over-committed.
    pub const fn available_ram_mb(&self) -> u64 {
        self.total_ram_mb.saturating_sub(self.used_ram_mb)
    }

    /// Returns remaining Hand concurrency slots, saturating at zero if over-committed.
    pub const fn available_hand_slots(&self) -> u32 {
        self.max_hands.saturating_sub(self.active_hands)
    }

    /// Returns `true` if this node is schedulable and has both RAM and slot capacity
    /// for a new Hand estimated to consume `estimated_ram_mb` MiB.
    pub const fn can_accept(&self, estimated_ram_mb: u64) -> bool {
        self.health.is_schedulable()
            && self.total_ram_mb > 0
            && self.available_hand_slots() > 0
            && self.available_ram_mb() >= estimated_ram_mb
    }

    /// Computes peak node utilization in integer basis points (`0..=10_000`) across RAM and Hand slots.
    ///
    /// Uses pure integer `u128` arithmetic (no floating-point operations or overflow risk).
    /// Returns `10_000` for zero-capacity or over-committed nodes.
    pub fn utilization_bps(&self) -> u64 {
        if self.total_ram_mb == 0 || self.max_hands == 0 {
            return 10_000;
        }

        let ram_bps = ((u128::from(self.used_ram_mb).saturating_mul(10_000))
            / u128::from(self.total_ram_mb))
        .min(10_000);
        let hand_bps = ((u128::from(self.active_hands).saturating_mul(10_000))
            / u128::from(self.max_hands))
        .min(10_000);

        u64::try_from(ram_bps.max(hand_bps)).unwrap_or(10_000)
    }
}

/// Detailed placement decision produced by [`CloudOverflowScheduler::plan_placement`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetPlacementDecision {
    pub target: OverflowTarget,
    pub selected_node_id: Option<String>,
    pub selected_endpoint: Option<String>,
    pub reason: String,
}

/// Point-in-time aggregate telemetry view of all registered Cloud Hybrid fleet nodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetSnapshot {
    pub overflow_mode: OverflowMode,
    pub total_nodes: usize,
    pub healthy_nodes: usize,
    pub total_ram_mb: u64,
    pub used_ram_mb: u64,
    pub total_active_hands: u32,
    pub nodes: Vec<CloudNodeSpec>,
}

/// Thread-safe Cloud Hybrid node registry and deterministic [`OverflowScheduler`].
#[derive(Debug, Default)]
pub struct CloudOverflowScheduler {
    nodes: RwLock<BTreeMap<String, CloudNodeSpec>>,
    default_preferred_region: Option<String>,
}

impl CloudOverflowScheduler {
    /// Creates an empty [`CloudOverflowScheduler`] with no default preferred region.
    pub const fn new() -> Self {
        Self {
            nodes: RwLock::new(BTreeMap::new()),
            default_preferred_region: None,
        }
    }

    /// Configures a default preferred region used when [`OverflowScheduler::schedule`] is invoked.
    pub fn with_preferred_region(mut self, region: impl Into<String>) -> Self {
        let region = region.into();
        let trimmed = region.trim();
        self.default_preferred_region = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        };
        self
    }

    /// Registers or updates a [`CloudNodeSpec`] in the fleet after validating required fields.
    pub fn register_node(&self, spec: CloudNodeSpec) -> Result<(), SahasraError> {
        if spec.node_id.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(
                "cloud node `node_id` must not be empty".to_owned(),
            ));
        }
        if spec.region.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(
                "cloud node `region` must not be empty".to_owned(),
            ));
        }
        if spec.endpoint_url.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(
                "cloud node `endpoint_url` must not be empty".to_owned(),
            ));
        }
        if spec.total_ram_mb == 0 {
            return Err(SahasraError::InvalidConfig(
                "cloud node `total_ram_mb` must be greater than zero".to_owned(),
            ));
        }
        if spec.max_hands == 0 {
            return Err(SahasraError::InvalidConfig(
                "cloud node `max_hands` must be greater than zero".to_owned(),
            ));
        }

        self.write_nodes().insert(spec.node_id.clone(), spec);
        Ok(())
    }

    /// Removes a registered node by `node_id`, returning its last known [`CloudNodeSpec`] if present.
    pub fn remove_node(&self, node_id: &str) -> Option<CloudNodeSpec> {
        self.write_nodes().remove(node_id)
    }

    /// Updates live RAM usage, active Hand count, health state, and heartbeat timestamp for an existing node.
    pub fn heartbeat_node(
        &self,
        node_id: &str,
        used_ram_mb: u64,
        active_hands: u32,
        health: CloudNodeHealth,
        timestamp: DateTime<Utc>,
    ) -> Result<CloudNodeSpec, SahasraError> {
        let mut nodes = self.write_nodes();
        let Some(node) = nodes.get_mut(node_id) else {
            return Err(SahasraError::InvalidConfig(format!(
                "unknown cloud node `{node_id}`"
            )));
        };

        node.used_ram_mb = used_ram_mb;
        node.active_hands = active_hands;
        node.health = health;
        node.last_heartbeat_at = timestamp;
        Ok(node.clone())
    }

    /// Returns all registered nodes in deterministic ascending lexicographical order by `node_id`.
    pub fn list_nodes(&self) -> Vec<CloudNodeSpec> {
        self.read_nodes().values().cloned().collect()
    }

    /// Captures a point-in-time [`FleetSnapshot`] summarizing fleet capacity, health, and load.
    pub fn snapshot(&self, mode: OverflowMode) -> FleetSnapshot {
        let nodes = self.list_nodes();
        let total_nodes = nodes.len();
        let mut healthy_nodes = 0usize;
        let mut total_ram_mb = 0u64;
        let mut used_ram_mb = 0u64;
        let mut total_active_hands = 0u32;

        for node in &nodes {
            if node.health == CloudNodeHealth::Healthy {
                healthy_nodes += 1;
            }
            total_ram_mb = total_ram_mb.saturating_add(node.total_ram_mb);
            used_ram_mb = used_ram_mb.saturating_add(node.used_ram_mb);
            total_active_hands = total_active_hands.saturating_add(node.active_hands);
        }

        FleetSnapshot {
            overflow_mode: mode,
            total_nodes,
            healthy_nodes,
            total_ram_mb,
            used_ram_mb,
            total_active_hands,
            nodes,
        }
    }

    /// Deterministically selects the best schedulable cloud node able to accept `estimated_ram_mb`.
    ///
    /// Eligible nodes (`node.can_accept(estimated_ram_mb)`) are ranked by ascending tuple:
    /// 1. Healthiest state ([`CloudNodeHealth::Healthy`] before [`CloudNodeHealth::Degraded`])
    /// 2. Region match against `preferred_region` (`0` if matched, `1` otherwise)
    /// 3. Lowest [`CloudNodeSpec::utilization_bps`]
    /// 4. Lexicographical `node_id`
    pub fn select_cloud_node(
        &self,
        estimated_ram_mb: u64,
        preferred_region: Option<&str>,
    ) -> Option<CloudNodeSpec> {
        let nodes = self.read_nodes();
        select_from_nodes(&nodes, estimated_ram_mb, preferred_region)
    }

    /// Evaluates local RAM budget, Cloud Hybrid entitlements, and fleet capacity to produce a
    /// [`FleetPlacementDecision`].
    pub fn plan_placement(
        &self,
        gate: &EntitlementGate,
        request: &PlacementRequest,
        preferred_region: Option<&str>,
    ) -> Result<FleetPlacementDecision, SahasraError> {
        let projected_local_ram = request
            .current_ram_mb
            .saturating_add(request.estimated_ram_mb);

        match request.mode {
            OverflowMode::LocalOnly => {
                if projected_local_ram <= request.max_ram_mb {
                    Ok(FleetPlacementDecision {
                        target: OverflowTarget::Local,
                        selected_node_id: None,
                        selected_endpoint: None,
                        reason: format!(
                            "local_only placement for enclave `{}` within local RAM budget ({projected_local_ram} / {} MiB)",
                            request.enclave, request.max_ram_mb
                        ),
                    })
                } else {
                    Err(SahasraError::RamBudgetExceeded {
                        requested_mb: request.estimated_ram_mb,
                        used_mb: request.current_ram_mb,
                        limit_mb: request.max_ram_mb,
                    })
                }
            }
            OverflowMode::CloudOnly => {
                gate.require(CommercialFeature::CloudHandPoolOverflow)?;
                let nodes = self.read_nodes();
                if let Some(node) =
                    select_from_nodes(&nodes, request.estimated_ram_mb, preferred_region)
                {
                    let util_bps = node.utilization_bps();
                    Ok(FleetPlacementDecision {
                        target: OverflowTarget::Cloud,
                        selected_node_id: Some(node.node_id.clone()),
                        selected_endpoint: Some(node.endpoint_url.clone()),
                        reason: format!(
                            "cloud_only placement for enclave `{}` selected node `{}` in region `{}` ({util_bps} bps utilization)",
                            request.enclave, node.node_id, node.region
                        ),
                    })
                } else if nodes.is_empty() {
                    Err(SahasraError::InvalidConfig(
                        "cloud_only overflow requested but no cloud worker nodes are registered in fleet"
                            .to_owned(),
                    ))
                } else {
                    let (fleet_used_ram, fleet_total_ram) =
                        nodes.values().fold((0u64, 0u64), |(used, total), node| {
                            (
                                used.saturating_add(node.used_ram_mb),
                                total.saturating_add(node.total_ram_mb),
                            )
                        });
                    Err(SahasraError::RamBudgetExceeded {
                        requested_mb: request.estimated_ram_mb,
                        used_mb: fleet_used_ram,
                        limit_mb: fleet_total_ram,
                    })
                }
            }
            OverflowMode::CloudOnPressure => {
                if projected_local_ram <= request.max_ram_mb {
                    return Ok(FleetPlacementDecision {
                        target: OverflowTarget::Local,
                        selected_node_id: None,
                        selected_endpoint: None,
                        reason: format!(
                            "cloud_on_pressure placement for enclave `{}` fits local RAM budget ({projected_local_ram} / {} MiB)",
                            request.enclave, request.max_ram_mb
                        ),
                    });
                }

                gate.require(CommercialFeature::CloudHandPoolOverflow)?;
                if let Some(node) =
                    self.select_cloud_node(request.estimated_ram_mb, preferred_region)
                {
                    Ok(FleetPlacementDecision {
                        target: OverflowTarget::Cloud,
                        selected_node_id: Some(node.node_id.clone()),
                        selected_endpoint: Some(node.endpoint_url.clone()),
                        reason: format!(
                            "local RAM pressure ({projected_local_ram} > {} MiB) overflowed enclave `{}` to node `{}` in region `{}`",
                            request.max_ram_mb, request.enclave, node.node_id, node.region
                        ),
                    })
                } else {
                    Err(SahasraError::RamBudgetExceeded {
                        requested_mb: request.estimated_ram_mb,
                        used_mb: request.current_ram_mb,
                        limit_mb: request.max_ram_mb,
                    })
                }
            }
        }
    }

    fn read_nodes(&self) -> RwLockReadGuard<'_, BTreeMap<String, CloudNodeSpec>> {
        self.nodes.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write_nodes(&self) -> RwLockWriteGuard<'_, BTreeMap<String, CloudNodeSpec>> {
        self.nodes.write().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait]
impl OverflowScheduler for CloudOverflowScheduler {
    async fn schedule(
        &self,
        gate: &EntitlementGate,
        request: &PlacementRequest,
    ) -> Result<OverflowTarget, SahasraError> {
        self.plan_placement(gate, request, self.default_preferred_region.as_deref())
            .map(|decision| decision.target)
    }
}

fn select_from_nodes(
    nodes: &BTreeMap<String, CloudNodeSpec>,
    estimated_ram_mb: u64,
    preferred_region: Option<&str>,
) -> Option<CloudNodeSpec> {
    let preferred = preferred_region
        .map(str::trim)
        .filter(|region| !region.is_empty());

    let region_rank = |node: &CloudNodeSpec| -> u8 {
        match preferred {
            Some(target_region) if node.region == target_region => 0,
            _ => 1,
        }
    };

    nodes
        .values()
        .filter(|node| node.can_accept(estimated_ram_mb))
        .min_by(|a, b| {
            (
                a.health,
                region_rank(a),
                a.utilization_bps(),
                a.node_id.as_str(),
            )
                .cmp(&(
                    b.health,
                    region_rank(b),
                    b.utilization_bps(),
                    b.node_id.as_str(),
                ))
        })
        .cloned()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::future::Future;
    use std::pin::pin;
    use std::sync::Arc;
    use std::task::{Context, Poll, Wake, Waker};

    use chrono::Duration;

    use super::*;
    use crate::commercial::{Edition, LicenseClaims};
    use crate::error::ErrorCode;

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

    fn make_node(
        node_id: &str,
        region: &str,
        total_ram_mb: u64,
        used_ram_mb: u64,
        active_hands: u32,
        max_hands: u32,
        health: CloudNodeHealth,
    ) -> CloudNodeSpec {
        CloudNodeSpec {
            node_id: node_id.to_owned(),
            region: region.to_owned(),
            endpoint_url: format!("https://{node_id}.{region}.cloud.sahasra.internal:8443"),
            total_ram_mb,
            used_ram_mb,
            active_hands,
            max_hands,
            supported_engines: vec![BrowserEngine::Chromium, BrowserEngine::Obscura],
            health,
            labels: BTreeMap::from([("tier".to_owned(), "gpu-std".to_owned())]),
            last_heartbeat_at: Utc::now(),
        }
    }

    fn gate_for_edition(edition: Edition) -> EntitlementGate {
        if edition == Edition::Community {
            return EntitlementGate::community();
        }
        EntitlementGate::from_verified_claims(LicenseClaims {
            license_id: format!("lic_{}", edition.as_str()),
            edition,
            holder: "ops@example.com".to_owned(),
            seats: 5,
            issued_at: Utc::now() - Duration::minutes(5),
            expires_at: None,
            allowed_features: Vec::new(),
            major_version_cap: None,
        })
    }

    #[test]
    fn cloud_node_health_ordering_display_schedulability_and_serde() {
        assert_eq!(CloudNodeHealth::default(), CloudNodeHealth::Healthy);
        assert!(CloudNodeHealth::Healthy < CloudNodeHealth::Degraded);
        assert!(CloudNodeHealth::Degraded < CloudNodeHealth::Draining);
        assert!(CloudNodeHealth::Draining < CloudNodeHealth::Offline);

        let cases = [
            (CloudNodeHealth::Healthy, "healthy", true),
            (CloudNodeHealth::Degraded, "degraded", true),
            (CloudNodeHealth::Draining, "draining", false),
            (CloudNodeHealth::Offline, "offline", false),
        ];

        for (health, expected_str, schedulable) in cases {
            assert_eq!(health.as_str(), expected_str);
            assert_eq!(health.to_string(), expected_str);
            assert_eq!(health.is_schedulable(), schedulable);

            let encoded = serde_json::to_string(&health).unwrap();
            assert_eq!(encoded, format!("\"{expected_str}\""));
            let decoded: CloudNodeHealth = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, health);
        }
    }

    #[test]
    fn cloud_node_spec_capacity_and_utilization_bps_edge_cases() {
        let idle = make_node("n0", "us-east-1", 8_192, 0, 0, 10, CloudNodeHealth::Healthy);
        assert_eq!(idle.available_ram_mb(), 8_192);
        assert_eq!(idle.available_hand_slots(), 10);
        assert_eq!(idle.utilization_bps(), 0);
        assert!(idle.can_accept(8_192));
        assert!(!idle.can_accept(8_193));

        // 50% driven by RAM (4096/8192 = 5000 bps > 2/10 = 2000 bps)
        let half_ram = make_node(
            "n1",
            "us-east-1",
            8_192,
            4_096,
            2,
            10,
            CloudNodeHealth::Healthy,
        );
        assert_eq!(half_ram.available_ram_mb(), 4_096);
        assert_eq!(half_ram.available_hand_slots(), 8);
        assert_eq!(half_ram.utilization_bps(), 5_000);

        // 80% driven by hands (8/10 = 8000 bps > 1024/8192 = 1250 bps)
        let high_hands = make_node(
            "n2",
            "us-east-1",
            8_192,
            1_024,
            8,
            10,
            CloudNodeHealth::Healthy,
        );
        assert_eq!(high_hands.utilization_bps(), 8_000);

        // Exact 100% RAM and exact 100% hands
        let full_ram = make_node(
            "n3",
            "us-east-1",
            4_096,
            4_096,
            1,
            10,
            CloudNodeHealth::Healthy,
        );
        assert_eq!(full_ram.available_ram_mb(), 0);
        assert_eq!(full_ram.utilization_bps(), 10_000);
        assert!(!full_ram.can_accept(1));

        let full_hands = make_node(
            "n4",
            "us-east-1",
            4_096,
            512,
            10,
            10,
            CloudNodeHealth::Healthy,
        );
        assert_eq!(full_hands.available_hand_slots(), 0);
        assert_eq!(full_hands.utilization_bps(), 10_000);
        assert!(!full_hands.can_accept(256));

        // Over-committed (>100%) clamped to 10_000 without overflow
        let over_ram = make_node(
            "n5",
            "us-east-1",
            4_096,
            u64::MAX,
            1,
            10,
            CloudNodeHealth::Healthy,
        );
        assert_eq!(over_ram.available_ram_mb(), 0);
        assert_eq!(over_ram.utilization_bps(), 10_000);
        assert!(!over_ram.can_accept(1));

        let over_hands = make_node(
            "n6",
            "us-east-1",
            4_096,
            512,
            u32::MAX,
            10,
            CloudNodeHealth::Healthy,
        );
        assert_eq!(over_hands.available_hand_slots(), 0);
        assert_eq!(over_hands.utilization_bps(), 10_000);
        assert!(!over_hands.can_accept(256));

        // Zero-capacity nodes report 10_000 bps and cannot accept work
        let zero_ram = make_node("n7", "us-east-1", 0, 0, 0, 10, CloudNodeHealth::Healthy);
        assert_eq!(zero_ram.utilization_bps(), 10_000);
        assert!(!zero_ram.can_accept(0));

        let zero_hands = make_node("n8", "us-east-1", 4_096, 0, 0, 0, CloudNodeHealth::Healthy);
        assert_eq!(zero_hands.utilization_bps(), 10_000);
        assert!(!zero_hands.can_accept(256));
    }

    #[test]
    fn cloud_node_spec_can_accept_respects_all_health_states() {
        for (health, expected) in [
            (CloudNodeHealth::Healthy, true),
            (CloudNodeHealth::Degraded, true),
            (CloudNodeHealth::Draining, false),
            (CloudNodeHealth::Offline, false),
        ] {
            let node = make_node("n", "eu-west-1", 8_192, 1_024, 1, 8, health);
            assert_eq!(
                node.can_accept(512),
                expected,
                "unexpected can_accept for health {health}"
            );
        }
    }

    #[test]
    fn all_fleet_dtos_serde_json_roundtrip() {
        let node = make_node(
            "node-eu-1",
            "eu-west-1",
            16_384,
            4_096,
            3,
            16,
            CloudNodeHealth::Degraded,
        );
        let node_json = serde_json::to_string(&node).unwrap();
        let decoded_node: CloudNodeSpec = serde_json::from_str(&node_json).unwrap();
        assert_eq!(decoded_node, node);

        // Verify #[serde(default)] fields can be omitted in incoming JSON
        let minimal_json = serde_json::json!({
            "node_id": "node-min",
            "region": "ap-northeast-1",
            "endpoint_url": "https://min.internal:8443",
            "total_ram_mb": 4096,
            "used_ram_mb": 0,
            "active_hands": 0,
            "max_hands": 8,
            "last_heartbeat_at": node.last_heartbeat_at,
        });
        let parsed_min: CloudNodeSpec = serde_json::from_value(minimal_json).unwrap();
        assert!(parsed_min.supported_engines.is_empty());
        assert_eq!(parsed_min.health, CloudNodeHealth::Healthy);
        assert!(parsed_min.labels.is_empty());

        let decision = FleetPlacementDecision {
            target: OverflowTarget::Cloud,
            selected_node_id: Some(node.node_id.clone()),
            selected_endpoint: Some(node.endpoint_url.clone()),
            reason: "selected best node".to_owned(),
        };
        let dec_json = serde_json::to_string(&decision).unwrap();
        let decoded_decision: FleetPlacementDecision = serde_json::from_str(&dec_json).unwrap();
        assert_eq!(decoded_decision, decision);

        let snapshot = FleetSnapshot {
            overflow_mode: OverflowMode::CloudOnPressure,
            total_nodes: 2,
            healthy_nodes: 1,
            total_ram_mb: 20_480,
            used_ram_mb: 4_096,
            total_active_hands: 3,
            nodes: vec![node, parsed_min],
        };
        let snap_json = serde_json::to_string(&snapshot).unwrap();
        let decoded_snap: FleetSnapshot = serde_json::from_str(&snap_json).unwrap();
        assert_eq!(decoded_snap, snapshot);
    }

    #[test]
    fn scheduler_register_node_validates_inputs() {
        let scheduler = CloudOverflowScheduler::new();

        let mut spec = make_node("   ", "us-east-1", 4_096, 0, 0, 8, CloudNodeHealth::Healthy);
        assert_eq!(
            scheduler.register_node(spec.clone()).unwrap_err().code(),
            ErrorCode::InvalidConfig
        );

        spec.node_id = "ok".to_owned();
        spec.region = " ".to_owned();
        assert_eq!(
            scheduler.register_node(spec.clone()).unwrap_err().code(),
            ErrorCode::InvalidConfig
        );

        spec.region = "us-east-1".to_owned();
        spec.endpoint_url = String::new();
        assert_eq!(
            scheduler.register_node(spec.clone()).unwrap_err().code(),
            ErrorCode::InvalidConfig
        );

        spec.endpoint_url = "https://ok.internal".to_owned();
        spec.total_ram_mb = 0;
        assert_eq!(
            scheduler.register_node(spec.clone()).unwrap_err().code(),
            ErrorCode::InvalidConfig
        );

        spec.total_ram_mb = 4_096;
        spec.max_hands = 0;
        assert_eq!(
            scheduler.register_node(spec).unwrap_err().code(),
            ErrorCode::InvalidConfig
        );
    }

    #[test]
    fn scheduler_crud_heartbeat_list_and_snapshot() {
        let scheduler = CloudOverflowScheduler::new();

        // Register out of lexicographical order to verify deterministic ordering
        scheduler
            .register_node(make_node(
                "node-c",
                "eu-west-1",
                8_192,
                2_048,
                2,
                8,
                CloudNodeHealth::Draining,
            ))
            .unwrap();
        scheduler
            .register_node(make_node(
                "node-a",
                "us-east-1",
                16_384,
                4_096,
                4,
                16,
                CloudNodeHealth::Healthy,
            ))
            .unwrap();
        scheduler
            .register_node(make_node(
                "node-b",
                "us-west-2",
                8_192,
                1_024,
                1,
                8,
                CloudNodeHealth::Degraded,
            ))
            .unwrap();

        let listed_ids: Vec<String> = scheduler
            .list_nodes()
            .into_iter()
            .map(|n| n.node_id)
            .collect();
        assert_eq!(listed_ids, vec!["node-a", "node-b", "node-c"]);

        // Heartbeat existing node
        let hb_time = Utc::now() + Duration::seconds(30);
        let updated = scheduler
            .heartbeat_node("node-b", 3_072, 3, CloudNodeHealth::Healthy, hb_time)
            .unwrap();
        assert_eq!(updated.used_ram_mb, 3_072);
        assert_eq!(updated.active_hands, 3);
        assert_eq!(updated.health, CloudNodeHealth::Healthy);
        assert_eq!(updated.last_heartbeat_at, hb_time);

        // Heartbeat unknown node -> InvalidConfig
        let missing_hb = scheduler
            .heartbeat_node("node-missing", 0, 0, CloudNodeHealth::Healthy, hb_time)
            .unwrap_err();
        assert_eq!(missing_hb.code(), ErrorCode::InvalidConfig);

        // Snapshot totals & healthy count (node-a and node-b are Healthy, node-c is Draining)
        let snap = scheduler.snapshot(OverflowMode::CloudOnPressure);
        assert_eq!(snap.overflow_mode, OverflowMode::CloudOnPressure);
        assert_eq!(snap.total_nodes, 3);
        assert_eq!(snap.healthy_nodes, 2);
        assert_eq!(snap.total_ram_mb, 16_384 + 8_192 + 8_192);
        assert_eq!(snap.used_ram_mb, 4_096 + 3_072 + 2_048);
        assert_eq!(snap.total_active_hands, 4 + 3 + 2);
        assert_eq!(snap.nodes.len(), 3);

        // Remove existing & missing node
        let removed = scheduler.remove_node("node-c").unwrap();
        assert_eq!(removed.node_id, "node-c");
        assert!(scheduler.remove_node("node-c").is_none());
        assert_eq!(scheduler.list_nodes().len(), 2);

        // Registering an existing node_id replaces the stored entry
        scheduler
            .register_node(make_node(
                "node-a",
                "us-east-1",
                32_768,
                1_024,
                1,
                32,
                CloudNodeHealth::Healthy,
            ))
            .unwrap();
        let replaced = scheduler
            .list_nodes()
            .into_iter()
            .find(|n| n.node_id == "node-a")
            .unwrap();
        assert_eq!(replaced.total_ram_mb, 32_768);
        assert_eq!(replaced.max_hands, 32);
    }

    #[test]
    fn scheduler_snapshot_saturates_extreme_totals() {
        let scheduler = CloudOverflowScheduler::new();
        scheduler
            .register_node(make_node(
                "sat-1",
                "us-east-1",
                u64::MAX - 10,
                u64::MAX - 5,
                u32::MAX - 1,
                u32::MAX,
                CloudNodeHealth::Healthy,
            ))
            .unwrap();
        scheduler
            .register_node(make_node(
                "sat-2",
                "us-east-1",
                100,
                100,
                10,
                10,
                CloudNodeHealth::Offline,
            ))
            .unwrap();
        let snap = scheduler.snapshot(OverflowMode::CloudOnly);
        assert_eq!(snap.total_nodes, 2);
        assert_eq!(snap.healthy_nodes, 1);
        assert_eq!(snap.total_ram_mb, u64::MAX);
        assert_eq!(snap.used_ram_mb, u64::MAX);
        assert_eq!(snap.total_active_hands, u32::MAX);
    }

    #[test]
    fn select_cloud_node_skips_unschedulable_and_full_nodes() {
        let scheduler = CloudOverflowScheduler::new();

        scheduler
            .register_node(make_node(
                "node-0-draining",
                "us-east-1",
                16_384,
                0,
                0,
                16,
                CloudNodeHealth::Draining,
            ))
            .unwrap();
        scheduler
            .register_node(make_node(
                "node-0-offline",
                "us-east-1",
                16_384,
                0,
                0,
                16,
                CloudNodeHealth::Offline,
            ))
            .unwrap();
        scheduler
            .register_node(make_node(
                "node-1-no-slots",
                "us-east-1",
                16_384,
                1_024,
                8,
                8,
                CloudNodeHealth::Healthy,
            ))
            .unwrap();
        scheduler
            .register_node(make_node(
                "node-2-no-ram",
                "us-east-1",
                4_096,
                3_800,
                1,
                8,
                CloudNodeHealth::Healthy,
            ))
            .unwrap();

        assert!(
            scheduler
                .select_cloud_node(512, Some("us-east-1"))
                .is_none()
        );
    }

    #[test]
    fn select_cloud_node_deterministic_ranking_rules() {
        let scheduler = CloudOverflowScheduler::new();

        // 1. Healthy beats Degraded even when Degraded is in preferred region and idle
        scheduler
            .register_node(make_node(
                "node-degraded-pref",
                "us-east-1",
                16_384,
                0,
                0,
                16,
                CloudNodeHealth::Degraded,
            ))
            .unwrap();
        scheduler
            .register_node(make_node(
                "node-healthy-other",
                "eu-west-1",
                16_384,
                8_192,
                4,
                16,
                CloudNodeHealth::Healthy,
            ))
            .unwrap();
        let chosen = scheduler.select_cloud_node(512, Some("us-east-1")).unwrap();
        assert_eq!(chosen.node_id, "node-healthy-other");

        // 2. Preferred region wins among Healthy nodes even if higher utilization
        scheduler
            .register_node(make_node(
                "node-healthy-pref-busy",
                "us-east-1",
                16_384,
                12_288,
                6,
                16,
                CloudNodeHealth::Healthy,
            ))
            .unwrap();
        let chosen = scheduler.select_cloud_node(512, Some("us-east-1")).unwrap();
        assert_eq!(chosen.node_id, "node-healthy-pref-busy");

        // 3. Lowest utilization_bps() wins within preferred region
        scheduler
            .register_node(make_node(
                "node-healthy-pref-z",
                "us-east-1",
                16_384,
                4_096,
                2,
                16,
                CloudNodeHealth::Healthy,
            ))
            .unwrap();
        let chosen = scheduler.select_cloud_node(512, Some("us-east-1")).unwrap();
        assert_eq!(chosen.node_id, "node-healthy-pref-z");

        // 4. Lexicographical node_id tie-break when health, region, and utilization match
        scheduler
            .register_node(make_node(
                "node-healthy-pref-a",
                "us-east-1",
                16_384,
                4_096,
                2,
                16,
                CloudNodeHealth::Healthy,
            ))
            .unwrap();
        let chosen = scheduler.select_cloud_node(512, Some("us-east-1")).unwrap();
        assert_eq!(chosen.node_id, "node-healthy-pref-a");

        // Without preferred region, lowest utilization across all healthy nodes wins
        scheduler
            .register_node(make_node(
                "node-eu-idle",
                "eu-west-1",
                16_384,
                1_024,
                1,
                16,
                CloudNodeHealth::Healthy,
            ))
            .unwrap();
        let chosen = scheduler.select_cloud_node(512, None).unwrap();
        assert_eq!(chosen.node_id, "node-eu-idle");
    }

    #[test]
    fn plan_placement_and_schedule_local_only_mode() {
        let scheduler = CloudOverflowScheduler::new();
        let community = gate_for_edition(Edition::Community);

        let fit_req = PlacementRequest {
            enclave: "default".to_owned(),
            estimated_ram_mb: 512,
            current_ram_mb: 1_536,
            max_ram_mb: 2_048,
            mode: OverflowMode::LocalOnly,
        };
        let decision = scheduler
            .plan_placement(&community, &fit_req, None)
            .unwrap();
        assert_eq!(decision.target, OverflowTarget::Local);
        assert!(decision.selected_node_id.is_none());
        assert!(decision.selected_endpoint.is_none());
        assert!(!decision.reason.is_empty());
        assert_eq!(
            poll_ready(scheduler.schedule(&community, &fit_req)).unwrap(),
            OverflowTarget::Local
        );

        let oom_req = PlacementRequest {
            enclave: "default".to_owned(),
            estimated_ram_mb: 513,
            current_ram_mb: 1_536,
            max_ram_mb: 2_048,
            mode: OverflowMode::LocalOnly,
        };
        let err = scheduler
            .plan_placement(&community, &oom_req, None)
            .unwrap_err();
        assert_eq!(err.code(), ErrorCode::RamBudgetExceeded);
        assert!(matches!(
            err,
            SahasraError::RamBudgetExceeded {
                requested_mb: 513,
                used_mb: 1_536,
                limit_mb: 2_048,
            }
        ));
    }

    #[test]
    fn plan_placement_and_schedule_cloud_only_mode() {
        let scheduler = CloudOverflowScheduler::new().with_preferred_region("eu-west-1");
        let community = gate_for_edition(Edition::Community);
        let team = gate_for_edition(Edition::Team);
        let cloud = gate_for_edition(Edition::CloudHybrid);

        let req = PlacementRequest {
            enclave: "swarm-prod".to_owned(),
            estimated_ram_mb: 512,
            current_ram_mb: 0,
            max_ram_mb: 2_048,
            mode: OverflowMode::CloudOnly,
        };

        // Community, Pro & Team denied with LicenseRequired
        let pro = gate_for_edition(Edition::Pro);
        for denied_gate in [&community, &pro, &team] {
            assert_eq!(
                scheduler
                    .plan_placement(denied_gate, &req, None)
                    .unwrap_err()
                    .code(),
                ErrorCode::LicenseRequired
            );
            assert_eq!(
                poll_ready(scheduler.schedule(denied_gate, &req))
                    .unwrap_err()
                    .code(),
                ErrorCode::LicenseRequired
            );
        }

        // Empty fleet on CloudHybrid -> InvalidConfig
        assert_eq!(
            scheduler
                .plan_placement(&cloud, &req, None)
                .unwrap_err()
                .code(),
            ErrorCode::InvalidConfig
        );
        assert_eq!(
            poll_ready(scheduler.schedule(&cloud, &req))
                .unwrap_err()
                .code(),
            ErrorCode::InvalidConfig
        );

        // Registered but full fleet -> RamBudgetExceeded with fleet RAM totals
        scheduler
            .register_node(make_node(
                "node-full",
                "eu-west-1",
                4_096,
                3_900,
                4,
                8,
                CloudNodeHealth::Healthy,
            ))
            .unwrap();
        let full_err = scheduler.plan_placement(&cloud, &req, None).unwrap_err();
        assert!(matches!(
            full_err,
            SahasraError::RamBudgetExceeded {
                requested_mb: 512,
                used_mb: 3_900,
                limit_mb: 4_096,
            }
        ));

        // Add schedulable nodes in two regions; CloudHybrid selects best preferred-region node
        scheduler
            .register_node(make_node(
                "node-us-1",
                "us-east-1",
                8_192,
                512,
                1,
                8,
                CloudNodeHealth::Healthy,
            ))
            .unwrap();
        scheduler
            .register_node(make_node(
                "node-eu-1",
                "eu-west-1",
                8_192,
                2_048,
                2,
                8,
                CloudNodeHealth::Healthy,
            ))
            .unwrap();

        let decision = scheduler
            .plan_placement(&cloud, &req, Some("eu-west-1"))
            .unwrap();
        assert_eq!(decision.target, OverflowTarget::Cloud);
        assert_eq!(decision.selected_node_id.as_deref(), Some("node-eu-1"));
        assert_eq!(
            decision.selected_endpoint.as_deref(),
            Some("https://node-eu-1.eu-west-1.cloud.sahasra.internal:8443")
        );

        // Trait schedule() uses default_preferred_region
        assert_eq!(
            poll_ready(scheduler.schedule(&cloud, &req)).unwrap(),
            OverflowTarget::Cloud
        );
    }

    #[test]
    fn plan_placement_and_schedule_cloud_on_pressure_mode() {
        let scheduler = CloudOverflowScheduler::new().with_preferred_region("us-east-1");
        let community = gate_for_edition(Edition::Community);
        let team = gate_for_edition(Edition::Team);
        let cloud = gate_for_edition(Edition::CloudHybrid);

        // Fits locally -> Local works on Community with zero cloud nodes
        let local_fit = PlacementRequest {
            enclave: "research".to_owned(),
            estimated_ram_mb: 256,
            current_ram_mb: 1_024,
            max_ram_mb: 2_048,
            mode: OverflowMode::CloudOnPressure,
        };
        let local_dec = scheduler
            .plan_placement(&community, &local_fit, None)
            .unwrap();
        assert_eq!(local_dec.target, OverflowTarget::Local);
        assert!(local_dec.selected_node_id.is_none());
        assert_eq!(
            poll_ready(scheduler.schedule(&community, &local_fit)).unwrap(),
            OverflowTarget::Local
        );

        // Local pressure -> Community, Pro & Team denied with LicenseRequired
        let pro = gate_for_edition(Edition::Pro);
        let pressured = PlacementRequest {
            enclave: "research".to_owned(),
            estimated_ram_mb: 512,
            current_ram_mb: 1_800,
            max_ram_mb: 2_048,
            mode: OverflowMode::CloudOnPressure,
        };
        for denied_gate in [&community, &pro, &team] {
            assert_eq!(
                scheduler
                    .plan_placement(denied_gate, &pressured, None)
                    .unwrap_err()
                    .code(),
                ErrorCode::LicenseRequired
            );
        }

        // Pressured on CloudHybrid when fleet is empty -> RamBudgetExceeded with local totals
        let empty_oom = scheduler
            .plan_placement(&cloud, &pressured, Some("us-east-1"))
            .unwrap_err();
        assert!(matches!(
            empty_oom,
            SahasraError::RamBudgetExceeded {
                requested_mb: 512,
                used_mb: 1_800,
                limit_mb: 2_048,
            }
        ));

        // Pressured on CloudHybrid when fleet is full -> RamBudgetExceeded with local totals
        scheduler
            .register_node(make_node(
                "node-full",
                "us-east-1",
                4_096,
                4_096,
                8,
                8,
                CloudNodeHealth::Healthy,
            ))
            .unwrap();
        let oom = scheduler
            .plan_placement(&cloud, &pressured, Some("us-east-1"))
            .unwrap_err();
        assert!(matches!(
            oom,
            SahasraError::RamBudgetExceeded {
                requested_mb: 512,
                used_mb: 1_800,
                limit_mb: 2_048,
            }
        ));
        assert_eq!(
            poll_ready(scheduler.schedule(&cloud, &pressured))
                .unwrap_err()
                .code(),
            ErrorCode::RamBudgetExceeded
        );

        // Add available cloud node -> overflows to Cloud
        scheduler
            .register_node(make_node(
                "node-us-2",
                "us-east-1",
                16_384,
                2_048,
                2,
                16,
                CloudNodeHealth::Healthy,
            ))
            .unwrap();
        let overflow_dec = scheduler
            .plan_placement(&cloud, &pressured, Some("us-east-1"))
            .unwrap();
        assert_eq!(overflow_dec.target, OverflowTarget::Cloud);
        assert_eq!(overflow_dec.selected_node_id.as_deref(), Some("node-us-2"));
        assert_eq!(
            overflow_dec.selected_endpoint.as_deref(),
            Some("https://node-us-2.us-east-1.cloud.sahasra.internal:8443")
        );
        assert_eq!(
            poll_ready(scheduler.schedule(&cloud, &pressured)).unwrap(),
            OverflowTarget::Cloud
        );
    }
}
