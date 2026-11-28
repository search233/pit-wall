//! Timestamped frame storage for delayed playback.

pub mod delay_ring;

pub use delay_ring::{DelayRing, MAX_DELAY_MS};
