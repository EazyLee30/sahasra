//! Axum `/v1/*` REST and WebSocket control-plane router for `sahasrad`.
//!
//! Route paths, HTTP status codes, JSON envelopes, and WebSocket framing are aligned with:
//! - `crates/sahasra-cli/src/client.rs` (`sahasra` CLI & MCP bridge)
//! - `apps/sahasra-desk/src-tauri/src/lib.rs` (Tauri v2 Control Deck)
//! - `docs/05-mvp-specification.md` Sections 4.2–4.3.

use std::collections::VecDeque;

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use sahasra_core::{
    ActKind, ActRequest, ActResponse, ApiEnvelope, ApiErrorBody, CallerSource, CreateHandRequest,
    DaemonEvent, EnclaveConfig, EnclavePolicyMode, HandId, HandState, HandSummary, HealthResponse,
    InteractionMode, LicenseStatusResponse, SahasraError, SahasraResult, SnapshotRequest,
    SnapshotResponse, SwarmRunRequest, SwarmRunStatus, TakeoverRequest,
};
use sahasra_proto::{
    KeyInputEvent, NavigationResult, PointerInputEvent, ScreencastConfig, ScreencastFrameData,
};
use sahasra_runtime::BudgetSnapshot;
use sahasra_swarm::{EventEnvelope, EventFilter, EventTopic};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tracing::{debug, warn};

use crate::state::DaemonState;

/// Maximum unacknowledged screencast frames allowed in flight per `/v1/hands/{id}/stream` client
/// (`docs/05-mvp-specification.md` §4.3).
pub const MAX_SCREENCAST_IN_FLIGHT: usize = 2;

const DEFAULT_SWARM_LIST_LIMIT: usize = 50;
const MAX_SWARM_LIST_LIMIT: usize = 500;

const fn default_true() -> bool {
    true
}

/// Unified HTTP error wrapper converting [`SahasraError`] into `(StatusCode, Json<ApiEnvelope<Value>>)`.
#[derive(Debug)]
pub struct ApiError(pub SahasraError);

impl From<SahasraError> for ApiError {
    fn from(err: SahasraError) -> Self {
        Self(err)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status =
            StatusCode::from_u16(self.0.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let envelope: ApiEnvelope<Value> = ApiEnvelope::err(&self.0);
        (status, Json(envelope)).into_response()
    }
}

/// Request payload for `POST /v1/daemon/shutdown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ShutdownRequest {
    #[serde(default)]
    pub force: bool,
}

/// Response payload for `POST /v1/daemon/shutdown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShutdownResponse {
    pub shutting_down: bool,
    pub force: bool,
}

/// Query parameters for `GET /v1/hands`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct ListHandsQuery {
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub enclave: Option<String>,
    #[serde(default)]
    pub include_hibernated: Option<bool>,
}

/// Query parameters for `GET /v1/swarms`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub struct ListSwarmsQuery {
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Request payload for `POST /v1/hands/{id}/navigate`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NavigateRequest {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub action: Option<String>,
}

/// Request payload for `POST /v1/hands/{id}/pause`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PauseRequest {
    #[serde(default)]
    pub reason: Option<String>,
}

/// Request payload for `POST /v1/hands/{id}/resume`.
///
/// Accepts both `note` (CLI) and `human_note` (Control Deck), including when both are sent together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeRequest {
    #[serde(default = "default_true")]
    pub snapshot: bool,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub human_note: Option<String>,
}

impl Default for ResumeRequest {
    fn default() -> Self {
        Self {
            snapshot: true,
            note: None,
            human_note: None,
        }
    }
}

impl ResumeRequest {
    fn resolved_note(self) -> Option<String> {
        self.note
            .or(self.human_note)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    }
}

/// Request payload for `PATCH /v1/hands/{id}/interaction-mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct InteractionModeRequest {
    pub interaction_mode: InteractionMode,
}

/// Query parameters for `GET /v1/hands/{id}/stream` (WebSocket screencast + input passthrough).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct StreamQuery {
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub max_fps: Option<u32>,
    #[serde(default)]
    pub quality: Option<u8>,
    #[serde(default)]
    pub max_width: Option<u32>,
    #[serde(default)]
    pub max_height: Option<u32>,
    #[serde(default)]
    pub format: Option<String>,
}

impl StreamQuery {
    fn to_screencast_config(&self) -> ScreencastConfig {
        let mut cfg = match self
            .profile
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("focus") => ScreencastConfig::focus_preset(),
            _ => ScreencastConfig::grid_preset(),
        };

