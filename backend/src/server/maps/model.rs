use std::collections::HashSet;

use anyhow::{Result, ensure};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, TS)]
#[ts(export)]
pub struct MapEvent {
    pub year: u16,
    pub round: u16,
    pub circuit_id: String,
    pub layout_id: String,
    pub circuit_key: Option<u32>,
    pub meeting: String,
    pub venue: String,
    pub fp1_utc: DateTime<Utc>,
    pub race_utc: DateTime<Utc>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Schedule {
    pub schema_version: u8,
    pub events: Vec<MapEvent>,
}

impl Schedule {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == 1 && (1..=160).contains(&self.events.len()),
            "invalid season schedule"
        );
        let mut rounds = HashSet::new();
        for e in &self.events {
            ensure!(
                (1950..=2200).contains(&e.year)
                    && e.round > 0
                    && rounds.insert((e.year, e.round))
                    && !e.circuit_id.is_empty()
                    && !e.layout_id.is_empty()
                    && !e.venue.is_empty()
                    && !e.meeting.is_empty()
                    && e.fp1_utc <= e.race_utc
                    && e.race_utc - e.fp1_utc < TimeDelta::days(10),
                "invalid event identity or dates"
            );
        }
        Ok(())
    }

    pub fn upcoming(&self, at: DateTime<Utc>) -> Option<&MapEvent> {
        self.events
            .iter()
            .filter(|e| e.race_utc.signed_duration_since(at) >= -TimeDelta::hours(4))
            .min_by_key(|e| e.race_utc)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, TS)]
#[ts(export)]
pub struct MapCorner {
    pub number: u16,
    pub fraction: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, TS)]
#[ts(export)]
pub struct MapFlagZone {
    pub number: u16,
    pub start: f64,
    pub end: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, TS)]
#[ts(export)]
pub struct MapSource {
    pub layer: String,
    pub source: String,
    pub license: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, TS)]
#[ts(export)]
pub struct MapPackage {
    pub schema_version: u8,
    pub year: u16,
    pub circuit_key: u32,
    pub venue: String,
    pub revision: String,
    pub outline_revision: String,
    pub effective_from: DateTime<Utc>,
    #[serde(default)]
    pub reference_only: bool,
    pub control: f64,
    pub sector_ends: [f64; 2],
    pub corners: Vec<MapCorner>,
    pub flag_zones: Vec<MapFlagZone>,
    pub sources: Vec<MapSource>,
}

impl MapPackage {
    pub fn validate(&self) -> Result<()> {
        let frac = |v: f64| (0.0..1.0).contains(&v);
        let [s1, s2] = self.sector_ends;
        ensure!(
            self.schema_version == 1
                && self.circuit_key > 0
                && (1950..=2200).contains(&self.year)
                && !self.venue.is_empty()
                && !self.revision.is_empty()
                && !self.outline_revision.is_empty(),
            "invalid map identity"
        );
        ensure!(
            frac(self.control) && 0.0 < s1 && s1 < s2 && s2 < 1.0,
            "invalid timing lines"
        );
        let mut corners = HashSet::new();
        ensure!(
            self.corners.len() <= 128
                && self
                    .corners
                    .iter()
                    .all(|c| c.number > 0 && frac(c.fraction) && corners.insert(c.number)),
            "invalid corners"
        );
        let mut zones = HashSet::new();
        let mut intervals = Vec::new();
        for z in &self.flag_zones {
            ensure!(
                z.number > 0
                    && zones.insert(z.number)
                    && frac(z.start)
                    && frac(z.end)
                    && z.start != z.end,
                "invalid flag zone"
            );
            if z.start < z.end {
                intervals.push((z.start, z.end));
            } else {
                intervals.push((z.start, 1.0));
                intervals.push((0.0, z.end));
            }
        }
        ensure!(
            !self.reference_only || self.flag_zones.is_empty(),
            "reference layout has live flag zones"
        );
        intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
        ensure!(
            intervals.windows(2).all(|w| w[0].1 <= w[1].0 + 1e-8),
            "overlapping flag zones"
        );
        ensure!(
            !self.sources.is_empty()
                && self
                    .sources
                    .iter()
                    .all(|s| !s.source.is_empty() && !s.layer.is_empty() && !s.license.is_empty()),
            "missing map provenance"
        );
        Ok(())
    }
}
