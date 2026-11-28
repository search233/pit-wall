use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::{
    Compression,
    write::{DeflateEncoder, ZlibEncoder},
};
use serde_json::{Value, json};

use super::decoder::{decode_compressed_payload, decode_payload};
use super::domain::{DriverStatus, Gap, RaceState, SegmentColor, TrackFlag};
use super::merger::{RaceStateMachine, deep_merge};
use crate::ingest::{RawFrame, SourceEvent, replay::Recording};

fn frame(topic: &str, timestamp_ms: u64, payload: Value) -> RawFrame {
    RawFrame {
        topic: topic.into(),
        timestamp_ms,
        payload,
    }
}

fn compressed(bytes: &[u8]) -> Result<String> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(bytes)?;
    Ok(STANDARD.encode(encoder.finish()?))
}

fn sampled(topic: &str, time: u64, value: Value) -> Result<RawFrame> {
    Ok(frame(
        topic,
        time,
        json!(compressed(&serde_json::to_vec(&value)?)?),
    ))
}

#[test]
fn raw_deflate_roundtrip_and_exact_size_limit() -> Result<()> {
    let bytes = br#"{"Entries":[]}"#;
    let input = compressed(bytes)?;
    assert_eq!(
        decode_compressed_payload(&input, bytes.len())?,
        json!({"Entries":[]})
    );
    assert!(decode_compressed_payload(&input, bytes.len() - 1).is_err());
    assert!(decode_compressed_payload(&compressed(b"{} {}")?, 512).is_err());
    Ok(())
}

#[test]
fn compressed_topics_reject_wrappers_invalid_base64_and_non_strings() -> Result<()> {
    let mut zlib = ZlibEncoder::new(Vec::new(), Compression::fast());
    zlib.write_all(b"{}")?;
    let wrapped = json!(STANDARD.encode(zlib.finish()?));
    for input in [wrapped, json!("#"), Value::Null, json!({})] {
        assert!(decode_payload("Position.z", input).is_err());
    }
    assert_eq!(
        decode_payload("TrackStatus", json!("a plain string"))?,
        json!("a plain string")
    );
    Ok(())
}

#[test]
fn sparse_sector_and_segment_updates_keep_untouched_fields_and_numeric_order() -> Result<()> {
    let mut m = RaceStateMachine::default();
    m.apply(frame(
        "TimingData",
        0,
        json!({"Lines":{"44":{"Sectors":[
            {"Value":"25.100","Segments":[{"Status":2048},{"Status":2049}]},
            {"Value":"31.111"}
        ]}}}),
    ))?;
    m.apply(frame(
        "TimingData",
        1,
        json!({"Lines":{"44":{"Sectors":{
            "2":{"Value":"19.225"},"0":{"Segments":{"10":{"Status":2051},"1":{"Status":2064}}}
        }}}}),
    ))?;
    m.apply(frame("TimingData", 2, json!({"Lines":{"44":{"Sectors":{"0":{"Segments":{"3":{"Status":9999},"2":{"Status":0}}}}}}})))?;
    let d = &m.race_state().drivers[0];
    assert_eq!(
        d.sectors.iter().map(|s| s.index).collect::<Vec<_>>(),
        [0, 1, 2]
    );
    assert_eq!(d.sectors[0].time.as_deref(), Some("25.100"));
    assert_eq!(d.sectors[1].time.as_deref(), Some("31.111"));
    assert_eq!(
        d.sectors[0]
            .segments
            .iter()
            .map(|s| (s.index, s.color))
            .collect::<Vec<_>>(),
        [
            (0, SegmentColor::Yellow),
            (1, SegmentColor::PitLane),
            (2, SegmentColor::Unset),
            (3, SegmentColor::Unknown),
            (10, SegmentColor::Purple)
        ]
    );
    assert_eq!(d.sectors[0].segments[3].status, Some(9999));
    Ok(())
}

