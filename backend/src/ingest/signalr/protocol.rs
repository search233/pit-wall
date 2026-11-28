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

pub(super) enum HubMessage {
    Snapshot(RawFrame),
    Feed(RawFrame),
    Close,
    Ignore,
}

pub(super) fn parse_message(
    mut value: Value,
    channels: &[&str],
    clock: &mut FrameClock,
) -> Attempt<HubMessage> {
    match value["type"].as_u64() {
        Some(3) if value["invocationId"] == "1" => {
            if let Some(reason) = value["error"].as_str() {
                let reason = reason.to_ascii_lowercase();
                if [
                    "unauthori",
                    "forbidden",
                    "not authorized",
                    "authentication",
                    "permission",
                    "access denied",
                ]
                .iter()
                .any(|hint| reason.contains(hint))
                {
                    return Err(Fault::Unauthorized);
                }
                return Err(Fault::Retry("subscription failed"));
            }
            let snapshot = value
                .get_mut("result")
                .and_then(Value::as_object_mut)
                .ok_or(Fault::Retry("invalid subscription snapshot"))?;
            snapshot.retain(|key, _| channels.contains(&key.as_str()));
            Ok(HubMessage::Snapshot(RawFrame {
                timestamp_ms: clock.timestamp(None),
                topic: crate::ingest::SUBSCRIPTION_SNAPSHOT.into(),
                payload: Value::Object(std::mem::take(snapshot)),
            }))
        }
        Some(1)
            if value["target"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case("feed")) =>
        {
            let args = value["arguments"]
                .as_array_mut()
                .ok_or(Fault::Retry("invalid feed arguments"))?;
            let Some(name) = args
                .first()
                .and_then(Value::as_str)
                .filter(|s| channels.contains(s))
            else {
                return Ok(HubMessage::Ignore);
            };
            let topic = name.to_owned();
            let time = clock.timestamp(args.get(2).and_then(Value::as_str));
            let payload = args
                .get_mut(1)
                .ok_or(Fault::Retry("missing feed payload"))?
                .take();
            Ok(HubMessage::Feed(RawFrame {
                timestamp_ms: time,
                topic,
                payload,
            }))
        }
        Some(7) => Ok(HubMessage::Close),
        Some(_) => Ok(HubMessage::Ignore),
        None => Err(Fault::Retry("missing SignalR message type")),
    }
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
    fn a_transient_subscription_error_keeps_the_current_credentials() {
        let message = json!({"type":3, "invocationId":"1", "error":"Server unavailable"});
        assert!(matches!(
            parse_message(message, &[], &mut FrameClock::default()),
            Err(Fault::Retry(_))
        ));
    }

    #[test]
    fn completion_preserves_the_authoritative_snapshot_and_filters_channels() -> Attempt<()> {
        let mut clock = FrameClock::default();
        let completion = json!({"type":3, "invocationId":"1", "result":{
            "LapCount":{"CurrentLap":7},"CarData.z":"other"
        }});
        let HubMessage::Snapshot(snapshot) = parse_message(completion, &["LapCount"], &mut clock)?
        else {
            panic!("expected subscription snapshot");
        };
        assert_eq!(snapshot.payload, json!({"LapCount":{"CurrentLap":7}}));
        assert!(matches!(
            parse_message(
                json!({"type":1,"target":"feed","arguments":["TeamRadio",{}]}),
                &["LapCount"],
                &mut clock
            )?,
            HubMessage::Ignore
        ));
        Ok(())
    }
}
