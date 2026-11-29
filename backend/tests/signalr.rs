use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::sync::mpsc as std_mpsc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{
    Json, Router,
    routing::{get, post},
};
use pit_wall_backend::buffer::DelayRing;
use pit_wall_backend::ingest::recorder::Recorder;
use pit_wall_backend::ingest::replay::Recording;
use pit_wall_backend::ingest::signalr::{SignalRConfig, SignalREvent, run_client};
use pit_wall_backend::ingest::{RawFrame, SUBSCRIPTION_SNAPSHOT};
use pit_wall_backend::server::playback::{ConnectionStatus, Playback, PlaybackPhase, SourceMode};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{advance, interval, timeout};
use tokio_util::sync::CancellationToken;

const FREE: [&str; 12] = [
    "TimingData",
    "TimingStats",
    "ExtrapolatedClock",
    "Heartbeat",
    "TimingAppData",
    "TrackStatus",
    "RaceControlMessages",
    "WeatherData",
    "DriverList",
    "SessionInfo",
    "LapCount",
    "TeamRadio",
];
const PAID: [&str; 3] = ["CarData.z", "Position.z", "PitStopSeries"];
const JWT: &str = "mock.jwt.signature";
const TOKEN: &str = "mock+/token & more=";

type Params = HashMap<String, String>;

enum Exchange {
    Negotiate(Params, HeaderMap, oneshot::Sender<StatusCode>),
    Connect(Params, HeaderMap, Box<WebSocket>),
}