#[test]
fn native_array_snapshots_scalar_replacements_and_explicit_null_clear_old_values() {
    let mut v = json!({"keep":1, "s":[{"v":2},{"v":3}], "clear":{"old":1}});
    deep_merge(&mut v, json!({"s":{"4294967295":{"v":4}},"clear":null}));
    assert_eq!(v["s"].as_object().map(|m| m.len()), Some(3));
    assert_eq!(v["s"]["1"]["v"], 3);
    deep_merge(&mut v, json!({"s":[{"v":5}],"keep":{"new":2}}));
    assert_eq!(v, json!({"keep":{"new":2},"s":[{"v":5}],"clear":null}));
}

#[test]
fn joins_topics_by_number_and_projects_rank_color_intervals_and_lap_times() -> Result<()> {
    let mut m = RaceStateMachine::default();
    m.apply(frame(
        "DriverList",
        0,
        json!({"44":{"Tla":"HAM","TeamName":"Ferrari","TeamColour":"dc0000"},"2":{},"_kf":true}),
    ))?;
    m.apply(frame("TimingData",1,json!({"Lines":{"44":{"Position":"2","GapToLeader":"+1:01.125",
        "IntervalToPositionAhead":{"Value":"+0.812"},"LastLapTime":{"Value":"1:35.001"},"BestLapTime":{"Value":"1:30.999"}},
        "4":{"Position":"1","GapToLeader":"LAP 5"}}})))?;
    m.apply(frame(
        "LapCount",
        1,
        json!({"CurrentLap":"5","TotalLaps":58}),
    ))?;
    let state = m.race_state();
    assert_eq!(
        state
            .drivers
            .iter()
            .map(|d| d.number.as_str())
            .collect::<Vec<_>>(),
        ["4", "44", "2"]
    );
    let ham = &state.drivers[1];
    assert_eq!(ham.team_color.as_deref(), Some("#DC0000"));
    assert_eq!(ham.abbreviation.as_deref(), Some("HAM"));
    assert_eq!(ham.team_name.as_deref(), Some("Ferrari"));
    assert_eq!(ham.last_lap_time.as_deref(), Some("1:35.001"));
    assert_eq!(ham.best_lap_time.as_deref(), Some("1:30.999"));
    assert_eq!(ham.gap_to_leader, Some(Gap::Seconds(61.125)));
    assert_eq!(ham.interval, Some(Gap::Seconds(0.812)));
    assert_eq!(state.drivers[0].gap_to_leader, Some(Gap::Seconds(0.0)));
    assert_eq!((state.current_lap, state.total_laps), (Some(5), Some(58)));
    Ok(())
}

#[test]
fn stint_selection_uses_numeric_index_and_total_age_including_prior_use() -> Result<()> {
    let mut m = RaceStateMachine::default();
    m.apply(frame(
        "TimingAppData",
        0,
        json!({"Lines":{"4":{"Stints":[{"Compound":"SOFT","TotalLaps":21}]}}}),
    ))?;
    m.apply(frame("TimingAppData",1,json!({"Lines":{"4":{"Stints":{"10":{"Compound":"HARD","StartLaps":3},"2":{"Compound":"MEDIUM"}}}}})))?;
    m.apply(frame(
        "TimingAppData",
        2,
        json!({"Lines":{"4":{"Stints":{"10":{"TotalLaps":"7"}}}}}),
    ))?;
    let state = m.race_state();
    let tyre = state.drivers[0].tyre.as_ref().context("missing stint")?;
    assert_eq!(
        (tyre.index, tyre.compound.as_deref(), tyre.age_laps),
        (10, Some("HARD"), Some(7))
    );
    Ok(())
}

#[test]
fn weather_updates_preserve_zero_and_distinguish_missing_values() -> Result<()> {
    let mut m = RaceStateMachine::default();
    m.apply(frame(
        "WeatherData",
        0,
        json!({"AirTemp":"29.3","TrackTemp":41,"Rainfall":"1","Pressure":"1000","Humidity":"55"}),
    ))?;
    m.apply(frame(
        "WeatherData",
        1,
        json!({"AirTemp":null,"Rainfall":"0","WindSpeed":0,"WindDirection":"N/A"}),
    ))?;
    let w = m.race_state().weather.context("missing weather")?;
    assert_eq!(
        (w.air_temp_c, w.track_temp_c, w.rainfall),
        (None, Some(41.0), Some(false))
    );
    assert_eq!(
        (
            w.wind_direction_deg,
            w.wind_speed_mps,
            w.pressure_mbar,
            w.humidity_pct
        ),
        (None, Some(0.0), Some(1000.0), Some(55.0))
    );
    Ok(())
}

