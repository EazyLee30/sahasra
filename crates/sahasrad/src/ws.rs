//! Live WebSocket stream handlers for `sahasrad` (`/v1/events` and `/v1/hands/{id}/stream`).

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::rejection::QueryRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, Path, Query, State};
use axum::response::{IntoResponse, Response};
use sahasra_core::{CallerSource, DaemonEvent, HandId, PolicyAction, SahasraError};
use serde::Deserialize;
use tokio::sync::{broadcast, mpsc};
use tokio::time::{Instant, MissedTickBehavior, interval_at};

use crate::backend::{HandListFilter, scope_request_auth};
use crate::error::ApiError;
use crate::phase7_control::RequestAuthContext;
use crate::state::AppState;
use crate::v02_controls::{ScreencastQuery, ScreencastWireFrame};

/// Heartbeat `Ping` interval for WebSocket streams so desktop/SDK clients detect hot-swaps fast.
pub const WS_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(20);

#[derive(Debug, Default)]
struct EventSubscriptionFilter {
    topics: Option<HashSet<String>>,
    hand_ids: Option<HashSet<String>>,
}

#[derive(Debug, Deserialize)]
struct WsSubscribeControlFrame {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    topics: Option<Vec<String>>,
    #[serde(default)]
    hand_ids: Option<Vec<String>>,
}

impl EventSubscriptionFilter {
    fn matches(&self, event: &DaemonEvent) -> bool {
        if let Some(ref topics) = self.topics
            && !event_matches_topics(event, topics)
        {
            return false;
        }
        if let Some(ref hand_ids) = self.hand_ids
            && !event_matches_hand_ids(event, hand_ids)
        {
            return false;
        }
        true
    }
}

fn event_matches_topics(event: &DaemonEvent, topics: &HashSet<String>) -> bool {
    if topics.contains("*") || topics.contains("all") {
        return true;
    }
    let candidates: &[&str] = match event {
        DaemonEvent::HandDownloadChanged { .. } => {
            &["download", "downloads", "hand_download_changed"]
        }
        DaemonEvent::HandStateChanged { .. } => &["hand", "hands", "hand_state_changed"],
        DaemonEvent::CursorMoved { .. } => &["cursor", "cursor_moved"],
        DaemonEvent::ScreencastFrame { .. } => &["screencast", "screencast_frame", "frame"],
        DaemonEvent::TakeoverRequested { .. } => &["takeover", "takeover_requested"],
        DaemonEvent::RamPressureWarning { .. } => &[
            "ram",
            "budget",
            "ram_pressure",
            "ram_pressure_warning",
            "governor",
        ],
        DaemonEvent::AuditLogged { .. } => &["audit", "audit_logged"],
    };
    candidates.iter().any(|alias| topics.contains(*alias))
}

fn event_matches_hand_ids(event: &DaemonEvent, hand_ids: &HashSet<String>) -> bool {
    match event {
        DaemonEvent::HandStateChanged { hand_id, .. }
        | DaemonEvent::HandDownloadChanged { hand_id, .. }
        | DaemonEvent::CursorMoved { hand_id, .. }
        | DaemonEvent::ScreencastFrame { hand_id, .. }
        | DaemonEvent::TakeoverRequested { hand_id, .. } => hand_ids.contains(hand_id.as_str()),
        DaemonEvent::RamPressureWarning { affected_hands, .. } => affected_hands
            .iter()
            .any(|hand_id| hand_ids.contains(hand_id.as_str())),
        DaemonEvent::AuditLogged { record } => record
            .hand_id
            .as_ref()
            .is_some_and(|hand_id| hand_ids.contains(hand_id.as_str())),
    }
}

/// Upgrades `GET /v1/events` into a live WebSocket stream broadcasting [`DaemonEvent`] JSON frames.
///
/// Subscribes to the daemon broadcast bus before accepting the WebSocket upgrade so that no events
/// emitted between upgrade acceptance and loop entry are lost.
#[allow(clippy::unused_async, clippy::needless_pass_by_value)]
pub async fn events_ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    caller: Option<Extension<RequestAuthContext>>,
) -> impl IntoResponse {
    let rx = state.subscribe_events();
    let caller_ctx = caller.map(|Extension(ctx)| ctx);
    ws.on_upgrade(move |socket| async move {
        if let Some(ctx) = caller_ctx {
            scope_request_auth(
                ctx.clone(),
                handle_event_socket(socket, rx, state, Some(ctx)),
            )
            .await;
        } else {
            handle_event_socket(socket, rx, state, None).await;
        }
    })
}

