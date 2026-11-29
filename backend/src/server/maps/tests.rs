use super::{
    ASSETS,
    distribution::{self, Snapshot},
};
use anyhow::{Context, Result};
use axum::{Router, extract::OriginalUri, http::StatusCode, response::IntoResponse};
use chrono::{DateTime, Utc};
use ring::digest;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

#[cfg(feature = "public-maps")]
#[test]
fn publicly_packaged_maps_are_redistributable() -> Result<()> {
    for &(name, data) in ASSETS {
        if name != "/schedule.json" {
            assert_eq!(
                serde_json::from_slice::<Value>(data)?["publishable"],
                true,
                "{name}"
            );
        }
    }
    assert!(!Snapshot::bundled(ASSETS).schedule.events.is_empty());
    Ok(())
}

#[test]
fn bundled_schedule_selects_the_three_weekends_before_practice() -> Result<()> {
    let catalog = Snapshot::bundled(ASSETS);
    for (key, venue, date) in [
        (49, "Shanghai", "2026-03-12T23:00:00Z"),
        (150, "Lusail", "2026-11-26T23:59:00Z"),
        (14, "São Paulo", "2026-11-06T06:00:00Z"),
    ] {
        let at = date.parse::<DateTime<Utc>>()?;
        let event = catalog.schedule.upcoming(at).context("missing weekend")?;
        assert_eq!(event.circuit_key, Some(key));
        assert_eq!(event.venue, venue);
        assert!(at < event.fp1_utc);
    }
    Ok(())
}

#[test]
fn offline_preview_uses_only_maps_already_in_effect() -> Result<()> {
    let schedule = ASSETS
        .iter()
        .find(|(name, _)| *name == "/schedule.json")
        .context("missing bundled schedule")?;
    // Arbitrary fractions for a test fixture. The real calendar supplies the weekend only.
    let first = json!({
        "schema_version": 1, "year": 2026, "circuit_key": 49, "venue": "Shanghai",
        "revision": "test-A", "outline_revision": "test", "effective_from": "2026-03-12T12:00:00Z",
        "control": 0.0, "sector_ends": [0.25, 0.75], "corners": [],
        "flag_zones": [{"number": 1, "start": 0.0, "end": 0.25}],
        "sources": [{"layer": "test", "source": "synthetic", "license": "MIT"}]
    });
    let mut second = first.clone();
    second["revision"] = json!("test-B");
    second["effective_from"] = json!("2026-03-13T03:00:00Z");
    second["flag_zones"] = json!([]);
    let first_bytes = serde_json::to_vec(&first)?;
    let second_bytes = serde_json::to_vec(&second)?;
    let preview_at = "2026-03-12T23:00:00Z".parse()?;
    let catalog_without_map = Snapshot::bundled(std::slice::from_ref(schedule));
    let event = catalog_without_map
        .schedule
        .upcoming(preview_at)
        .context("missing preview")?;
    let key = event.circuit_key.context("missing circuit key")?;
    assert_eq!(
        catalog_without_map.layout(event.year, key, preview_at),
        (None, None)
    );

    let catalog = Snapshot::bundled(&[
        *schedule,
        ("/2026/49-b.json", &second_bytes),
        ("/2026/49-a.json", &first_bytes),
    ]);
    let first_at = "2026-03-12T12:00:00Z".parse()?;
    let second_at = "2026-03-13T03:00:00Z".parse()?;
    assert!(second_at < event.fp1_utc);
    assert_eq!(
        catalog.layout(event.year, key, "2026-03-12T11:59:59Z".parse()?),
        (None, Some(first_at))
    );
    let (active, next) = catalog.layout(event.year, key, preview_at);
    let active = active.context("missing first map")?;
    assert_eq!(active.revision, "test-A");
    assert_eq!(active.flag_zones.len(), 1);
    assert_eq!(next, Some(second_at));
    let (revised, next) = catalog.layout(event.year, key, second_at);
    let revised = revised.context("missing revised map")?;
    assert_eq!(revised.revision, "test-B");
    assert!(revised.flag_zones.is_empty());
    assert_eq!(next, None);
    Ok(())
}

