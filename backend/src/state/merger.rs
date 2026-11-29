use anyhow::{Context, Result, ensure};
use chrono::{DateTime, NaiveDateTime, Utc};
use serde_json::{Map, Value, json};

use super::clock::Countdown;
use super::decoder::decode_payload;
use super::domain::{DriverStatus, PitWallFrame, RaceState, TrackFlag};
use super::{mini_sectors::MiniSectorTracker, projection::track_flag, sector_flags::SectorFlags};
use crate::ingest::{RawFrame, SUBSCRIPTION_SNAPSHOT, SourceEvent};

/// Objects are partial updates. A native array is a snapshot; a subsequent
/// index-keyed object edits it sparsely, without allocating up to the largest key.
pub fn deep_merge(current: &mut Value, patch: Value) {
    let Value::Object(fields) = patch else {
        *current = patch;
        return;
    };
    if let Value::Array(items) = current
        && fields
            .keys()
            .all(|key| key.parse::<u32>().is_ok() || key.starts_with('_'))
    {
        *current = Value::Object(
            std::mem::take(items)
                .into_iter()
                .enumerate()
                .map(|(index, item)| (index.to_string(), item))
                .collect(),
        );
    }
    if let Some(object) = current.as_object_mut() {
        for (key, value) in fields {
            deep_merge(object.entry(key).or_insert(Value::Null), value);
        }
    } else {
        *current = Value::Object(fields);
    }
}

pub(super) fn parse_utc(text: &str) -> Option<DateTime<Utc>> {
    text.parse::<DateTime<Utc>>().ok().or_else(|| {
        text.parse::<NaiveDateTime>()
            .ok()
            .map(|time| time.and_utc())
    })
}

struct Sample {
    utc: Option<DateTime<Utc>>,
    drivers: Map<String, Value>,
}

// Validate a complete compressed batch before touching the authoritative tree.
fn unpack_samples(mut payload: Value, batch_key: &str, drivers_key: &str) -> Result<Vec<Sample>> {
    let batches = payload
        .get_mut(batch_key)
        .context("missing telemetry batch")?
        .take();
    let entries = match batches {
        Value::Array(items) => items,
        Value::Object(items) => {
            let mut indexed = Vec::new();
            for (key, value) in items {
                if !key.starts_with('_') {
                    indexed.push((key.parse::<u32>().context("invalid sample index")?, value));
                }
            }
            indexed.sort_by_key(|(index, _)| *index);
            indexed.into_iter().map(|(_, value)| value).collect()
        }
        _ => anyhow::bail!("expected an indexed telemetry batch"),
    };
    let mut samples = Vec::with_capacity(entries.len());
    for mut entry in entries {
        let utc = entry
            .get("Utc")
            .or_else(|| entry.get("Timestamp"))
            .filter(|v| !v.is_null())
            .map(|v| v.as_str().and_then(parse_utc).context("invalid sample UTC"))
            .transpose()?;
        let drivers = entry
            .get_mut(drivers_key)
            .and_then(Value::as_object_mut)
            .context("expected a per-driver sample object")?;
        let mut drivers = std::mem::take(drivers);
        drivers.retain(|key, _| key.parse::<u32>().is_ok());
        ensure!(
            drivers.values().all(Value::is_object),
            "invalid driver sample"
        );
        samples.push(Sample { utc, drivers });
    }
    if samples.iter().all(|sample| sample.utc.is_some()) {
        samples.sort_by_key(|sample| sample.utc);
    }
    Ok(samples)
}

fn merge_samples(tree: &mut Value, samples: Vec<Sample>, timestamp_ms: u64) {
    for sample in samples {
        for (number, mut update) in sample.drivers {
            let driver = &mut tree[&number];
            let previous_utc = driver["Utc"].as_str().and_then(parse_utc);
            let older = match (sample.utc, previous_utc) {
                (Some(new), Some(old)) => new < old,
                _ => driver["SessionTimeMs"]
                    .as_u64()
                    .is_some_and(|old| timestamp_ms < old),
            };
            if !older {
                update["Utc"] = json!(sample.utc);
                if sample.utc.is_none() || sample.utc != previous_utc {
                    update["SessionTimeMs"] = json!(timestamp_ms);
                } else if let Some(first_seen) = driver["SessionTimeMs"].as_u64() {
                    update["SessionTimeMs"] = json!(first_seen);
                }
                deep_merge(driver, update);
            }
        }
    }
}

