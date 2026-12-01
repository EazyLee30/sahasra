//! Shared Axum application state (`DaemonState`) and HTTP caller attribution helpers.

use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use axum::http::HeaderMap;
use sahasra_core::{
    AuthContext, AuthProvider, CallerSource, Edition, EntitlementGate, SahasraResult,
};
use sahasra_runtime::HandSupervisor;
use sahasra_swarm::{SwarmEventBus, SwarmScheduler};
use tokio::sync::watch;

/// Canonical HTTP header identifying the caller channel (`mcp` / `mcp_agent`, `external` / `external_api`, or `human_local`).
pub const HEADER_SAHASRA_CALLER: &str = "x-sahasra-caller";

/// Canonical HTTP header identifying the client/agent label for Multi-Cursor attribution and audit logs.
pub const HEADER_SAHASRA_CLIENT: &str = "x-sahasra-client";

/// Resolves the [`CallerSource`] from incoming HTTP request headers.
///
/// Recognizes `X-Sahasra-Caller`:
/// - `"mcp"`, `"mcp_agent"`, `"mcp-agent"` -> [`CallerSource::McpAgent`]
/// - `"external"`, `"external_api"`, `"external-api"` -> [`CallerSource::ExternalApi`]
/// - absent or any other value -> [`CallerSource::HumanLocal`]
pub fn resolve_caller_source(headers: &HeaderMap) -> CallerSource {
    let Some(raw) = headers
        .get(HEADER_SAHASRA_CALLER)
        .and_then(|val| val.to_str().ok())
    else {
        return CallerSource::HumanLocal;
    };

    match raw.trim().to_ascii_lowercase().as_str() {
        "mcp" | "mcp_agent" | "mcp-agent" => CallerSource::McpAgent,
        "external" | "external_api" | "external-api" => CallerSource::ExternalApi,
        _ => CallerSource::HumanLocal,
    }
}

/// Extracts the optional client/agent attribution label from `X-Sahasra-Client`.
pub fn resolve_client_label(headers: &HeaderMap) -> Option<String> {
    headers
        .get(HEADER_SAHASRA_CLIENT)
        .and_then(|val| val.to_str().ok())
        .map(str::trim)
        .filter(|val| !val.is_empty())
        .map(ToOwned::to_owned)
}

/// Shared control-plane state passed to every Axum route and WebSocket handler in `sahasrad`.
#[derive(Clone)]
pub struct DaemonState {
    pub supervisor: Arc<HandSupervisor>,
    pub swarm_scheduler: Arc<SwarmScheduler>,
    pub event_bus: Arc<SwarmEventBus>,
    pub auth_provider: Arc<dyn AuthProvider>,
    pub entitlements: Arc<EntitlementGate>,
    pub license_path: Option<String>,
    pub start_time: Instant,
    pub shutdown_tx: watch::Sender<bool>,
    pub debug_bearer_token: Option<String>,
}

impl fmt::Debug for DaemonState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DaemonState")
            .field("supervisor", &self.supervisor)
            .field("swarm_scheduler", &self.swarm_scheduler)
            .field("event_bus", &self.event_bus)
            .field("entitlements", &self.entitlements)
            .field("license_path", &self.license_path)
            .field("uptime_secs", &self.uptime_secs())
            .field("shutting_down", &self.is_shutting_down())
            .field(
                "debug_bearer_token",
                &self.debug_bearer_token.as_ref().map(|_| "<redacted>"),
            )
            .finish_non_exhaustive()
    }
}

impl DaemonState {
    /// Authenticates an incoming request using `X-Sahasra-Client` and resolves its [`CallerSource`]
    /// from `X-Sahasra-Caller`.
    pub async fn authenticate_headers(
        &self,
        headers: &HeaderMap,
    ) -> SahasraResult<(AuthContext, CallerSource)> {
        let source = resolve_caller_source(headers);
        let client_label = resolve_client_label(headers);
        let auth = self
            .auth_provider
            .authenticate(client_label.as_deref())
            .await?;
        Ok((auth, source))
    }

    /// Returns the elapsed daemon uptime in whole seconds.
    pub fn uptime_secs(&self) -> u64 {
        self.start_time.elapsed().as_secs()
    }

    /// Returns the active Open-Core [`Edition`] reported by [`EntitlementGate`].
    pub fn edition(&self) -> Edition {
        self.entitlements.edition()
    }

    /// Signals graceful daemon shutdown across all active listeners and WebSocket streams.
    pub fn trigger_shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    /// Subscribes to the graceful shutdown watch channel.
    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    /// Returns `true` if shutdown has already been triggered.
    pub fn is_shutting_down(&self) -> bool {
        *self.shutdown_tx.borrow()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn resolves_caller_source_and_client_label_from_headers() {
        let empty = HeaderMap::new();
        assert_eq!(resolve_caller_source(&empty), CallerSource::HumanLocal);
        assert_eq!(resolve_client_label(&empty), None);

        for raw in ["mcp", "MCP", "mcp_agent", "mcp-agent", " mcp "] {
            let mut headers = HeaderMap::new();
            headers.insert(HEADER_SAHASRA_CALLER, HeaderValue::from_str(raw).unwrap());
            assert_eq!(resolve_caller_source(&headers), CallerSource::McpAgent);
        }

        for raw in ["external", "EXTERNAL", "external_api", "external-api"] {
            let mut headers = HeaderMap::new();
            headers.insert(HEADER_SAHASRA_CALLER, HeaderValue::from_str(raw).unwrap());
            assert_eq!(resolve_caller_source(&headers), CallerSource::ExternalApi);
        }

        let mut human_headers = HeaderMap::new();
        human_headers.insert(
            HEADER_SAHASRA_CALLER,
            HeaderValue::from_static("human_local"),
        );
        human_headers.insert(
            HEADER_SAHASRA_CLIENT,
            HeaderValue::from_static("  claude-code  "),
        );
        assert_eq!(
            resolve_caller_source(&human_headers),
            CallerSource::HumanLocal
        );
        assert_eq!(
            resolve_client_label(&human_headers).as_deref(),
            Some("claude-code")
        );
    }
}
