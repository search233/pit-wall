//! F1 SignalR Core JSON transport. Every reconnect negotiates a new token
//! and affinity cookies, then subscribes on a fresh WebSocket.

mod protocol;

use std::{collections::BTreeMap, time::Duration};

use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use reqwest::{
    Client, Method, StatusCode, Url,
    header::{AUTHORIZATION, COOKIE, HeaderMap, HeaderValue, SET_COOKIE},
};
use serde::Deserialize;
use serde_json::{Value, json};
use thiserror::Error;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior, interval_at, sleep_until, timeout};
use tokio_tungstenite::tungstenite::{Error as WsError, Message, client::IntoClientRequest};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tokio_util::sync::CancellationToken;

use super::RawFrame;
use protocol::{FrameClock, HubMessage, parse_message};

const OFFICIAL_URL: &str = "https://livetiming.formula1.com/signalrcore";
const RECORD_SEPARATOR: char = '\u{1e}';
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
const PING_PERIOD: Duration = Duration::from_secs(15);
const IDLE_TIMEOUT: Duration = Duration::from_secs(45);

pub const PUBLIC_CHANNELS: [&str; 12] = [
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
pub const PREMIUM_CHANNELS: [&str; 3] = ["CarData.z", "Position.z", "PitStopSeries"];

#[derive(Clone)]
pub struct SignalRConfig {
    base: Url,
    authorization: Option<HeaderValue>,
}

impl SignalRConfig {
    pub fn from_env() -> Result<Self> {
        let jwt = match std::env::var("F1_TV_JWT") {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            Err(std::env::VarError::NotUnicode(_)) => anyhow::bail!("invalid F1_TV_JWT encoding"),
        };
        Self::new(OFFICIAL_URL, jwt)
    }

    /// The base is the HTTP(S) hub directory, e.g. /signalrcore on a mock server.
    pub fn new(base_url: &str, jwt: Option<String>) -> Result<Self> {
        let base = Url::parse(base_url).context("invalid SignalR base URL")?;
        ensure!(
            matches!(base.scheme(), "https" | "http")
                && base.has_host()
                && base.username().is_empty()
                && base.password().is_none()
                && base.query().is_none()
                && base.fragment().is_none(),
            "expected an HTTP(S) SignalR hub directory"
        );
        let authorization = jwt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                let mut header = HeaderValue::from_str(&format!("Bearer {s}"))
                    .context("invalid F1_TV_JWT header")?;
                header.set_sensitive(true);
                Ok::<_, anyhow::Error>(header)
            })
            .transpose()?;
        Ok(Self {
            base,
            authorization,
        })
    }

    fn negotiate_url(&self) -> Attempt<Url> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|_| Fault::Retry("invalid hub directory"))?
            .pop_if_empty()
            .push("negotiate");
        url.query_pairs_mut().append_pair("negotiateVersion", "1");
        Ok(url)
    }
}

#[derive(Debug)]
pub enum SignalREvent {
    Connected { channels: Vec<String> },
    Reconnecting,
    Disconnected,
    Frame(RawFrame),
}

#[derive(Debug, Error)]
enum Fault {
    #[error("subscription or credentials rejected")]
    Unauthorized,
    #[error("hub returned HTTP {0}")]
    Http(StatusCode),
    #[error("{0}")]
    Retry(&'static str),
    #[error("a received live envelope could not be delivered to the consumer")]
    Undelivered,
    #[error("live stream stopped")]
    Stop,
}

type Attempt<T> = std::result::Result<T, Fault>;
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn http_failure(status: StatusCode) -> Fault {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Fault::Unauthorized,
        _ => Fault::Http(status),
    }
}

#[derive(Deserialize)]
struct Negotiation {
    #[serde(rename = "connectionToken")]
    token: Option<String>,
    #[serde(rename = "connectionId")]
    id: String,
    #[serde(default, rename = "negotiateVersion")]
    version: u32,
}

fn update_cookies(cookies: &mut BTreeMap<String, String>, headers: &HeaderMap) {
    for header in headers.get_all(SET_COOKIE) {
        if let Some((name, value)) = header
            .to_str()
            .ok()
            .and_then(|s| s.split(';').next())
            .and_then(|pair| pair.trim().split_once('='))
            && !name.is_empty()
        {
            cookies.insert(name.to_owned(), value.to_owned());
        }
    }
}

fn cookie_header(cookies: &BTreeMap<String, String>) -> Attempt<Option<HeaderValue>> {
    if cookies.is_empty() {
        return Ok(None);
    }
    let pairs = cookies
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ");
    let mut header =
        HeaderValue::from_str(&pairs).map_err(|_| Fault::Retry("invalid affinity cookie"))?;
    header.set_sensitive(true);
    Ok(Some(header))
}

fn hub_text(value: Value) -> Message {
    Message::text(format!("{value}{RECORD_SEPARATOR}"))
}

