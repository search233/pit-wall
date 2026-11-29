use std::collections::BTreeMap;

use serde_json::Value;

use super::domain::MiniSectorPassage;
use super::projection::{boolean, indexed, uint};

#[derive(Default)]
pub(super) struct MiniSectorTracker {
    layout: [u32; 3],
    drivers: BTreeMap<String, DriverCursor>,
}

#[derive(Default)]
struct DriverCursor {
    previous: Option<MiniSectorPassage>,
    confirmed: Option<MiniSectorPassage>,
}

fn at(value: &Value, index: u32) -> &Value {
    if value.is_array() {
        &value[index as usize]
    } else {
        &value[index.to_string()]
    }
}

fn status(segment: &Value) -> Option<u32> {
    uint(segment.get("Status").unwrap_or(segment))
}

fn segment_count(segments: &Value) -> Option<u32> {
    let entries = indexed(segments);
    (!entries.is_empty()
        && entries
            .iter()
            .enumerate()
            .all(|(offset, (i, segment))| *i as usize == offset && status(segment).is_some()))
    .then(|| u32::try_from(entries.len()).ok())
    .flatten()
}

// Keyed dictionaries usually update a single loop. A complete timing line can
// establish the layout during startup, including after an initial roster-only snapshot.
fn complete_timing_line(line: &Value) -> bool {
    ["Position", "Line", "NumberOfLaps"]
        .iter()
        .any(|key| line.get(key).is_some())
        && (0..3).all(|index| {
            let sector = at(&line["Sectors"], index);
            ["Value", "Status", "OverallFastest", "PersonalFastest"]
                .iter()
                .any(|key| sector.get(key).is_some())
                && segment_count(&sector["Segments"]).is_some()
        })
}

fn off_track(previous: &Value, patch: &Value) -> bool {
    ["InPit", "Retired", "Stopped"]
        .iter()
        .any(|&key| boolean(patch.get(key).unwrap_or(&previous[key])) == Some(true))
        || patch
            .get("Status")
            .unwrap_or(&previous["Status"])
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("DNF") || s.eq_ignore_ascii_case("Retired"))
}

impl MiniSectorTracker {
    // A subscribe response contains stored colours, not events at the time of joining.
    pub fn from_snapshot(timing: &Value) -> Self {
        let mut tracker = Self::default();
        tracker.learn_layout(timing, true);
        tracker
    }

    fn learn_layout(&mut self, timing: &Value, snapshot: bool) {
        let Some(lines) = timing["Lines"].as_object() else {
            return;
        };
        let old = self.layout;
        for (number, line) in lines {
            if number.parse::<u32>().is_err() {
                continue;
            }
            let full_line = snapshot || (old.contains(&0) && complete_timing_line(line));
            for (index, sector) in indexed(&line["Sectors"]) {
                let Some(length) = self.layout.get_mut(index as usize) else {
                    continue;
                };
                let segments = &sector["Segments"];
                if !segments.is_array() && !full_line {
                    continue;
                }
                if let Some(count) = segment_count(segments) {
                    *length = (*length).max(count);
                }
            }
        }
        if self.layout != old {
            self.clear_passages();
        }
    }

    pub fn clear_passages(&mut self) {
        self.drivers.clear();
    }

    pub fn passage(&self, number: &str) -> Option<MiniSectorPassage> {
        self.drivers.get(number)?.confirmed
    }

    pub fn update(&mut self, previous: &Value, timing: &Value, time: u64, on_track: bool) {
        let Some(lines) = timing["Lines"].as_object() else {
            if !timing.is_object() || timing.get("Lines").is_some() {
                *self = Self::default();
            }
            return;
        };
        let prior_layout = self.layout;
        self.learn_layout(timing, false);
        // A packet that establishes or adjusts the layout is a baseline, not
        // crossing evidence, even for another driver's sparse fields in that packet.
        if self.layout != prior_layout
            || !previous["Lines"].is_object()
            || !on_track
            || self.layout.contains(&0)
        {
            return;
        }
        for (number, patch) in lines {
            if number.parse::<u32>().is_err() {
                continue;
            }
            let old = &previous["Lines"][number];
            let laps_changed = patch
                .get("NumberOfLaps")
                .and_then(uint)
                .zip(uint(&old["NumberOfLaps"]))
                .is_some_and(|(new, prior)| new != prior);
            if laps_changed {
                self.drivers.remove(number);
            }
            if !patch.is_object() || off_track(old, patch) {
                self.drivers.remove(number);
                continue;
            }
            let Some(sectors) = patch.get("Sectors") else {
                continue;
            };
            if !(sectors.is_object() || sectors.as_array().is_some_and(|items| !items.is_empty())) {
                self.drivers.remove(number);
                continue;
            }
            let cursor = self.drivers.entry(number.clone()).or_default();
            cursor.observe(sectors, &old["Sectors"], self.layout, time);
        }
    }
}

impl DriverCursor {
    fn observe(&mut self, patch: &Value, previous: &Value, layout: [u32; 3], time: u64) {
        let mut crossing = None;
        let mut cleared = false;
        for (sector_index, sector) in indexed(patch) {
            let Some(&count) = layout.get(sector_index as usize) else {
                continue;
            };
            let Some(segments) = sector.get("Segments") else {
                if sector.is_null()
                    && self
                        .previous
                        .is_some_and(|p| p.sector_index == sector_index)
                {
                    cleared = true;
                }
                continue;
            };
            if segments.is_null() || segments.as_array().is_some_and(Vec::is_empty) {
                if self
                    .previous
                    .is_some_and(|p| p.sector_index == sector_index)
                {
                    cleared = true;
                }
                continue;
            }
            let prior_segments = &at(previous, sector_index)["Segments"];
            let sparse = segments.is_object();
            for (segment_index, value) in indexed(segments) {
                if segment_index >= count {
                    *self = Self::default();
                    return;
                }
                let current = status(value);
                let old = status(at(prior_segments, segment_index));
                if current == old && !sparse {
                    continue;
                }
                if current == Some(2064) {
                    *self = Self::default();
                    return;
                }
                if !matches!(current, Some(2048 | 2049 | 2051)) {
                    if self.previous.is_some_and(|p| {
                        p.sector_index == sector_index && p.segment_index == segment_index
                    }) {
                        cleared = true;
                    }
                    continue;
                }
                if crossing.is_some() {
                    // A bulk repaint gives no reliable crossing order or per-loop timestamps.
                    *self = Self::default();
                    return;
                }
                crossing = Some((
                    MiniSectorPassage {
                        sector_index,
                        segment_index,
                        segments_per_sector: layout,
                        timestamp_ms: time,
                    },
                    old == Some(0),
                ));
            }
        }
        if cleared {
            *self = Self::default();
        }
        let Some((event, from_unset)) = crossing else {
            return;
        };
        if let Some(last) = self.previous {
            if (last.sector_index, last.segment_index) == (event.sector_index, event.segment_index)
                || time <= last.timestamp_ms
            {
                return;
            }
            let last_in_sector = last.segment_index + 1 == layout[last.sector_index as usize];
            let next = if last_in_sector {
                ((last.sector_index + 1) % 3, 0)
            } else {
                (last.sector_index, last.segment_index + 1)
            };
            // Repeated colours on a new lap may be reported again. Accept them only
            // in a fresh, sequential pair; a correction to an arbitrary loop isn't motion.
            let adjacent = next == (event.sector_index, event.segment_index);
            self.confirmed = (adjacent && time - last.timestamp_ms <= 20_000).then_some(event);
        } else {
            self.confirmed = from_unset.then_some(event);
        }
        self.previous = Some(event);
    }
}
