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
use super::domain::{DriverStatus, Gap, RaceState, SegmentColor, TimingColor, TrackFlag};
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
fn sector_and_lap_marks_follow_sparse_updates_independently_of_mini_sectors() -> Result<()> {
    use TimingColor::*;
    let mut m = RaceStateMachine::default();
    m.apply(frame("TimingData", 0, json!({"Lines":{"44":{
        "Sectors":[{"Value":"28.004","OverallFastest":true,"PersonalFastest":true},
                   {"Value":"33.005","PersonalFastest":true},{"Value":"19.007","PersonalFastest":false}],
        "LastLapTime":{"Value":"1:20.016","OverallFastest":true}
    }}})))?;
    m.apply(frame(
        "TimingData",
        1,
        json!({"Lines":{"44":{"Sectors":{"0":{
            "Segments":{"0":{"Status":2048}}
        }}}}}),
    ))?;
    let state = m.race_state();
    let car = &state.drivers[0];
    assert_eq!(
        car.sectors.iter().map(|s| s.time_color).collect::<Vec<_>>(),
        [Some(Purple), Some(Green), Some(Yellow)]
    );
    assert_eq!(car.sectors[0].segments[0].color, SegmentColor::Yellow);
    assert_eq!(car.last_lap_color, Some(Purple));
    m.apply(frame(
        "TimingData",
        2,
        json!({"Lines":{"44":{
            "Sectors":{"0":{"OverallFastest":false},"1":{"Value":""},"2":{"PersonalFastest":true}},
            "LastLapTime":{"OverallFastest":false,"PersonalFastest":false}
        }}}),
    ))?;
    let state = m.race_state();
    let car = &state.drivers[0];
    assert_eq!(
        car.sectors.iter().map(|s| s.time_color).collect::<Vec<_>>(),
        [Some(Green), None, Some(Green)]
    );
    assert_eq!(car.last_lap_color, Some(Yellow));
    Ok(())
}

#[test]
fn ranks_current_valid_bests_and_recomputes_after_lap_deletion() -> Result<()> {
    use TimingColor::*;
    let mut m = RaceStateMachine::default();
    m.apply(frame("TimingData", 0, json!({"Lines":{
        "1":{"Position":"1","BestLapTime":"59.9","LastLapTime":{"Value":"0:59.900"}},
        "2":{"Position":"2","BestLapTime":{"Value":"0:59.900"},"LastLapTime":"1:00"},
        "3":{"Position":"3","BestLapTime":{"Value":"1:00.010"},"LastLapTime":"1:00.01"},
        "4":{"Position":"4","BestLapTime":{"Value":"1:60"},"LastLapTime":{"Value":"OUT","OverallFastest":true}},
        "5":{"Position":"5","BestLapTime":{"Value":"00.000"},"LastLapTime":{"Value":"0:00","PersonalFastest":true}}
    }})))?;
    let colors = |state: RaceState| {
        state
            .drivers
            .into_iter()
            .map(|car| (car.last_lap_color, car.best_lap_color))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        colors(m.race_state()),
        [
            (Some(Purple), Some(Purple)),
            (Some(Yellow), Some(Purple)),
            (Some(Green), Some(Green)),
            (None, None),
            (None, None)
        ]
    );
    m.apply(frame("TimingData", 1, json!({"Lines":{
        "1":{"BestLapTime":{"Value":null},"LastLapTime":{"Deleted":true}},
        "2":{"BestLapTime":{"Deleted":true},"LastLapTime":{"Value":"58.123","Deleted":true,"OverallFastest":true}},
        "3":{"LastLapTime":{"Value":"57.7"}}
    }})))?;
    assert_eq!(
        colors(m.race_state()),
        [
            (None, None),
            (None, None),
            (None, Some(Purple)),
            (None, None),
            (None, None)
        ]
    );
    Ok(())
}

