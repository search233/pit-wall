mod clock;
pub mod decoder;
pub mod domain;
pub mod merger;
mod mini_sectors;
mod projection;
mod sector_flags;

pub use domain::{PitWallFrame, RaceState};
pub use merger::RaceStateMachine;

#[cfg(test)]
mod tests;