#[test]
fn race_control_updates_patch_messages_by_id_without_duplicating_bulletins() -> Result<()> {
    let mut m = RaceStateMachine::default();
    m.apply(frame("RaceControlMessages",0,json!({"Messages":[{"Message":"YELLOW FLAG","Category":"Flag","Flag":"YELLOW","Sector":3}]})))?;
    m.apply(frame("RaceControlMessages",1,json!({"Messages":{"10":{"Message":"CLEAR"},"0":{"Scope":"Sector"},"2":{"Message":"BOX","RacingNumber":44}}})))?;
    let msgs = m.race_state().messages;
    assert_eq!(msgs.iter().map(|m| m.index).collect::<Vec<_>>(), [0, 2, 10]);
    assert_eq!(
        (
            msgs[0].flag.as_deref(),
            msgs[0].scope.as_deref(),
            msgs[0].sector
        ),
        (Some("YELLOW"), Some("Sector"), Some(3))
    );
    assert_eq!(msgs[1].driver_number.as_deref(), Some("44"));
    Ok(())
}

#[test]
fn red_flag_and_restart_preserve_the_classification() -> Result<()> {
    let mut m = RaceStateMachine::default();
    m.apply(frame(
        "TimingData",
        0,
        json!({"Lines":{"16":{"Position":1}}}),
    ))?;
    m.apply(frame("SessionStatus", 1, json!({"Status":"Aborted"})))?;
    m.apply(frame("TrackStatus", 2, json!({"Status":"5"})))?;
    assert_eq!(m.race_state().flag, TrackFlag::Red);
    m.apply(frame("SessionStatus", 3, json!({"Status":"Started"})))?;
    assert_eq!(m.race_state().flag, TrackFlag::Red);
    m.apply(frame("TrackStatus", 4, json!({"Status":"1"})))?;
    let s = m.race_state();
    assert_eq!((s.flag, s.drivers[0].position), (TrackFlag::Green, Some(1)));
    Ok(())
}

#[test]
fn dnf_stopped_and_pit_lane_starters_remain_distinguishable() -> Result<()> {
    let mut m = RaceStateMachine::default();
    m.apply(frame("TimingData",0,json!({"Lines":{"1":{"Retired":true,"Position":1},
        "2":{"Stopped":true,"Position":2},"3":{"GridPosition":"PL","InPit":true},"4":{"InPit":true,"Position":3}}})))?;
    let state = m.race_state();
    assert_eq!(
        state.drivers.iter().map(|d| d.status).collect::<Vec<_>>(),
        [
            DriverStatus::Retired,
            DriverStatus::Stopped,
            DriverStatus::InPit,
            DriverStatus::PitLaneStart
        ]
    );
    m.apply(frame(
        "TimingData",
        1,
        json!({"Lines":{"3":{"Position":"4","InPit":false,"GapToLeader":"+1 LAP"}}}),
    ))?;
    let d = &m.race_state().drivers[3];
    assert!(d.pit_lane_start);
    assert_eq!(
        (d.status, d.gap_to_leader.as_ref()),
        (DriverStatus::Racing, Some(&Gap::Laps(1)))
    );
    Ok(())
}