#[test]
fn sector_statistics_use_the_matching_sector_and_current_official_ranking() -> Result<()> {
    use TimingColor::*;
    let mut m = RaceStateMachine::default();
    m.apply(frame(
        "TimingData",
        0,
        json!({"Lines":{"44":{"Sectors":[
            {"Value":"19.100"}, {"Value":"20.102"}, {"Value":"22.500"}
        ]}}}),
    ))?;
    let colors = |m: &RaceStateMachine| {
        m.race_state().drivers[0]
            .sectors
            .iter()
            .map(|sector| sector.time_color)
            .collect::<Vec<_>>()
    };
    assert_eq!(colors(&m), [None, None, None]);
    m.apply(frame("TimingStats", 1, json!({"Lines":{"44":{"BestSectors":[
        {"Value":"19.1","Position":"1"},{"Value":"20.101","Position":1},{"Value":"22.5","Position":3}
    ]}}})))?;
    assert_eq!(colors(&m), [Some(Purple), Some(Yellow), Some(Green)]);
    m.apply(frame(
        "TimingData",
        1,
        json!({"Lines":{"44":{"Sectors":{"0":{"PersonalFastest":true}}}}}),
    ))?;
    assert_eq!(colors(&m), [Some(Purple), Some(Yellow), Some(Green)]);
    m.apply(frame(
        "TimingData",
        1,
        json!({"Lines":{"44":{"Sectors":{"0":{"OverallFastest":false}}}}}),
    ))?;
    assert_eq!(colors(&m), [Some(Green), Some(Yellow), Some(Green)]);
    m.apply(frame(
        "TimingStats",
        2,
        json!({"Lines":{"44":{"BestSectors":{"0":{"Position":2}}}}}),
    ))?;
    assert_eq!(colors(&m), [Some(Green), Some(Yellow), Some(Green)]);
    m.apply(frame(
        "TimingData",
        3,
        json!({"Lines":{"44":{"Sectors":{
            "0":{"PersonalFastest":false},"1":{"Value":"20.101","OverallFastest":false},
            "2":{"Deleted":true,"OverallFastest":true}
        }}}}),
    ))?;
    assert_eq!(colors(&m), [Some(Yellow), Some(Green), None]);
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
        Some(238)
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
        (linear.state, 21, 3000)
    );
    Ok(())
}

#[test]
fn projects_session_start_in_utc_and_retains_legacy_recordings() -> Result<()> {
    for (date, offset, expected) in [
        (
            "2026-03-13T11:30:00",
            "08:00:00",
            Some("2026-03-13T03:30:00Z"),
        ),
        (
            "2026-11-06T10:00:00",
            "-03:00:00",
            Some("2026-11-06T13:00:00Z"),
        ),
        (
            "2026-11-06T10:00:00Z",
            "08:00:00",
            Some("2026-11-06T10:00:00Z"),
        ),
        ("2026-03-13T11:30:00", "bad", None),
        ("2024-05-01", "", None),
    ] {
        let mut state = RaceStateMachine::default();
        state.apply(frame(
            "SessionInfo",
            0,
            json!({"StartDate": date, "GmtOffset": offset}),
        ))?;
        assert_eq!(
            state.race_state().session_start_utc,
            expected.map(str::parse).transpose()?
        );
    }
    Ok(())
}