async fn connect(
    client: &Client,
    config: &SignalRConfig,
    auth: Option<&HeaderValue>,
) -> Attempt<Socket> {
    let endpoint = config.negotiate_url()?;
    // The F1 load balancer supplies affinity cookies even before negotiation.
    let preflight = client
        .request(Method::OPTIONS, endpoint.clone())
        .send()
        .await
        .map_err(|_| Fault::Retry("negotiate preflight failed"))?;
    let mut cookies = BTreeMap::new();
    update_cookies(&mut cookies, preflight.headers());
    let mut negotiate = client.post(endpoint);
    if let Some(cookie) = cookie_header(&cookies)? {
        negotiate = negotiate.header(COOKIE, cookie);
    }
    if let Some(auth) = auth {
        negotiate = negotiate.header(AUTHORIZATION, auth);
    }
    let mut response = negotiate
        .send()
        .await
        .map_err(|_| Fault::Retry("negotiate request failed"))?;
    if !response.status().is_success() {
        return Err(http_failure(response.status()));
    }
    update_cookies(&mut cookies, response.headers());
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| Fault::Retry("negotiate read failed"))?
    {
        if body.len() + chunk.len() > 64 * 1024 {
            return Err(Fault::Retry("oversize negotiate response"));
        }
        body.extend_from_slice(&chunk);
    }
    let negotiation: Negotiation =
        serde_json::from_slice(&body).map_err(|_| Fault::Retry("invalid negotiate response"))?;
    let id = match negotiation.version {
        0 => Some(negotiation.id),
        1 => negotiation.token,
        _ => return Err(Fault::Retry("unsupported negotiation version")),
    }
    .filter(|value| !value.is_empty())
    .ok_or(Fault::Retry("missing connection token"))?;
    let mut url = config.base.clone();
    let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
    url.set_scheme(scheme)
        .map_err(|_| Fault::Retry("invalid WebSocket URL"))?;
    url.query_pairs_mut().append_pair("id", &id);
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|_| Fault::Retry("invalid WebSocket request"))?;
    if let Some(auth) = auth {
        request.headers_mut().insert(AUTHORIZATION, auth.clone());
    }
    if let Some(cookie) = cookie_header(&cookies)? {
        request.headers_mut().insert(COOKIE, cookie);
    }
    let (mut socket, _) = connect_async(request).await.map_err(|error| match error {
        WsError::Http(response) => http_failure(response.status()),
        _ => Fault::Retry("WebSocket handshake failed"),
    })?;
    socket
        .send(hub_text(json!({"protocol":"json", "version":1})))
        .await
        .map_err(|_| Fault::Retry("hub handshake send failed"))?;
    Ok(socket)
}

async fn send(socket: &mut Socket, message: Message, cancel: &CancellationToken) -> Attempt<()> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(Fault::Stop),
        result = timeout(HANDSHAKE_TIMEOUT, socket.send(message)) => {
            result.map_err(|_| Fault::Retry("WebSocket write timed out"))?.map_err(|_| Fault::Retry("WebSocket write failed"))
        }
    }
}

async fn receive(
    socket: &mut Socket,
    channels: &[&str],
    clock: &mut FrameClock,
    events: &mpsc::Sender<SignalREvent>,
    cancel: &CancellationToken,
    connected: &mut Option<Instant>,
) -> Attempt<()> {
    let now = Instant::now();
    let ack_deadline = now + HANDSHAKE_TIMEOUT;
    let mut idle_deadline = now + IDLE_TIMEOUT;
    let mut handshaken = false;
    let mut ping = interval_at(now + PING_PERIOD, PING_PERIOD);
    ping.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        let deadline = if connected.is_some() {
            idle_deadline
        } else {
            ack_deadline.min(idle_deadline)
        };
        let message = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(Fault::Stop),
            () = events.closed() => return Err(Fault::Stop),
            () = sleep_until(deadline) => return Err(Fault::Retry("hub response timed out")),
            _ = ping.tick(), if handshaken => { send(socket, hub_text(json!({"type":6})), cancel).await?; continue; }
            incoming = socket.next() => incoming.ok_or(Fault::Retry("WebSocket closed"))?.map_err(|_| Fault::Retry("WebSocket read failed"))?,
        };
        idle_deadline = Instant::now() + IDLE_TIMEOUT;
        let text = match message {
            Message::Text(text) => text,
            Message::Ping(bytes) => {
                send(socket, Message::Pong(bytes), cancel).await?;
                continue;
            }
            Message::Close(close) => {
                return Err(
                    if close.is_some_and(|c| matches!(u16::from(c.code), 1008 | 4401 | 4403)) {
                        Fault::Unauthorized
                    } else {
                        Fault::Retry("hub closed connection")
                    },
                );
            }
            _ => continue,
        };
        let records = text
            .strip_suffix(RECORD_SEPARATOR)
            .ok_or(Fault::Retry("unterminated SignalR message"))?;
        // Preserve wire order, including when handshake, feed, ping and close
        // records share one WebSocket message. Drain accepted records on stop.
        let deliver = async {
            for record in records.split(RECORD_SEPARATOR) {
                let value: Value = serde_json::from_str(record)
                    .map_err(|_| Fault::Retry("invalid SignalR JSON"))?;
                if !handshaken {
                    if !value.is_object()
                        || value.get("error").is_some()
                        || value.get("type").is_some()
                    {
                        return Err(Fault::Retry("hub handshake rejected"));
                    }
                    handshaken = true;
                    send(socket, hub_text(json!({"type":1, "invocationId":"1", "target":"Subscribe", "arguments":[channels]})), cancel).await?;
                    continue;
                }
                let frame = match parse_message(value, channels, clock)? {
                    HubMessage::Snapshot(frame) => {
                        *connected = Some(Instant::now());
                        events
                            .send(SignalREvent::Connected {
                                channels: channels.iter().map(|s| (*s).to_owned()).collect(),
                            })
                            .await
                            .map_err(|_| Fault::Undelivered)?;
                        frame
                    }
                    HubMessage::Feed(frame) => frame,
                    HubMessage::Close => return Err(Fault::Retry("hub closed connection")),
                    HubMessage::Ignore => continue,
                };
                events
                    .send(SignalREvent::Frame(frame))
                    .await
                    .map_err(|_| Fault::Undelivered)?;
            }
            Ok(())
        };
        tokio::pin!(deliver);
        tokio::select! {
            biased;
            result = &mut deliver => result?,
            () = cancel.cancelled() => {
                timeout(HANDSHAKE_TIMEOUT, deliver).await.map_err(|_| Fault::Undelivered)??;
                return Err(Fault::Stop);
            }
        }
    }
}

