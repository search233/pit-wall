//! Project display and strategy data only after all topic patches have merged.

use std::collections::BTreeSet;

use super::domain::*;
use super::merger::parse_utc;
use serde_json::Value;

fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())
        .filter(|n| n.is_finite())
}

fn uint(value: &Value) -> Option<u32> {
    value
        .as_u64()
        .and_then(|n| n.try_into().ok())
        .or_else(|| value.as_str()?.trim().parse().ok())
}

fn boolean(value: &Value) -> Option<bool> {
    value
        .as_bool()
        .or_else(|| match value.as_str().map(str::trim) {
            Some(s) if s.eq_ignore_ascii_case("true") => Some(true),
            Some(s) if s.eq_ignore_ascii_case("false") => Some(false),
            _ => match number(value)? {
                0.0 => Some(false),
                1.0 => Some(true),
                _ => None,
            },
        })
}

fn indexed(value: &Value) -> Vec<(u32, &Value)> {
    match value {
        Value::Array(items) => items
            .iter()
            .enumerate()
            .filter_map(|(i, v)| Some((i.try_into().ok()?, v)))
            .collect(),
        Value::Object(items) => {
            let mut ordered: Vec<_> = items
                .iter()
                .filter_map(|(i, v)| Some((i.parse().ok()?, v)))
                .collect();
            ordered.sort_by_key(|(i, _)| *i);
            ordered
        }
        _ => Vec::new(),
    }
}

fn gap(value: &Value) -> Option<Gap> {
    let value = value.get("Value").unwrap_or(value);
    if let Some(seconds) = number(value).filter(|s| *s >= 0.0) {
        return Some(Gap::Seconds(seconds));
    }
    let display = value
        .as_str()?
        .trim()
        .trim_start_matches('+')
        .to_ascii_lowercase();
    for suffix in ["laps", "lap", "l"] {
        if let Some(count) = display.strip_suffix(suffix) {
            return Some(Gap::Laps(count.trim().parse().ok()?));
        }
    }
    let (minutes, seconds) = display.split_once(':')?;
    let minutes = minutes.parse::<u32>().ok()?;
    let seconds = seconds.parse::<f64>().ok()?;
    (0.0..60.0)
        .contains(&seconds)
        .then_some(Gap::Seconds(f64::from(minutes) * 60.0 + seconds))
}

fn sectors(value: &Value) -> Vec<Sector> {
    indexed(value)
        .into_iter()
        .filter(|(_, v)| v.is_object())
        .map(|(index, sector)| {
            let segments = indexed(&sector["Segments"])
                .into_iter()
                .map(|(index, v)| {
                    let status = uint(v.get("Status").unwrap_or(v));
                    let color = match status {
                        Some(0) => SegmentColor::Unset,
                        Some(2048) => SegmentColor::Yellow,
                        Some(2049) => SegmentColor::Green,
                        Some(2051) => SegmentColor::Purple,
                        Some(2064) => SegmentColor::PitLane,
                        _ => SegmentColor::Unknown,
                    };
                    MiniSector {
                        index,
                        status,
                        color,
                    }
                })
                .collect();
            Sector {
                index,
                time: text(&sector["Value"]),
                segments,
            }
        })
        .collect()
}

fn tyre(value: &Value) -> Option<TyreStint> {
    let (index, stint) = indexed(value)
        .into_iter()
        .rev()
        .find(|(_, v)| v.is_object())?;
    Some(TyreStint {
        index,
        compound: text(&stint["Compound"]),
        age_laps: uint(&stint["TotalLaps"]).or_else(|| uint(&stint["StartLaps"])),
    })
}

fn coordinates(value: &Value) -> Option<Coordinates> {
    value.as_object()?;
    Some(Coordinates {
        session_time_ms: value["SessionTimeMs"].as_u64(),
        utc: value["Utc"].as_str().and_then(parse_utc),
        x: number(&value["X"]),
        y: number(&value["Y"]),
        z: number(&value["Z"]),
        status: text(&value["Status"]),
    })
}

fn telemetry(value: &Value) -> Option<Telemetry> {
    value.as_object()?;
    let channels = &value["Channels"];
    let channel = |key: &str, index: usize| {
        channels
            .get(key)
            .or_else(|| channels.get(index))
            .unwrap_or(&Value::Null)
    };
    let brake = channel("5", 5);
    Some(Telemetry {
        utc: value["Utc"].as_str().and_then(parse_utc),
        rpm: uint(channel("0", 0)),
        speed_kph: uint(channel("2", 2)),
        gear: channel("3", 3)
            .as_i64()
            .and_then(|n| n.try_into().ok())
            .or_else(|| channel("3", 3).as_str()?.parse().ok()),
        throttle_pct: number(channel("4", 4)),
        brake_pct: number(brake).or_else(|| Some(if brake.as_bool()? { 100.0 } else { 0.0 })),
        drs: uint(channel("45", 45)),
    })
}

fn pit_start(line: &Value, info: &Value) -> bool {
    [line, info].iter().any(|v| {
        boolean(&v["PitLaneStart"]) == Some(true)
            || ["GridPosition", "StartingGridPosition"].iter().any(|&key| {
                let grid = &v[key];
                uint(grid) == Some(0)
                    || grid.as_str().is_some_and(|s| {
                        matches!(
                            s.trim().to_ascii_uppercase().as_str(),
                            "PL" | "PIT" | "PIT LANE" | "PITLANE"
                        )
                    })
            })
    })
}