#[test]
fn official_countdown_tracks_running_pauses_and_timeline_resets() -> Result<()> {
    let mut state = RaceStateMachine::default();
    let remaining = |m: &RaceStateMachine| m.race_state().session_clock.map(|v| v.remaining_ms);
    state.apply(frame("SessionInfo", 1000, json!({"Key":1,"Name":"Race","StartDate":"2024-05-01","Meeting":{"Name":"Miami Grand Prix","Circuit":{"Key":"151","ShortName":"Miami"}}})))?;
    assert_eq!(remaining(&state), None);
    assert_eq!(state.race_state().session_year, Some(2024));
    assert_eq!(state.race_state().circuit_key, Some(151));
    assert_eq!(
        state.race_state().meeting_name.as_deref(),
        Some("Miami Grand Prix")
    );
    assert_eq!(
        state.race_state().circuit_short_name.as_deref(),
        Some("Miami")
    );
    state.apply(frame(
        "ExtrapolatedClock",
        3000,
        json!({"Remaining":"00:01:01.500","Extrapolating":true}),
    ))?;
    state.apply(frame("LapCount", 6000, json!({"CurrentLap":5})))?;
    assert_eq!(remaining(&state), Some(58_500));
    state.apply(frame(
        "ExtrapolatedClock",
        7000,
        json!({"Extrapolating":false}),
    ))?;
    state.apply(frame("LapCount", 9000, json!({"CurrentLap":6})))?;
    assert_eq!(remaining(&state), Some(57_500));
    state.apply(frame(
        "ExtrapolatedClock",
        10_000,
        json!({"Extrapolating":true}),
    ))?;
    state.apply(frame("LapCount", 11_000, json!({})))?;
    assert_eq!(remaining(&state), Some(56_500));
    state.apply(frame("LapCount", 80_000, json!({})))?;
    assert_eq!(remaining(&state), Some(0));
    state.apply(frame(
        "ExtrapolatedClock",
        81_000,
        json!({"Remaining":"00:61:00"}),
    ))?;
    assert_eq!(remaining(&state), None);
    state.apply(frame(
        "ExtrapolatedClock",
        82_000,
        json!({"Remaining":"1:00:00"}),
    ))?;
    state.apply(frame(
        "SessionInfo",
        83_000,
        json!({"Key":2,"Path":"2025/test","Meeting":{"Location":"Suzuka"}}),
    ))?;
    assert_eq!(remaining(&state), None);
    assert_eq!(state.race_state().session_year, Some(2025));
    assert_eq!(state.race_state().circuit_key, None);
    assert_eq!(state.race_state().meeting_name, None);
    assert_eq!(
        state.race_state().circuit_short_name.as_deref(),
        Some("Suzuka")
    );
    Ok(())
}

#[test]
fn mid_session_clock_snapshot_uses_feed_utc_instead_of_connection_age() -> Result<()> {
    let mut state = RaceStateMachine::default();
    let snapshot = json!({
        "SessionInfo":{"Key":4}, "ExtrapolatedClock":{
            "Utc":"2024-05-01T18:00:00Z","Remaining":"01:00:00","Extrapolating":true
        }
    });
    state.apply(frame(
        crate::ingest::SUBSCRIPTION_SNAPSHOT,
        0,
        snapshot.clone(),
    ))?;
    assert!(state.race_state().session_clock.is_none());
    state.apply(frame(
        "Heartbeat",
        100,
        json!({"Utc":"2024-05-01T18:25:30Z"}),
    ))?;
    state.apply(frame("TimingData", 1100, json!({"Lines":{}})))?;
    assert_eq!(
        state.race_state().session_clock.map(|v| v.remaining_ms),
        Some(2_069_000)
    );
    let mut snapshot = snapshot;
    snapshot["Heartbeat"] = json!({"Utc":"2024-05-01T18:25:30Z"});
    state.apply(frame(crate::ingest::SUBSCRIPTION_SNAPSHOT, 2100, snapshot))?;
    assert_eq!(
        state.race_state().session_clock.map(|v| v.remaining_ms),
        Some(2_068_000)
    );
    Ok(())
}

fn segment_fixture(lengths: [usize; 3], fill: u32) -> Value {
    let sectors: Vec<Value> = lengths
        .into_iter()
        .map(|n| json!({"Segments": vec![json!({"Status": fill}); n]}))
        .collect();
    json!({"Lines": {"44": {"Position": "1", "Sectors": sectors, "NumberOfLaps": 3}}})
}

fn segment_patch(time: u64, sector: u32, segment: u32, status: u32) -> RawFrame {
    frame(
        "TimingData",
        time,
        json!({"Lines": {"44": {
            "Sectors": {(sector.to_string()): {"Segments": {(segment.to_string()): {"Status": status}}}}
        }}}),
    )
}

