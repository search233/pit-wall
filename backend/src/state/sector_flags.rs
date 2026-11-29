use std::collections::BTreeMap;

use serde_json::Value;

use super::domain::SectorFlag;
use super::projection::{indexed, uint};

#[derive(Default)]
pub(super) struct SectorFlags {
    pub current: BTreeMap<u32, SectorFlag>,
    cleared_through: Option<u32>,
}

impl SectorFlags {
    // An aggregate all-clear supersedes previous messages. Its cutoff survives
    // the next aggregate yellow until a new sector number has actually arrived.
    pub fn clear(&mut self, tree: &Value) {
        self.current.clear();
        let latest = indexed(&tree["RaceControlMessages"]["Messages"])
            .last()
            .map(|(id, _)| *id);
        self.cleared_through = self.cleared_through.max(latest);
    }

    // Only rebuild on race-control changes. Replaying the deep-merged messages in
    // numeric index order respects corrections, reconnections and replay seeks.
    pub fn rebuild(&mut self, tree: &Value) {
        self.current.clear();
        for (id, bulletin) in indexed(&tree["RaceControlMessages"]["Messages"]) {
            if self.cleared_through.is_none_or(|limit| id > limit) {
                self.apply(bulletin);
            }
        }
    }

    fn apply(&mut self, bulletin: &Value) {
        if !bulletin["RacingNumber"].is_null()
            || bulletin["Category"]
                .as_str()
                .is_some_and(|s| !s.trim().eq_ignore_ascii_case("Flag"))
        {
            return;
        }
        let upper = |key: &str| {
            bulletin[key]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_ascii_uppercase()
        };
        let text = upper("Message");
        let flag = upper("Flag");
        let scope = upper("Scope");
        // Official PIT EXIT OPEN bulletins also carry Flag=GREEN and Scope=Track.
        if matches!(scope.as_str(), "" | "TRACK")
            && bulletin["Sector"].is_null()
            && ((scope == "TRACK" && matches!(flag.as_str(), "CLEAR" | "RED"))
                || matches!(
                    text.as_str(),
                    "TRACK CLEAR" | "ALL CLEAR" | "GREEN FLAG" | "RED FLAG"
                ))
        {
            self.current.clear();
            return;
        }
        if !matches!(scope.as_str(), "" | "SECTOR") {
            return;
        }
        // Some recordings have only the standard message text. Accept an explicit
        // track-sector number there; a turn number in an incident report is unrelated.
        let (text_flag, text_sector) = text.split_once(" IN TRACK SECTOR ").unwrap_or(("", ""));
        let sector = uint(&bulletin["Sector"]).or_else(|| text_sector.parse().ok());
        let Some(sector) = sector.filter(|n| *n > 0) else {
            return;
        };
        let flag = if flag.is_empty() { text_flag } else { &flag };
        match flag {
            "YELLOW" => {
                self.current.insert(sector, SectorFlag::Yellow);
            }
            "DOUBLE YELLOW" => {
                self.current.insert(sector, SectorFlag::DoubleYellow);
            }
            "CLEAR" | "GREEN" => {
                self.current.remove(&sector);
            }
            _ => {}
        }
    }
}
