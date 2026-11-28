//! Paced, pull-based playback of a Zstandard-compressed RawFrame JSONL stream.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use async_compression::tokio::bufread::ZstdDecoder;
use tokio::fs::File;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncSeekExt, BufReader};
use tokio::sync::watch;
use tokio::time::{Instant, sleep_until};

use super::{FrameSource, RawFrame, SourceEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum PlaybackSpeed {
    X1 = 1,
    X5 = 5,
    X10 = 10,
    X20 = 20,
}

impl PlaybackSpeed {
    pub fn from_multiplier(rate: f64) -> Option<Self> {
        match rate {
            1.0 => Some(Self::X1),
            5.0 => Some(Self::X5),
            10.0 => Some(Self::X10),
            20.0 => Some(Self::X20),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
struct Transport {
    playing: bool,
    speed: PlaybackSpeed,
    anchor_wall: Instant,
    anchor_media: Duration,
    seek_id: u64,
    target_ms: u64,
    restoring: bool,
}

impl Transport {
    fn position(&self, now: Instant) -> Duration {
        if self.playing && !self.restoring {
            self.anchor_media.saturating_add(
                now.duration_since(self.anchor_wall)
                    .saturating_mul(self.speed as u32),
            )
        } else {
            self.anchor_media
        }
    }

    fn deadline(&self, timestamp_ms: u64) -> Result<Instant> {
        let media_delta = Duration::from_millis(timestamp_ms).saturating_sub(self.anchor_media);
        self.anchor_wall
            .checked_add(media_delta / self.speed as u32)
            .context("frame timestamp exceeds the playback clock range")
    }
}

#[derive(Clone)]
pub struct ReplayControl {
    transport: watch::Sender<Transport>,
}

impl ReplayControl {
    fn update(&self, change: impl FnOnce(&mut Transport)) {
        self.transport.send_modify(|state| {
            let now = Instant::now();
            state.anchor_media = state.position(now);
            state.anchor_wall = now;
            change(state);
        });
    }

    pub fn play(&self) {
        self.update(|state| state.playing = true);
    }

    pub fn pause(&self) {
        self.update(|state| state.playing = false);
    }

    pub fn set_speed(&self, speed: PlaybackSpeed) {
        self.update(|state| state.speed = speed);
    }

    /// Rebuild the prefix strictly before target. Equal timestamps remain queued
    /// for normal playback. Seeking preserves pause/play state and speed.
    pub fn seek(&self, target_timestamp_ms: u64) {
        self.update(|state| {
            state.seek_id = state.seek_id.wrapping_add(1);
            state.target_ms = target_timestamp_ms;
            state.anchor_media = Duration::from_millis(target_timestamp_ms);
            state.restoring = true;
        });
    }

    pub(crate) fn clock(&self) -> (u64, PlaybackSpeed) {
        let state = self.transport.borrow();
        let millis = state.position(Instant::now()).as_millis();
        (u64::try_from(millis).unwrap_or(u64::MAX), state.speed)
    }

    pub(crate) fn stop_at(&self, timestamp_ms: u64) {
        self.update(|state| {
            state.playing = false;
            state.restoring = false;
            state.anchor_media = Duration::from_millis(timestamp_ms);
        });
    }

    fn finish_restore(&self, seek_id: u64) {
        self.transport.send_if_modified(|state| {
            if !state.restoring || state.seek_id != seek_id {
                return false;
            }
            state.anchor_wall = Instant::now();
            state.restoring = false;
            true
        });
    }
}

/// Maximum uncompressed JSONL record, excluding its newline. This accommodates a
/// full Base64-encoded 32 MiB telemetry batch plus its recording envelope.
pub(crate) const MAX_RECORD_BYTES: usize = 64 * 1024 * 1024;

type Decoded<R> = BufReader<ZstdDecoder<BufReader<R>>>;

fn decode<R: AsyncRead + Unpin>(source: R) -> Decoded<R> {
    let mut decoder = ZstdDecoder::new(BufReader::new(source));
    decoder.multiple_members(true);
    BufReader::new(decoder)
}

#[cfg(feature = "portable")]
const SAMPLE: &[u8] = include_bytes!("../../../fixtures/session.jsonl.zst");

enum RecordingReader {
    File(Decoded<File>),
    #[cfg(feature = "portable")]
    Sample(Decoded<&'static [u8]>),
}

impl RecordingReader {
    fn stream(&mut self) -> &mut (dyn AsyncBufRead + Send + Unpin) {
        match self {
            Self::File(reader) => reader,
            #[cfg(feature = "portable")]
            Self::Sample(reader) => reader,
        }
    }
}

/// Unpaced streaming reader for offline race-state and strategy queries.
pub struct Recording {
    reader: RecordingReader,
    // next_event can cancel a read when a control command wins the select.
    line: Vec<u8>,
    line_number: usize,
    previous_ms: Option<u64>,
}

impl Recording {
    pub async fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let metadata = tokio::fs::metadata(path).await;
        #[cfg(feature = "portable")]
        if path == Path::new("fixtures/session.jsonl.zst")
            && matches!(&metadata, Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            return Ok(Self::new(RecordingReader::Sample(decode(SAMPLE))));
        }
        let metadata = metadata.with_context(|| format!("opening {}", path.display()))?;
        ensure!(metadata.is_file(), "expected a regular recording file");
        let file = File::open(path)
            .await
            .with_context(|| format!("opening {}", path.display()))?;
        Ok(Self::new(RecordingReader::File(decode(file))))
    }

    fn new(reader: RecordingReader) -> Self {
        Self {
            reader,
            line: Vec::new(),
            line_number: 0,
            previous_ms: None,
        }
    }

    async fn rewind(&mut self) -> Result<()> {
        // Start a fresh decoder on the same open recording, even if a download
        // has since atomically replaced the path on disk.
        let reader = match &mut self.reader {
            RecordingReader::File(reader) => {
                let compressed = reader.get_mut().get_mut();
                compressed.rewind().await?;
                RecordingReader::File(decode(compressed.get_ref().try_clone().await?))
            }
            #[cfg(feature = "portable")]
            RecordingReader::Sample(_) => RecordingReader::Sample(decode(SAMPLE)),
        };
        *self = Self::new(reader);
        Ok(())
    }

    pub async fn read_frame(&mut self) -> Result<Option<RawFrame>> {
        self.read_frame_with_limit(MAX_RECORD_BYTES).await
    }

    async fn read_frame_with_limit(&mut self, limit: usize) -> Result<Option<RawFrame>> {
        let number = self.line_number + 1;
        let remaining = limit + 1 - self.line.len();
        self.reader
            .stream()
            .take(remaining as u64)
            .read_until(b'\n', &mut self.line)
            .await
            .with_context(|| format!("reading Zstd recording at line {number}"))?;
        if self.line.is_empty() {
            return Ok(None);
        }
        let row = self.line.strip_suffix(b"\n").unwrap_or(&self.line);
        ensure!(
            row.len() <= limit,
            "recording line {number} exceeds {limit} bytes"
        );
        let frame: RawFrame = serde_json::from_slice(row)
            .with_context(|| format!("invalid recording frame at line {number}"))?;
        ensure!(
            self.previous_ms
                .is_none_or(|last| frame.timestamp_ms >= last),
            "recording timestamp moved backwards at line {number}"
        );
        self.line.clear();
        self.previous_ms = Some(frame.timestamp_ms);
        self.line_number = number;
        Ok(Some(frame))
    }
}

pub struct Replay {
    recording: Recording,
    control: ReplayControl,
    changes: watch::Receiver<Transport>,
    seek_id: u64,
    pending: Option<RawFrame>,
}

impl Replay {
    /// Open paused at session time zero. Only the next frame and decoder buffers
    /// are kept in memory. An ordinary .zst stream is rewound to rebuild on seek.
    pub async fn open(path: impl AsRef<Path>) -> Result<Self> {
        let recording = Recording::open(path).await?;
        let (transport, changes) = watch::channel(Transport {
            playing: false,
            speed: PlaybackSpeed::X1,
            anchor_wall: Instant::now(),
            anchor_media: Duration::ZERO,
            seek_id: 0,
            target_ms: 0,
            restoring: false,
        });
        Ok(Self {
            recording,
            control: ReplayControl { transport },
            changes,
            seek_id: 0,
            pending: None,
        })
    }

    pub(crate) async fn duration_ms(&mut self) -> Result<u64> {
        let mut last = 0;
        while let Some(frame) = self.recording.read_frame().await? {
            last = frame.timestamp_ms;
        }
        self.recording.rewind().await?;
        Ok(last)
    }

    pub(crate) async fn prime(&mut self) -> Result<bool> {
        if self.pending.is_none() {
            self.pending = self.recording.read_frame().await?;
        }
        Ok(self.pending.is_some())
    }

    async fn rewind_to(&mut self, seek_id: u64) -> Result<()> {
        self.recording
            .rewind()
            .await
            .context("rewinding recording")?;
        self.pending = None;
        self.seek_id = seek_id;
        Ok(())
    }

    /// Materialize a point-in-time snapshot even when paused. A single pending
    /// future frame remains for paced playback after the caller commits the state.
    pub(crate) async fn restore_through(
        &mut self,
        target_ms: u64,
        mut apply: impl FnMut(RawFrame) -> Result<()>,
    ) -> Result<bool> {
        self.control.seek(target_ms);
        let id = self.changes.borrow_and_update().seek_id;
        self.rewind_to(id).await?;
        while let Some(frame) = self.recording.read_frame().await? {
            if frame.timestamp_ms > target_ms {
                self.pending = Some(frame);
                break;
            }
            apply(frame)?;
        }
        self.control.finish_restore(id);
        Ok(self.pending.is_some())
    }

    pub fn control(&self) -> ReplayControl {
        self.control.clone()
    }
}

impl FrameSource for Replay {
    async fn next_event(&mut self) -> Result<Option<SourceEvent>> {
        loop {
            let state = *self.changes.borrow_and_update();
            if self.seek_id != state.seek_id {
                self.rewind_to(state.seek_id).await?;
                if self.changes.borrow().seek_id != state.seek_id {
                    continue;
                }
                return Ok(Some(SourceEvent::Reset {
                    target_timestamp_ms: state.target_ms,
                }));
            }

            let Some(frame) = &self.pending else {
                tokio::select! {
                    biased;
                    changed = self.changes.changed() => changed?,
                    next = self.recording.read_frame() => {
                        self.pending = next?;
                        if self.pending.is_none() {
                            self.control.finish_restore(state.seek_id);
                            return Ok(None);
                        }
                    }
                }
                continue;
            };

            if state.restoring {
                if frame.timestamp_ms < state.target_ms {
                    return Ok(self.pending.take().map(SourceEvent::CatchUp));
                }
                self.control.finish_restore(state.seek_id);
                continue;
            }
            if !state.playing {
                self.changes.changed().await?;
                continue;
            }
            let deadline = state.deadline(frame.timestamp_ms)?;
            if deadline <= Instant::now() {
                return Ok(self.pending.take().map(SourceEvent::Frame));
            }
            tokio::select! {
                biased;
                changed = self.changes.changed() => changed?,
                () = sleep_until(deadline) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn compressed_record_limit_accepts_exact_fit_and_rejects_unterminated_rows() -> Result<()>
    {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("recording.zst");
        let row =
            serde_json::to_vec(&json!({"timestamp_ms": 0, "topic": "LapCount", "payload": {}}))?;
        let limit = row.len();
        let mut contents = row.clone();
        contents.push(b'\n');
        contents.extend_from_slice(&row);
        contents.extend_from_slice(b"  ");
        std::fs::write(&path, zstd::encode_all(contents.as_slice(), 1)?)?;
        let mut recording = Recording::open(&path).await?;
        assert!(recording.read_frame_with_limit(limit).await?.is_some());
        let error = recording
            .read_frame_with_limit(limit)
            .await
            .expect_err("oversize line");
        assert!(error.to_string().contains("recording line 2 exceeds"));
        assert_eq!(recording.line.len(), limit + 1);
        Ok(())
    }
}