        if let Some(format) = self
            .format
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            cfg.format = format.to_ascii_lowercase();
        }
        if let Some(quality) = self.quality {
            cfg.quality = quality.clamp(10, 100);
        }
        if let Some(max_width) = self.max_width.filter(|&w| w > 0) {
            cfg.max_width = max_width;
        }
        if let Some(max_height) = self.max_height.filter(|&h| h > 0) {
            cfg.max_height = max_height;
        }
        if let Some(max_fps) = self.max_fps.filter(|&fps| fps > 0) {
            let clamped = max_fps.clamp(1, 30);
            cfg.every_nth_frame = (30 / clamped).max(1);
        }

        cfg
    }
}

/// Builds the complete Axum `/v1/*` control-plane [`Router`] attached to `state`.
pub fn router(state: DaemonState) -> Router {
    Router::new()
        .route("/v1/health", get(get_health))
        .route("/v1/metrics/budget", get(get_budget_metrics))
        .route("/v1/license", get(get_license))
        .route("/v1/daemon/shutdown", post(post_shutdown))
        .route("/v1/enclaves", get(list_enclaves).post(upsert_enclave))
        .route("/v1/enclaves/{name}", get(get_enclave))
        .route("/v1/hands", get(list_hands).post(create_hand))
        .route("/v1/hands/{id}", get(get_hand).delete(delete_hand))
        .route("/v1/hands/{id}/navigate", post(navigate_hand))
        .route("/v1/hands/{id}/snapshot", post(snapshot_hand))
        .route("/v1/hands/{id}/act", post(act_hand))
        .route("/v1/hands/{id}/batch", post(batch_hand))
        .route("/v1/hands/{id}/takeover", post(takeover_hand))
        .route("/v1/hands/{id}/pause", post(pause_hand))
        .route("/v1/hands/{id}/resume", post(resume_hand))
        .route("/v1/hands/{id}/hibernate", post(hibernate_hand))
        .route(
            "/v1/hands/{id}/interaction-mode",
            patch(patch_interaction_mode),
        )
        .route("/v1/swarms", get(list_swarms).post(submit_swarm))
        .route("/v1/swarms/{id}", get(get_swarm))
        .route("/v1/swarms/{id}/cancel", post(cancel_swarm))
        .route("/v1/events", get(ws_events))
        .route("/v1/hands/{id}/stream", get(ws_hand_stream))
        .fallback(fallback_not_found)
        .with_state(state)
}

// =============================================================================
// Daemon metadata & lifecycle endpoints
// =============================================================================

async fn get_health(
    State(state): State<DaemonState>,
    headers: HeaderMap,
) -> Result<Json<ApiEnvelope<HealthResponse>>, ApiError> {
    let _ = state.authenticate_headers(&headers).await?;
    let health = state
        .supervisor
        .health(state.edition(), state.uptime_secs());
    Ok(Json(ApiEnvelope::ok(health)))
}

async fn get_budget_metrics(
    State(state): State<DaemonState>,
    headers: HeaderMap,
) -> Result<Json<ApiEnvelope<BudgetSnapshot>>, ApiError> {
    let _ = state.authenticate_headers(&headers).await?;
    let budget = state.supervisor.budget_snapshot();
    Ok(Json(ApiEnvelope::ok(budget)))
}

async fn get_license(
    State(state): State<DaemonState>,
    headers: HeaderMap,
) -> Result<Json<ApiEnvelope<LicenseStatusResponse>>, ApiError> {
    let _ = state.authenticate_headers(&headers).await?;
    let status = state.entitlements.status(state.license_path.clone());
    Ok(Json(ApiEnvelope::ok(status)))
}

async fn post_shutdown(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<ApiEnvelope<ShutdownResponse>>), ApiError> {
    let _ = state.authenticate_headers(&headers).await?;
    let req: ShutdownRequest = parse_optional_json_body(&body)?;
    state.trigger_shutdown();
    Ok((
        StatusCode::ACCEPTED,
        Json(ApiEnvelope::ok(ShutdownResponse {
            shutting_down: true,
            force: req.force,
        })),
    ))
}

// =============================================================================
// Enclave endpoints
// =============================================================================

async fn list_enclaves(
    State(state): State<DaemonState>,
    headers: HeaderMap,
) -> Result<Json<ApiEnvelope<Vec<EnclaveConfig>>>, ApiError> {
    let (_auth, source) = state.authenticate_headers(&headers).await?;
    let enclaves = state.supervisor.list_enclaves(source).await?;
    Ok(Json(ApiEnvelope::ok(enclaves)))
}

