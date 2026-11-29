mod distribution;
mod model;
#[cfg(test)]
mod tests;

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use tokio::sync::{Mutex, RwLock};
use ts_rs::TS;

use distribution::Snapshot;
use model::MapEvent;

const ASSETS: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/map_assets.rs"));
const ORIGIN: &str = "https://raw.githubusercontent.com/search233/pit-wall/map-data";
const REFRESH: Duration = Duration::from_secs(15 * 60);

struct Catalog {
    current: RwLock<Arc<Snapshot>>,
    directory: Option<PathBuf>,
    client: Option<reqwest::Client>,
    refresh_after: Mutex<Instant>,
    origin: String,
}

impl Catalog {
    fn refresh_in_background(self: &Arc<Self>) {
        let Ok(mut after) = self.refresh_after.try_lock() else {
            return;
        };
        if *after > Instant::now() || self.client.is_none() {
            return;
        }
        *after = Instant::now() + REFRESH;
        let catalog = self.clone();
        tokio::spawn(async move {
            let active = catalog.current.read().await.clone();
            let Some(client) = catalog.client.as_ref() else {
                return;
            };
            let refresh = distribution::refresh(
                &active,
                client,
                &catalog.origin,
                catalog.directory.as_deref(),
            );
            match tokio::time::timeout(Duration::from_secs(90), refresh).await {
                Ok(Ok(Some(new))) => *catalog.current.write().await = Arc::new(new),
                Ok(Ok(None)) => (),
                Ok(Err(err)) => tracing::debug!(%err, "map catalog refresh unavailable"),
                Err(_) => tracing::debug!("map catalog refresh timed out"),
            }
        });
    }
}

pub(super) fn router() -> Router {
    let directory = super::circuit_layout::cache_directory()
        .and_then(|p| p.parent().map(|d| d.join("map-packages-v1")));
    let built_in = Snapshot::bundled(ASSETS);
    let current = directory
        .as_deref()
        .and_then(|d| distribution::restore(&built_in, d))
        .unwrap_or(built_in);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(6))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("PitWall map package updater")
        .build()
        .ok();
    Router::new()
        .route("/api/maps/upcoming", get(upcoming))
        .route("/api/maps/layout", get(layout))
        .with_state(Arc::new(Catalog {
            current: RwLock::new(Arc::new(current)),
            directory,
            client,
            refresh_after: Mutex::new(Instant::now()),
            origin: ORIGIN.to_string(),
        }))
}

#[derive(Deserialize, TS)]
#[ts(export)]
struct MapPreviewQuery {
    at: Option<DateTime<Utc>>,
}

#[derive(Deserialize, TS)]
#[ts(export)]
struct MapLayoutQuery {
    year: u16,
    circuit_key: u32,
    at: Option<DateTime<Utc>>,
}

async fn upcoming(
    State(catalog): State<Arc<Catalog>>,
    Query(query): Query<MapPreviewQuery>,
) -> Json<Option<MapEvent>> {
    catalog.refresh_in_background();
    let snap = catalog.current.read().await;
    Json(
        snap.schedule
            .upcoming(query.at.unwrap_or_else(Utc::now))
            .cloned(),
    )
}

async fn layout(
    State(catalog): State<Arc<Catalog>>,
    Query(query): Query<MapLayoutQuery>,
) -> Response {
    catalog.refresh_in_background();
    let snap = catalog.current.read().await;
    let at = query.at.unwrap_or_else(Utc::now);
    let (current, next) = snap.layout(query.year, query.circuit_key, at);
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-map-catalog-source",
        HeaderValue::from_static(snap.source),
    );
    if let Some(date) = snap.published_at()
        && let Ok(value) = HeaderValue::from_str(&date.to_rfc3339())
    {
        headers.insert("x-map-catalog-published-at", value);
    }
    if let Some(date) = next
        && let Ok(value) = HeaderValue::from_str(&date.to_rfc3339())
    {
        headers.insert("x-next-map-revision", value);
    }
    match current {
        Some(map) => (headers, Json(map)).into_response(),
        None => (StatusCode::NOT_FOUND, headers).into_response(),
    }
}