#[test]
fn mini_sector_baseline_and_heartbeats_are_not_crossings() -> Result<()> {
    let mut m = RaceStateMachine::default();
    let mut timing = segment_fixture([9, 8, 9], 2048);
    timing["Lines"]["44"]["Sectors"][2]["Segments"][8]["Status"] = json!(2064);
    let snapshot = json!({"SessionInfo": {"Key": 123}, "TimingData": timing});
    m.apply(frame(
        crate::ingest::SUBSCRIPTION_SNAPSHOT,
        1000,
        snapshot.clone(),
    ))?;
    m.apply(frame(
        "Heartbeat",
        5000,
        json!({"Utc": "2026-11-28T10:01:20Z"}),
    ))?;
    assert!(m.race_state().drivers[0].mini_sector_passage.is_none());

    // A single repeated colour could be a correction. Two adjacent notifications provide evidence.
    m.apply(segment_patch(6000, 0, 8, 2048))?;
    assert!(m.race_state().drivers[0].mini_sector_passage.is_none());
    m.apply(segment_patch(8000, 1, 0, 2048))?;
    let confirmed = m.race_state().drivers[0]
        .mini_sector_passage
        .context("expected crossing")?;
    assert_eq!(
        (
            confirmed.sector_index,
            confirmed.segment_index,
            confirmed.timestamp_ms
        ),
        (1, 0, 8000)
    );
    assert_eq!(confirmed.segments_per_sector, [9, 8, 9]);
    m.apply(segment_patch(8300, 1, 0, 2051))?;
    m.apply(frame("Heartbeat", 9000, json!({})))?;
    assert_eq!(
        m.race_state().drivers[0].mini_sector_passage,
        Some(confirmed)
    );

    m.apply(frame(
        crate::ingest::SUBSCRIPTION_SNAPSHOT,
        12_000,
        snapshot,
    ))?;
    assert!(m.race_state().drivers[0].mini_sector_passage.is_none());
    m.apply(segment_patch(13_000, 2, 8, 2048))?;
    m.apply(segment_patch(14_000, 0, 0, 2048))?;
    assert_eq!(
        m.race_state().drivers[0]
            .mini_sector_passage
            .map(|p| (p.sector_index, p.segment_index)),
        Some((0, 0))
    );
    Ok(())
}

#[test]
fn mini_sector_unknown_layout_bulk_paints_and_inactive_cars_are_not_positions() -> Result<()> {
    let mut m = RaceStateMachine::default();
    for i in 0..3 {
        m.apply(segment_patch(u64::from(i), i, 0, 0))?;
    }
    m.apply(segment_patch(10, 0, 0, 2049))?;
    assert!(m.race_state().drivers[0].mini_sector_passage.is_none());

    m.apply(frame("TimingData", 20, segment_fixture([3, 2, 2], 0)))?;
    m.apply(segment_patch(30, 0, 0, 2049))?;
    assert_eq!(
        m.race_state().drivers[0]
            .mini_sector_passage
            .map(|p| p.timestamp_ms),
        Some(30)
    );
    m.apply(segment_patch(40, 1, 1, 2051))?;
    assert!(m.race_state().drivers[0].mini_sector_passage.is_none());
    m.apply(segment_patch(50, 2, 0, 2051))?;
    assert_eq!(
        m.race_state().drivers[0]
            .mini_sector_passage
            .map(|p| p.timestamp_ms),
        Some(50)
    );
    m.apply(segment_patch(60, 2, 1, 2064))?;
    assert!(m.race_state().drivers[0].mini_sector_passage.is_none());
    m.apply(frame(
        "TimingData",
        70,
        json!({"Lines": {"44": {"InPit":true}}}),
    ))?;
    m.apply(segment_patch(80, 0, 1, 2049))?;
    assert!(m.race_state().drivers[0].mini_sector_passage.is_none());
    m.apply(frame(
        "TimingData",
        90,
        json!({"Lines": {"44": {"InPit":false}}}),
    ))?;
    m.apply(segment_patch(100, 0, 2, 2048))?;
    assert_eq!(
        m.race_state().drivers[0]
            .mini_sector_passage
            .map(|p| p.timestamp_ms),
        Some(100)
    );

    m.apply(frame("TimingData", 110, json!({"Lines":{"44":{"Sectors":{"1":{"Segments":{"0":{"Status":2048},"1":{"Status":2048}}}}}}})))?;
    assert!(m.race_state().drivers[0].mini_sector_passage.is_none());
    m.apply(frame("TrackStatus", 120, json!({"Status":"5"})))?;
    m.apply(segment_patch(130, 1, 0, 2051))?;
    m.apply(segment_patch(140, 1, 1, 2051))?;
    m.apply(frame("TrackStatus", 150, json!({"Status":"1"})))?;
    assert!(m.race_state().drivers[0].mini_sector_passage.is_none());

    m.apply_event(SourceEvent::Reset {
        target_timestamp_ms: 10,
    })?;
    m.apply_event(SourceEvent::CatchUp(segment_patch(12, 0, 0, 2048)))?;
    assert!(m.race_state().drivers[0].mini_sector_passage.is_none());
    Ok(())
}

