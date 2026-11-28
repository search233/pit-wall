use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PitWallFrame {
    /// Number of raw frames applied since the start of this timeline.
    pub sequence: u32,
    /// UTC publication time.
    pub timestamp: DateTime<Utc>,
    /// Session-relative time of the latest applied frame, in milliseconds.
    #[ts(type = "number")]
    pub timestamp_ms: u64,
    #[serde(default)]
    pub pit_predictions:
        std::collections::BTreeMap<String, crate::strategy::pit_ghost::PitExitPrediction>,
    pub state: RaceState,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RaceState {
    pub session_name: Option<String>,
    pub current_lap: Option<u32>,
    pub total_laps: Option<u32>,
    pub flag: TrackFlag,
    pub drivers: Vec<DriverState>,
    pub messages: Vec<RaceControlMessage>,
    pub weather: Option<Weather>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TrackFlag {
    #[default]
    Unknown,
    Green,
    Yellow,
    SafetyCar,
    Red,
    VirtualSafetyCar,
    VirtualSafetyCarEnding,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Gap {
    Seconds(f64),
    Laps(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DriverStatus {
    Unclassified,
    Racing,
    PitLaneStart,
    InPit,
    Stopped,
    Retired,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct DriverState {
    pub number: String,
    pub abbreviation: Option<String>,
    pub full_name: Option<String>,
    pub team_name: Option<String>,
    /// CSS hex color including the leading '#'.
    pub team_color: Option<String>,
    pub position: Option<u32>,
    pub status: DriverStatus,
    pub pit_lane_start: bool,
    pub pit_stops: Option<u32>,
    pub gap_to_leader: Option<Gap>,
    pub interval: Option<Gap>,
    pub last_lap_time: Option<String>,
    pub best_lap_time: Option<String>,
    pub sectors: Vec<Sector>,
    pub tyre: Option<TyreStint>,
    pub coordinates: Option<Coordinates>,
    pub telemetry: Option<Telemetry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct Sector {
    pub index: u32,
    pub time: Option<String>,
    pub segments: Vec<MiniSector>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct MiniSector {
    pub index: u32,
    pub status: Option<u32>,
    pub color: SegmentColor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SegmentColor {
    Unset,
    Yellow,
    Green,
    Purple,
    PitLane,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct TyreStint {
    pub index: u32,
    pub compound: Option<String>,
    pub age_laps: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct RaceControlMessage {
    pub index: u32,
    pub utc: Option<String>,
    pub lap: Option<u32>,
    pub category: Option<String>,
    pub flag: Option<String>,
    pub scope: Option<String>,
    pub sector: Option<u32>,
    pub driver_number: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct Weather {
    pub air_temp_c: Option<f64>,
    pub track_temp_c: Option<f64>,
    pub humidity_pct: Option<f64>,
    pub pressure_mbar: Option<f64>,
    pub rainfall: Option<bool>,
    pub wind_speed_mps: Option<f64>,
    pub wind_direction_deg: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct Coordinates {
    // Session time of this car's latest position sample.
    #[ts(type = "number | null")]
    pub session_time_ms: Option<u64>,
    pub utc: Option<DateTime<Utc>>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub z: Option<f64>,
    pub status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct Telemetry {
    pub utc: Option<DateTime<Utc>>,
    pub rpm: Option<u32>,
    pub speed_kph: Option<u32>,
    pub gear: Option<i32>,
    pub throttle_pct: Option<f64>,
    pub brake_pct: Option<f64>,
    /// Raw channel 45. Its interpretation depends on the season.
    pub drs: Option<u32>,
}
