//! Single owner of the active live or replay timeline. Commands and frame publication are
//! serialized so a completed seek or load cannot be followed by an old frame.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{MissedTickBehavior, interval};
use tokio_util::sync::CancellationToken;
use ts_rs::TS;

mod live;
use crate::buffer::DelayRing;
use crate::ingest::recorder::Recorder;
use crate::ingest::replay::{PlaybackSpeed, Replay};
use crate::ingest::signalr::SignalRConfig;
use crate::ingest::{FrameSource, SourceEvent};
use crate::state::RaceStateMachine;
use live::LiveSession;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackPhase {
    Empty,
    Paused,
    Playing,
    Ended,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SourceMode {
    Replay,
    Live,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionStatus {
    Connected,
    Reconnecting,
    Disconnected,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PlaybackStatus {
    pub mode: SourceMode,
    pub connection_status: ConnectionStatus,
    pub subscribed_channels: Vec<String>,
    pub recording: bool,
    pub phase: PlaybackPhase,
    pub file: Option<String>,
    #[ts(type = "number")]
    pub position_ms: u64,
    #[ts(type = "number | null")]
    pub duration_ms: Option<u64>,
    pub speed: u32,
    pub buffered_frames: usize,
    pub last_error: Option<String>,
}

#[derive(Debug, Error)]
pub enum PlaybackError {
    #[error("load a recording first")]
    NoRecording,
    #[error("playback service unavailable")]
    Unavailable,
    #[error("{0}")]
    InvalidRecording(String),
    #[error("recording load superseded by a newer source selection")]
    LoadSuperseded,
    #[error("operation unavailable in the current source mode")]
    WrongMode,
    #[error("invalid SignalR configuration")]
    LiveConfiguration,
}

type Reply = Result<PlaybackStatus, PlaybackError>;

enum Command {
    PrepareLoad(PathBuf, CancellationToken),
    InstallReplay(Box<Session>, CancellationToken),
    StartLive(Option<PathBuf>),
    StopLive,
    Shutdown,
    Play,
    Pause,
    Speed(PlaybackSpeed),
    Seek(u64),
    Status,
}

struct Request {
    command: Command,
    reply: oneshot::Sender<Reply>,
}

#[derive(Clone)]
pub struct Playback {
    requests: mpsc::Sender<Request>,
}

impl Playback {
    pub fn new(ring: DelayRing) -> Self {
        Self::spawn(ring, None)
    }

    pub fn with_signalr(ring: DelayRing, config: SignalRConfig) -> Self {
        Self::spawn(ring, Some(config))
    }

    fn spawn(ring: DelayRing, config: Option<SignalRConfig>) -> Self {
        let (requests, receiver) = mpsc::channel(32);
        tokio::spawn(
            Actor {
                ring,
                source: Source::Replay(None),
                config,
                pending_load: None,
            }
            .run(receiver),
        );
        Self { requests }
    }

    pub async fn start_live(&self, output: Option<PathBuf>) -> Reply {
        self.request(Command::StartLive(output)).await
    }
    pub async fn stop_live(&self) -> Reply {
        self.request(Command::StopLive).await
    }
    pub async fn shutdown(&self) -> Reply {
        self.request(Command::Shutdown).await
    }

    async fn request(&self, command: Command) -> Reply {
        let (reply, response) = oneshot::channel();
        self.requests
            .send(Request { command, reply })
            .await
            .map_err(|_| PlaybackError::Unavailable)?;
        response.await.map_err(|_| PlaybackError::Unavailable)?
    }

    pub async fn load(&self, path: PathBuf) -> Reply {
        let ticket = CancellationToken::new();
        self.request(Command::PrepareLoad(path.clone(), ticket.clone()))
            .await?;
        // Keep the active source and its control queue running during validation.
        let session = tokio::select! {
            biased;
            () = ticket.cancelled() => return Err(PlaybackError::LoadSuperseded),
            result = Session::open(path) => result.map_err(invalid_recording)?,
        };
        self.request(Command::InstallReplay(Box::new(session), ticket))
            .await
    }
    pub async fn play(&self) -> Reply {
        self.request(Command::Play).await
    }
    pub async fn pause(&self) -> Reply {
        self.request(Command::Pause).await
    }
    pub async fn set_speed(&self, speed: PlaybackSpeed) -> Reply {
        self.request(Command::Speed(speed)).await
    }
    pub async fn seek(&self, ms: u64) -> Reply {
        self.request(Command::Seek(ms)).await
    }
    pub async fn status(&self) -> Reply {
        self.request(Command::Status).await
    }
}

struct Session {
    duration_ms: u64,
    path: PathBuf,
    replay: Replay,
    machine: RaceStateMachine,
    phase: PlaybackPhase,
    last_error: Option<String>,
    last_frame_ms: u64,
    dirty: bool,
}

impl Session {
    async fn open(path: PathBuf) -> anyhow::Result<Self> {
        let mut replay = Replay::open(&path).await?;
        let duration_ms = replay.duration_ms().await?;
        let mut machine = RaceStateMachine::default();
        let mut dirty = false;
        let more = replay
            .restore_through(0, |frame| {
                dirty |= machine.apply_recorded(frame)?;
                Ok(())
            })
            .await?;
        let phase = if more {
            PlaybackPhase::Paused
        } else {
            PlaybackPhase::Ended
        };
        Ok(Self {
            duration_ms,
            path,
            replay,
            machine,
            phase,
            last_error: None,
            last_frame_ms: 0,
            dirty,
        })
    }

    async fn publish(&mut self, ring: &DelayRing) {
        if self.dirty {
            ring.push(Arc::new(self.machine.snapshot())).await;
            self.dirty = false;
        }
    }

    fn stop(&mut self, phase: PlaybackPhase) {
        self.replay.control().stop_at(self.last_frame_ms);
        self.phase = phase;
    }

    fn fail(&mut self, error: anyhow::Error) -> PlaybackError {
        let detail = format!("{error:#}");
        tracing::warn!(file = %self.path.display(), error = %detail, "replay stopped");
        self.stop(PlaybackPhase::Failed);
        self.last_error = Some(detail.clone());
        PlaybackError::InvalidRecording(detail)
    }

    async fn seek(&mut self, ms: u64, ring: &DelayRing) -> Result<(), PlaybackError> {
        ring.clear().await;
        self.machine = RaceStateMachine::default();
        self.last_frame_ms = 0;
        self.dirty = false;
        let rebuilt = self
            .replay
            .restore_through(ms, |frame| {
                let frame_ms = frame.timestamp_ms;
                if self.machine.apply_recorded(frame)? {
                    self.dirty = true;
                }
                self.last_frame_ms = frame_ms;
                Ok(())
            })
            .await;
        match rebuilt {
            Ok(more) => {
                if !more {
                    self.stop(PlaybackPhase::Ended);
                } else if self.phase != PlaybackPhase::Playing {
                    self.phase = PlaybackPhase::Paused;
                }
                self.last_error = None;
                self.publish(ring).await;
                Ok(())
            }
            Err(error) => {
                self.dirty = false;
                Err(self.fail(error))
            }
        }
    }

    async fn accept(&mut self, result: anyhow::Result<Option<SourceEvent>>, ring: &DelayRing) {
        let frame = match result {
            Ok(Some(SourceEvent::Frame(frame))) => frame,
            Ok(None) => {
                self.stop(PlaybackPhase::Ended);
                self.publish(ring).await;
                return;
            }
            Err(error) => {
                self.fail(error);
                self.publish(ring).await;
                return;
            }
            // The actor handles seeks synchronously with restore_through.
            Ok(Some(_)) => {
                self.fail(anyhow::anyhow!("unexpected replay control event"));
                return;
            }
        };
        let time = frame.timestamp_ms;
        let revision = self.machine.session_revision();
        match self.machine.apply_recorded(frame) {
            Ok(applied) => {
                if self.machine.session_revision() != revision {
                    ring.clear().await;
                }
                self.last_frame_ms = time;
                self.dirty |= applied;
            }
            Err(error) => {
                self.fail(error);
                self.publish(ring).await;
            }
        }
    }
}

enum Source {
    Replay(Option<Box<Session>>),
    Live(Box<LiveSession>),
}

struct Actor {
    ring: DelayRing,
    source: Source,
    config: Option<SignalRConfig>,
    pending_load: Option<CancellationToken>,
}

impl Actor {
    async fn status(&self) -> PlaybackStatus {
        let mut status = PlaybackStatus {
            mode: SourceMode::Replay,
            connection_status: ConnectionStatus::Disconnected,
            subscribed_channels: Vec::new(),
            recording: false,
            phase: PlaybackPhase::Empty,
            file: None,
            position_ms: 0,
            duration_ms: None,
            speed: 1,
            buffered_frames: self.ring.len().await,
            last_error: None,
        };
        match &self.source {
            Source::Replay(Some(s)) => {
                let (position_ms, speed) = s.replay.control().clock();
                status.phase = s.phase;
                status.file = Some(s.path.to_string_lossy().into_owned());
                status.position_ms = position_ms;
                status.duration_ms = Some(s.duration_ms);
                status.speed = speed as u32;
                status.last_error.clone_from(&s.last_error);
            }
            Source::Live(s) => {
                status.mode = SourceMode::Live;
                status.connection_status = s.connection;
                status.subscribed_channels.clone_from(&s.channels);
                status.recording = s.recording();
                status.phase = s.phase;
                status.file = s.file.as_ref().map(|p| p.to_string_lossy().into_owned());
                status.position_ms = s.last_frame_ms;
                status.last_error.clone_from(&s.last_error);
            }
            Source::Replay(None) => {}
        }
        status
    }

    async fn stop_live_if_active(&mut self) -> Result<(), PlaybackError> {
        if let Source::Live(s) = &mut self.source {
            s.stop(&self.ring).await?;
        }
        Ok(())
    }

    fn cancel_load(&mut self) {
        if let Some(ticket) = self.pending_load.take() {
            ticket.cancel();
        }
    }

    async fn prepare_load(
        &mut self,
        path: PathBuf,
        ticket: CancellationToken,
    ) -> Result<(), PlaybackError> {
        self.cancel_load();
        // When playing back the file we are still writing, finish its Zstd
        // member first. For unrelated inputs validate before giving up live.
        if let Source::Live(s) = &self.source
            && s.recording()
            && let Some(output) = &s.file
        {
            let same = output == &path
                || match (
                    tokio::fs::canonicalize(output).await,
                    tokio::fs::canonicalize(&path).await,
                ) {
                    (Ok(a), Ok(b)) => a == b,
                    _ => false,
                };
            if same {
                self.stop_live_if_active().await?;
            }
        }
        self.pending_load = Some(ticket);
        Ok(())
    }

    async fn start_live(&mut self, output: Option<PathBuf>) -> Result<(), PlaybackError> {
        let config = match &self.config {
            Some(config) => config.clone(),
            None => SignalRConfig::from_env().map_err(|_| PlaybackError::LiveConfiguration)?,
        };
        let recorder = match output.as_ref() {
            Some(path) => Some(Recorder::create(path).await.map_err(invalid_recording)?),
            None => None,
        };
        if let Err(error) = self.stop_live_if_active().await {
            if let Some(writer) = recorder {
                writer.finish().await.map_err(invalid_recording)?;
            }
            return Err(error);
        }
        self.ring.clear().await;
        self.source = Source::Live(Box::new(LiveSession::start(config, output, recorder)));
        Ok(())
    }

    fn replay(&mut self) -> Result<&mut Session, PlaybackError> {
        match &mut self.source {
            Source::Replay(Some(s)) => Ok(s),
            Source::Replay(None) => Err(PlaybackError::NoRecording),
            Source::Live(_) => Err(PlaybackError::WrongMode),
        }
    }

    async fn handle(&mut self, command: Command) -> Reply {
        match command {
            Command::PrepareLoad(path, ticket) => self.prepare_load(path, ticket).await?,
            Command::InstallReplay(mut session, ticket) => {
                if ticket.is_cancelled() {
                    return Err(PlaybackError::LoadSuperseded);
                }
                self.pending_load.take();
                self.stop_live_if_active().await?;
                self.ring.clear().await;
                session.publish(&self.ring).await;
                self.source = Source::Replay(Some(session));
            }
            Command::StartLive(path) => {
                self.start_live(path).await?;
                self.cancel_load();
            }
            Command::StopLive if !matches!(self.source, Source::Live(_)) => {
                return Err(PlaybackError::WrongMode);
            }
            Command::StopLive | Command::Shutdown => {
                self.cancel_load();
                self.stop_live_if_active().await?;
            }
            Command::Status => {}
            Command::Play => {
                let ring = self.ring.clone();
                let s = self.replay()?;
                if let Some(error) = &s.last_error {
                    return Err(PlaybackError::InvalidRecording(error.clone()));
                }
                if s.phase == PlaybackPhase::Ended {
                    s.seek(0, &ring).await?;
                }
                if s.phase != PlaybackPhase::Ended {
                    s.replay.control().play();
                    s.phase = PlaybackPhase::Playing;
                }
            }
            Command::Pause => {
                let s = self.replay()?;
                if s.phase == PlaybackPhase::Playing {
                    s.replay.control().pause();
                    s.phase = PlaybackPhase::Paused;
                }
            }
            Command::Speed(speed) => self.replay()?.replay.control().set_speed(speed),
            Command::Seek(ms) => {
                let ring = self.ring.clone();
                self.replay()?.seek(ms, &ring).await?;
            }
        }
        Ok(self.status().await)
    }

    async fn run(mut self, mut requests: mpsc::Receiver<Request>) {
        let mut sample = interval(Duration::from_millis(200));
        sample.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            let request = match &mut self.source {
                Source::Replay(Some(s)) => tokio::select! {
                    req = requests.recv() => req,
                    _ = sample.tick(), if s.dirty => { s.publish(&self.ring).await; continue; }
                    frame = s.replay.next_event(), if s.phase == PlaybackPhase::Playing => { s.accept(frame, &self.ring).await; continue; }
                },
                Source::Live(s) => tokio::select! {
                    req = requests.recv() => req,
                    _ = sample.tick(), if s.dirty => { s.publish(&self.ring).await; continue; }
                    event = s.events.recv(), if s.running() => {
                        if let Some(event) = event { s.accept(event).await; }
                        else if let Err(error) = s.finish(&self.ring).await { tracing::warn!(%error, "live shutdown failed"); }
                        continue;
                    }
                },
                Source::Replay(None) => requests.recv().await,
            };
            let Some(request) = request else {
                if let Err(error) = self.stop_live_if_active().await {
                    tracing::warn!(%error, "finishing live session");
                }
                return;
            };
            let shutdown = matches!(request.command, Command::Shutdown);
            let result = self.handle(request.command).await;
            let _ = request.reply.send(result);
            if shutdown {
                return;
            }
        }
    }
}

fn invalid_recording(error: anyhow::Error) -> PlaybackError {
    PlaybackError::InvalidRecording(format!("{error:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context, Result};
    use serde_json::json;
    use std::path::Path;
    use tokio::time::timeout;

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/session.jsonl.zst")
    }

    #[tokio::test]
    async fn live_output_collision_preserves_replay_and_shutdown_flushes_during_negotiate()
    -> Result<()> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let config =
            SignalRConfig::new(&format!("http://{}/signalr", listener.local_addr()?), None)?;
        let p = Playback::with_signalr(DelayRing::default(), config);
        p.load(fixture()).await?;
        p.seek(1500).await?;
        let tmp = tempfile::tempdir()?;
        let file = tmp.path().join("race.jsonl.zst");
        std::fs::write(&file, b"existing")?;
        assert!(p.start_live(Some(file.clone())).await.is_err());
        let unchanged = p.status().await?;
        assert_eq!(
            (unchanged.mode, unchanged.position_ms),
            (SourceMode::Replay, 1500)
        );
        assert_eq!(std::fs::read(file)?, b"existing");

        let output = tmp.path().join("captured.jsonl.zst");
        let live = p.start_live(Some(output.clone())).await?;
        assert!(live.recording);
        assert_eq!(live.mode, SourceMode::Live);
        assert_eq!(live.buffered_frames, 0);
        assert!(matches!(p.pause().await, Err(PlaybackError::WrongMode)));
        let stopped = timeout(Duration::from_secs(3), p.shutdown()).await??;
        assert_eq!(stopped.connection_status, ConnectionStatus::Disconnected);
        assert!(!stopped.recording);
        assert!(matches!(p.status().await, Err(PlaybackError::Unavailable)));
        let mut input = crate::ingest::replay::Recording::open(output).await?;
        assert!(input.read_frame().await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn dropping_the_last_handle_finalizes_live_recording() -> Result<()> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let config =
            SignalRConfig::new(&format!("http://{}/signalr", listener.local_addr()?), None)?;
        let p = Playback::with_signalr(DelayRing::default(), config);
        let tmp = tempfile::tempdir()?;
        let output = tmp.path().join("empty.jsonl.zst");
        p.start_live(Some(output.clone())).await?;
        drop(p);
        let mut poll = interval(Duration::from_millis(10));
        timeout(Duration::from_secs(3), async {
            loop {
                poll.tick().await;
                let bytes = tokio::fs::read(&output).await?;
                if !bytes.is_empty()
                    && zstd::decode_all(&bytes[..]).is_ok_and(|data| data.is_empty())
                {
                    return Ok::<_, anyhow::Error>(());
                }
            }
        })
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn paused_seek_publishes_one_inclusive_snapshot_and_past_eof_can_restart() -> Result<()> {
        let ring = DelayRing::default();
        let playback = Playback::new(ring.clone());
        assert_eq!(playback.status().await?.phase, PlaybackPhase::Empty);
        assert!(matches!(
            playback.play().await,
            Err(PlaybackError::NoRecording)
        ));
        assert_eq!(playback.load(fixture()).await?.phase, PlaybackPhase::Paused);
        playback.set_speed(PlaybackSpeed::X10).await?;
        let forward = playback.seek(1000).await?;
        assert_eq!(
            (
                forward.phase,
                forward.position_ms,
                forward.speed,
                forward.buffered_frames
            ),
            (PlaybackPhase::Paused, 1000, 10, 1)
        );
        assert_eq!(
            ring.get_at_delay(0)
                .await
                .context("missing seek snapshot")?
                .sequence,
            11
        );
        let backward = playback.seek(500).await?;
        assert_eq!(backward.position_ms, 500);
        let first = ring
            .get_at_delay(0)
            .await
            .context("missing earlier snapshot")?;
        assert_eq!((first.sequence, first.timestamp_ms), (6, 0));
        assert_eq!(ring.len().await, 1);
        let ended = playback.seek(99_000).await?;
        assert_eq!(
            (ended.phase, ended.position_ms),
            (PlaybackPhase::Ended, 3000)
        );
        assert_eq!(
            ring.get_at_delay(0)
                .await
                .context("missing final state")?
                .sequence,
            21
        );
        assert_eq!(playback.play().await?.phase, PlaybackPhase::Playing);
        playback.pause().await?;
        Ok(())
    }

    #[tokio::test]
    async fn invalid_load_preserves_recording_and_successful_load_discards_history() -> Result<()> {
        let ring = DelayRing::default();
        let p = Playback::new(ring.clone());
        p.load(fixture()).await?;
        p.seek(2000).await?;
        let prior = ring.get_at_delay(0).await.context("missing history")?;
        let tmp = tempfile::tempdir()?;
        let bad = tmp.path().join("corrupt.jsonl.zst");
        std::fs::write(&bad, b"not zstd")?;
        assert!(matches!(
            p.load(bad).await,
            Err(PlaybackError::InvalidRecording(_))
        ));
        let state = p.status().await?;
        assert_eq!(
            (state.position_ms, state.phase),
            (2000, PlaybackPhase::Paused)
        );
        assert!(Arc::ptr_eq(
            &prior,
            &ring.get_at_delay(0).await.context("history was cleared")?
        ));
        let loaded = p.load(fixture()).await?;
        assert_eq!((loaded.position_ms, loaded.buffered_frames), (0, 1));
        Ok(())
    }

    #[tokio::test]
    async fn preparing_a_replay_keeps_live_controls_responsive_and_stop_supersedes_it() -> Result<()>
    {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let config = SignalRConfig::new(
            &format!("http://{}/signalrcore", listener.local_addr()?),
            None,
        )?;
        let playback = Playback::with_signalr(DelayRing::default(), config);
        let output = tempfile::tempdir()?;
        playback
            .start_live(Some(output.path().join("live.zst")))
            .await?;
        let mut load = std::pin::pin!(playback.load(fixture()));
        // Submit the load but withhold its file-validation poll.
        assert!(futures_util::poll!(&mut load).is_pending());
        let status = playback.status().await?;
        assert_eq!(status.mode, SourceMode::Live);
        assert!(status.recording);
        assert_eq!(playback.stop_live().await?.phase, PlaybackPhase::Ended);
        assert!(matches!(load.await, Err(PlaybackError::LoadSuperseded)));
        Ok(())
    }

    #[tokio::test]
    async fn bad_recorded_telemetry_does_not_block_play_or_seek() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("telemetry.zst");
        let rows = [
            json!({"timestamp_ms":0, "topic":"LapCount", "payload":{"CurrentLap":1}}),
            json!({"timestamp_ms":1, "topic":"CarData.z", "payload":"corrupt"}),
            json!({"timestamp_ms":2, "topic":"LapCount", "payload":{"CurrentLap":2}}),
            json!({"timestamp_ms":3, "topic":"Position.z", "payload":"corrupt"}),
        ];
        let jsonl = rows
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, zstd::encode_all(jsonl.as_bytes(), 1)?)?;
        let ring = DelayRing::default();
        let playback = Playback::new(ring.clone());
        playback.load(path).await?;
        playback.play().await?;
        timeout(Duration::from_secs(3), async {
            let mut poll = interval(Duration::from_millis(5));
            loop {
                poll.tick().await;
                let status = playback.status().await?;
                if status.phase == PlaybackPhase::Ended {
                    assert_eq!(status.position_ms, 3);
                    return Ok::<_, PlaybackError>(());
                }
                assert_ne!(status.phase, PlaybackPhase::Failed);
            }
        })
        .await??;
        let final_state = ring
            .get_at_delay(0)
            .await
            .context("missing final snapshot")?;
        assert_eq!(
            (final_state.sequence, final_state.state.current_lap),
            (2, Some(2))
        );
        playback.seek(1).await?;
        assert_eq!(
            ring.get_at_delay(0)
                .await
                .context("missing early state")?
                .state
                .current_lap,
            Some(1)
        );
        playback.seek(3).await?;
        assert_eq!(
            ring.get_at_delay(0)
                .await
                .context("missing rebuilt state")?
                .state,
            final_state.state
        );
        Ok(())
    }

    #[tokio::test]
    async fn burst_merges_every_record_and_publishes_the_final_state() -> Result<()> {
        let ring = DelayRing::default();
        let p = Playback::new(ring.clone());
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("burst.jsonl.zst");
        let mut jsonl = Vec::new();
        for lap in 1..=200 {
            serde_json::to_writer(
                &mut jsonl,
                &json!({
                    "timestamp_ms":0,"topic":"LapCount","payload":{"CurrentLap":lap}
                }),
            )?;
            jsonl.push(b'\n');
        }
        std::fs::write(&path, zstd::encode_all(jsonl.as_slice(), 1)?)?;
        p.load(path).await?;
        p.play().await?;
        let mut poll = interval(Duration::from_millis(5));
        let status = timeout(Duration::from_secs(3), async {
            loop {
                poll.tick().await;
                let s = p.status().await?;
                if s.phase == PlaybackPhase::Ended {
                    return Ok::<_, PlaybackError>(s);
                }
            }
        })
        .await??;
        let last = ring.get_at_delay(0).await.context("missing final state")?;
        assert_eq!((last.sequence, last.state.current_lap), (200, Some(200)));
        assert!(status.buffered_frames < 10);
        Ok(())
    }
}
