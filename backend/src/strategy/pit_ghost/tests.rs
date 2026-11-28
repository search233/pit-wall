use anyhow::{Context, Result};
use serde_json::{Value, json};

use super::*;
use crate::ingest::RawFrame;
use crate::state::RaceStateMachine;

fn race(lines: Value, flag: &str) -> Result<RaceState> {
    let mut machine = RaceStateMachine::default();
    for (topic, payload) in [
        ("TimingData", json!({"Lines":lines})),
        ("TrackStatus", json!({"Status":flag})),
    ] {
        machine.apply(RawFrame {
            topic: topic.into(),
            timestamp_ms: 0,
            payload,
        })?;
    }
    Ok(machine.race_state())
}

fn field() -> Value {
    json!({"4":{"Position":"1"},"44":{"Position":"2","GapToLeader":"+8.5"},
           "16":{"Position":"3","GapToLeader":"+24.75"},"81":{"Position":"4","GapToLeader":"+42.0"}})
}

#[test]
fn leader_with_default_loss_rejoins_between_two_known_cars() -> Result<()> {
    let p = predict_pit_exit(&race(field(), "1")?, "4", None)?;
    assert_eq!((p.projected_position, p.pit_loss_seconds), (2, 21.0));
    let ahead = p.ahead.context("missing car ahead")?;
    let behind = p.behind.context("missing car behind")?;
    assert_eq!(
        (ahead.driver_number.as_str(), ahead.gap_seconds),
        ("44", Some(12.5))
    );
    assert_eq!(
        (behind.driver_number.as_str(), behind.gap_seconds),
        ("16", Some(3.75))
    );
    Ok(())
}

#[test]
fn last_car_keeps_last_place_and_has_no_follower() -> Result<()> {
    let p = predict_pit_exit(&race(field(), "1")?, "81", Some(15.0))?;
    assert_eq!(p.projected_position, 4);
    assert_eq!(p.ahead.and_then(|n| n.gap_seconds), Some(32.25));
    assert!(p.behind.is_none());
    Ok(())
}

#[test]
fn solo_leader_has_no_neighbors() -> Result<()> {
    let p = predict_pit_exit(&race(json!({"77":{"Position":1}}), "1")?, "77", None)?;
    assert_eq!(p.projected_position, 1);
    assert_eq!((p.ahead, p.behind), (None, None));
    Ok(())
}

#[test]
fn safety_car_uses_live_gaps_and_the_supplied_effective_loss() -> Result<()> {
    let state = race(field(), "4")?;
    let sc = predict_pit_exit(&state, "4", Some(7.0))?;
    assert_eq!((sc.projected_position, sc.flag), (1, TrackFlag::SafetyCar));
    assert_eq!(sc.behind.and_then(|n| n.gap_seconds), Some(1.5));
    assert_eq!(predict_pit_exit(&state, "4", None)?.pit_loss_seconds, 21.0);
    Ok(())
}

#[test]
fn red_flag_suspends_prediction_until_the_restart() -> Result<()> {
    let mut stopped = field();
    stopped["4"]["Stopped"] = json!(true);
    assert_eq!(
        predict_pit_exit(&race(stopped, "5")?, "4", None),
        Err(PredictionError::Suspended)
    );
    assert_eq!(
        predict_pit_exit(&race(field(), "5")?, "4", None),
        Err(PredictionError::Suspended)
    );
    assert_eq!(
        predict_pit_exit(&race(field(), "1")?, "4", None)?.projected_position,
        2
    );
    Ok(())
}

#[test]
fn retired_car_is_visible_in_classification_but_excluded_from_predictions() -> Result<()> {
    let mut lines = field();
    lines["44"]["Retired"] = json!(true);
    let state = race(lines, "1")?;
    assert_eq!(state.drivers.len(), 4);
    assert_eq!(
        predict_pit_exit(&state, "44", None),
        Err(PredictionError::NotRunning("44".into()))
    );
    let p = predict_pit_exit(&state, "4", None)?;
    assert_eq!(p.projected_position, 1);
    assert_eq!(p.behind.map(|n| n.driver_number), Some("16".into()));
    Ok(())
}

#[test]
fn pit_lane_starter_becomes_eligible_when_classified() -> Result<()> {
    let mut lines = field();
    lines["12"] = json!({"GridPosition":0,"InPit":true});
    assert_eq!(
        predict_pit_exit(&race(lines.clone(), "1")?, "12", None),
        Err(PredictionError::NotRunning("12".into()))
    );
    lines["12"]["Position"] = json!("5");
    lines["12"]["InPit"] = json!(false);
    lines["12"]["GapToLeader"] = json!("+50.0");
    assert_eq!(
        predict_pit_exit(&race(lines, "1")?, "12", None)?.projected_position,
        5
    );
    Ok(())
}