async fn get_enclave(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Json<ApiEnvelope<EnclaveConfig>>, ApiError> {
    let (_auth, source) = state.authenticate_headers(&headers).await?;
    let enclave = state.supervisor.get_enclave(source, &name).await?;
    Ok(Json(ApiEnvelope::ok(enclave)))
}

async fn upsert_enclave(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<ApiEnvelope<EnclaveConfig>>), ApiError> {
    let (_auth, source) = state.authenticate_headers(&headers).await?;
    let cfg: EnclaveConfig = parse_json_body(&body)?;
    if source != CallerSource::HumanLocal && cfg.policy.mode == EnclavePolicyMode::HumanOnly {
        return Err(SahasraError::PolicyDenied(format!(
            "POLICY_FORBIDDEN: `{source:?}` callers cannot create or modify `human_only` enclave `{}`",
            cfg.enclave.name
        ))
        .into());
    }
    if source != CallerSource::HumanLocal
        && let Err(err @ SahasraError::PolicyDenied(_)) = state
            .supervisor
            .get_enclave(source, &cfg.enclave.name)
            .await
    {
        return Err(err.into());
    }
    state.supervisor.register_enclave(cfg.clone()).await?;
    Ok((StatusCode::CREATED, Json(ApiEnvelope::ok(cfg))))
}

// =============================================================================
// Hand CRUD, actions & lifecycle endpoints
// =============================================================================

async fn list_hands(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    Query(query): Query<ListHandsQuery>,
) -> Result<Json<ApiEnvelope<Vec<HandSummary>>>, ApiError> {
    let (_auth, source) = state.authenticate_headers(&headers).await?;
    let state_filter = match query
        .state
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(parse_hand_state(raw)?),
        None => None,
    };
    let enclave_filter = query
        .enclave
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut hands = state
        .supervisor
        .list_hands(source, state_filter, enclave_filter)
        .await?;
    if query.include_hibernated == Some(false) {
        hands.retain(|hand| hand.state != HandState::Hibernated);
    }
    Ok(Json(ApiEnvelope::ok(hands)))
}

async fn create_hand(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<ApiEnvelope<HandSummary>>), ApiError> {
    let (auth, source) = state.authenticate_headers(&headers).await?;
    let req: CreateHandRequest = parse_json_body(&body)?;
    let summary = state.supervisor.create_hand(&auth, source, req).await?;
    Ok((StatusCode::CREATED, Json(ApiEnvelope::ok(summary))))
}

async fn get_hand(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<ApiEnvelope<HandSummary>>, ApiError> {
    let (_auth, source) = state.authenticate_headers(&headers).await?;
    let summary = resolve_hand(&state, source, &id).await?;
    Ok(Json(ApiEnvelope::ok(summary)))
}

async fn delete_hand(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<ApiEnvelope<HandSummary>>, ApiError> {
    let (auth, source) = state.authenticate_headers(&headers).await?;
    let hand = resolve_hand(&state, source, &id).await?;
    let closed = state.supervisor.close_hand(&auth, &hand.hand_id).await?;
    Ok(Json(ApiEnvelope::ok(closed)))
}

async fn navigate_hand(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<ApiEnvelope<NavigationResult>>, ApiError> {
    let (auth, source) = state.authenticate_headers(&headers).await?;
    let hand = resolve_hand(&state, source, &id).await?;
    let req: NavigateRequest = parse_json_body(&body)?;

    let action = req
        .action
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| "goto".to_owned(), str::to_ascii_lowercase);

    let nav = match action.as_str() {
        "goto" => {
            let url = req
                .url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    SahasraError::InvalidConfig(
                        "navigate request requires a non-empty `url` for `goto` action".to_owned(),
                    )
                })?;
            state
                .supervisor
                .navigate(&auth, source, &hand.hand_id, url)
                .await?
        }
        "back" | "forward" | "reload" => {
            let expr = match action.as_str() {
                "back" => "window.history.back()",
                "forward" => "window.history.forward()",
                _ => "window.location.reload()",
            };
            let act_req = ActRequest {
                actions: vec![ActKind::Eval {
                    expression: expr.to_owned(),
                }],
            };
            let resp = state
                .supervisor
                .act(&auth, source, &hand.hand_id, &act_req)
                .await?;
            let refreshed = state.supervisor.get_hand(source, &hand.hand_id).await.ok();
            NavigationResult {
                url: resp.url,
                title: refreshed.and_then(|s| s.title).unwrap_or_default(),
                frame_id: None,
                loader_id: None,
                http_status: None,
            }
        }
        other => {
            return Err(SahasraError::InvalidConfig(format!(
                "unsupported navigate action `{other}`; expected `goto`, `back`, `forward`, or `reload`"
            ))
            .into());
        }
    };

    Ok(Json(ApiEnvelope::ok(nav)))
}