#[test]
fn mini_sector_full_indexed_archive_baseline_and_explicit_clears() -> Result<()> {
    let mut m = RaceStateMachine::default();
    let sector = json!({"Value":"", "Segments": {"0":{"Status":0}, "1":{"Status":0}}});
    m.apply(frame(
        "TimingData",
        0,
        json!({"Lines":{"44":{"Position":"3",
        "Sectors":{"0":sector,"1":sector,"2":sector}}}}),
    ))?;
    assert!(m.race_state().drivers[0].mini_sector_passage.is_none());
    m.apply(segment_patch(100, 1, 0, 2048))?;
    let point = m.race_state().drivers[0]
        .mini_sector_passage
        .context("full archive layout")?;
    assert_eq!(point.segments_per_sector, [2, 2, 2]);
    m.apply(frame(
        "TimingData",
        101,
        json!({"Lines":{"44":{"Sectors":{"1":{"Segments":null}}}}}),
    ))?;
    assert!(m.race_state().drivers[0].mini_sector_passage.is_none());
    m.apply(segment_patch(102, 2, 0, 2048))?;
    assert!(m.race_state().drivers[0].mini_sector_passage.is_some());
    m.apply(frame("TimingData", 103, Value::Null))?;
    m.apply(segment_patch(104, 2, 1, 2048))?;
    assert!(m.race_state().drivers[0].mini_sector_passage.is_none());
    Ok(())
}

#[test]
fn mini_sector_keyed_layout_can_arrive_after_the_driver_roster() -> Result<()> {
    let mut m = RaceStateMachine::default();
    m.apply(frame(
        crate::ingest::SUBSCRIPTION_SNAPSHOT,
        0,
        json!({"TimingData":{"Lines":{"44":{"Position":"1"},"4":{"Position":"2"}}}}),
    ))?;
    let sector = json!({"Value":"", "Segments":{"0":{"Status":0},"1":{"Status":0}}});
    // A single-column partial update for the other car in the same packet must
    // not become a passage, even if its prior segment was explicitly unset.
    m.apply(frame(
        "TimingData",
        10,
        json!({"Lines":{"4":{"Sectors":{"0":{"Segments":{"0":{"Status":0}}}}}}}),
    ))?;
    m.apply(frame(
        "TimingData",
        20,
        json!({"Lines":{
            "44":{"Position":"1","Sectors":{"0":sector,"1":sector,"2":sector}},
            "4":{"Sectors":{"0":{"Segments":{"0":{"Status":2049}}}}}
        }}),
    ))?;
    assert!(
        m.race_state()
            .drivers
            .iter()
            .all(|d| d.mini_sector_passage.is_none())
    );
    m.apply(segment_patch(30, 0, 1, 2049))?;
    let passage = m.race_state().drivers[0]
        .mini_sector_passage
        .context("late keyed baseline supplies the layout")?;
    assert_eq!(passage.segments_per_sector, [2, 2, 2]);
    assert_eq!((passage.segment_index, passage.timestamp_ms), (1, 30));
    Ok(())
}

