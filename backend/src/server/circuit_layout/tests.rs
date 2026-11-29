use super::*;
use axum::{extract::OriginalUri, response::IntoResponse};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::tempdir;

fn query() -> CircuitLayoutQuery {
    CircuitLayoutQuery {
        year: 2026,
        meeting: "São Paulo Grand Prix".into(),
        circuit_key: 14,
    }
}

fn sample() -> serde_json::Value {
    json!({
        "CircuitKey":14,"LayoutYear":2023,
        "TrackX":(0..20).collect::<Vec<_>>(),"TrackY":(0..20).rev().collect::<Vec<_>>(),
        "CornerNumber":[2,2],"CornerLetter":["","A"],"X":[1.0,2.0],"Y":[2.0,4.0],
        "MarshalLightNumber":[1,2],"MarshalLightX":[1.0,3.0],"MarshalLightY":[1.0,3.0],
        "MiniSectorIndex":[5,12,19]
    })
}

#[test]
fn require_circuit_identity_and_valid_geometry_without_inventing_a_layout_year() {
    let mut v = sample();
    let ok = normalize(&v, &query(), 2026).unwrap();
    assert_eq!(ok.layout_year, Some(2023));
    assert_eq!(ok.corners[1].letter, "A");
    assert_eq!(ok.mini_sector_indexes, [5, 12, 19]);
    assert!(ok.has_lap_origin);
    v["LayoutYear"] = json!(null);
    v["MiniSectorIndex"] = json!([19, 12, 5]);
    v["MarshalLightY"] = json!([1]);
    let ok = normalize(&v, &query(), 2026).unwrap();
    assert_eq!(ok.layout_year, None);
    assert!(
        ok.mini_sector_indexes.is_empty() && ok.marshal_lights.is_empty() && !ok.has_lap_origin
    );
    v["TrackTime"] = json!((100..120).collect::<Vec<_>>());
    v["LayoutLapTime"] = json!(19);
    assert!(normalize(&v, &query(), 2026).unwrap().has_lap_origin);
    v["TrackTime"][10] = json!(0);
    assert!(!normalize(&v, &query(), 2026).unwrap().has_lap_origin);
    v["CircuitKey"] = json!(153);
    assert!(normalize(&v, &query(), 2026).is_none());
    v["CircuitKey"] = json!(14);
    v["TrackX"] = json!([]);
    assert!(normalize(&v, &query(), 2026).is_none());
}

#[test]
fn query_allows_unicode_meetings_but_no_paths_or_user_defined_urls() {
    assert!(query().valid());
    for bad in [
        "",
        "..",
        "../Qatar",
        "foo%2Fbar",
        "https://foo",
        "test?year=2026",
        "a\\b",
    ] {
        assert!(
            !CircuitLayoutQuery {
                meeting: bad.to_owned(),
                ..query()
            }
            .valid()
        );
    }
}

#[tokio::test]
async fn fallback_checks_identity_coalesces_concurrent_reads_and_survives_offline()
-> anyhow::Result<()> {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let app = Router::new().fallback(move |OriginalUri(uri): OriginalUri| {
        let counter = counter.clone();
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            let mut v = sample();
            assert!(uri.path().contains("S%C3%A3o%20Paulo%20Grand%20Prix/"));
            if uri.path().contains("/2026/") {
                v["CircuitKey"] = json!(999);
                return Json(v).into_response();
            }
            if uri.path().contains("/2025/main/") && uri.path().contains("/Practice%201/") {
                return Json(v).into_response();
            }
            StatusCode::NOT_FOUND.into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = Url::parse(&format!("http://{}/", listener.local_addr()?))?;
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let dir = tempdir()?;
    let catalog = Catalog::new(base.clone(), Some(dir.path().to_owned()))?;
    let (a, b) = tokio::join!(catalog.lookup(query()), catalog.lookup(query()));
    assert_eq!(a.unwrap().source_year, 2025);
    assert_eq!(b.unwrap().layout_year, Some(2023));
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    server.abort();
    let next = Catalog::new(base, Some(dir.path().to_owned()))?;
    assert_eq!(next.lookup(query()).await.unwrap().source_year, 2025);
    Ok(())
}
