//! HTTP replay controls and independent delayed WebSocket streams.
//!
//! `GET /api/status` returns the playback phase, file, session offset in
//! milliseconds, speed, buffer count and most recent playback error.
//! Successful `POST /api/replay/{load,play,pause,speed,seek}` requests return
//! the same status. Load accepts `{"path":"fixtures/session.jsonl.zst"}` and
//! opens paused. Speed accepts `{"speed":5}`; seek accepts
//! `{"target_timestamp_ms":2000}` and reconstructs through that offset.
//! Play and pause take no body.
//!
//! `POST /api/live/start` takes `{}` or `{"recording_path":"race.jsonl.zst"}`.
//! Live credentials come from the service environment. `POST /api/live/stop`
//! drains the current stream and finalizes its recording. Replay load also
//! switches away from live mode. Status reports the selected source, connection
//! state, current subscriptions and recording activity.
//!
//! `/ws/live?delay_ms=30000` selects a 30-second delay before the first
//! snapshot. The default is zero. Send `{"delay_ms":5000}` as a text message
//! for an immediate lookup. Each eligible response is a JSON PitWallFrame.
//! Delays measure monotonic time since ingestion, independently of replay
//! speed. Clients receive no frame until there is eligible history. A load
//! or seek starts a new delay window.

pub mod api;
#[cfg(feature = "portable")]
mod assets;
mod circuit_layout;
mod maps;
pub mod playback;
pub mod ws;

pub use axum::Router;

use crate::buffer::DelayRing;
use playback::Playback;

/// One playback timeline and history per service, shared by all its clients.
pub fn router() -> Router {
    service().0
}

/// Return the control handle to let the process drain live recording on exit.
pub fn service() -> (Router, Playback) {
    let ring = DelayRing::default();
    let playback = Playback::new(ring.clone());
    let router = api::router(playback.clone())
        .merge(ws::router(ring))
        .merge(circuit_layout::router())
        .merge(maps::router());
    #[cfg(feature = "portable")]
    let router = router.fallback_service(axum::routing::get(assets::serve));
    (router, playback)
}
