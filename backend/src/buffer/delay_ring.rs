use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard, watch};
use tokio::time::Instant;

use crate::state::PitWallFrame;

pub const MAX_DELAY_MS: u64 = 180_000;
const RETENTION: Duration = Duration::from_millis(MAX_DELAY_MS);

#[derive(Debug)]
struct TimestampedFrame {
    ingested_at: Instant,
    frame: Arc<PitWallFrame>,
}

#[derive(Clone, Debug, Default)]
pub struct DelayRing {
    frames: Arc<RwLock<VecDeque<TimestampedFrame>>>,
    generation: watch::Sender<u64>,
}

fn evict_expired(frames: &mut VecDeque<TimestampedFrame>, now: Instant) {
    // Keep the last frame at or before the cutoff until its successor is eligible.
    while frames
        .get(1)
        .is_some_and(|next| now.duration_since(next.ingested_at) >= RETENTION)
    {
        frames.pop_front();
    }
}

impl DelayRing {
    pub async fn push(&self, frame: Arc<PitWallFrame>) {
        let mut frames = self.frames.write().await;
        // Timestamp inside the lock to preserve ingestion order under concurrent writers.
        let now = Instant::now();
        evict_expired(&mut frames, now);
        if let Some(last) = frames.back_mut()
            && last.ingested_at == now
        {
            last.frame = frame;
        } else {
            frames.push_back(TimestampedFrame {
                ingested_at: now,
                frame,
            });
        }
    }

    /// Get the newest snapshot at or before the client's cutoff. An empty
    /// result permits a connection to wait for history without leaking newer data.
    pub async fn get_at_delay(&self, delay_ms: u64) -> Option<Arc<PitWallFrame>> {
        self.select(delay_ms).await.1
    }

    pub(crate) fn subscribe_resets(&self) -> watch::Receiver<u64> {
        self.generation.subscribe()
    }

    pub(crate) async fn select(&self, delay_ms: u64) -> (u64, Option<Arc<PitWallFrame>>) {
        let (frames, now) = self.read_window().await;
        let generation = *self.generation.borrow();
        if delay_ms > MAX_DELAY_MS {
            return (generation, None);
        }
        let frame = now
            .checked_sub(Duration::from_millis(delay_ms))
            .and_then(|cutoff| {
                let after = frames.partition_point(|entry| entry.ingested_at <= cutoff);
                frames
                    .get(after.checked_sub(1)?)
                    .map(|entry| Arc::clone(&entry.frame))
            });
        (generation, frame)
    }

    pub async fn clear(&self) {
        let mut frames = self.frames.write().await;
        *frames = VecDeque::new();
        self.generation
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    pub async fn len(&self) -> usize {
        self.read_window().await.0.len()
    }

    pub async fn is_empty(&self) -> bool {
        self.len().await == 0
    }

    // Also prune on access while ingestion is paused. Readers share the lock
    // for the common case in which the producer already pruned the window.
    async fn read_window(&self) -> (RwLockReadGuard<'_, VecDeque<TimestampedFrame>>, Instant) {
        let frames = self.frames.read().await;
        let now = Instant::now();
        if frames
            .get(1)
            .is_none_or(|next| now.duration_since(next.ingested_at) < RETENTION)
        {
            return (frames, now);
        }
        drop(frames);
        let mut frames = self.frames.write().await;
        let now = Instant::now();
        evict_expired(&mut frames, now);
        (RwLockWriteGuard::downgrade(frames), now)
    }
}

#[cfg(test)]
mod tests;
