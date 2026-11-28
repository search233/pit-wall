//! Static rejoin estimate using the current classification and effective pit loss.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use ts_rs::TS;

use crate::state::domain::{DriverState, DriverStatus, Gap, RaceState, TrackFlag};

pub const DEFAULT_PIT_LOSS_SECONDS: f64 = 21.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PitExitPrediction {
    pub driver_number: String,
    pub projected_position: u32,
    pub pit_loss_seconds: f64,
    pub ahead: Option<PitNeighbor>,
    pub behind: Option<PitNeighbor>,
    pub flag: TrackFlag,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct PitNeighbor {
    pub driver_number: String,
    /// Unavailable across a lap boundary.
    pub gap_seconds: Option<f64>,
    pub lap_difference: u32,
}

#[derive(Debug, PartialEq, Error)]
pub enum PredictionError {
    #[error("unknown driver {0}")]
    UnknownDriver(String),
    #[error("driver {0} is not in the running classification")]
    NotRunning(String),
    #[error("race suspended under red flag")]
    Suspended,
    #[error("pit loss must be a finite nonnegative duration representable in milliseconds")]
    InvalidPitLoss,
    #[error("insufficient or inconsistent race timing for driver {0}")]
    IncompleteTiming(String),
}

fn milliseconds(seconds: f64) -> Option<u64> {
    let nanos = Duration::try_from_secs_f64(seconds).ok()?.as_nanos();
    ((nanos + 500_000) / 1_000_000).try_into().ok()
}

struct Runner<'a> {
    driver: &'a DriverState,
    position: u32,
    laps_down: u32,
    // Relative to the first car in this lap group.
    time_ms: Option<u64>,
}

impl Runner<'_> {
    fn neighbor(&self, target: &Self) -> PitNeighbor {
        let lap_difference = self.laps_down.abs_diff(target.laps_down);
        let gap_seconds = if lap_difference == 0 {
            self.time_ms
                .zip(target.time_ms)
                .map(|(a, b)| a.abs_diff(b) as f64 / 1000.0)
        } else {
            None
        };
        PitNeighbor {
            driver_number: self.driver.number.clone(),
            lap_difference,
            gap_seconds,
        }
    }
}

fn running_position(driver: &DriverState) -> Option<u32> {
    match driver.status {
        DriverStatus::Racing | DriverStatus::InPit => driver.position.filter(|p| *p > 0),
        _ => None,
    }
}

fn classify<'a>(
    driver: &'a DriverState,
    position: u32,
    previous: Option<&Runner<'_>>,
) -> Result<Runner<'a>, PredictionError> {
    let missing = || PredictionError::IncompleteTiming(driver.number.clone());
    let adjacent = previous.filter(|r| r.position.checked_add(1) == Some(position));
    let interval_ms = match &driver.interval {
        Some(Gap::Seconds(s)) => milliseconds(*s),
        _ => None,
    };
    let from_interval = || adjacent?.time_ms?.checked_add(interval_ms?);
    let (laps_down, time_ms) = match &driver.gap_to_leader {
        _ if position == 1 => (0, Some(0)),
        Some(Gap::Seconds(s)) => (0, Some(milliseconds(*s).ok_or_else(missing)?)),
        Some(Gap::Laps(laps)) => {
            let first_in_group = previous.is_none_or(|r| r.laps_down != *laps);
            (
                *laps,
                if first_in_group {
                    Some(0)
                } else {
                    from_interval()
                },
            )
        }
        None => {
            let prev = adjacent.ok_or_else(missing)?;
            match &driver.interval {
                Some(Gap::Seconds(_)) => (prev.laps_down, from_interval()),
                Some(Gap::Laps(n)) if *n > 0 => {
                    (prev.laps_down.checked_add(*n).ok_or_else(missing)?, Some(0))
                }
                _ => return Err(missing()),
            }
        }
    };
    if previous.is_some_and(|prev| {
        prev.laps_down > laps_down
            || (prev.laps_down == laps_down
                && prev.time_ms.zip(time_ms).is_some_and(|(a, b)| a > b))
    }) {
        return Err(missing());
    }
    Ok(Runner {
        driver,
        position,
        laps_down,
        time_ms,
    })
}

/// Keeps lap groups fixed. Same-lap cars use leader gaps, or consecutive
/// intervals inside a lapped group. Equal millisecond gaps retain race order.
/// The supplied loss is the effective loss under the current flag, including SC.
pub fn predict_pit_exit(
    state: &RaceState,
    number: &str,
    pit_loss_seconds: Option<f64>,
) -> Result<PitExitPrediction, PredictionError> {
    let loss = pit_loss_seconds.unwrap_or(DEFAULT_PIT_LOSS_SECONDS);
    let loss_ms = milliseconds(loss).ok_or(PredictionError::InvalidPitLoss)?;
    let driver = state
        .drivers
        .iter()
        .find(|d| d.number == number)
        .ok_or_else(|| PredictionError::UnknownDriver(number.into()))?;
    if state.flag == TrackFlag::Red {
        return Err(PredictionError::Suspended);
    }
    if running_position(driver).is_none() {
        return Err(PredictionError::NotRunning(number.into()));
    }

    let mut ranked: Vec<_> = state
        .drivers
        .iter()
        .filter_map(|d| Some((d.position.filter(|p| *p > 0)?, d)))
        .collect();
    ranked.sort_by_key(|(p, _)| *p);
    let mut field = Vec::with_capacity(ranked.len());
    for (index, (position, driver)) in ranked.into_iter().enumerate() {
        // A retired car explains a missing running place. A missing timing row does not.
        if usize::try_from(position).ok() != Some(index + 1) {
            return Err(PredictionError::IncompleteTiming(driver.number.clone()));
        }
        if running_position(driver).is_some() {
            field.push(classify(driver, position, field.last())?);
        }
    }
    let original = field
        .iter()
        .position(|r| r.driver.number == number)
        .ok_or_else(|| PredictionError::NotRunning(number.into()))?;
    let mut target = field.remove(original);
    let gap = target
        .time_ms
        .ok_or_else(|| PredictionError::IncompleteTiming(number.into()))?;
    let exit_ms = gap
        .checked_add(loss_ms)
        .ok_or(PredictionError::InvalidPitLoss)?;
    target.time_ms = Some(exit_ms);

    // The other cars keep their order. Insert the ghost at the first slower
    // rival in its lap group, retaining race order at a millisecond tie.
    let mut index: usize = 0;
    for rival in &field {
        if rival.laps_down < target.laps_down {
            index += 1;
        } else if rival.laps_down == target.laps_down {
            let rival_ms = rival
                .time_ms
                .ok_or_else(|| PredictionError::IncompleteTiming(rival.driver.number.clone()))?;
            if (rival_ms, rival.position) < (exit_ms, target.position) {
                index += 1;
            }
        }
    }
    let rank =
        u32::try_from(index + 1).map_err(|_| PredictionError::IncompleteTiming(number.into()))?;
    Ok(PitExitPrediction {
        driver_number: number.into(),
        projected_position: rank,
        pit_loss_seconds: loss,
        ahead: index.checked_sub(1).map(|i| field[i].neighbor(&target)),
        behind: field.get(index).map(|r| r.neighbor(&target)),
        flag: state.flag,
    })
}

#[cfg(test)]
mod tests;
