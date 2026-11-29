mod cache;
mod data;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{Datelike, Utc};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use ts_rs::TS;

use super::api::ApiErrorResponse;
use data::{CircuitLayout, normalize};

const MAX_BYTES: usize = 1024 * 1024;
const ORIGIN: &str = "https://raw.githubusercontent.com/";
type Lookup = Result<CircuitLayout, StatusCode>;

#[derive(Debug, Clone, Eq, PartialEq, Deserialize, Serialize, TS)]
#[ts(export)]
pub struct CircuitLayoutQuery {
    pub year: u32,
    pub meeting: String,
    pub circuit_key: u32,
}

impl CircuitLayoutQuery {
    fn valid(&self) -> bool {
        (2018..=(Utc::now().year() as u32 + 1)).contains(&self.year)
            && (1..=100000).contains(&self.circuit_key)
            && (3..=120).contains(&self.meeting.len())
            && self.meeting.trim() == self.meeting
            && self
                .meeting
                .chars()
                .all(|c| c.is_alphanumeric() || " -’'".contains(c))
    }
}

struct Entry {
    query: CircuitLayoutQuery,
    expires: Instant,
    result: Lookup,
}

struct Catalog {
    base: Url,
    client: Client,
    dir: Option<PathBuf>,
    entries: Mutex<VecDeque<Entry>>,
    // Coalesce requests for the same circuit and limit concurrent upstream work.
    lanes: [Mutex<()>; 4],
}

impl Catalog {
    fn new(base: Url, dir: Option<PathBuf>) -> Result<Self, reqwest::Error> {
        let client = Client::builder()
            .timeout(Duration::from_secs(5))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("PitWall circuit-layout reader")
            .build()?;
        Ok(Self {
            client,
            base,
            dir,
            entries: Mutex::default(),
            lanes: Default::default(),
        })
    }

    async fn lookup(&self, query: CircuitLayoutQuery) -> Lookup {
        let _guard = self.lanes[query.circuit_key as usize % self.lanes.len()]
            .lock()
            .await;
        if let Some(hit) = self
            .entries
            .lock()
            .await
            .iter()
            .find(|e| e.query == query && e.expires > Instant::now())
        {
            return hit.result.clone();
        }
        let disk = if let Some(dir) = self.dir.clone() {
            let key = query.clone();
            tokio::task::spawn_blocking(move || cache::load(&dir, &key))
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        let retry = Duration::from_secs(300);
        let refresh = |layout: &CircuitLayout| {
            if layout.source_year < query.year {
                retry
            } else {
                Duration::from_secs(6 * 3600)
            }
        };
        let (result, ttl) = match disk {
            Some((layout, age)) if age < refresh(&layout) => {
                let ttl = refresh(&layout) - age;
                (Ok(layout), ttl)
            }
            stale => {
                let upstream = tokio::time::timeout(Duration::from_secs(15), self.fetch(&query))
                    .await
                    .unwrap_or(Err(StatusCode::SERVICE_UNAVAILABLE));
                match upstream {
                    Ok(layout) => {
                        if let Some(dir) = self.dir.clone() {
                            let key = query.clone();
                            let saved = layout.clone();
                            if let Ok(Err(err)) =
                                tokio::task::spawn_blocking(move || cache::save(&dir, key, saved))
                                    .await
                            {
                                tracing::warn!(%err, "could not cache circuit layout");
                            }
                        }
                        let ttl = refresh(&layout);
                        (Ok(layout), ttl)
                    }
                    Err(status) => (stale.map(|(layout, _)| layout).ok_or(status), retry),
                }
            }
        };
        let mut entries = self.entries.lock().await;
        entries.retain(|e| e.query != query && e.expires > Instant::now());
        if entries.len() >= 64 {
            entries.pop_front();
        }
        entries.push_back(Entry {
            query,
            expires: Instant::now() + ttl,
            result: result.clone(),
        });
        result
    }

    async fn fetch(&self, query: &CircuitLayoutQuery) -> Lookup {
        for year in (query.year.saturating_sub(2).max(2018)..=query.year).rev() {
            for session in ["Practice 1", "Race"] {
                let mut url = self.base.clone();
                url.path_segments_mut()
                    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
                    .pop_if_empty()
                    .extend([
                        "TracingInsights",
                        &year.to_string(),
                        "main",
                        &query.meeting,
                        session,
                        "corners.json",
                    ]);
                let mut response = self.client.get(url).send().await.map_err(|err| {
                    tracing::debug!(%err, "circuit catalog unavailable");
                    StatusCode::SERVICE_UNAVAILABLE
                })?;
                if response.status() == StatusCode::NOT_FOUND {
                    continue;
                }
                if !response.status().is_success() {
                    return Err(StatusCode::SERVICE_UNAVAILABLE);
                }
                if response
                    .content_length()
                    .is_some_and(|n| n > MAX_BYTES as u64)
                {
                    return Err(StatusCode::BAD_GATEWAY);
                }
                let mut bytes = Vec::new();
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
                {
                    if chunk.len() > MAX_BYTES - bytes.len() {
                        return Err(StatusCode::BAD_GATEWAY);
                    }
                    bytes.extend_from_slice(&chunk);
                }
                if let Ok(value) = serde_json::from_slice(&bytes)
                    && let Some(layout) = normalize(&value, query, year)
                {
                    return Ok(layout);
                }
            }
        }
        Err(StatusCode::NOT_FOUND)
    }
}

pub(super) fn cache_directory() -> Option<PathBuf> {
    cache::directory()
}

pub(super) fn router() -> Router {
    let catalog = Url::parse(ORIGIN)
        .ok()
        .and_then(|url| Catalog::new(url, cache::directory()).ok())
        .map(Arc::new);
    Router::new()
        .route("/api/circuit-layout", get(layout))
        .with_state(catalog)
}

async fn layout(
    State(catalog): State<Option<Arc<Catalog>>>,
    Query(query): Query<CircuitLayoutQuery>,
) -> Result<Json<CircuitLayout>, (StatusCode, Json<ApiErrorResponse>)> {
    let result = if !query.valid() {
        Err(StatusCode::BAD_REQUEST)
    } else if let Some(catalog) = catalog {
        catalog.lookup(query).await
    } else {
        Err(StatusCode::SERVICE_UNAVAILABLE)
    };
    result.map(Json).map_err(|code| {
        (
            code,
            Json(ApiErrorResponse {
                error: code
                    .canonical_reason()
                    .unwrap_or("circuit lookup failed")
                    .to_owned(),
            }),
        )
    })
}

#[cfg(test)]
mod tests;
