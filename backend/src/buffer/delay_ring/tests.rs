use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::DateTime;
use tokio::sync::Barrier;
use tokio::task::JoinSet;
use tokio::time::{advance, timeout};

use super::{DelayRing, MAX_DELAY_MS, RETENTION};
use crate::state::{PitWallFrame, RaceState};

fn frame(sequence: u32) -> Arc<PitWallFrame> {
    Arc::new(PitWallFrame {
        pit_predictions: Default::default(),
        sequence,
        timestamp: DateTime::UNIX_EPOCH,
        source_utc: None,
        // Deliberately run media time backwards to distinguish it from ingestion time.
        timestamp_ms: u64::from(u32::MAX - sequence),
        state: RaceState::default(),
    })
}

#[tokio::test(start_paused = true)]
async fn submillisecond_cutoffs_never_select_a_later_frame() {
    let ring = DelayRing::default();
    ring.push(frame(1)).await;
    advance(Duration::from_micros(500)).await;
    ring.push(frame(2)).await;
    advance(Duration::from_micros(700)).await;
    assert_eq!(ring.get_at_delay(1).await.map(|f| f.sequence), Some(1));
    assert_eq!(ring.get_at_delay(0).await.map(|f| f.sequence), Some(2));
    assert!(ring.get_at_delay(2).await.is_none());
    assert!(ring.get_at_delay(u64::MAX).await.is_none());
}

#[tokio::test(start_paused = true)]
async fn maximum_delay_uses_its_predecessor_and_paused_viewers_keep_the_final_frame() {
    let ring = DelayRing::default();
    let first = frame(1);
    let weak = Arc::downgrade(&first);
    ring.push(first).await;
    advance(Duration::from_millis(200)).await;
    ring.push(frame(2)).await;
    advance(RETENTION - Duration::from_millis(170)).await;
    assert_eq!(
        ring.get_at_delay(MAX_DELAY_MS).await.map(|f| f.sequence),
        Some(1)
    );
    advance(RETENTION).await;
    assert_eq!(ring.get_at_delay(0).await.map(|f| f.sequence), Some(2));
    assert_eq!(
        ring.get_at_delay(MAX_DELAY_MS).await.map(|f| f.sequence),
        Some(2)
    );
    assert!(weak.upgrade().is_none());
    assert_eq!(ring.len().await, 1);
}

#[tokio::test(start_paused = true)]
async fn latest_tie_wins_and_clear_releases_snapshots() {
    let ring = DelayRing::default();
    let first = frame(1);
    let old = Arc::downgrade(&first);
    ring.push(first).await;
    let second = frame(2);
    let latest = Arc::downgrade(&second);
    ring.push(second).await;
    assert!(old.upgrade().is_none());
    assert_eq!(ring.len().await, 1);
    assert_eq!(ring.get_at_delay(0).await.map(|f| f.sequence), Some(2));
    ring.clone().clear().await;
    assert!(latest.upgrade().is_none());
    assert!(ring.get_at_delay(0).await.is_none());
}

#[tokio::test(start_paused = true)]
async fn fifty_changing_cursors_share_one_bounded_window_with_concurrent_writes() -> Result<()> {
    const CLIENTS: u64 = 50;
    const STEP_MS: u64 = 200;
    const INITIAL: u64 = MAX_DELAY_MS / STEP_MS;
    const ROUNDS: u64 = 100;
    timeout(Duration::from_secs(240), async {
        let ring = DelayRing::default();
        let first = frame(0);
        let evicted = Arc::downgrade(&first);
        ring.push(first).await;
        for tick in 1..=INITIAL {
            advance(Duration::from_millis(STEP_MS)).await;
            ring.push(frame(tick as u32)).await;
        }

        let barrier = Arc::new(Barrier::new(CLIENTS as usize + 1));
        let mut tasks = JoinSet::new();
        for id in 0..CLIENTS {
            let ring = ring.clone();
            let barrier = Arc::clone(&barrier);
            tasks.spawn(async move {
                for round in 1..=ROUNDS {
                    barrier.wait().await;
                    let now_ms = (INITIAL + round) * STEP_MS;
                    for change in 0..4 {
                        let delay = match change {
                            0 => id * 120_000 / (CLIENTS - 1),
                            1 => 120_000 - id * 120_000 / (CLIENTS - 1),
                            _ => (id * 7907 + round * 1337 + change * 3011) % 120_001,
                        };
                        let found = ring
                            .get_at_delay(delay)
                            .await
                            .context("missing delayed frame")?;
                        assert_eq!(u64::from(found.sequence), (now_ms - delay) / STEP_MS);
                        tokio::task::yield_now().await;
                    }
                    barrier.wait().await;
                }
                Ok::<_, anyhow::Error>(())
            });
        }
        for tick in INITIAL + 1..=INITIAL + ROUNDS {
            advance(Duration::from_millis(STEP_MS)).await;
            ring.push(frame(tick as u32)).await;
            barrier.wait().await;
            // Race readers with a writer at the same virtual timestamp.
            ring.push(frame(tick as u32)).await;
            barrier.wait().await;
            assert_eq!(ring.len().await as u64, INITIAL + 1);
        }
        while let Some(result) = tasks.join_next().await {
            result??;
        }
        assert!(evicted.upgrade().is_none());
        Ok(())
    })
    .await
    .context("concurrent ring lookups failed to finish")?
}
