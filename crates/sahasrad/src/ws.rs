//! Live `/v1/events` WebSocket event stream handler for `sahasrad`.

use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::IntoResponse;
use sahasra_core::DaemonEvent;
use tokio::sync::broadcast;

use crate::state::AppState;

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

async fn handle_event_socket(mut socket: WebSocket, mut rx: broadcast::Receiver<DaemonEvent>) {
    tracing::debug!("websocket subscriber connected to /v1/events");

    loop {
        tokio::select! {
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