#[test]
fn local_flags_rebuild_from_bulletins_and_respect_resets() -> Result<()> {
    use crate::state::domain::SectorFlag::{DoubleYellow, Yellow};
    use std::collections::BTreeMap;

    let flags = |m: &RaceStateMachine| m.race_state().sector_flags;
    let notices =
        |time, messages| frame("RaceControlMessages", time, json!({"Messages": messages}));
    let mut m = RaceStateMachine::default();
    m.apply(frame("SessionInfo", 0, json!({"Key": 1})))?;
    m.apply(frame("TrackStatus", 1, json!({"Status": "1"})))?;
    // Two actual Lusail flag messages can overlap; the aggregate flag may still
    // be green when the more specific bulletin arrives.
    m.apply(notices(2, json!({"2": {"Category":"Flag","Flag":"DOUBLE YELLOW","Scope":"Sector","Sector":6,"Message":"DOUBLE YELLOW IN TRACK SECTOR 6"},
        "10":{"Category":"Flag","Flag":"YELLOW","Scope":"Sector","Sector":5,"Message":"YELLOW IN TRACK SECTOR 5"}})))?;
    assert_eq!(flags(&m), BTreeMap::from([(5, Yellow), (6, DoubleYellow)]));
    m.apply(notices(3, json!({
        "11":{"Message":"CLEAR IN TRACK SECTOR 6"},
        "12":{"Category":"Flag","Flag":"GREEN","Scope":"Track","Message":"GREEN LIGHT - PIT EXIT OPEN"},
        "13":{"Flag":"YELLOW","Scope":"Track","Message":"YELLOW FLAG"},
        "14":{"Category":"Other","Message":"DOUBLE YELLOW IN TRACK SECTOR 10"},
        "15":{"Flag":"CLEAR","Scope":"Driver","RacingNumber":"5","Sector":5,"Message":"IGNORE"},
        "16":{"Flag":"YELLOW","Message":"INCIDENT AT TURN 8"}
    })))?;
    assert_eq!(flags(&m), BTreeMap::from([(5, Yellow)]));
    m.apply(notices(4, json!({"10":{"Flag":"DOUBLE YELLOW"}})))?;
    assert_eq!(flags(&m), BTreeMap::from([(5, DoubleYellow)]));
    m.apply(notices(
        5,
        json!({"17":{"Category":"Flag","Flag":"CLEAR","Scope":"Track","Message":"TRACK CLEAR"},
        "18":{"Message":"DOUBLE YELLOW IN TRACK SECTOR 9"}}),
    ))?;
    assert_eq!(flags(&m), BTreeMap::from([(9, DoubleYellow)]));
    m.apply(frame("TrackStatus", 6, json!({"Status":"1"})))?;
    m.apply(frame("TrackStatus", 7, json!({"Status":"2"})))?;
    assert!(flags(&m).is_empty());
    m.apply(notices(
        8,
        json!({"19":{"Message":"YELLOW IN TRACK SECTOR 20"}}),
    ))?;
    assert_eq!(flags(&m), BTreeMap::from([(20, Yellow)]));
    let snapshot = json!({"SessionInfo":{"Key":1}, "TrackStatus":{"Status":"2"},
        "RaceControlMessages":m.tree()["RaceControlMessages"]});
    m.apply(frame(
        crate::ingest::SUBSCRIPTION_SNAPSHOT,
        9,
        snapshot.clone(),
    ))?;
    assert_eq!(flags(&m), BTreeMap::from([(20, Yellow)]));
    m.apply(frame("SessionInfo", 10, json!({"Key": 2})))?;
    assert!(flags(&m).is_empty());
    m.apply(notices(
        11,
        json!({"0":{"Message":"YELLOW IN TRACK SECTOR 2"}}),
    ))?;
    assert_eq!(flags(&m), BTreeMap::from([(2, Yellow)]));
    m.apply(notices(
        12,
        json!({"1":{"Category":"Flag", "Flag":"GREEN", "Scope":"Track", "Message":"ALL CLEAR"},
        "2":{"Category":"Flag", "Flag":"DOUBLE YELLOW", "Scope":"Sector", "Sector":8}}),
    ))?;
    assert_eq!(flags(&m), BTreeMap::from([(8, DoubleYellow)]));
    m.apply_event(SourceEvent::Reset {
        target_timestamp_ms: 0,
    })?;
    assert!(flags(&m).is_empty());
    let mut restored = snapshot;
    restored["TrackStatus"]["Status"] = json!("1");
    m.apply(frame(crate::ingest::SUBSCRIPTION_SNAPSHOT, 15, restored))?;
    assert!(flags(&m).is_empty());
    Ok(())
}
