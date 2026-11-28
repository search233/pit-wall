pub mod decoder;
pub mod domain;
pub mod merger;
mod projection;

pub use domain::{PitWallFrame, RaceState};
pub use merger::RaceStateMachine;

#[cfg(test)]
mod tests;