// SessionInfo updates can be sparse. Compare the stable official identity only
// when both sides supply it; a name such as "Race" repeats across weekends.
fn same_session(old: &Value, new: &Value) -> Option<bool> {
    ["Key", "Path"].into_iter().find_map(|key| {
        let left = old.get(key).filter(|v| !v.is_null())?;
        let right = new.get(key).filter(|v| !v.is_null())?;
        Some(left == right)
    })
}

fn merge_topic(tree: &mut Value, topic: &str, payload: Value, timestamp_ms: u64) -> Result<()> {
    let payload = decode_payload(topic, payload)?;
    let keys = match topic {
        "CarData.z" => Some(("Entries", "Cars")),
        "Position.z" => Some(("Position", "Entries")),
        _ => None,
    };
    if let Some((batch, drivers)) = keys {
        let samples = unpack_samples(payload, batch, drivers)
            .with_context(|| format!("invalid {topic} batch"))?;
        merge_samples(&mut tree[topic][drivers], samples, timestamp_ms);
    } else {
        deep_merge(&mut tree[topic], payload);
    }
    Ok(())
}

// The subscription result contains the last known sample of each car. Its
// original observation time survives reconnects within the same session.
fn retain_sample_times(fresh: &mut Value, previous: &Value) {
    for (topic, entries) in [("Position.z", "Entries"), ("CarData.z", "Cars")] {
        let Some(cars) = fresh
            .get_mut(topic)
            .and_then(|batch| batch.get_mut(entries))
            .and_then(Value::as_object_mut)
        else {
            continue;
        };
        for (number, sample) in cars {
            let old = &previous[topic][entries][number];
            if sample["Utc"].is_string()
                && sample["Utc"] == old["Utc"]
                && let Some(time) = old["SessionTimeMs"].as_u64()
            {
                sample["SessionTimeMs"] = json!(time);
            }
        }
    }
}

pub struct RaceStateMachine {
    tree: Value,
    countdown: Countdown,
    mini_sectors: MiniSectorTracker,
    sector_flags: SectorFlags,
    session_revision: u32,
    sequence: u32,
    timestamp_ms: u64,
}

impl Default for RaceStateMachine {
    fn default() -> Self {
        Self {
            tree: json!({}),
            countdown: Countdown::default(),
            mini_sectors: MiniSectorTracker::default(),
            sector_flags: SectorFlags::default(),
            session_revision: 0,
            sequence: 0,
            timestamp_ms: 0,
        }
    }
}

impl RaceStateMachine {
    /// Topics retain their feed fields. The two sampled streams retain a merged
    /// latest entry per car under Cars / Entries, independent of batch boundaries.
    pub fn tree(&self) -> &Value {
        &self.tree
    }

    /// Changes when a different race replaces the current state. Consumers use
    /// this boundary to discard visual history and buffered snapshots.
    pub fn session_revision(&self) -> u32 {
        self.session_revision
    }

