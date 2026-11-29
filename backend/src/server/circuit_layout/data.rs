use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use super::CircuitLayoutQuery;

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CircuitMarker {
    pub number: u32,
    pub letter: String,
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CircuitLayout {
    pub circuit_key: u32,
    pub layout_year: Option<u32>,
    pub source_year: u32,
    pub track: Vec<[f64; 2]>,
    pub corners: Vec<CircuitMarker>,
    pub marshal_lights: Vec<CircuitMarker>,
    pub marshal_sectors: Vec<CircuitMarker>,
    pub mini_sector_indexes: Vec<u32>,
    pub rotation: Option<f64>,
    pub has_lap_origin: bool,
}

fn column<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map(Vec::as_slice).unwrap_or_default()
}

fn coordinate(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .filter(|n| n.is_finite() && n.abs() < 10_000_000.0)
}

fn markers(
    value: &Value,
    numbers: &str,
    x: &str,
    y: &str,
    letters: Option<&str>,
) -> Vec<CircuitMarker> {
    let numbers = column(value, numbers);
    let xs = column(value, x);
    let ys = column(value, y);
    if numbers.len() > 256 || numbers.len() != xs.len() || numbers.len() != ys.len() {
        return Vec::new();
    }
    // A missing panel must not turn two zones into one long highlight.
    numbers
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let number = u32::try_from(id.as_u64()?)
                .ok()
                .filter(|n| *n > 0 && *n <= 256)?;
            let letter = letters
                .and_then(|key| column(value, key).get(i))
                .and_then(Value::as_str)
                .unwrap_or("");
            if letter.len() > 3 || !letter.chars().all(|c| c.is_ascii_alphabetic()) {
                return None;
            }
            Some(CircuitMarker {
                number,
                letter: letter.to_owned(),
                x: coordinate(&xs[i])?,
                y: coordinate(&ys[i])?,
            })
        })
        .collect::<Option<_>>()
        .unwrap_or_default()
}

pub(super) fn normalize(
    value: &Value,
    expected: &CircuitLayoutQuery,
    source_year: u32,
) -> Option<CircuitLayout> {
    if value["CircuitKey"].as_u64()? != u64::from(expected.circuit_key) {
        return None;
    }
    let layout_year = if value["LayoutYear"].is_null() {
        None
    } else {
        let year = u32::try_from(value["LayoutYear"].as_u64()?).ok()?;
        if !(1950..=expected.year).contains(&year) {
            return None;
        }
        Some(year)
    };
    let xs = column(value, "TrackX");
    let ys = column(value, "TrackY");
    if !(16..=10000).contains(&xs.len()) || xs.len() != ys.len() {
        return None;
    }
    let track = xs
        .iter()
        .zip(ys)
        .map(|(x, y)| Some([coordinate(x)?, coordinate(y)?]))
        .collect::<Option<Vec<_>>>()?;
    let segments = column(value, "MiniSectorIndex");
    let mut mini_sector_indexes: Vec<u32> = segments
        .iter()
        .map(|n| u32::try_from(n.as_u64()?).ok())
        .collect::<Option<_>>()
        .unwrap_or_default();
    if !(3..=192).contains(&mini_sector_indexes.len())
        || mini_sector_indexes[0] == 0
        || mini_sector_indexes.last().copied() != Some((track.len() - 1) as u32)
        || !mini_sector_indexes.windows(2).all(|v| v[0] < v[1])
    {
        mini_sector_indexes.clear();
    }
    let times = column(value, "TrackTime");
    let reference_time_matches = value["LayoutLapTime"].as_f64().is_some_and(|lap| {
        if lap <= 0.0 || times.len() != track.len() {
            return false;
        }
        let span = times
            .last()
            .and_then(Value::as_f64)
            .zip(times.first().and_then(Value::as_f64))
            .map(|(last, first)| last - first);
        span.is_some_and(|s| (s - lap).abs() <= 1.0_f64.max(lap * 0.02))
            && times
                .windows(2)
                .all(|w| matches!((w[0].as_f64(), w[1].as_f64()), (Some(a), Some(b)) if b>a))
    });
    Some(CircuitLayout {
        circuit_key: expected.circuit_key,
        layout_year,
        source_year,
        has_lap_origin: reference_time_matches || !mini_sector_indexes.is_empty(),
        track,
        mini_sector_indexes,
        rotation: value["Rotation"].as_f64(),
        corners: markers(value, "CornerNumber", "X", "Y", Some("CornerLetter")),
        marshal_lights: markers(
            value,
            "MarshalLightNumber",
            "MarshalLightX",
            "MarshalLightY",
            None,
        ),
        marshal_sectors: markers(
            value,
            "MarshalSectorNumber",
            "MarshalSectorX",
            "MarshalSectorY",
            None,
        ),
    })
}