async fn negotiate(
    State(requests): State<mpsc::UnboundedSender<Exchange>>,
    Query(params): Query<Params>,
    headers: HeaderMap,
) -> Response {
    let (reply, status) = oneshot::channel();
    if requests
        .send(Exchange::Negotiate(params, headers, reply))
        .is_err()
    {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let status = status.await.unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
    if status != StatusCode::OK {
        return status.into_response();
    }

    let mut response = Json(json!({
        "connectionToken": TOKEN,"connectionId":"mock-id","negotiateVersion":1,
        "availableTransports":[{"transport":"WebSockets","transferFormats":["Text"]}]
    }))
    .into_response();
    for cookie in ["affinity=one; Path=/; HttpOnly", "route=two; Path=/signalr"] {
        response
            .headers_mut()
            .append(header::SET_COOKIE, HeaderValue::from_static(cookie));
    }
    response
}

async fn connect(
    State(requests): State<mpsc::UnboundedSender<Exchange>>,
    Query(params): Query<Params>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    upgrade.on_upgrade(move |socket| async move {
        let _ = requests.send(Exchange::Connect(params, headers, Box::new(socket)));
    })
}

struct Mock {
    base: String,
    events: mpsc::UnboundedReceiver<Exchange>,
    server: JoinHandle<std::io::Result<()>>,
}

impl Mock {
    async fn start() -> Result<Self> {
        let (tx, events) = mpsc::unbounded_channel();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let base = format!("http://{}/signalrcore", listener.local_addr()?);
        let app = Router::new()
            .route(
                "/signalrcore/negotiate",
                post(negotiate)
                    .options(|| async { [(header::SET_COOKIE, "preflight=affinity; Path=/")] }),
            )
            .route("/signalrcore", get(connect))
            .with_state(tx);
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        Ok(Self {
            base,
            events,
            server,
        })
    }

    fn config(&self, jwt: Option<&str>) -> Result<SignalRConfig> {
        SignalRConfig::new(&self.base, jwt.map(str::to_owned))
    }

    async fn request(&mut self) -> Result<Exchange> {
        self.events.recv().await.context("mock event stream ended")
    }

    async fn negotiation(&mut self, status: StatusCode, jwt: Option<&str>) -> Result<()> {
        let Exchange::Negotiate(params, headers, tx) = self.request().await? else {
            bail!("expected negotiate");
        };
        assert_eq!(
            params.get("negotiateVersion").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            headers.get(header::COOKIE).and_then(|v| v.to_str().ok()),
            Some("preflight=affinity")
        );
        check_auth(&headers, jwt)?;
        tx.send(status)
            .map_err(|_| anyhow::anyhow!("negotiation abandoned"))?;
        Ok(())
    }

    async fn subscribe(&mut self, jwt: Option<&str>) -> Result<WebSocket> {
        self.negotiation(StatusCode::OK, jwt).await?;
        let Exchange::Connect(params, headers, mut socket) = self.request().await? else {
            bail!("expected WS connect");
        };
        check_auth(&headers, jwt)?;
        assert_eq!(params.get("id").map(String::as_str), Some(TOKEN));
        let cookies = headers
            .get(header::COOKIE)
            .context("missing affinity cookies")?
            .to_str()?;
        let mut pairs: Vec<_> = cookies.split(';').map(str::trim).collect();
        pairs.sort();
        assert_eq!(pairs, ["affinity=one", "preflight=affinity", "route=two"]);

        assert_eq!(
            recv_json(&mut socket).await?,
            json!({"protocol":"json","version":1})
        );
        // Handshake and ping can arrive together.
        socket
            .send(Message::Text("{}\x1e{\"type\":6}\x1e".into()))
            .await?;
        let invocation = recv_json(&mut socket).await?;
        assert_eq!(invocation["type"], 1);
        assert_eq!(invocation["target"], "Subscribe");
        assert_eq!(invocation["invocationId"], "1");
        check_topics(
            serde_json::from_value(invocation["arguments"][0].clone())?,
            jwt.is_some(),
        );
        Ok(*socket)
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn check_auth(headers: &HeaderMap, jwt: Option<&str>) -> Result<()> {
    let bearer = jwt.map(|v| format!("Bearer {v}"));
    assert_eq!(
        headers
            .get(header::AUTHORIZATION)
            .map(|v| v.to_str())
            .transpose()?,
        bearer.as_deref()
    );
    Ok(())
}

fn check_topics(mut channels: Vec<String>, paid: bool) {
    let mut expected = FREE.to_vec();
    if paid {
        expected.extend(PAID);
    }
    channels.sort();
    expected.sort();
    assert_eq!(channels, expected);
}

async fn recv_json(ws: &mut WebSocket) -> Result<Value> {
    let msg = ws.recv().await.context("closed before hub message")??;
    let text = msg
        .to_text()?
        .strip_suffix('\x1e')
        .context("missing record separator")?;
    Ok(serde_json::from_str(text)?)
}

fn completion(topics: Value) -> Value {
    json!({"type":3,"invocationId":"1","result":topics})
}

fn feed(topic: &str, payload: Value, utc: &str) -> Value {
    json!({"type":1,"target":"feed","arguments":[topic,payload,utc]})
}

async fn send_json(ws: &mut WebSocket, value: Value) -> Result<()> {
    ws.send(Message::Text(format!("{value}\x1e").into()))
        .await?;
    Ok(())
}

async fn connected(events: &mut mpsc::Receiver<SignalREvent>, paid: bool) -> Result<()> {
    while let Some(event) = events.recv().await {
        if let SignalREvent::Connected { channels } = event {
            check_topics(channels, paid);
            let Some(SignalREvent::Frame(snapshot)) = events.recv().await else {
                bail!("missing subscription snapshot")
            };
            assert_eq!(snapshot.topic, SUBSCRIPTION_SNAPSHOT);
            return Ok(());
        }
    }
    bail!("client ended before subscribe acknowledgement")
}

async fn read_recording(path: &Path) -> Result<Vec<RawFrame>> {
    let mut recording = Recording::open(path).await?;
    let mut frames = vec![];
    while let Some(frame) = recording.read_frame().await? {
        frames.push(frame);
    }
    Ok(frames)
}

#[tokio::test]
async fn public_stream_handshake_keepalive_and_live_recording_replay() -> Result<()> {
    timeout(Duration::from_secs(8), async {
        let mut mock = Mock::start().await?;
        let ring = DelayRing::default();
        let playback = Playback::with_signalr(ring.clone(), mock.config(None)?);
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("mock-session.jsonl.zst");
        let status = playback.start_live(Some(path.clone())).await?;
        assert_eq!(status.mode, SourceMode::Live);
        assert!(status.recording);
        let mut ws = mock.subscribe(None).await?;
        send_json(
            &mut ws,
            completion(json!({"SessionInfo":{"Name":"Mock race","Key":123}})),
        )
        .await?;
        send_json(&mut ws, json!({"type":6})).await?;
        ws.send(Message::Ping(b"keepalive".as_slice().into()))
            .await?;
        let pong = ws.recv().await.context("missing pong")??;
        assert!(matches!(pong, Message::Pong(body) if body == b"keepalive"[..]));

        let last = 60;
        let messages: String = (1..=last)
            .map(|lap| {
                format!(
                    "{}\x1e",
                    feed(
                        "LapCount",
                        json!({"CurrentLap":lap}),
                        "2025-06-01T14:00:01Z"
                    )
                )
            })
            .collect();
        ws.send(Message::Text(messages.into())).await?;
        let mut check = interval(Duration::from_millis(10));
        loop {
            check.tick().await;
            if ring
                .get_at_delay(0)
                .await
                .is_some_and(|s| s.state.current_lap == Some(last))
            {
                break;
            }
        }
        let live = playback.status().await?;
        assert_eq!(live.connection_status, ConnectionStatus::Connected);
        check_topics(live.subscribed_channels, false);
        assert!(live.recording);

        // Loading the active recording must finish its encoder before replay opens it.
        let replay = playback.load(path.clone()).await?;
        assert_eq!(replay.mode, SourceMode::Replay);
        assert_eq!(replay.phase, PlaybackPhase::Paused);
        assert!(!replay.recording);
        let frames = read_recording(&path).await?;
        assert_eq!(frames.len(), last as usize + 1);
        assert_eq!(frames[0].topic, SUBSCRIPTION_SNAPSHOT);
        assert_eq!(frames[0].payload["SessionInfo"]["Name"], "Mock race");
        for (index, frame) in frames[1..].iter().enumerate() {
            assert_eq!(frame.topic, "LapCount");
            assert_eq!(frame.payload, json!({"CurrentLap":index+1}));
            assert!(frame.timestamp_ms >= frames[index].timestamp_ms);
        }
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[tokio::test]
async fn authenticated_subscription_includes_high_frequency_channels() -> Result<()> {
    timeout(Duration::from_secs(5), async {
        let mut mock = Mock::start().await?;
        let (send, mut events) = mpsc::channel(16);
        let cancel = CancellationToken::new();
        let task = tokio::spawn(run_client(mock.config(Some(JWT))?, send, cancel.clone()));
        let mut ws = mock.subscribe(Some(JWT)).await?;
        send_json(&mut ws, completion(json!({}))).await?;
        connected(&mut events, true).await?;
        send_json(
            &mut ws,
            feed("CarData.z", json!("AQIDBA=="), "2025-06-01T00:00:00Z"),
        )
        .await?;
        loop {
            if let SignalREvent::Frame(f) = events.recv().await.context("missing telemetry")? {
                assert_eq!(
                    (f.topic.as_str(), f.payload.as_str()),
                    ("CarData.z", Some("AQIDBA=="))
                );
                break;
            }
        }
        cancel.cancel();
        task.await??;
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[tokio::test]
async fn rejected_paid_subscription_retries_anonymous_without_forwarding_credentials() -> Result<()>
{
    timeout(Duration::from_secs(5), async {
        let mut mock = Mock::start().await?;
        let (tx, mut events) = mpsc::channel(16);
        let cancel = CancellationToken::new();
        let task = tokio::spawn(run_client(mock.config(Some(JWT))?, tx, cancel.clone()));
        let mut paid = mock.subscribe(Some(JWT)).await?;
        send_json(
            &mut paid,
            json!({"type":3,"invocationId":"1","error":"Unauthorized"}),
        )
        .await?;
        let mut free = mock.subscribe(None).await?;
        send_json(&mut free, completion(json!({}))).await?;
        connected(&mut events, false).await?;
        cancel.cancel();
        task.await??;
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[tokio::test]
async fn resubscribing_replaces_all_topics_and_the_recording_replays_the_boundary() -> Result<()> {
    timeout(Duration::from_secs(8), async {
        let mut mock = Mock::start().await?;
        let ring = DelayRing::default();
        let playback = Playback::with_signalr(ring.clone(), mock.config(None)?);
        let tmp = tempfile::tempdir()?;
        let file = tmp.path().join("two-sessions.zst");
        playback.start_live(Some(file.clone())).await?;
        let mut first = mock.subscribe(None).await?;
        send_json(
            &mut first,
            completion(json!({
                "SessionInfo":{"Key":10,"Name":"Practice"},
                "LapCount":{"CurrentLap":19},
                "TimingData":{"Lines":{"4":{"Position":"1","Retired":true}}}
            })),
        )
        .await?;
        let mut poll = interval(Duration::from_millis(10));
        loop {
            poll.tick().await;
            if ring
                .get_at_delay(0)
                .await
                .is_some_and(|f| f.state.current_lap == Some(19))
            {
                break;
            }
        }
        send_json(&mut first, json!({"type":7,"allowReconnect":true})).await?;
        let mut next = mock.subscribe(None).await?;
        send_json(
            &mut next,
            completion(json!({
                "SessionInfo":{"Key":11,"Name":"Race"},
                "TimingData":{"Lines":{"44":{"Position":"1"}}}
            })),
        )
        .await?;
        let live = loop {
            poll.tick().await;
            if let Some(frame) = ring.get_at_delay(0).await
                && frame.state.session_name.as_deref() == Some("Race")
            {
                break frame;
            }
        };
        assert_eq!(live.state.current_lap, None);
        assert_eq!(live.state.drivers.len(), 1);
        assert_eq!(live.state.drivers[0].number, "44");
        assert_eq!(ring.len().await, 1);
        playback.load(file).await?;
        playback.seek(0).await?;
        assert_eq!(
            ring.get_at_delay(0)
                .await
                .context("practice")?
                .state
                .current_lap,
            Some(19)
        );
        playback.seek(live.timestamp_ms).await?;
        assert_eq!(
            ring.get_at_delay(0).await.context("race")?.state,
            live.state
        );
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[test]
fn same_session_snapshots_replace_omitted_values_and_sparse_identity_updates_start_new_sessions()
-> Result<()> {
    use pit_wall_backend::state::RaceStateMachine;
    let mut machine = RaceStateMachine::default();
    let mut apply = |topic: &str, payload: Value| -> Result<_> {
        machine.apply(RawFrame {
            timestamp_ms: 0,
            topic: topic.into(),
            payload,
        })?;
        Ok((machine.session_revision(), machine.race_state()))
    };
    apply(
        SUBSCRIPTION_SNAPSHOT,
        json!({"SessionInfo":{"Key":7, "Name":"Race"}, "LapCount":{"CurrentLap":2}}),
    )?;
    let (revision, state) = apply(
        SUBSCRIPTION_SNAPSHOT,
        json!({"SessionInfo":{"Key":7}, "TimingData":{"Lines":{"4":{"Position":"1"}}}}),
    )?;
    assert_eq!(revision, 0);
    assert!(state.current_lap.is_none());
    assert!(state.session_name.is_none());
    assert_eq!(state.drivers.len(), 1);
    let (revision, state) = apply("SessionInfo", json!({"Key":8,"Name":"Practice"}))?;
    assert_eq!(revision, 1);
    assert!(state.drivers.is_empty());
    Ok(())
}

#[test]
fn authoritative_snapshot_preserves_the_age_of_only_matching_samples_in_the_same_session()
-> Result<()> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use flate2::{Compression, write::DeflateEncoder};
    use pit_wall_backend::state::RaceStateMachine;
    use std::io::Write;

    let utc = "2026-01-01T10:00:00Z";
    let compressed = |entries| -> Result<String> {
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&serde_json::to_vec(
            &json!({"Position":[{"Timestamp":utc,"Entries":entries}]}),
        )?)?;
        Ok(STANDARD.encode(encoder.finish()?))
    };
    let mut machine = RaceStateMachine::default();
    for (timestamp_ms, key, entries) in [
        (100, 7, json!({"4":{"X":54,"Y":89},"44":{"X":90,"Y":87}})),
        (3000, 7, json!({"4":{"X":55}})),
        (5000, 8, json!({"4":{"X":55}})),
    ] {
        machine.apply(RawFrame {
            timestamp_ms,
            topic: SUBSCRIPTION_SNAPSHOT.into(),
            payload: json!({"SessionInfo":{"Key":key},"Position.z":compressed(entries)?}),
        })?;
        let cars = &machine.tree()["Position.z"]["Entries"];
        assert_eq!(
            cars["4"]["SessionTimeMs"],
            if key == 7 { 100 } else { 5000 }
        );
        if timestamp_ms != 100 {
            assert!(cars.get("44").is_none());
            assert!(cars["4"].get("Y").is_none());
        }
    }
    Ok(())
}

// Keep Tokio's virtual clock fixed during real socket I/O, with a wall-clock
// watchdog so a lost protocol transition fails the test.
async fn frozen_io(test: impl Future<Output = Result<()>>) -> Result<()> {
    let (release, wait) = std_mpsc::channel::<()>();
    let deadline = tokio::task::spawn_blocking(move || wait.recv_timeout(Duration::from_secs(8)));
    let result = tokio::select! { result=test=>result, _=deadline=>bail!("mock SignalR stalled") };
    drop(release);
    result
}

async fn expect_backoff(mock: &mut Mock, min_ms: u64, max_ms: u64) -> Result<()> {
    // Confirm silence below the jitter range, then advance through its upper bound.
    advance(Duration::from_millis(min_ms - 1)).await;
    tokio::select! {
        msg = mock.events.recv() => bail!("early reconnect (mock open: {})", msg.is_some()),
        wait = tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(15))) => wait?,
    }
    advance(Duration::from_millis(max_ms - min_ms + 2)).await;
    Ok(())
}

async fn reconnecting(events: &mut mpsc::Receiver<SignalREvent>) -> Result<()> {
    while let Some(event) = events.recv().await {
        if matches!(event, SignalREvent::Reconnecting) {
            return Ok(());
        }
    }
    bail!("client stopped before reconnection")
}

#[tokio::test(start_paused = true)]
async fn server_disconnect_then_failed_handshake_double_backoff_and_cancel_cleanly() -> Result<()> {
    frozen_io(async {
        let mut mock = Mock::start().await?;
        let (tx, mut events) = mpsc::channel(32);
        let cancel = CancellationToken::new();
        let task = tokio::spawn(run_client(mock.config(None)?, tx, cancel.clone()));
        let mut ws = mock.subscribe(None).await?;
        send_json(&mut ws, completion(json!({}))).await?;
        connected(&mut events, false).await?;
        ws.send(Message::Close(None)).await?;
        drop(ws);
        reconnecting(&mut events).await?;
        expect_backoff(&mut mock, 800, 1000).await?;
        mock.negotiation(StatusCode::SERVICE_UNAVAILABLE, None)
            .await?;
        reconnecting(&mut events).await?;
        expect_backoff(&mut mock, 1600, 2000).await?;
        let mut resumed = mock.subscribe(None).await?;
        send_json(&mut resumed, completion(json!({}))).await?;
        connected(&mut events, false).await?;
        send_json(
            &mut resumed,
            feed("TrackStatus", json!({"Status":"1"}), "2025-06-01T00:00:03Z"),
        )
        .await?;
        let Some(SignalREvent::Frame(frame)) = events.recv().await else {
            bail!("missing frame after reconnection");
        };
        assert_eq!(frame.topic, "TrackStatus");
        resumed.send(Message::Close(None)).await?;
        drop(resumed);
        reconnecting(&mut events).await?;
        cancel.cancel();
        task.await??;
        assert!(mock.events.try_recv().is_err());
        Ok(())
    })
    .await
}

#[tokio::test]
async fn empty_recording_closes_cleanly_and_existing_output_is_preserved() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("session.jsonl.zst");
    let first = Recorder::create(&path).await?;
    assert!(Recorder::create(&path).await.is_err());
    first.finish().await?;
    assert!(read_recording(&path).await?.is_empty());
    let actual = std::fs::read(&path)?;
    assert!(actual.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]));
    Ok(())
}