/// Upgrades `GET /v1/hands/{id}/stream` into a live WebSocket stream emitting
/// [`ScreencastWireFrame`] JSON frames for a single Hand.
///
/// Validates query parameters and starts the backend screencast stream before accepting the
/// WebSocket upgrade so missing hands (`404`) or hibernated/closed hands (`409`) return a proper
/// JSON [`ApiError`] response.
#[allow(clippy::needless_pass_by_value)]
pub async fn hand_screencast_ws_handler(
    ws: WebSocketUpgrade,
    Path(id): Path<String>,
    query: Result<Query<ScreencastQuery>, QueryRejection>,
    State(state): State<AppState>,
) -> Result<Response, ApiError> {
    let params = query.map(|Query(inner)| inner).map_err(|err| {
        ApiError(SahasraError::InvalidConfig(format!(
            "invalid screencast query parameters: {err}"
        )))
    })?;
    let fps_target = params.effective_fps();
    let config = params.to_screencast_config();
    let rx = state
        .backend()
        .start_hand_screencast(HandId::new(id), config)
        .await?;
    Ok(ws
        .on_upgrade(move |socket| handle_screencast_socket(socket, rx, fps_target))
        .into_response())
}

async fn handle_screencast_socket(
    mut socket: WebSocket,
    mut rx: mpsc::Receiver<ScreencastWireFrame>,
    fps_target: u8,
) {
    tracing::debug!(
        fps_target,
        "websocket subscriber connected to hand screencast stream"
    );

    let mut heartbeat = interval_at(
        Instant::now() + WS_HEARTBEAT_INTERVAL,
        WS_HEARTBEAT_INTERVAL,
    );
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                if let Err(err) = socket.send(Message::Ping(Bytes::new())).await {
                    tracing::debug!(
                        %err,
                        "websocket heartbeat ping failed; closing hand screencast stream"
                    );
                    let _ = socket.send(Message::Close(None)).await;
                    break;
                }
            }
            maybe_frame = rx.recv() => {
                if let Some(mut frame) = maybe_frame {
                    frame.fps_target = fps_target;
                    let json = match serde_json::to_string(&frame) {
                        Ok(serialized) => serialized,
                        Err(err) => {
                            tracing::warn!(
                                %err,
                                hand_id = %frame.hand_id,
                                seq = frame.seq,
                                "failed to serialize screencast wire frame for websocket subscriber"
                            );
                            continue;
                        }
                    };

                    if let Err(err) = socket.send(Message::Text(json.into())).await {
                        tracing::debug!(
                            %err,
                            "websocket client send failed; closing hand screencast stream"
                        );
                        break;
                    }
                } else {
                    let _ = socket.send(Message::Close(None)).await;
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Ping(payload))) => {
                        if let Err(err) = socket.send(Message::Pong(payload)).await {
                            tracing::debug!(
                                %err,
                                "failed to send websocket pong; closing hand screencast stream"
                            );
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => {
                        tracing::debug!("websocket client closed hand screencast connection");
                        break;
                    }
                    Some(Err(err)) => {
                        tracing::debug!(
                            %err,
                            "websocket client disconnected from hand screencast stream with error"
                        );
                        break;
                    }
                    Some(Ok(Message::Text(_) | Message::Binary(_) | Message::Pong(_))) => {
                        tracing::trace!(
                            "ignoring unsolicited client websocket message on hand screencast stream"
                        );
                    }
                }
            }
        }
    }
}

async fn seed_caller_hand_enclaves(
    state: &AppState,
    caller: Option<&RequestAuthContext>,
) -> HashMap<HandId, String> {
    let mut hand_enclaves = HashMap::new();
    let needs_visibility_filter = caller.is_some_and(|ctx| {
        ctx.is_enclave_scoped() || ctx.caller_source != CallerSource::HumanLocal
    });
    if needs_visibility_filter
        && let Ok(hands) = state.backend().list_hands(HandListFilter::default()).await
    {
        for hand in hands {
            hand_enclaves.insert(hand.hand_id, hand.enclave);
        }
    }
    hand_enclaves
}

