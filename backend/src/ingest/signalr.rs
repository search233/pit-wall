//! Classic F1 SignalR 1.5 transport. Every reconnect negotiates a new token
//! and affinity cookies, then subscribes on a fresh WebSocket.

mod protocol;

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use reqwest::{
    Client, StatusCode, Url,
    header::{AUTHORIZATION, COOKIE, HeaderValue, SET_COOKIE},
};
use serde::Deserialize;
use serde_json::json;
use thiserror::Error;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior, interval_at, sleep_until, timeout};
use tokio_tungstenite::tungstenite::{Error as WsError, Message, client::IntoClientRequest};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tokio_util::sync::CancellationToken;

use super::RawFrame;
use protocol::{FrameClock, parse_envelope};

const OFFICIAL_URL: &str = "https://livetiming.formula1.com/signalr";
const CONNECTION_DATA: &str = r#"[{"name":"Streaming"}]"#;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
const PING_PERIOD: Duration = Duration::from_secs(15);
const IDLE_TIMEOUT: Duration = Duration::from_secs(45);

pub const PUBLIC_CHANNELS: [&str; 9] = [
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

    /// The base is the HTTP(S) hub directory, e.g. /signalr on a mock server.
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

    fn endpoint(&self, name: &str) -> Attempt<Url> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|_| Fault::Retry("invalid hub directory"))?
            .pop_if_empty()
            .push(name);
        url.query_pairs_mut()
            .append_pair("clientProtocol", "1.5")
            .append_pair("connectionData", CONNECTION_DATA);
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
    #[serde(rename = "ConnectionToken")]
    token: String,
}

async fn connect(
    client: &Client,
    config: &SignalRConfig,
    auth: Option<&HeaderValue>,
    channels: &[&str],
) -> Attempt<Socket> {
    let mut negotiate = client.get(config.endpoint("negotiate")?);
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
    let cookies = response
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|header| {
            let pair = header.to_str().ok()?.split(';').next()?.trim();
            pair.split_once('=')
                .filter(|(key, _)| !key.is_empty())
                .map(|_| pair)
        })
        .collect::<Vec<_>>()
        .join("; ");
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
    if negotiation.token.is_empty() {
        return Err(Fault::Retry("missing connection token"));
    }
    let mut url = config.endpoint("connect")?;
    let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
    url.set_scheme(scheme)
        .map_err(|_| Fault::Retry("invalid WebSocket URL"))?;
    url.query_pairs_mut()
        .append_pair("transport", "webSockets")
        .append_pair("connectionToken", &negotiation.token);
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|_| Fault::Retry("invalid WebSocket request"))?;
    if let Some(auth) = auth {
        request.headers_mut().insert(AUTHORIZATION, auth.clone());
    }
    if !cookies.is_empty() {
        let mut cookie = HeaderValue::from_str(&cookies)
            .map_err(|_| Fault::Retry("invalid negotiate cookie"))?;
        cookie.set_sensitive(true);
        request.headers_mut().insert(COOKIE, cookie);
    }
    let (mut socket, _) = connect_async(request).await.map_err(|error| match error {
        WsError::Http(response) => http_failure(response.status()),
        _ => Fault::Retry("WebSocket handshake failed"),
    })?;
    let message = json!({"H":"Streaming", "M":"Subscribe", "A":[channels], "I":1});
    socket
        .send(Message::text(message.to_string()))
        .await
        .map_err(|_| Fault::Retry("Subscribe send failed"))?;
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
            _ = ping.tick() => { send(socket, Message::Ping(Default::default()), cancel).await?; continue; }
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
        let packet = parse_envelope(&text, channels, clock)?;
        // Finish delivering this received envelope on graceful stop while the
        // recorder drains the bounded queue. An abandoned consumer cannot hang shutdown.
        let deliver = async {
            if packet.acknowledged && connected.is_none() {
                *connected = Some(Instant::now());
                events
                    .send(SignalREvent::Connected {
                        channels: channels.iter().map(|s| (*s).to_owned()).collect(),
                    })
                    .await
                    .map_err(|_| Fault::Undelivered)?;
            }
            for frame in packet.frames {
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
        if packet.reconnect {
            return Err(Fault::Retry("hub requested reconnection"));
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
            result = timeout(HANDSHAKE_TIMEOUT, connect(&client, &config, auth, &channels)) =>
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
