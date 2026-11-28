//! Owns the one live worker, its bounded event queue, and its output file.
use std::{path::PathBuf, sync::Arc};

use tokio::{sync::mpsc, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use super::{ConnectionStatus, PlaybackError, PlaybackPhase};
use crate::buffer::DelayRing;
use crate::ingest::recorder::Recorder;
use crate::ingest::signalr::{SignalRConfig, SignalREvent, run_client};
use crate::state::RaceStateMachine;

pub(super) struct LiveSession {
    pub file: Option<PathBuf>,
    pub phase: PlaybackPhase,
    pub connection: ConnectionStatus,
    pub channels: Vec<String>,
    pub last_frame_ms: u64,
    pub last_error: Option<String>,
    pub dirty: bool,
    session_changed: bool,
    pub events: mpsc::Receiver<SignalREvent>,
    machine: RaceStateMachine,
    recorder: Option<Recorder>,
    cancel: CancellationToken,
    worker: Option<JoinHandle<anyhow::Result<()>>>,
}

impl LiveSession {
    pub fn start(config: SignalRConfig, file: Option<PathBuf>, recorder: Option<Recorder>) -> Self {
        let (sender, events) = mpsc::channel(128);
        let cancel = CancellationToken::new();
        let worker = tokio::spawn(run_client(config, sender, cancel.clone()));
        Self {
            file,
            recorder,
            events,
            cancel,
            worker: Some(worker),
            phase: PlaybackPhase::Playing,
            connection: ConnectionStatus::Reconnecting,
            channels: Vec::new(),
            last_frame_ms: 0,
            last_error: None,
            dirty: false,
            session_changed: false,
            machine: RaceStateMachine::default(),
        }
    }

    pub fn recording(&self) -> bool {
        self.recorder.is_some()
    }
    pub fn running(&self) -> bool {
        self.worker.is_some()
    }

    pub async fn publish(&mut self, ring: &DelayRing) {
        if self.dirty {
            if std::mem::take(&mut self.session_changed) {
                ring.clear().await;
            }
            ring.push(Arc::new(self.machine.snapshot())).await;
            self.dirty = false;
        }
    }

    fn fail(&mut self, message: String) {
        tracing::warn!(error = %message, "live source failed");
        self.last_error = Some(message);
        self.phase = PlaybackPhase::Failed;
        self.cancel.cancel();
    }

    pub async fn accept(&mut self, event: SignalREvent) {
        match event {
            SignalREvent::Connected { channels } => {
                self.connection = ConnectionStatus::Connected;
                self.channels = channels;
            }
            SignalREvent::Reconnecting => {
                self.connection = ConnectionStatus::Reconnecting;
                self.channels.clear();
            }
            SignalREvent::Disconnected => {
                self.connection = ConnectionStatus::Disconnected;
                self.channels.clear();
            }
            SignalREvent::Frame(frame) => {
                // Archive the wire representation first, even for patches the
                // current version of the typed merger cannot understand.
                if let Some(writer) = &mut self.recorder
                    && let Err(error) = writer.write(&frame).await
                {
                    self.recorder.take();
                    self.fail(format!("writing live recording: {error:#}"));
                }
                let time = frame.timestamp_ms;
                let revision = self.machine.session_revision();
                match self.machine.apply(frame) {
                    Ok(()) => {
                        self.session_changed |= revision != self.machine.session_revision();
                        self.last_frame_ms = time;
                        self.dirty = true;
                    }
                    Err(error) => tracing::warn!(%error, "invalid live frame"),
                }
            }
        }
    }

    // Wait for network shutdown while continuing to consume any accepted
    // frames. Joining first can deadlock a worker blocked on a full queue.
    pub async fn stop(&mut self, ring: &DelayRing) -> Result<(), PlaybackError> {
        self.cancel.cancel();
        while let Some(event) = self.events.recv().await {
            self.accept(event).await;
        }
        self.finish(ring).await
    }

    pub async fn finish(&mut self, ring: &DelayRing) -> Result<(), PlaybackError> {
        if let Some(worker) = self.worker.take() {
            match worker.await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => self.fail(format!("SignalR: {error:#}")),
                Err(_) => self.fail("SignalR task terminated unexpectedly".into()),
            }
        }
        self.connection = ConnectionStatus::Disconnected;
        self.channels.clear();
        self.publish(ring).await;
        if let Some(writer) = self.recorder.take()
            && let Err(error) = writer.finish().await
        {
            let message = format!("finishing live recording: {error:#}");
            self.fail(message.clone());
            return Err(PlaybackError::InvalidRecording(message));
        }
        if self.phase != PlaybackPhase::Failed {
            self.phase = PlaybackPhase::Ended;
        }
        Ok(())
    }
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
