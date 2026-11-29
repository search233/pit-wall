use chrono::{DateTime, Utc};
use serde_json::Value;

use super::{domain::SessionClock, merger::parse_utc};

#[derive(Default)]
pub(super) struct Countdown {
    reading: Option<SessionClock>,
    // A regular clock event has a recording offset. A subscription snapshot
    // can instead contain a clock reading from long before we connected.
    media_anchor: Option<u64>,
    clock_utc: Option<DateTime<Utc>>,
    heartbeat: Option<(DateTime<Utc>, u64)>,
}

fn duration_ms(raw: &Value) -> Option<u64> {
    let mut parts = raw.as_str()?.trim().split(':');
    let part = |s: &str| {
        if s.len() <= 2 && s.bytes().all(|b| b.is_ascii_digit()) {
            s.parse::<u64>().ok()
        } else {
            None
        }
    };
    let hours = part(parts.next()?)?;
    let minutes = part(parts.next()?)?;
    let raw_seconds = parts.next()?;
    let (seconds, millis) = match raw_seconds.split_once('.') {
        Some((sec, frac)) if frac.len() <= 3 && frac.bytes().all(|b| b.is_ascii_digit()) => (
            part(sec)?,
            frac.parse::<u64>().ok()? * 10_u64.pow(3 - frac.len() as u32),
        ),
        Some(_) => return None,
        None => (part(raw_seconds)?, 0),
    };
    if parts.next().is_some() || minutes >= 60 || seconds >= 60 {
        return None;
    }
    Some(((hours * 60 + minutes) * 60 + seconds) * 1000 + millis)
}

impl Countdown {
    pub fn snapshot(clock: &Value, heartbeat: &Value, at: u64) -> Self {
        let mut state = Self::default();
        state.update(clock, true, at);
        state.media_anchor = None;
        state.observe_heartbeat(heartbeat, at);
        state
    }

    pub fn observe_heartbeat(&mut self, value: &Value, at: u64) {
        if let Some(utc) = value["Utc"].as_str().and_then(parse_utc)
            && self.heartbeat.is_none_or(|(old, _)| utc > old)
        {
            self.heartbeat = Some((utc, at));
        }
    }

    /// Event UTC for delayed viewers and playback, anchored to the recorded heartbeat.
    pub fn source_utc(&self, at: u64) -> Option<DateTime<Utc>> {
        let (utc, offset) = self.heartbeat?;
        let elapsed = i64::try_from(at.checked_sub(offset)?).ok()?;
        utc.checked_add_signed(chrono::TimeDelta::try_milliseconds(elapsed)?)
    }

    pub fn update(&mut self, clock: &Value, received_remaining: bool, at: u64) {
        let running = clock["Extrapolating"].as_bool().unwrap_or(false);
        if !received_remaining && self.reading.is_some_and(|r| r.running == running) {
            return;
        }
        let remaining = if received_remaining {
            duration_ms(&clock["Remaining"])
        } else {
            // A running/paused edge without a new reading freezes or resumes
            // the current value, rather than restarting at an older Remaining.
            self.at(at).map(|r| r.remaining_ms)
        };
        self.reading = remaining.map(|remaining_ms| SessionClock {
            remaining_ms,
            running,
        });
        self.media_anchor = Some(at);
        self.clock_utc = clock["Utc"].as_str().and_then(parse_utc);
    }

    pub fn at(&self, at: u64) -> Option<SessionClock> {
        let mut reading = self.reading?;
        if reading.running {
            let elapsed = if let Some(anchor) = self.media_anchor {
                at.saturating_sub(anchor)
            } else {
                let (source_utc, media) = self.heartbeat?;
                let age = (source_utc - self.clock_utc?).num_milliseconds();
                at.saturating_sub(media).saturating_add_signed(age)
            };
            reading.remaining_ms = reading.remaining_ms.saturating_sub(elapsed);
        }
        Some(reading)
    }
}
