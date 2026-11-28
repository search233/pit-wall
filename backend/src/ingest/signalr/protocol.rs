use chrono::{DateTime, NaiveDateTime, Utc};
use serde_json::Value;
use tokio::time::Instant;

use super::{Attempt, Fault, RawFrame};

/// Wire UTC values in feeds are relative to the first observed UTC. Untimed
/// subscription snapshots use elapsed arrival time on the same recording axis.
#[derive(Default)]
pub(super) struct FrameClock {
    start: Option<Instant>,
    utc_origin: Option<(DateTime<Utc>, u64)>,
    last_ms: u64,
}

impl FrameClock {
    fn timestamp(&mut self, value: Option<&str>) -> u64 {
        let start = self.start.get_or_insert_with(Instant::now);
        let arrival = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        let utc = value.and_then(|s| {
            s.parse::<DateTime<Utc>>()
                .ok()
                .or_else(|| s.parse::<NaiveDateTime>().ok().map(|t| t.and_utc()))
        });
        let ms = if let Some(utc) = utc {
            let (origin, offset) = self
                .utc_origin
                .get_or_insert((utc, arrival.max(self.last_ms)));
            offset.saturating_add_signed((utc - *origin).num_milliseconds())
        } else {
            arrival
        };
        self.last_ms = self.last_ms.max(ms);
        self.last_ms
    }
}

pub(super) struct Packet {
    pub acknowledged: bool,
    pub reconnect: bool,
    pub frames: Vec<RawFrame>,
}

pub(super) fn parse_envelope(
    text: &str,
    channels: &[&str],
    clock: &mut FrameClock,
) -> Attempt<Packet> {
    let mut value: Value =
        serde_json::from_str(text).map_err(|_| Fault::Retry("invalid SignalR JSON envelope"))?;
    let ack = value["I"] == 1 || value["I"] == "1";
    if ack && value.get("E").is_some_and(|v| !v.is_null()) {
        return Err(Fault::Unauthorized);
    }
    let reconnect = ["D", "T"]
        .iter()
        .any(|key| value[*key] == 1 || value[*key] == true);
    let mut frames = Vec::new();
    if ack && let Some(snapshot) = value.get_mut("R").and_then(Value::as_object_mut) {
        let time = clock.timestamp(None);
        for &name in channels {
            if let Some(payload) = snapshot.remove(name) {
                frames.push(RawFrame {
                    timestamp_ms: time,
                    topic: name.to_owned(),
                    payload,
                });
            }
        }
    }
    if let Some(messages) = value.get_mut("M").and_then(Value::as_array_mut) {
        for msg in messages {
            if !msg["H"]
                .as_str()
                .is_some_and(|h| h.eq_ignore_ascii_case("Streaming"))
                || !msg["M"]
                    .as_str()
                    .is_some_and(|m| m.eq_ignore_ascii_case("feed"))
            {
                continue;
            }
            let Some(args) = msg.get_mut("A").and_then(Value::as_array_mut) else {
                continue;
            };
            let Some(name) = args
                .first()
                .and_then(Value::as_str)
                .filter(|name| channels.contains(name))
            else {
                continue;
            };
            let topic = name.to_owned();
            let t = clock.timestamp(args.get(2).and_then(Value::as_str));
            if let Some(payload) = args.get_mut(1) {
                frames.push(RawFrame {
                    timestamp_ms: t,
                    topic,
                    payload: payload.take(),
                });
            }
        }
    }
    Ok(Packet {
        acknowledged: ack,
        reconnect,
        frames,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test(start_paused = true)]
    async fn clock_uses_feed_utc_and_stays_monotonic_across_resubscription() {
        let mut clock = FrameClock::default();
        assert_eq!(clock.timestamp(None), 0);
        assert_eq!(clock.timestamp(Some("2024-01-01T12:00:00Z")), 0);
        assert_eq!(clock.timestamp(Some("2024-01-01T12:00:00.125Z")), 125);
        tokio::time::advance(std::time::Duration::from_secs(3)).await;
        assert_eq!(clock.timestamp(None), 3000);
        assert_eq!(clock.timestamp(Some("2024-01-01T12:00:02Z")), 3000);
        assert_eq!(clock.timestamp(Some("2024-01-01T12:00:03.250Z")), 3250);
    }

    #[test]
    fn final_feed_is_delivered_before_hub_reconnect_and_filters_unsubscribed_topics() -> Attempt<()>
    {
        let envelope = json!({"D":1, "M":[
            {"H":"Streaming","M":"feed","A":["LapCount",{"CurrentLap":7},"2024-01-01T12:00:00Z"]},
            {"H":"Streaming","M":"feed","A":["CarData.z","payload","2024-01-01T12:00:00Z"]}
        ]});
        let packet = parse_envelope(
            &envelope.to_string(),
            &["LapCount"],
            &mut FrameClock::default(),
        )?;
        assert!(packet.reconnect);
        assert_eq!(packet.frames.len(), 1);
        assert_eq!(packet.frames[0].payload["CurrentLap"], 7);
        Ok(())
    }
}
