//! Live WebSocket stream handlers for `sahasrad` (`/v1/events` and `/v1/hands/{id}/stream`).

use std::time::Duration;

use axum::body::Bytes;
use axum::extract::rejection::QueryRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use sahasra_core::{DaemonEvent, HandId, SahasraError};
use tokio::sync::{broadcast, mpsc};
use tokio::time::{Instant, MissedTickBehavior, interval_at};

use crate::error::ApiError;
use crate::state::AppState;
use crate::v02_controls::{ScreencastQuery, ScreencastWireFrame};

/// Heartbeat `Ping` interval for WebSocket streams so desktop/SDK clients detect hot-swaps fast.
pub const WS_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(20);

/// Upgrades `GET /v1/events` into a live WebSocket stream broadcasting [`DaemonEvent`] JSON frames.
///
/// Subscribes to the daemon broadcast bus before accepting the WebSocket upgrade so that no events
/// emitted between upgrade acceptance and loop entry are lost.
#[allow(clippy::unused_async, clippy::needless_pass_by_value)]
pub async fn events_ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
) -> impl IntoResponse {
    let rx = state.subscribe_events();
    ws.on_upgrade(move |socket| handle_event_socket(socket, rx))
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

async fn handle_event_socket(mut socket: WebSocket, mut rx: broadcast::Receiver<DaemonEvent>) {
    tracing::debug!("websocket subscriber connected to /v1/events");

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
                    Some(Ok(Message::Text(_) | Message::Binary(_) | Message::Pong(_))) => {
                        tracing::trace!(
                            "ignoring unsolicited client websocket message on /v1/events"
                        );
                    }
                }
            }
        }
    }
}