async fn handle_event_socket(
    mut socket: WebSocket,
    mut rx: broadcast::Receiver<DaemonEvent>,
    state: AppState,
    caller: Option<RequestAuthContext>,
) {
    tracing::debug!("websocket subscriber connected to /v1/events");

    let mut filter = EventSubscriptionFilter::default();
    let mut hand_enclaves = seed_caller_hand_enclaves(&state, caller.as_ref()).await;

    let mut heartbeat = interval_at(
        Instant::now() + WS_HEARTBEAT_INTERVAL,
        WS_HEARTBEAT_INTERVAL,
    );
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                if let Err(err) = socket.send(Message::Ping(Bytes::new())).await {
                    tracing::debug!(
                        %err,
                        "websocket heartbeat ping failed; closing /v1/events stream"
                    );
                    let _ = socket.send(Message::Close(None)).await;
                    break;
                }
            }
            evt = rx.recv() => {
                match evt {
                    Ok(event) => {
                        if !event_allowed_for_caller(&event, caller.as_ref(), &state, &mut hand_enclaves).await {
                            continue;
                        }
                        if !filter.matches(&event) {
                            continue;
                        }

                        let json = match serde_json::to_string(&event) {
                            Ok(serialized) => serialized,
                            Err(err) => {
                                tracing::warn!(
                                    %err,
                                    "failed to serialize daemon event for websocket subscriber"
                                );
                                continue;
                            }
                        };

                        if let Err(err) = socket.send(Message::Text(json.into())).await {
                            tracing::debug!(
                                %err,
                                "websocket client send failed; closing /v1/events stream"
                            );
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(
                            skipped,
                            "websocket subscriber lagged behind daemon event bus"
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
                    Some(Ok(Message::Ping(payload))) => {
                        if let Err(err) = socket.send(Message::Pong(payload)).await {
                            tracing::debug!(
                                %err,
                                "failed to send websocket pong; closing /v1/events stream"
                            );
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => {
                        tracing::debug!("websocket client closed /v1/events connection");
                        break;
                    }
                    Some(Err(err)) => {
                        tracing::debug!(%err, "websocket client disconnected with error");
                        break;
                    }
                    Some(Ok(Message::Text(raw_text))) => {
                        apply_ws_control_frame(raw_text.as_str(), &mut filter, &state).await;
                    }
                    Some(Ok(Message::Binary(_) | Message::Pong(_))) => {
                        tracing::trace!(
                            "ignoring unsolicited client websocket message on /v1/events"
                        );
                    }
                }
            }
        }
    }
}

async fn apply_ws_control_frame(
    raw_text: &str,
    filter: &mut EventSubscriptionFilter,
    state: &AppState,
) {
    let Ok(frame) = serde_json::from_str::<WsSubscribeControlFrame>(raw_text) else {
        tracing::trace!("ignoring unrecognized client websocket text message on /v1/events");
        return;
    };
    if !frame.kind.eq_ignore_ascii_case("subscribe") {
        return;
    }

    filter.topics = frame.topics.and_then(|topics| {
        let normalized: HashSet<String> = topics
            .into_iter()
            .map(|topic| topic.trim().to_ascii_lowercase())
            .filter(|topic| !topic.is_empty())
            .collect();
        (!normalized.is_empty()).then_some(normalized)
    });

    filter.hand_ids = match frame.hand_ids {
        Some(raw_ids) => {
            let mut resolved = HashSet::new();
            for raw_id in raw_ids {
                let trimmed = raw_id.trim();
                if trimmed.is_empty() {
                    continue;
                }
                resolved.insert(trimmed.to_owned());
                if let Ok(summary) = state.backend().get_hand(&HandId::new(trimmed)).await {
                    resolved.insert(summary.hand_id.to_string());
                }
            }
            (!resolved.is_empty()).then_some(resolved)
        }
        None => None,
    };
}

async fn enclave_visible_to_caller(
    enclave: &str,
    req_auth: &RequestAuthContext,
    state: &AppState,
) -> bool {
    if !req_auth.allows_enclave(enclave) {
        return false;
    }
    if req_auth.caller_source == CallerSource::HumanLocal {
        return true;
    }
    state
        .backend()
        .check_enclave_policy(enclave, PolicyAction::ListEnclave)
        .await
        .is_ok()
}

async fn event_allowed_for_caller(
    event: &DaemonEvent,
    caller: Option<&RequestAuthContext>,
    state: &AppState,
    hand_enclaves: &mut HashMap<HandId, String>,
) -> bool {
    let Some(req_auth) = caller else {
        return true;
    };
    if !req_auth.is_enclave_scoped() && req_auth.caller_source == CallerSource::HumanLocal {
        return true;
    }

    match event {
        DaemonEvent::AuditLogged { record } => {
            if !enclave_visible_to_caller(&record.enclave, req_auth, state).await {
                return false;
            }
            if let Some(ref hand_id) = record.hand_id {
                hand_enclaves.insert(hand_id.clone(), record.enclave.clone());
            }
            true
        }
        DaemonEvent::HandStateChanged { hand_id, .. }
        | DaemonEvent::HandDownloadChanged { hand_id, .. }
        | DaemonEvent::CursorMoved { hand_id, .. }
        | DaemonEvent::ScreencastFrame { hand_id, .. }
        | DaemonEvent::TakeoverRequested { hand_id, .. } => {
            if let Ok(summary) = state.backend().get_hand(hand_id).await {
                hand_enclaves.insert(hand_id.clone(), summary.enclave.clone());
                return enclave_visible_to_caller(&summary.enclave, req_auth, state).await;
            }
            if let Some(enclave) = hand_enclaves.get(hand_id).cloned() {
                return enclave_visible_to_caller(&enclave, req_auth, state).await;
            }
            false
        }
        DaemonEvent::RamPressureWarning { affected_hands, .. } => {
            if affected_hands.is_empty() {
                return !req_auth.is_enclave_scoped();
            }
            for hand_id in affected_hands {
                let enclave = if let Ok(summary) = state.backend().get_hand(hand_id).await {
                    hand_enclaves.insert(hand_id.clone(), summary.enclave.clone());
                    Some(summary.enclave)
                } else {
                    hand_enclaves.get(hand_id).cloned()
                };
                let Some(name) = enclave else {
                    return false;
                };
                if !enclave_visible_to_caller(&name, req_auth, state).await {
                    return false;
                }
            }
            true
        }
    }
}
