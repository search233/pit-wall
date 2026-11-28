//! Common input contract for live timing and local playback.

use std::future::Future;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub mod archive;
pub mod recorder;
pub mod replay;
pub mod signalr;

pub use crate::state::decoder::decode_compressed_payload;
pub use flate2::read::DeflateDecoder;
pub use reqwest::Client as HttpClient;
pub use zstd::stream::read::Decoder as ZstdDecoder;

/// A reserved recording topic containing the complete result of a live subscription.
pub const SUBSCRIPTION_SNAPSHOT: &str = "$subscription";

/// Session-relative milliseconds. Payloads retain their wire representation,
/// including stringified array keys and the Base64 strings on compressed topics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawFrame {
    pub timestamp_ms: u64,
    pub topic: String,
    pub payload: Value,
}

/// A live source emits Frame events. On seek, consumers clear derived state at
/// Reset and apply CatchUp patches in order without presenting them as live frames.
#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum SourceEvent<T = RawFrame> {
    Reset { target_timestamp_ms: u64 },
    CatchUp(T),
    Frame(T),
}

/// A pull-based source with backpressure. None marks the end of the input.
pub trait FrameSource {
    fn next_event(&mut self) -> impl Future<Output = Result<Option<SourceEvent>>> + Send;
}