fn retry_delay(attempt: u32, rng: &mut impl rand::Rng) -> Duration {
    let base_ms = (1_u64 << attempt.min(5)).min(30) * 1000;
    Duration::from_millis(rng.random_range(base_ms * 8 / 10..=base_ms))
}

pub async fn run_client(
    config: SignalRConfig,
    events: mpsc::Sender<SignalREvent>,
    cancel: CancellationToken,
) -> Result<()> {
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut paid = config.authorization.is_some();
    let mut failures = 0u32;
    let mut clock = FrameClock::default();
    let mut next_retry = None;
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            result = events.send(SignalREvent::Reconnecting) => if result.is_err() { break; }
        }
        if let Some(at) = next_retry.take() {
            tokio::select! {
                () = cancel.cancelled() => break,
                () = events.closed() => break,
                () = sleep_until(at) => {}
            }
        }
        let mut channels = PUBLIC_CHANNELS.to_vec();
        if paid {
            channels.extend(PREMIUM_CHANNELS);
        }
        let auth = config.authorization.as_ref().filter(|_| paid);
        let handshake = tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            () = events.closed() => break,
            result = timeout(HANDSHAKE_TIMEOUT, connect(&client, &config, auth)) =>
                result.unwrap_or(Err(Fault::Retry("SignalR handshake timed out"))),
        };
        let mut connected = None;
        let outcome = match handshake {
            Ok(mut socket) => {
                let outcome = receive(
                    &mut socket,
                    &channels,
                    &mut clock,
                    &events,
                    &cancel,
                    &mut connected,
                )
                .await;
                if cancel.is_cancelled() {
                    let _ = timeout(Duration::from_secs(1), socket.close(None)).await;
                }
                outcome
            }
            Err(error) => Err(error),
        };
        if let Err(Fault::Undelivered) = outcome {
            return Err(Fault::Undelivered.into());
        }
        if cancel.is_cancelled() || events.is_closed() {
            break;
        }
        match outcome {
            Err(Fault::Stop) => break,
            Err(Fault::Unauthorized) if paid => {
                paid = false;
                tracing::warn!("F1 subscription rejected; resubscribing to public channels");
                continue;
            }
            Err(error) => tracing::warn!(%error, "SignalR connection interrupted"),
            Ok(()) => {}
        }
        if connected.is_some_and(|at| at.elapsed() >= Duration::from_secs(30)) {
            failures = 0;
        }
        next_retry = Some(Instant::now() + retry_delay(failures, &mut rand::rng()));
        failures = failures.saturating_add(1);
    }
    let _ = events.try_send(SignalREvent::Disconnected);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{SeedableRng, rngs::StdRng};

    #[test]
    fn jittered_backoff_doubles_then_caps_at_thirty_seconds() {
        let mut rng = StdRng::seed_from_u64(31);
        for (attempt, cap) in [
            (0, 1000),
            (1, 2000),
            (2, 4000),
            (3, 8000),
            (4, 16000),
            (5, 30000),
            (u32::MAX, 30000),
        ] {
            let mut values = std::collections::BTreeSet::new();
            for _ in 0..16 {
                let ms = retry_delay(attempt, &mut rng).as_millis();
                assert!((cap * 8 / 10..=cap).contains(&ms));
                values.insert(ms);
            }
            assert!(values.len() > 1);
        }
    }
}
