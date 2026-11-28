use std::path::PathBuf;

use axum::extract::{State, rejection::JsonRejection};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::playback::{Playback, PlaybackError, PlaybackStatus};
use crate::ingest::replay::PlaybackSpeed;

#[derive(Debug, Deserialize, TS)]
#[ts(export)]
pub struct StartLiveRequest {
    /// New local recording file; omit to stream without recording.
    #[ts(optional)]
    pub recording_path: Option<String>,
}

#[derive(Debug, Deserialize, TS)]
#[ts(export)]
pub struct LoadReplayRequest {
    /// Local recording path, relative to the service working directory or absolute.
    pub path: String,
}

#[derive(Debug, Deserialize, TS)]
#[ts(export)]
pub struct ReplaySpeedRequest {
    pub speed: f64,
}

#[derive(Debug, Deserialize, TS)]
#[ts(export)]
pub struct ReplaySeekRequest {
    #[ts(type = "number")]
    pub target_timestamp_ms: u64,
}

#[derive(Debug, Serialize, TS)]
#[ts(export)]
pub struct ApiErrorResponse {
    pub error: String,
}

struct ApiError(StatusCode, String);

impl From<PlaybackError> for ApiError {
    fn from(error: PlaybackError) -> Self {
        let status = match error {
            PlaybackError::NoRecording
            | PlaybackError::WrongMode
            | PlaybackError::LoadSuperseded => StatusCode::CONFLICT,
            PlaybackError::InvalidRecording(_) => StatusCode::UNPROCESSABLE_ENTITY,
            PlaybackError::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            PlaybackError::LiveConfiguration => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self(status, error.to_string())
    }
}

impl From<JsonRejection> for ApiError {
    fn from(error: JsonRejection) -> Self {
        Self(error.status(), error.body_text())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(ApiErrorResponse { error: self.1 })).into_response()
    }
}

type StatusResult = Result<Json<PlaybackStatus>, ApiError>;
type RequestBody<T> = Result<Json<T>, JsonRejection>;

pub fn router(playback: Playback) -> Router {
    Router::new()
        .route("/api/status", get(status))
        .route("/api/live/start", post(start_live))
        .route("/api/live/stop", post(stop_live))
        .route("/api/replay/load", post(load))
        .route("/api/replay/play", post(play))
        .route("/api/replay/pause", post(pause))
        .route("/api/replay/speed", post(speed))
        .route("/api/replay/seek", post(seek))
        .with_state(playback)
}

async fn status(State(playback): State<Playback>) -> StatusResult {
    Ok(Json(playback.status().await?))
}

async fn load(
    State(playback): State<Playback>,
    request: RequestBody<LoadReplayRequest>,
) -> StatusResult {
    let Json(request) = request?;
    Ok(Json(playback.load(PathBuf::from(request.path)).await?))
}

async fn play(State(playback): State<Playback>) -> StatusResult {
    Ok(Json(playback.play().await?))
}

async fn pause(State(playback): State<Playback>) -> StatusResult {
    Ok(Json(playback.pause().await?))
}

async fn speed(
    State(playback): State<Playback>,
    request: RequestBody<ReplaySpeedRequest>,
) -> StatusResult {
    let Json(request) = request?;
    let rate = PlaybackSpeed::from_multiplier(request.speed).ok_or_else(|| {
        ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "supported replay speeds are 1, 5, 10 and 20".into(),
        )
    })?;
    Ok(Json(playback.set_speed(rate).await?))
}

async fn seek(
    State(playback): State<Playback>,
    request: RequestBody<ReplaySeekRequest>,
) -> StatusResult {
    let Json(request) = request?;
    Ok(Json(playback.seek(request.target_timestamp_ms).await?))
}

async fn start_live(
    State(playback): State<Playback>,
    request: RequestBody<StartLiveRequest>,
) -> StatusResult {
    let Json(request) = request?;
    Ok(Json(
        playback
            .start_live(request.recording_path.map(PathBuf::from))
            .await?,
    ))
}

async fn stop_live(State(playback): State<Playback>) -> StatusResult {
    Ok(Json(playback.stop_live().await?))
}