    pub fn apply(&mut self, frame: RawFrame) -> Result<()> {
        let sequence = self
            .sequence
            .checked_add(1)
            .context("frame sequence overflow")?;
        if frame.topic == SUBSCRIPTION_SNAPSHOT {
            let Value::Object(topics) = frame.payload else {
                anyhow::bail!("expected a subscription snapshot object");
            };
            let mut fresh = json!({});
            for (topic, payload) in topics {
                if let Err(error) = merge_topic(&mut fresh, &topic, payload, frame.timestamp_ms) {
                    // A malformed sampled channel must not hide healthy timing
                    // channels, nor restore stale data from the old subscription.
                    tracing::warn!(%topic, %error, "invalid subscription snapshot channel");
                }
            }
            let same = same_session(&self.tree["SessionInfo"], &fresh["SessionInfo"]) == Some(true);
            if same && self.tree["ExtrapolatedClock"] == fresh["ExtrapolatedClock"] {
                self.countdown
                    .observe_heartbeat(&fresh["Heartbeat"], frame.timestamp_ms);
            } else {
                self.countdown = Countdown::snapshot(
                    &fresh["ExtrapolatedClock"],
                    &fresh["Heartbeat"],
                    frame.timestamp_ms,
                );
            }
            if same {
                retain_sample_times(&mut fresh, &self.tree);
            } else {
                self.sector_flags = SectorFlags::default();
                if self.sequence > 0 {
                    self.session_revision = self.session_revision.wrapping_add(1);
                }
            }
            if matches!(track_flag(&fresh), TrackFlag::Green | TrackFlag::Red) {
                self.sector_flags.clear(&fresh);
            } else {
                self.sector_flags.rebuild(&fresh);
            }
            self.mini_sectors = MiniSectorTracker::from_snapshot(&fresh["TimingData"]);
            self.tree = fresh;
        } else {
            if frame.topic == "SessionInfo"
                && same_session(&self.tree["SessionInfo"], &frame.payload) == Some(false)
            {
                self.tree = json!({});
                self.countdown = Countdown::default();
                self.mini_sectors = MiniSectorTracker::default();
                self.sector_flags = SectorFlags::default();
                self.session_revision = self.session_revision.wrapping_add(1);
            }
            if frame.topic == "TimingData" && frame.timestamp_ms >= self.timestamp_ms {
                self.mini_sectors.update(
                    &self.tree["TimingData"],
                    &frame.payload,
                    frame.timestamp_ms,
                    track_flag(&self.tree) != TrackFlag::Red,
                );
            }
            let reset_sector_flags = match frame.topic.as_str() {
                "TrackStatus" => matches!(
                    super::projection::uint(&frame.payload["Status"]),
                    Some(1 | 5)
                ),
                "SessionStatus" => matches!(
                    frame.payload["Status"].as_str(),
                    Some("Aborted" | "Suspended")
                ),
                _ => false,
            };
            let has_remaining = frame.payload.get("Remaining").is_some();
            merge_topic(
                &mut self.tree,
                &frame.topic,
                frame.payload,
                frame.timestamp_ms,
            )?;
            if reset_sector_flags {
                self.sector_flags.clear(&self.tree);
            }
            match frame.topic.as_str() {
                "RaceControlMessages" => self.sector_flags.rebuild(&self.tree),
                "TrackStatus" | "SessionStatus" if track_flag(&self.tree) == TrackFlag::Red => {
                    self.mini_sectors.clear_passages();
                }
                "ExtrapolatedClock" => self.countdown.update(
                    &self.tree["ExtrapolatedClock"],
                    has_remaining,
                    frame.timestamp_ms,
                ),
                "Heartbeat" => self
                    .countdown
                    .observe_heartbeat(&self.tree["Heartbeat"], frame.timestamp_ms),
                _ => {}
            }
        }
        self.sequence = sequence;
        self.timestamp_ms = self.timestamp_ms.max(frame.timestamp_ms);
        Ok(())
    }

    pub fn race_state(&self) -> RaceState {
        let mut state = RaceState::from_tree(
            &self.tree,
            self.countdown.at(self.timestamp_ms),
            self.sector_flags.current.clone(),
        );
        for driver in &mut state.drivers {
            if matches!(
                driver.status,
                DriverStatus::Racing | DriverStatus::Unclassified
            ) {
                driver.mini_sector_passage = self.mini_sectors.passage(&driver.number);
            }
        }
        state
    }

    pub fn snapshot(&self) -> PitWallFrame {
        let state = self.race_state();
        let pit_predictions = state
            .drivers
            .iter()
            .filter_map(|driver| {
                let prediction =
                    crate::strategy::pit_ghost::predict_pit_exit(&state, &driver.number, None)
                        .ok()?;
                Some((driver.number.clone(), prediction))
            })
            .collect();
        PitWallFrame {
            sequence: self.sequence,
            timestamp: Utc::now(),
            source_utc: self.countdown.source_utc(self.timestamp_ms),
            timestamp_ms: self.timestamp_ms,
            state,
            pit_predictions,
        }
    }

    /// A live recording can contain rejected telemetry. Its bad sample does not
    /// invalidate later records or the last successfully merged state.
    pub fn apply_recorded(&mut self, frame: RawFrame) -> Result<bool> {
        let sampled = matches!(frame.topic.as_str(), "CarData.z" | "Position.z");
        let timestamp_ms = frame.timestamp_ms;
        match self.apply(frame) {
            Ok(()) => Ok(true),
            Err(error) if sampled => {
                tracing::warn!(%error, timestamp_ms, "skipping invalid recorded telemetry");
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    pub fn apply_event(&mut self, event: SourceEvent) -> Result<SourceEvent<PitWallFrame>> {
        match event {
            SourceEvent::Reset {
                target_timestamp_ms,
            } => {
                *self = Self::default();
                Ok(SourceEvent::Reset {
                    target_timestamp_ms,
                })
            }
            SourceEvent::CatchUp(frame) => {
                self.apply(frame)?;
                Ok(SourceEvent::CatchUp(self.snapshot()))
            }
            SourceEvent::Frame(frame) => {
                self.apply(frame)?;
                Ok(SourceEvent::Frame(self.snapshot()))
            }
        }
    }
}
