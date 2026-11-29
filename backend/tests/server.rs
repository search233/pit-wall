use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use futures_util::StreamExt;
use pit_wall_backend::{server, state::PitWallFrame};
use reqwest::{Client, Response, StatusCode};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_tungstenite::connect_async;

struct Service {
    address: std::net::SocketAddr,
    http: Client,
    task: JoinHandle<std::io::Result<()>>,
}

impl Service {
    async fn start() -> Result<Self> {
        Self::with_router(server::router()).await
    }

    async fn with_router(app: axum::Router) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        let task = tokio::spawn(async move { axum::serve(listener, app).await });
        let http = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()?;
        Ok(Self {
            address,
            http,
            task,
        })
    }

    async fn post(&self, command: &str, body: &Value) -> Result<Response> {
        let url = format!("http://{}/api/replay/{command}", self.address);
        Ok(self.http.post(url).json(body).send().await?)
    }

    async fn command(&self, command: &str, body: Value) -> Result<Value> {
        Ok(self
            .post(command, &body)
            .await?
            .error_for_status()?
            .json()
            .await?)
    }

    async fn status(&self) -> Result<Value> {
        let url = format!("http://{}/api/status", self.address);
        Ok(self
            .http
            .get(url)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?)
    }

    async fn latest(&self) -> Result<PitWallFrame> {
        let (mut socket, _) = connect_async(format!("ws://{}/ws/live", self.address)).await?;
        let message = timeout(Duration::from_secs(3), socket.next())
            .await?
            .context("live socket closed before a snapshot")??;
        Ok(serde_json::from_str(message.to_text()?)?)
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn fixture() -> Value {
    json!({"path": Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/session.jsonl.zst")})
}

#[tokio::test]
async fn rest_controls_drive_the_merged_websocket_timeline() -> Result<()> {
    let service = Service::start().await?;
    assert_eq!(service.status().await?["phase"], "empty");
    assert_eq!(service.command("load", fixture()).await?["phase"], "paused");
    assert_eq!(service.status().await?["duration_ms"], 3000);
    let initial = service.latest().await?;
    assert_eq!(initial.timestamp_ms, 0);
    assert_eq!(
        initial
            .state
            .drivers
            .first()
            .and_then(|d| d.telemetry.as_ref())
            .and_then(|t| t.gear),
        Some(5)
    );
    let sought = service
        .command("seek", json!({"target_timestamp_ms":2000}))
        .await?;
    assert_eq!(sought["phase"], "paused");
    assert_eq!(sought["position_ms"], 2000);
    let frame = service.latest().await?;
    assert_eq!(frame.sequence, 17);
    let car = frame
        .state
        .drivers
        .iter()
        .find(|d| d.number == "44")
        .context("missing car")?;
    assert_eq!(car.telemetry.as_ref().and_then(|t| t.speed_kph), Some(285));
    assert_eq!(car.telemetry.as_ref().and_then(|t| t.gear), Some(7));
    assert_eq!(car.coordinates.as_ref().and_then(|p| p.x), Some(1260.0));

    assert_eq!(
        service.command("speed", json!({"speed":20.0})).await?["speed"],
        20
    );
    service.command("play", Value::Null).await?;
    timeout(Duration::from_secs(3), async {
        let mut poll = tokio::time::interval(Duration::from_millis(20));
        loop {
            poll.tick().await;
            if service.status().await?["phase"] == "ended" {
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await??;
    assert_eq!(service.latest().await?.sequence, 21);

    service
        .command("seek", json!({"target_timestamp_ms":999}))
        .await?;
    service.command("pause", Value::Null).await?;
    let rewound = service.latest().await?;
    assert_eq!((rewound.sequence, rewound.timestamp_ms), (6, 0));
    let early = rewound
        .state
        .drivers
        .first()
        .context("missing initial car")?;
    assert_eq!(
        early.telemetry.as_ref().and_then(|t| t.speed_kph),
        Some(216)
    );
    assert_eq!(early.telemetry.as_ref().and_then(|t| t.gear), Some(5));
    assert_eq!(early.coordinates.as_ref().and_then(|p| p.x), Some(120.0));
    Ok(())
}

#[tokio::test]
async fn invalid_requests_return_errors_without_replacing_the_active_replay() -> Result<()> {
    let service = Service::start().await?;
    let no_file = service.post("play", &Value::Null).await?;
    assert_eq!(no_file.status(), StatusCode::CONFLICT);
    assert!(no_file.json::<Value>().await?["error"].is_string());

    let loaded = service.command("load", fixture()).await?;
    let directory = tempfile::tempdir()?;
    let bad_file = directory.path().join("invalid.jsonl.zst");
    std::fs::write(&bad_file, b"invalid zstd")?;
    for (command, body) in [
        ("load", json!({"path": bad_file})),
        ("speed", json!({"speed":2})),
        ("seek", json!({"target_timestamp_ms":-1})),
    ] {
        let response = service.post(command, &body).await?;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(response.json::<Value>().await?["error"].is_string());
    }
    let status = service.status().await?;
    assert_eq!(status["file"], loaded["file"]);
    assert_eq!(status["phase"], "paused");
    assert_eq!(status["position_ms"], 0);
    assert_eq!(status["speed"], 1);
    Ok(())
}

#[tokio::test]
async fn live_http_controls_remain_responsive_during_an_unanswered_negotiate() -> Result<()> {
    use pit_wall_backend::buffer::DelayRing;
    use pit_wall_backend::ingest::signalr::SignalRConfig;
    use server::playback::Playback;

    let upstream = TcpListener::bind(("127.0.0.1", 0)).await?;
    let config = SignalRConfig::new(&format!("http://{}/signalr", upstream.local_addr()?), None)?;
    let ring = DelayRing::default();
    let playback = Playback::with_signalr(ring.clone(), config);
    let service =
        Service::with_router(server::api::router(playback).merge(server::ws::router(ring))).await?;
    service.command("load", fixture()).await?;
    service
        .command("seek", json!({"target_timestamp_ms": 2000}))
        .await?;

    let tmp = tempfile::tempdir()?;
    let output = tmp.path().join("live.jsonl.zst");
    let base = format!("http://{}/api/live", service.address);
    let started = service
        .http
        .post(format!("{base}/start"))
        .json(&json!({"recording_path": output}))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(started["mode"], "live");
    assert_eq!(started["recording"], true);
    assert_eq!(started["buffered_frames"], 0);
    let (_pending, _) = timeout(Duration::from_secs(3), upstream.accept()).await??;
    let waiting = service.status().await?;
    assert_eq!(waiting["connection_status"], "reconnecting");
    assert_eq!(waiting["subscribed_channels"], json!([]));
    assert_eq!(
        service.post("play", &Value::Null).await?.status(),
        StatusCode::CONFLICT
    );

    let stopped = service
        .http
        .post(format!("{base}/stop"))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(stopped["connection_status"], "disconnected");
    assert_eq!(stopped["recording"], false);
    let replay = service.command("load", json!({"path":output})).await?;
    assert_eq!(replay["mode"], "replay");
    assert_eq!(replay["phase"], "ended");
    Ok(())
}

#[cfg(feature = "portable")]
#[tokio::test]
async fn portable_server_serves_bundled_assets_and_the_sample_replay() -> Result<()> {
    let service = Service::start().await?;
    let base = format!("http://{}", service.address);
    let page = service
        .http
        .get(format!("{base}/"))
        .send()
        .await?
        .error_for_status()?;
    assert_eq!(page.headers()["content-type"], "text/html; charset=utf-8");
    let html = page.text().await?;
    for (extension, mime) in [(".js", "text/javascript"), (".css", "text/css")] {
        let url = html
            .split('"')
            .find(|value| value.starts_with("/assets/") && value.ends_with(extension))
            .context("missing frontend asset in index.html")?;
        let response = service
            .http
            .get(format!("{base}{url}"))
            .send()
            .await?
            .error_for_status()?;
        assert!(
            response.headers()["content-type"]
                .to_str()?
                .starts_with(mime)
        );
        assert!(!response.bytes().await?.is_empty());
    }
    assert_eq!(
        service
            .http
            .get(format!("{base}/api/unknown"))
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    // Cargo runs this integration test from backend/, away from the repository fixture.
    let sample = json!({"path":"fixtures/session.jsonl.zst"});
    let loaded = service.command("load", sample).await?;
    assert_eq!(loaded["duration_ms"], 3000);
    service
        .command("seek", json!({"target_timestamp_ms":2000}))
        .await?;
    assert_eq!(service.latest().await?.sequence, 17);
    Ok(())
}