fn driver(tree: &Value, id: &str) -> DriverState {
    let info = &tree["DriverList"][id];
    let line = &tree["TimingData"]["Lines"][id];
    let position = uint(&line["Position"]).filter(|p| *p > 0);
    let pit_lane_start = pit_start(line, info);
    let status = if boolean(&line["Retired"]) == Some(true)
        || line["Status"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("DNF") || s.eq_ignore_ascii_case("Retired"))
    {
        DriverStatus::Retired
    } else if pit_lane_start && position.is_none() {
        DriverStatus::PitLaneStart
    } else if boolean(&line["Stopped"]) == Some(true) {
        DriverStatus::Stopped
    } else if boolean(&line["InPit"]) == Some(true) {
        DriverStatus::InPit
    } else if position.is_some() {
        DriverStatus::Racing
    } else {
        DriverStatus::Unclassified
    };
    let team_color = info["TeamColour"]
        .as_str()
        .map(|c| c.trim().trim_start_matches('#'))
        .filter(|c| c.len() == 6 && c.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(|c| format!("#{}", c.to_ascii_uppercase()));
    let lap_time = |v: &Value| text(v.get("Value").unwrap_or(v));
    DriverState {
        number: id.to_owned(),
        abbreviation: text(&info["Tla"]),
        full_name: text(&info["FullName"]),
        team_name: text(&info["TeamName"]),
        team_color,
        position,
        status,
        pit_lane_start,
        pit_stops: uint(&line["NumberOfPitStops"]),
        gap_to_leader: if position == Some(1) {
            Some(Gap::Seconds(0.0))
        } else {
            gap(&line["GapToLeader"])
        },
        interval: gap(&line["IntervalToPositionAhead"]),
        last_lap_time: lap_time(&line["LastLapTime"]),
        best_lap_time: lap_time(&line["BestLapTime"]),
        sectors: sectors(&line["Sectors"]),
        tyre: tyre(&tree["TimingAppData"]["Lines"][id]["Stints"]),
        coordinates: coordinates(&tree["Position.z"]["Entries"][id]),
        telemetry: telemetry(&tree["CarData.z"]["Cars"][id]),
    }
}

fn track_flag(tree: &Value) -> TrackFlag {
    if matches!(
        tree["SessionStatus"]["Status"].as_str(),
        Some("Aborted" | "Suspended")
    ) {
        return TrackFlag::Red;
    }
    match uint(&tree["TrackStatus"]["Status"]) {
        Some(1) => TrackFlag::Green,
        Some(2) => TrackFlag::Yellow,
        Some(4) => TrackFlag::SafetyCar,
        Some(5) => TrackFlag::Red,
        Some(6) => TrackFlag::VirtualSafetyCar,
        Some(7) => TrackFlag::VirtualSafetyCarEnding,
        _ => TrackFlag::Unknown,
    }
}

impl RaceState {
    pub(super) fn from_tree(tree: &Value) -> Self {
        let mut ids = BTreeSet::new();
        for source in [
            &tree["DriverList"],
            &tree["TimingData"]["Lines"],
            &tree["TimingAppData"]["Lines"],
            &tree["Position.z"]["Entries"],
            &tree["CarData.z"]["Cars"],
        ] {
            if let Some(map) = source.as_object() {
                ids.extend(map.keys().filter(|s| s.parse::<u32>().is_ok()));
            }
        }
        let mut drivers: Vec<_> = ids.into_iter().map(|id| driver(tree, id)).collect();
        drivers.sort_by_key(|d| {
            (
                d.position.unwrap_or(u32::MAX),
                d.number.parse::<u32>().unwrap_or(u32::MAX),
            )
        });
        let messages = indexed(&tree["RaceControlMessages"]["Messages"])
            .into_iter()
            .filter_map(|(index, m)| {
                Some(RaceControlMessage {
                    index,
                    utc: text(&m["Utc"]),
                    lap: uint(&m["Lap"]),
                    category: text(&m["Category"]),
                    flag: text(&m["Flag"]),
                    scope: text(&m["Scope"]),
                    sector: uint(&m["Sector"]),
                    driver_number: text(&m["RacingNumber"])
                        .or_else(|| Some(uint(&m["RacingNumber"])?.to_string())),
                    message: text(&m["Message"])?,
                })
            })
            .collect();
        let w = &tree["WeatherData"];
        let weather = w.as_object().map(|_| Weather {
            air_temp_c: number(&w["AirTemp"]),
            track_temp_c: number(&w["TrackTemp"]),
            humidity_pct: number(&w["Humidity"]),
            pressure_mbar: number(&w["Pressure"]),
            rainfall: boolean(&w["Rainfall"]),
            wind_speed_mps: number(&w["WindSpeed"]),
            wind_direction_deg: number(&w["WindDirection"]),
        });
        Self {
            session_name: text(&tree["SessionInfo"]["Name"]),
            current_lap: uint(&tree["LapCount"]["CurrentLap"]),
            total_laps: uint(&tree["LapCount"]["TotalLaps"]),
            flag: track_flag(tree),
            drivers,
            messages,
            weather,
        }
    }
}