#[test]
fn telemetry_uses_chronological_samples_and_preserves_per_car_channels() -> Result<()> {
    let mut m = RaceStateMachine::default();
    m.apply(sampled("CarData.z",100,json!({"Entries":[
        {"Utc":"2025-01-01T00:00:02Z","Cars":{"44":{"Channels":{"2":290,"5":100}}}},
        {"Utc":"2025-01-01T00:00:01Z","Cars":{"44":{"Channels":{"0":12000,"2":225,"3":-1,"4":75,"45":12}},"4":{"Channels":{"2":200}}}}
    ]}))?)?;
    m.apply(sampled(
        "CarData.z",
        110,
        json!({"Entries":[{"Utc":"2025-01-01T00:00:01Z","Cars":{"44":{"Channels":{"2":5}}}}]}),
    )?)?;
    let s = m.race_state();
    let t = s.drivers[1]
        .telemetry
        .as_ref()
        .context("missing telemetry")?;
    assert_eq!(
        (t.speed_kph, t.rpm, t.gear, t.drs),
        (Some(290), Some(12000), Some(-1), Some(12))
    );
    assert_eq!((t.throttle_pct, t.brake_pct), (Some(75.0), Some(100.0)));
    assert_eq!(
        s.drivers[0].telemetry.as_ref().and_then(|t| t.speed_kph),
        Some(200)
    );
    Ok(())
}

#[test]
fn coordinates_keep_each_cars_latest_timestamp_and_partial_axes() -> Result<()> {
    let mut m = RaceStateMachine::default();
    m.apply(sampled("Position.z",10,json!({"Position":{"2":{"Timestamp":"2025-01-01T00:00:02Z","Entries":{"4":{"X":-20}}},
        "0":{"Timestamp":"2025-01-01T00:00:01Z","Entries":{"4":{"X":0,"Y":-3,"Z":1,"Status":"OnTrack"},"44":{"X":40}}}}}))?)?;
    // A late repeat of the same measurement can complete its fields without
    // renewing the position's session timestamp.
    m.apply(sampled(
        "Position.z",
        5_010,
        json!({"Position":[{"Timestamp":"2025-01-01T00:00:02Z","Entries":{"4":{"Z":2}}}]}),
    )?)?;
    let s = m.race_state();
    let p = s.drivers[0]
        .coordinates
        .as_ref()
        .context("missing coordinates")?;
    assert_eq!(
        (p.x, p.y, p.z, p.status.as_deref()),
        (Some(-20.0), Some(-3.0), Some(2.0), Some("OnTrack"))
    );
    assert_eq!(p.utc.map(|t| t.timestamp()), Some(1735689602));
    assert_eq!(p.session_time_ms, Some(10));
    assert_eq!(
        s.drivers[1].coordinates.as_ref().and_then(|p| p.x),
        Some(40.0)
    );
    Ok(())
}

#[test]
fn invalid_final_sample_cannot_partially_commit_a_batch() -> Result<()> {
    let mut m = RaceStateMachine::default();
    m.apply(frame("TrackStatus", 1, json!({"Status":"4"})))?;
    let before = m.tree().clone();
    let invalid = sampled(
        "CarData.z",
        25,
        json!({"Entries":[{"Cars":{"1":{"Channels":{"2":210}}}},{"Cars":false}]}),
    )?;
    assert!(m.apply(invalid).is_err());
    assert_eq!(m.tree(), &before);
    assert_eq!((m.snapshot().sequence, m.snapshot().timestamp_ms), (1, 1));
    Ok(())
}

#[tokio::test]
async fn seek_catchup_reproduces_linear_state_including_compressed_archive_samples() -> Result<()> {
    let mut rec = Recording::open(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/session.jsonl.zst"),
    )
    .await?;
    let mut m = RaceStateMachine::default();
    let mut frames = Vec::new();
    while let Some(f) = rec.read_frame().await? {
        m.apply_event(SourceEvent::Frame(f.clone()))?;
        frames.push(f);
    }
    let linear = m.snapshot();
    assert_eq!(
        linear.state.drivers[0]
            .telemetry
            .as_ref()
            .and_then(|t| t.speed_kph),
        Some(285)
    );
    m.apply_event(SourceEvent::Reset {
        target_timestamp_ms: 3000,
    })?;
    assert_eq!(m.race_state(), RaceState::default());
    for f in frames {
        let event = if f.timestamp_ms < 3000 {
            SourceEvent::CatchUp(f)
        } else {
            SourceEvent::Frame(f)
        };
        m.apply_event(event)?;
    }
    let rebuilt = m.snapshot();
    assert_eq!(
        (rebuilt.state, rebuilt.sequence, rebuilt.timestamp_ms),
        (linear.state, 12, 3000)
    );
    Ok(())
}
