//! Wire decoding for F1 telemetry topics. Archive records retain the original payload.

use std::io::Read;

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::read::DeflateDecoder;
use serde_json::Value;

pub const MAX_DECODED_BYTES: usize = 32 * 1024 * 1024;

pub fn decode_compressed_payload(encoded: &str, max_bytes: usize) -> Result<Value> {
    let compressed = STANDARD.decode(encoded).context("invalid F1 Base64")?;
    let mut decoder = DeflateDecoder::new(compressed.as_slice());
    let mut json = Vec::new();
    decoder
        .by_ref()
        .take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut json)
        .context("invalid F1 raw Deflate stream")?;
    ensure!(
        json.len() <= max_bytes,
        "decoded F1 payload exceeds {max_bytes} bytes"
    );
    ensure!(
        decoder.total_in() == compressed.len() as u64,
        "trailing bytes in F1 raw Deflate stream"
    );
    serde_json::from_slice(&json).context("invalid JSON in F1 raw Deflate stream")
}

pub fn decode_payload(topic: &str, payload: Value) -> Result<Value> {
    if matches!(topic, "CarData.z" | "Position.z") {
        let encoded = payload
            .as_str()
            .context("compressed F1 payload must be a Base64 string")?;
        decode_compressed_payload(encoded, MAX_DECODED_BYTES)
            .with_context(|| format!("decoding {topic}"))
    } else {
        Ok(payload)
    }
}