#[test]
fn lap_deficits_remain_distinct_from_seconds_and_boundaries_have_no_invented_gap() -> Result<()> {
    let state = race(
        json!({"1":{"Position":1},"2":{"Position":2,"GapToLeader":"+1 Lap"},
        "3":{"Position":3,"GapToLeader":"+1L","IntervalToPositionAhead":{"Value":"+4.0"}},
        "4":{"Position":4,"GapToLeader":"+2 LAPS"}}),
        "1",
    )?;
    let leader = predict_pit_exit(&state, "1", Some(50.0))?;
    let neighbor = leader.behind.context("missing lapped car")?;
    assert_eq!(
        (
            leader.projected_position,
            neighbor.lap_difference,
            neighbor.gap_seconds
        ),
        (1, 1, None)
    );
    let p = predict_pit_exit(&state, "2", Some(10.0))?;
    assert_eq!(p.projected_position, 3);
    let ahead = p.ahead.context("missing lapped competitor")?;
    assert_eq!(
        (ahead.driver_number.as_str(), ahead.gap_seconds),
        ("3", Some(6.0))
    );
    assert_eq!(p.behind.and_then(|n| n.gap_seconds), None);
    Ok(())
}

#[test]
fn equal_millisecond_gaps_keep_prior_classification_order() -> Result<()> {
    let state = race(
        json!({"1":{"Position":1},"2":{"Position":2,"GapToLeader":"+0.100"},"3":{"Position":3,"GapToLeader":"+0.300"}}),
        "1",
    )?;
    let p = predict_pit_exit(&state, "2", Some(0.2))?;
    assert_eq!(p.projected_position, 2);
    assert_eq!(p.behind.and_then(|n| n.gap_seconds), Some(0.0));
    Ok(())
}

#[test]
fn missing_absolute_gap_can_use_an_adjacent_interval() -> Result<()> {
    let mut lines = field();
    lines["16"]["GapToLeader"] = Value::Null;
    lines["16"]["IntervalToPositionAhead"] = json!({"Value":"+16.250"});
    let p = predict_pit_exit(&race(lines, "1")?, "16", Some(20.0))?;
    assert_eq!(p.projected_position, 4);
    assert_eq!(p.ahead.and_then(|n| n.gap_seconds), Some(2.75));
    Ok(())
}

#[test]
fn unexplained_gaps_in_the_classification_cannot_promote_a_car() -> Result<()> {
    for lines in [
        json!({"44":{"Position":3,"GapToLeader":"+15.0"}}),
        json!({"1":{"Position":1},"44":{"Position":3,"GapToLeader":"+15.0"}}),
        json!({"1":{"Position":1},"44":{"Position":1}}),
    ] {
        assert!(matches!(
            predict_pit_exit(&race(lines, "1")?, "44", Some(0.0)),
            Err(PredictionError::IncompleteTiming(_))
        ));
    }
    Ok(())
}

#[test]
fn missing_or_contradictory_timing_cannot_yield_a_false_exact_rank() -> Result<()> {
    let mut lines = field();
    lines["16"]["GapToLeader"] = json!("OUT");
    assert!(matches!(
        predict_pit_exit(&race(lines.clone(), "1")?, "4", None),
        Err(PredictionError::IncompleteTiming(_))
    ));
    lines["16"]["GapToLeader"] = json!("+1.0");
    assert!(matches!(
        predict_pit_exit(&race(lines, "1")?, "4", None),
        Err(PredictionError::IncompleteTiming(_))
    ));
    Ok(())
}

#[test]
fn unknown_driver_and_invalid_pit_losses_are_explicit_errors() -> Result<()> {
    let state = race(field(), "1")?;
    assert_eq!(
        predict_pit_exit(&state, "99", None),
        Err(PredictionError::UnknownDriver("99".into()))
    );
    for loss in [-1.0, f64::NAN, f64::INFINITY, f64::MAX] {
        assert_eq!(
            predict_pit_exit(&state, "4", Some(loss)),
            Err(PredictionError::InvalidPitLoss)
        );
    }
    assert_eq!(
        predict_pit_exit(&state, "4", Some(0.0))?.projected_position,
        1
    );
    Ok(())
}
