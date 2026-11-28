//! An independent cursor per connection; changing it immediately reselects a frame.

use std::time::Duration;

use anyhow::Result;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade, close_code};
use axum::extract::{Query, State};
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use axum::{Router, routing::get};
use serde::{Deserialize, Serialize};
use tokio::time::{MissedTickBehavior, interval};
use ts_rs::TS;

use crate::buffer::{DelayRing, MAX_DELAY_MS};

const PUSH_PERIOD: Duration = Duration::from_millis(200);
const INVALID_DELAY: &str = "expected delay_ms between 0 and 180000";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, TS)]
#[ts(export)]
pub struct SetDelay {
    #[ts(type = "number")]
    pub delay_ms: u64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum TimelineReset {
    TimelineReset,
}

#[derive(Deserialize, TS)]
#[ts(export)]
struct LiveQuery {
    #[ts(type = "number")]
    delay_ms: u64,
    #[serde(default)]
    confirm_delay: bool,
    #[serde(default)]
    timeline_resets: bool,
}

pub fn router(ring: DelayRing) -> Router {
    Router::new()
        .route("/ws/live", get(upgrade))
        .with_state(ring)
}

async fn upgrade(
    State(ring): State<DelayRing>,
    uri: Uri,
    ws: WebSocketUpgrade,
) -> Result<Response, (StatusCode, &'static str)> {
    // A delayed viewer can select its cursor before receiving its very first frame.
    let (initial_delay, confirm_delay, timeline_resets) = match uri.query() {
        None | Some("") => (0, false, false),
        Some(_) => {
            let query = Query::<LiveQuery>::try_from_uri(&uri)
                .map_err(|_| (StatusCode::BAD_REQUEST, INVALID_DELAY))?;
            (query.delay_ms, query.confirm_delay, query.timeline_resets)
        }
    };
    if initial_delay > MAX_DELAY_MS {
        return Err((StatusCode::BAD_REQUEST, INVALID_DELAY));
    }
    Ok(ws
        .max_message_size(1024)
        .max_frame_size(1024)
        .on_upgrade(move |socket| async move {
            if let Err(error) =
                live(socket, ring, initial_delay, confirm_delay, timeline_resets).await
            {
                tracing::debug!(%error, "live WebSocket disconnected");
            }
        }))
}

async fn live(
    mut socket: WebSocket,
    ring: DelayRing,
    mut delay_ms: u64,
    confirm_delay: bool,
    timeline_resets: bool,
) -> Result<()> {
    let mut resets = ring.subscribe_resets();
    let mut generation = *resets.borrow_and_update();
    let mut ticker = interval(PUSH_PERIOD);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            // Consume a pending cursor change before sending a periodic frame.
            biased;
            incoming = socket.recv() => match incoming.transpose()? {
                Some(Message::Text(text)) => match serde_json::from_str::<SetDelay>(&text) {
                    Ok(update) if update.delay_ms <= MAX_DELAY_MS => {
                        delay_ms = update.delay_ms;
                        if confirm_delay {
                            socket.send(Message::Text(serde_json::to_string(&update)?.into())).await?;
                        }
                    },
                    _ => {
                        socket.send(Message::Close(Some(CloseFrame {
                            code: close_code::POLICY, reason: INVALID_DELAY.into(),
                        }))).await?;
                        return Ok(());
                    }
                },
                Some(Message::Binary(_)) => {
                    socket.send(Message::Close(Some(CloseFrame {
                        code: close_code::UNSUPPORTED, reason: "expected a JSON text message".into(),
                    }))).await?;
                    return Ok(());
                }
                Some(Message::Close(_)) | None => return Ok(()),
                Some(Message::Ping(_) | Message::Pong(_)) => continue,
            },
            _ = resets.changed(), if timeline_resets => {},
            _ = ticker.tick() => {}
        }
        let (selected_generation, frame) = ring.select(delay_ms).await;
        if timeline_resets && selected_generation != generation {
            let reset = serde_json::to_string(&TimelineReset::TimelineReset)?;
            socket.send(Message::Text(reset.into())).await?;
            generation = selected_generation;
        }
        if let Some(frame) = frame {
            let text = serde_json::to_string(frame.as_ref())?;
            drop(frame);
            socket.send(Message::Text(text.into())).await?;
        }
    }
}