async fn snapshot_hand(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<ApiEnvelope<SnapshotResponse>>, ApiError> {
    let (auth, source) = state.authenticate_headers(&headers).await?;
    let hand = resolve_hand(&state, source, &id).await?;
    let req: SnapshotRequest = parse_optional_json_body(&body)?;
    let resp = state
        .supervisor
        .snapshot(&auth, source, &hand.hand_id, &req)
        .await?;
    Ok(Json(ApiEnvelope::ok(resp)))
}

async fn act_hand(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<ApiEnvelope<ActResponse>>, ApiError> {
    let (auth, source) = state.authenticate_headers(&headers).await?;
    let hand = resolve_hand(&state, source, &id).await?;
    let req: ActRequest = parse_json_body(&body)?;
    let resp = state
        .supervisor
        .act(&auth, source, &hand.hand_id, &req)
        .await?;
    Ok(Json(ApiEnvelope::ok(resp)))
}

async fn batch_hand(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<ApiEnvelope<ActResponse>>, ApiError> {
    let (auth, source) = state.authenticate_headers(&headers).await?;
    let hand = resolve_hand(&state, source, &id).await?;
    let req: ActRequest = parse_json_body(&body)?;
    let resp = state
        .supervisor
        .act(&auth, source, &hand.hand_id, &req)
        .await?;
    Ok(Json(ApiEnvelope::ok(resp)))
}

async fn takeover_hand(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<ApiEnvelope<HandSummary>>, ApiError> {
    let (auth, source) = state.authenticate_headers(&headers).await?;
    let hand = resolve_hand(&state, source, &id).await?;
    let req: TakeoverRequest = parse_optional_json_body(&body)?;
    let updated = state
        .supervisor
        .takeover(&auth, &hand.hand_id, req.reason)
        .await?;
    Ok(Json(ApiEnvelope::ok(updated)))
}

async fn pause_hand(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<ApiEnvelope<HandSummary>>, ApiError> {
    let (auth, source) = state.authenticate_headers(&headers).await?;
    let hand = resolve_hand(&state, source, &id).await?;
    let req: PauseRequest = parse_optional_json_body(&body)?;
    let updated = state
        .supervisor
        .pause(&auth, &hand.hand_id, req.reason)
        .await?;
    Ok(Json(ApiEnvelope::ok(updated)))
}

async fn resume_hand(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<ApiEnvelope<HandSummary>>, ApiError> {
    let (auth, source) = state.authenticate_headers(&headers).await?;
    let hand = resolve_hand(&state, source, &id).await?;
    if hand.state == HandState::Paused
        && hand.interaction_mode == InteractionMode::Takeover
        && source != CallerSource::HumanLocal
    {
        return Err(SahasraError::PolicyDenied(format!(
            "HAND_IN_TAKEOVER: only a local human operator may release active takeover on hand `{}`",
            hand.hand_id
        ))
        .into());
    }
    let req: ResumeRequest = parse_optional_json_body(&body)?;
    let refresh_snapshot = req.snapshot;
    let note = req.resolved_note();
    let updated = state
        .supervisor
        .resume(&auth, &hand.hand_id, refresh_snapshot, note)
        .await?;
    Ok(Json(ApiEnvelope::ok(updated)))
}

async fn hibernate_hand(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<ApiEnvelope<HandSummary>>, ApiError> {
    let (auth, source) = state.authenticate_headers(&headers).await?;
    let hand = resolve_hand(&state, source, &id).await?;
    let updated = state.supervisor.hibernate(&auth, &hand.hand_id).await?;
    Ok(Json(ApiEnvelope::ok(updated)))
}

async fn patch_interaction_mode(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<ApiEnvelope<HandSummary>>, ApiError> {
    let (_auth, source) = state.authenticate_headers(&headers).await?;
    let hand = resolve_hand(&state, source, &id).await?;
    let req: InteractionModeRequest = parse_json_body(&body)?;
    let updated = state
        .supervisor
        .set_interaction_mode(&hand.hand_id, req.interaction_mode)
        .await?;
    Ok(Json(ApiEnvelope::ok(updated)))
}

// =============================================================================
// Swarm endpoints
// =============================================================================

async fn submit_swarm(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<ApiEnvelope<SwarmRunStatus>>), ApiError> {
    let (auth, source) = state.authenticate_headers(&headers).await?;
    let req: SwarmRunRequest = parse_json_body(&body)?;

    if source != CallerSource::HumanLocal {
        if let Err(err @ SahasraError::PolicyDenied(_)) =
            state.supervisor.get_enclave(source, &req.enclave).await
        {
            return Err(err.into());
        }
        for task in &req.tasks {
            if let Some(enclave) = &task.enclave
                && let Err(err @ SahasraError::PolicyDenied(_)) =
                    state.supervisor.get_enclave(source, enclave).await
            {
                return Err(err.into());
            }
        }
    }

    let status = state.swarm_scheduler.submit(auth, source, req).await?;
    Ok((StatusCode::CREATED, Json(ApiEnvelope::ok(status))))
}

async fn list_swarms(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    Query(query): Query<ListSwarmsQuery>,
) -> Result<Json<ApiEnvelope<Vec<SwarmRunStatus>>>, ApiError> {
    let _ = state.authenticate_headers(&headers).await?;
    let limit = query
        .limit
        .unwrap_or(DEFAULT_SWARM_LIST_LIMIT)
        .clamp(1, MAX_SWARM_LIST_LIMIT);
    let runs = state.swarm_scheduler.list(limit).await?;
    Ok(Json(ApiEnvelope::ok(runs)))
}

async fn get_swarm(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<ApiEnvelope<SwarmRunStatus>>, ApiError> {
    let _ = state.authenticate_headers(&headers).await?;
    let status = state.swarm_scheduler.status(&id).await?;
    Ok(Json(ApiEnvelope::ok(status)))
}

async fn cancel_swarm(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<ApiEnvelope<SwarmRunStatus>>, ApiError> {
    let _ = state.authenticate_headers(&headers).await?;
    let status = state.swarm_scheduler.cancel(&id).await?;
    Ok(Json(ApiEnvelope::ok(status)))
}

// =============================================================================
// WebSocket: GET /v1/events
// =============================================================================

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum EventsControlFrame {
    Subscribe {
        #[serde(default)]
        topics: Vec<String>,
        #[serde(default)]
        hand_ids: Vec<HandId>,
    },
    Ping,
}

async fn ws_events(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let (_auth, source) = state.authenticate_headers(&headers).await?;
    // Subscribe synchronously before the upgrade completes so events published immediately
    // after the handshake are not missed.
    let stream = state.event_bus.subscribe();
    Ok(ws.on_upgrade(move |socket| drive_events_ws(socket, state, source, stream)))
}

async fn drive_events_ws(
    mut socket: WebSocket,
    state: DaemonState,
    source: CallerSource,
    mut stream: sahasra_swarm::FilteredEventStream,
) {
    let mut shutdown_rx = state.subscribe_shutdown();

    loop {
        if *shutdown_rx.borrow() {
            let _ = socket.send(Message::Close(None)).await;
            break;
        }

        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    let _ = socket.send(Message::Close(None)).await;
                    break;
                }
            }
            next_event = stream.recv() => {
                let Some(mut envelope) = next_event else {
                    break;
                };
                if !is_event_visible_to_caller(&state, source, &mut envelope).await {
                    continue;
                }
                let Ok(text) = serde_json::to_string(&envelope) else {
                    continue;
                };
                if socket.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        match serde_json::from_str::<EventsControlFrame>(text.as_str()) {
                            Ok(EventsControlFrame::Subscribe { topics, hand_ids }) => {
                                match parse_event_topics(&topics) {
                                    Ok(parsed_topics) => {
                                        stream.set_filter(EventFilter {
                                            topics: parsed_topics,
                                            hand_ids,
                                        });
                                    }
                                    Err(err) => {
                                        let payload = json!({
                                            "type": "error",
                                            "error": ApiErrorBody::from(&err),
                                        });
                                        if let Ok(encoded) = serde_json::to_string(&payload)
                                            && socket.send(Message::Text(encoded.into())).await.is_err()
                                        {
                                            break;
                                        }
                                    }
                                }
                            }
                            Ok(EventsControlFrame::Ping) => {
                                if socket.send(Message::Pong(Bytes::new())).await.is_err() {
                                    break;
                                }
                            }
                            Err(err) => {
                                debug!(error = %err, "ignoring invalid /v1/events client control frame");
                                let api_err = SahasraError::InvalidConfig(format!(
                                    "invalid /v1/events control frame: {err}"
                                ));
                                let payload = json!({
                                    "type": "error",
                                    "error": ApiErrorBody::from(&api_err),
                                });
                                if let Ok(encoded) = serde_json::to_string(&payload)
                                    && socket.send(Message::Text(encoded.into())).await.is_err()
                                {
                                    break;
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(Message::Binary(_) | Message::Pong(_))) => {}
                    Some(Err(err)) => {
                        debug!(error = %err, "/v1/events WebSocket read error");
                        break;
                    }
                }
            }
        }
    }
}

async fn is_event_visible_to_caller(
    state: &DaemonState,
    source: CallerSource,
    envelope: &mut EventEnvelope,
) -> bool {
    if source == CallerSource::HumanLocal {
        return true;
    }

    match &mut envelope.event {
        DaemonEvent::HandStateChanged { hand_id, .. }
        | DaemonEvent::CursorMoved { hand_id, .. }
        | DaemonEvent::ScreencastFrame { hand_id, .. }
        | DaemonEvent::TakeoverRequested { hand_id, .. } => {
            state.supervisor.get_hand(source, hand_id).await.is_ok()
        }
        DaemonEvent::AuditLogged { record } => state
            .supervisor
            .get_enclave(source, &record.enclave)
            .await
            .is_ok(),
        DaemonEvent::RamPressureWarning { affected_hands, .. } => {
            let mut visible_hands = Vec::with_capacity(affected_hands.len());
            for hand_id in affected_hands.iter() {
                if state.supervisor.get_hand(source, hand_id).await.is_ok() {
                    visible_hands.push(hand_id.clone());
                }
            }
            *affected_hands = visible_hands;
            true
        }
    }
}

fn parse_event_topics(raw_topics: &[String]) -> SahasraResult<Vec<EventTopic>> {
    let mut topics = Vec::new();
    for raw in raw_topics {
        let normalized = raw.trim().to_ascii_lowercase();
        if normalized.is_empty() || normalized == "*" || normalized == "all" {
            return Ok(Vec::new());
        }
        let topic = match normalized.as_str() {
            "swarm" => EventTopic::Audit,
            other => other.parse::<EventTopic>().map_err(|_| {
                SahasraError::InvalidConfig(format!(
                    "unknown event topic `{other}`; expected hand|cursor|screencast|takeover|budget|audit|swarm"
                ))
            })?,
        };
        if !topics.contains(&topic) {
            topics.push(topic);
        }
    }
    Ok(topics)
}

// =============================================================================
// WebSocket: GET /v1/hands/{id}/stream
// =============================================================================

#[derive(Debug, Serialize)]
struct OutboundScreencastFrame<'a> {
    #[serde(rename = "type")]
    msg_type: &'static str,
    #[serde(flatten)]
    frame: &'a ScreencastFrameData,
}

#[derive(Debug)]
enum StreamInboundMessage {
    Ack { frame_id: u64 },
    Pointer(PointerInputEvent),
    Key(KeyInputEvent),
    Ping,
}

async fn ws_hand_stream(
    State(state): State<DaemonState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<StreamQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let (_auth, source) = state.authenticate_headers(&headers).await?;
    let hand = resolve_hand(&state, source, &id).await?;
    let cfg = query.to_screencast_config();
    let frame_rx = state
        .supervisor
        .start_screencast(source, &hand.hand_id, cfg)
        .await?;
    let hand_id = hand.hand_id;

    Ok(ws.on_upgrade(move |socket| drive_hand_stream_ws(socket, state, source, hand_id, frame_rx)))
}

async fn drive_hand_stream_ws(
    mut socket: WebSocket,
    state: DaemonState,
    source: CallerSource,
    hand_id: HandId,
    mut frame_rx: broadcast::Receiver<ScreencastFrameData>,
) {
    let mut shutdown_rx = state.subscribe_shutdown();
    let mut in_flight: VecDeque<u64> = VecDeque::with_capacity(MAX_SCREENCAST_IN_FLIGHT);

    loop {
        if *shutdown_rx.borrow() {
            let _ = socket.send(Message::Close(None)).await;
            break;
        }

        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    let _ = socket.send(Message::Close(None)).await;
                    break;
                }
            }
            frame_res = frame_rx.recv() => {
                match frame_res {
                    Ok(frame) => {
                        if in_flight.len() >= MAX_SCREENCAST_IN_FLIGHT {
                            debug!(
                                hand_id = %hand_id,
                                dropped_frame_id = frame.frame_id,
                                in_flight = in_flight.len(),
                                "dropping screencast frame due to unacknowledged in-flight limit"
                            );
                            continue;
                        }
                        let wire = OutboundScreencastFrame {
                            msg_type: "screencast.frame",
                            frame: &frame,
                        };
                        let Ok(encoded) = serde_json::to_string(&wire) else {
                            continue;
                        };
                        if socket.send(Message::Text(encoded.into())).await.is_err() {
                            break;
                        }
                        in_flight.push_back(frame.frame_id);
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        warn!(
                            hand_id = %hand_id,
                            skipped,
                            "screencast stream lagged; dropping stale frames"
                        );
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        let _ = socket.send(Message::Close(None)).await;
                        break;
                    }
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        if !handle_stream_text_message(
                            &mut socket,
                            &state,
                            source,
                            &hand_id,
                            &mut in_flight,
                            text.as_str(),
                        )
                        .await
                        {
                            break;
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(Message::Binary(_) | Message::Pong(_))) => {}
                    Some(Err(err)) => {
                        debug!(hand_id = %hand_id, error = %err, "hand stream WebSocket error");
                        break;
                    }
                }
            }
        }
    }

    let _ = state.supervisor.stop_screencast(source, &hand_id).await;
}

async fn handle_stream_text_message(
    socket: &mut WebSocket,
    state: &DaemonState,
    source: CallerSource,
    hand_id: &HandId,
    in_flight: &mut VecDeque<u64>,
    text: &str,
) -> bool {
    match parse_stream_inbound(text) {
        Ok(StreamInboundMessage::Ack { frame_id }) => {
            if let Some(pos) = in_flight.iter().position(|&id| id == frame_id) {
                in_flight.remove(pos);
            }
            true
        }
        Ok(StreamInboundMessage::Pointer(event)) => {
            if let Err(err) = state
                .supervisor
                .dispatch_pointer_input(source, hand_id, event)
                .await
                && send_ws_error(socket, &err).await.is_err()
            {
                return false;
            }
            true
        }
        Ok(StreamInboundMessage::Key(event)) => {
            if let Err(err) = state
                .supervisor
                .dispatch_key_input(source, hand_id, event)
                .await
                && send_ws_error(socket, &err).await.is_err()
            {
                return false;
            }
            true
        }
        Ok(StreamInboundMessage::Ping) => socket.send(Message::Pong(Bytes::new())).await.is_ok(),
        Err(err) => send_ws_error(socket, &err).await.is_ok(),
    }
}

async fn send_ws_error(socket: &mut WebSocket, err: &SahasraError) -> Result<(), ()> {
    let payload = json!({
        "type": "error",
        "error": ApiErrorBody::from(err),
    });
    let Ok(encoded) = serde_json::to_string(&payload) else {
        return Ok(());
    };
    socket
        .send(Message::Text(encoded.into()))
        .await
        .map_err(|_| ())
}

fn parse_stream_inbound(raw: &str) -> SahasraResult<StreamInboundMessage> {
    let value: Value = serde_json::from_str(raw).map_err(|err| {
        SahasraError::InvalidConfig(format!("invalid stream WebSocket JSON: {err}"))
    })?;
    let Some(obj) = value.as_object() else {
        return Err(SahasraError::InvalidConfig(
            "stream WebSocket frame must be a JSON object".to_owned(),
        ));
    };

    let msg_type = obj
        .get("type")
        .and_then(Value::as_str)
        .map(str::trim)
        .map(str::to_ascii_lowercase);

    match msg_type.as_deref() {
        Some("screencast.ack" | "screencast_ack" | "ack") => {
            let frame_id = obj.get("frame_id").and_then(Value::as_u64).ok_or_else(|| {
                SahasraError::InvalidConfig(
                    "screencast ACK frame requires integer `frame_id`".to_owned(),
                )
            })?;
            Ok(StreamInboundMessage::Ack { frame_id })
        }
        Some("pointer" | "input.pointer" | "input.mouse" | "input.wheel") => {
            let candidate = obj.get("event").cloned().unwrap_or(value);
            let event: PointerInputEvent = serde_json::from_value(candidate).map_err(|err| {
                SahasraError::InvalidConfig(format!("invalid PointerInputEvent payload: {err}"))
            })?;
            Ok(StreamInboundMessage::Pointer(event))
        }
        Some("key" | "keyboard" | "input.key" | "input.keyboard") => {
            let candidate = obj.get("event").cloned().unwrap_or(value);
            let event: KeyInputEvent = serde_json::from_value(candidate).map_err(|err| {
                SahasraError::InvalidConfig(format!("invalid KeyInputEvent payload: {err}"))
            })?;
            Ok(StreamInboundMessage::Key(event))
        }
        Some("ping") => Ok(StreamInboundMessage::Ping),
        Some(other) => Err(SahasraError::InvalidConfig(format!(
            "unsupported stream WebSocket message type `{other}`"
        ))),
        None => {
            // Allow bare serialized `PointerInputEvent` or `KeyInputEvent` payloads when `type` is omitted.
            if obj.contains_key("key") {
                let event: KeyInputEvent = serde_json::from_value(value).map_err(|err| {
                    SahasraError::InvalidConfig(format!("invalid KeyInputEvent payload: {err}"))
                })?;
                Ok(StreamInboundMessage::Key(event))
            } else if obj.contains_key("x") && obj.contains_key("y") {
                let event: PointerInputEvent = serde_json::from_value(value).map_err(|err| {
                    SahasraError::InvalidConfig(format!("invalid PointerInputEvent payload: {err}"))
                })?;
                Ok(StreamInboundMessage::Pointer(event))
            } else {
                Err(SahasraError::InvalidConfig(
                    "stream WebSocket frame missing `type` field".to_owned(),
                ))
            }
        }
    }
}

// =============================================================================
// Shared route helpers
// =============================================================================

async fn resolve_hand(
    state: &DaemonState,
    source: CallerSource,
    id_or_name: &str,
) -> SahasraResult<HandSummary> {
    let trimmed = id_or_name.trim();
    if trimmed.is_empty() {
        return Err(SahasraError::HandNotFound(String::new()));
    }

    match state
        .supervisor
        .get_hand(source, &HandId::new(trimmed))
        .await
    {
        Ok(summary) => Ok(summary),
        Err(SahasraError::HandNotFound(_)) => {
            let hands = state.supervisor.list_hands(source, None, None).await?;
            // Prefer a live Hand matching `name`, falling back to the most recently updated match.
            let live_match = hands
                .iter()
                .rev()
                .find(|hand| hand.name == trimmed && hand.state.is_live())
                .cloned();
            if let Some(found) = live_match {
                return Ok(found);
            }
            hands
                .into_iter()
                .rev()
                .find(|hand| hand.name == trimmed)
                .ok_or_else(|| SahasraError::HandNotFound(trimmed.to_owned()))
        }
        Err(err) => Err(err),
    }
}

fn parse_json_body<T: DeserializeOwned>(bytes: &[u8]) -> SahasraResult<T> {
    serde_json::from_slice(bytes)
        .map_err(|err| SahasraError::InvalidConfig(format!("invalid JSON request body: {err}")))
}

fn parse_optional_json_body<T: DeserializeOwned + Default>(bytes: &[u8]) -> SahasraResult<T> {
    if bytes.is_empty() || bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(T::default());
    }
    parse_json_body(bytes)
}

fn parse_hand_state(raw: &str) -> SahasraResult<HandState> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "created" => Ok(HandState::Created),
        "starting" => Ok(HandState::Starting),
        "running" => Ok(HandState::Running),
        "paused" => Ok(HandState::Paused),
        "hibernated" => Ok(HandState::Hibernated),
        "closed" => Ok(HandState::Closed),
        "failed" => Ok(HandState::Failed),
        other => Err(SahasraError::InvalidConfig(format!(
            "unknown hand state filter `{other}`; expected created|starting|running|paused|hibernated|closed|failed"
        ))),
    }
}

async fn fallback_not_found() -> (StatusCode, Json<Value>) {
    (
        StatusCode::NOT_FOUND,
        Json(json!({
            "ok": false,
            "data": Value::Null,
            "error": {
                "code": "ROUTE_NOT_FOUND",
                "message": "requested control-plane route does not exist",
                "retryable": false
            }
        })),
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use sahasra_proto::{KeyEventKind, MouseButton, PointerEventKind};

    use super::*;

    #[test]
    fn parses_resume_request_with_both_note_and_human_note() {
        let both: ResumeRequest = serde_json::from_str(
            r#"{"snapshot":false,"human_note":"done in desk","note":"done in desk"}"#,
        )
        .unwrap();
        assert!(!both.snapshot);
        assert_eq!(both.resolved_note().as_deref(), Some("done in desk"));

        let empty: ResumeRequest = parse_optional_json_body(b"").unwrap();
        assert!(empty.snapshot);
        assert_eq!(empty.resolved_note(), None);

        let human_only: ResumeRequest =
            serde_json::from_str(r#"{"human_note":"2fa solved"}"#).unwrap();
        assert!(human_only.snapshot);
        assert_eq!(human_only.resolved_note().as_deref(), Some("2fa solved"));
    }

    #[test]
    fn parses_stream_inbound_ack_pointer_and_key_messages() {
        let ack = parse_stream_inbound(r#"{"type":"screencast.ack","frame_id":42}"#).unwrap();
        assert!(matches!(ack, StreamInboundMessage::Ack { frame_id: 42 }));

        let ptr = parse_stream_inbound(
            r#"{"type":"input.mouse","kind":"down","x":120.5,"y":88.0,"button":"left","click_count":1}"#,
        )
        .unwrap();
        match ptr {
            StreamInboundMessage::Pointer(ev) => {
                assert_eq!(ev.kind, PointerEventKind::Down);
                assert_eq!(ev.button, MouseButton::Left);
                assert!((ev.x - 120.5).abs() < f64::EPSILON);
            }
            other => panic!("expected Pointer, got {other:?}"),
        }

        let key = parse_stream_inbound(
            r#"{"type":"input.keyboard","event":{"kind":"down","key":"Enter"}}"#,
        )
        .unwrap();
        match key {
            StreamInboundMessage::Key(ev) => {
                assert_eq!(ev.kind, KeyEventKind::Down);
                assert_eq!(ev.key, "Enter");
            }
            other => panic!("expected Key, got {other:?}"),
        }
    }

    #[test]
    fn parses_event_topics_including_swarm_alias_and_wildcard() {
        let topics = parse_event_topics(&[
            "hand".to_owned(),
            "cursor".to_owned(),
            "swarm".to_owned(),
            "audit".to_owned(),
        ])
        .unwrap();
        assert_eq!(
            topics,
            vec![EventTopic::Hand, EventTopic::Cursor, EventTopic::Audit]
        );

        let wild = parse_event_topics(&["hand".to_owned(), "*".to_owned()]).unwrap();
        assert!(wild.is_empty());

        assert!(parse_event_topics(&["bogus".to_owned()]).is_err());
    }
}
