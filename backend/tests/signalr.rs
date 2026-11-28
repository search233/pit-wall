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
use axum::{Json, Router, routing::get};
use pit_wall_backend::buffer::DelayRing;
use pit_wall_backend::ingest::RawFrame;
use pit_wall_backend::ingest::recorder::Recorder;
use pit_wall_backend::ingest::replay::Recording;
use pit_wall_backend::ingest::signalr::{SignalRConfig, SignalREvent, run_client};
use pit_wall_backend::server::playback::{ConnectionStatus, Playback, PlaybackPhase, SourceMode};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{advance, interval, timeout};
use tokio_util::sync::CancellationToken;

const FREE: [&str; 9] = [
    "TimingData",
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
        "Url":"/signalr","ConnectionToken": TOKEN,"ConnectionId":"mock-id",
        "KeepAliveTimeout":20.0,"DisconnectTimeout":30.0,"TryWebSockets":true,
        "ProtocolVersion":"1.5","TransportConnectTimeout":5.0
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
        let base = format!("http://{}/signalr", listener.local_addr()?);
        let app = Router::new()
            .route("/signalr/negotiate", get(negotiate))
            .route("/signalr/connect", get(connect))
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
        check_common(&params, &headers, jwt)?;
        tx.send(status)
            .map_err(|_| anyhow::anyhow!("negotiation abandoned"))?;
        Ok(())
    }

    async fn subscribe(&mut self, jwt: Option<&str>) -> Result<WebSocket> {
        self.negotiation(StatusCode::OK, jwt).await?;
        let Exchange::Connect(params, headers, mut socket) = self.request().await? else {
            bail!("expected WS connect");
        };
        check_common(&params, &headers, jwt)?;
        assert_eq!(
            params.get("connectionToken").map(String::as_str),
            Some(TOKEN)
        );
        assert_eq!(
            params.get("transport").map(String::as_str),
            Some("webSockets")
        );
        let cookies = headers
            .get(header::COOKIE)
            .context("missing affinity cookies")?
            .to_str()?;
        let mut pairs: Vec<_> = cookies.split(';').map(str::trim).collect();
        pairs.sort();
        assert_eq!(pairs, ["affinity=one", "route=two"]);

        send_json(&mut socket, json!({"C":"d-0","S":1,"M":[]})).await?;
        let message = socket
            .recv()
            .await
            .context("closed before subscription")??;
        let invocation: Value = serde_json::from_str(message.to_text()?)?;
        assert_eq!(invocation["H"], "Streaming");
        assert_eq!(invocation["M"], "Subscribe");
        assert!(invocation["I"] == 1 || invocation["I"] == "1");
        check_topics(
            serde_json::from_value(invocation["A"][0].clone())?,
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

fn check_common(params: &Params, headers: &HeaderMap, jwt: Option<&str>) -> Result<()> {
    assert_eq!(
        params.get("clientProtocol").map(String::as_str),
        Some("1.5")
    );
    let hubs: Value = serde_json::from_str(
        params
            .get("connectionData")
            .context("missing connectionData")?,
    )?;
    assert_eq!(hubs, json!([{"name":"Streaming"}]));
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

async fn send_json(ws: &mut WebSocket, value: Value) -> Result<()> {
    ws.send(Message::Text(value.to_string().into())).await?;
    Ok(())
}

async fn connected(events: &mut mpsc::Receiver<SignalREvent>, paid: bool) -> Result<()> {
    while let Some(event) = events.recv().await {
        if let SignalREvent::Connected { channels } = event {
            check_topics(channels, paid);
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
            json!({"I":"1","R":{"SessionInfo":{"Name":"Mock race"}}}),
        )
        .await?;
        send_json(&mut ws, json!({})).await?;
        ws.send(Message::Ping(b"keepalive".as_slice().into()))
            .await?;
        let pong = ws.recv().await.context("missing pong")??;
        assert!(matches!(pong, Message::Pong(body) if body == b"keepalive"[..]));

        let last = 60;
        let messages: Vec<_> = (1..=last).map(|lap| json!({
            "H":"Streaming","M":"feed","A":["LapCount",{"CurrentLap":lap},"2025-06-01T14:00:01Z"]
        })).collect();
        send_json(&mut ws, json!({"C":"d-1","M":messages})).await?;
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
        assert_eq!(frames[0].topic, "SessionInfo");
        assert_eq!(frames[0].payload["Name"], "Mock race");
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
        send_json(&mut ws, json!({"R":{},"I":1})).await?;
        connected(&mut events, true).await?;
        send_json(&mut ws, json!({"M":[{"H":"Streaming","M":"feed","A":["CarData.z","AQIDBA==","2025-06-01T00:00:00Z"]}]})).await?;
        loop {
            if let SignalREvent::Frame(f) = events.recv().await.context("missing telemetry")? {
                assert_eq!((f.topic.as_str(), f.payload.as_str()), ("CarData.z",Some("AQIDBA==")));
                break;
            }
        }
        cancel.cancel();
        task.await??;
        Ok::<_, anyhow::Error>(())
    }).await?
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
        send_json(&mut paid, json!({"I":"1","E":"Unauthorized"})).await?;
        let mut free = mock.subscribe(None).await?;
        send_json(&mut free, json!({"I":"1","R":{}})).await?;
        connected(&mut events, false).await?;
        cancel.cancel();
        task.await??;
        Ok::<_, anyhow::Error>(())
    })
    .await?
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
        send_json(&mut ws, json!({"I":"1","R":{}})).await?;
        connected(&mut events, false).await?;
        ws.send(Message::Close(None)).await?;
        drop(ws);
        reconnecting(&mut events).await?;
        expect_backoff(&mut mock, 800, 1000).await?;
        mock.negotiation(StatusCode::SERVICE_UNAVAILABLE, None).await?;
        reconnecting(&mut events).await?;
        expect_backoff(&mut mock, 1600, 2000).await?;
        let mut resumed = mock.subscribe(None).await?;
        send_json(&mut resumed, json!({"I":"1","R":{}})).await?;
        connected(&mut events, false).await?;
        send_json(&mut resumed,json!({"M":[{"H":"Streaming","M":"feed","A":["TrackStatus",{"Status":"1"},"2025-06-01T00:00:03Z"]}]})).await?;
        let Some(SignalREvent::Frame(frame)) = events.recv().await else { bail!("missing frame after reconnection"); };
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