#[tokio::test]
async fn catalog_switches_atomically_and_withdraws_only_affected_zones() -> Result<()> {
    fn sha(bytes: &[u8]) -> String {
        digest::digest(&digest::SHA256, bytes)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
    let bundled = Snapshot::bundled(ASSETS);
    let bytes = ASSETS
        .iter()
        .find(|(path, _)| *path == "/schedule.json")
        .context("no embedded calendar")?
        .1
        .to_vec();
    let map = json!({"schema_version":1,"year":2026,"circuit_key":999,"venue":"Test circuit","revision":"A","outline_revision":"outline",
        "effective_from":"2026-03-10T00:00:00Z","control":0.12,"sector_ends":[0.3,0.6],"corners":[],
        "flag_zones":[{"number":1,"start":0.8,"end":0.15},{"number":2,"start":0.15,"end":0.4}],
        "sources":[{"source":"test","layer":"test","license":"MIT"}]});
    let map_bytes = serde_json::to_vec(&map)?;
    let rel = json!({"year":2026,"circuit_key":999,"revision":"A","effective_from":map["effective_from"],"sha256":sha(&map_bytes)});
    let hold = json!({"year":2026,"circuit_key":999,"base_revision":"A","effective_from":"2026-03-13T00:00:00Z",
        "all_geometry":false,"flag_zones":[2],"source":"test bulletin"});
    let manifest = json!({"schema_version":1,"generated_at":"2026-03-12T00:00:00Z","schedule":{"sha256":sha(&bytes)},"maps":[rel],"holds":[hold]});
    let mut files = HashMap::new();
    files.insert("/manifest.json".to_string(), serde_json::to_vec(&manifest)?);
    files.insert(format!("/blobs/{}.json", sha(&bytes)), bytes);
    files.insert(format!("/blobs/{}.json", sha(&map_bytes)), map_bytes);
    let files = Arc::new(RwLock::new(files));
    let server_files = files.clone();
    let app = Router::new().fallback(move |OriginalUri(uri): OriginalUri| {
        let files = server_files.clone();
        async move {
            files
                .read()
                .unwrap()
                .get(uri.path())
                .cloned()
                .map(IntoResponse::into_response)
                .unwrap_or_else(|| StatusCode::NOT_FOUND.into_response())
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let client = reqwest::Client::builder().no_proxy().build()?;
    let dir = tempfile::tempdir()?;
    let snapshot = distribution::refresh(&bundled, &client, &origin, Some(dir.path()))
        .await?
        .context("missing refresh")?;
    let earlier = "2026-03-12T22:00:00Z".parse()?;
    let cutoff = "2026-03-13T00:00:00Z".parse()?;
    let (before, next) = snapshot.layout(2026, 999, earlier);
    assert_eq!(before.context("old revision")?.flag_zones.len(), 2);
    assert_eq!(next, Some(cutoff));
    let (after, _) = snapshot.layout(2026, 999, cutoff);
    assert_eq!(
        after
            .context("withdrawal")?
            .flag_zones
            .iter()
            .map(|z| z.number)
            .collect::<Vec<_>>(),
        [1]
    );
    assert!(
        distribution::refresh(&snapshot, &client, &origin, Some(dir.path()))
            .await?
            .is_none()
    );
    let mut bad = manifest.clone();
    bad["generated_at"] = json!("2026-03-14T00:00:00Z");
    let corrupt_hash = "a".repeat(64);
    bad["schedule"]["sha256"] = Value::String(corrupt_hash.clone());
    {
        let mut files = files.write().unwrap();
        files.insert("/manifest.json".into(), serde_json::to_vec(&bad)?);
        files.insert(format!("/blobs/{corrupt_hash}.json"), b"damaged".to_vec());
    }
    assert!(
        distribution::refresh(&snapshot, &client, &origin, Some(dir.path()))
            .await
            .is_err()
    );
    server.abort();
    let restored =
        distribution::restore(&bundled, dir.path()).context("missing offline snapshot")?;
    assert_eq!(
        restored.layout(2026, 999, cutoff).0,
        snapshot.layout(2026, 999, cutoff).0
    );
    Ok(())
}
