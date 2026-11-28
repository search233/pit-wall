//! Live recording using the same newline-delimited RawFrame contract as archives.
use std::path::Path;

use anyhow::{Context, Result, ensure};
use async_compression::tokio::write::ZstdEncoder;
use tokio::fs::File;
use tokio::io::{AsyncWriteExt, BufWriter};

use super::RawFrame;
use super::replay::MAX_RECORD_BYTES;

/// Encode the JSONL contract shared by live recordings and downloaded archives.
pub(super) fn encode_record(frame: &RawFrame, line: &mut Vec<u8>) -> Result<()> {
    line.clear();
    serde_json::to_writer(&mut *line, frame)?;
    ensure!(
        line.len() <= MAX_RECORD_BYTES,
        "recording row exceeds {MAX_RECORD_BYTES} bytes"
    );
    line.push(b'\n');
    Ok(())
}

/// Writes are awaited in source order so a slow disk applies backpressure.
pub struct Recorder {
    encoder: ZstdEncoder<BufWriter<File>>,
    line: Vec<u8>,
}

impl Recorder {
    pub async fn create(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let file = File::create_new(path)
            .await
            .with_context(|| format!("creating recording {}", path.display()))?;
        Ok(Self {
            encoder: ZstdEncoder::new(BufWriter::new(file)),
            line: Vec::new(),
        })
    }

    pub async fn write(&mut self, frame: &RawFrame) -> Result<()> {
        encode_record(frame, &mut self.line)?;
        self.encoder
            .write_all(&self.line)
            .await
            .context("writing live recording")?;
        self.encoder
            .flush()
            .await
            .context("flushing live recording")
    }

    /// Finish the Zstd frame, including recordings with no timing data.
    pub async fn finish(mut self) -> Result<()> {
        self.encoder
            .shutdown()
            .await
            .context("finishing live recording")
    }
}
