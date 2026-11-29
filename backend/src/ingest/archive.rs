//! Download the official timing streams and merge them into a single recording.

use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use reqwest::{Client, StatusCode, Url, redirect};
use serde_json::Value;
use tokio::io::AsyncWriteExt;

use super::RawFrame;
use super::recorder::encode_record;
use super::replay::MAX_RECORD_BYTES;

/// Also defines the tie-break order for frames with the same timestamp.
pub const TOPICS: [&str; 12] = [
    "TimingData",
    "TimingStats",
    "TimingAppData",
    "TrackStatus",
    "RaceControlMessages",
    "WeatherData",
    "DriverList",
    "SessionInfo",
    "LapCount",
    "ExtrapolatedClock",
    "Position.z",
    "CarData.z",
];

fn official_archive(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("livetiming.formula1.com")
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.path().starts_with("/static/")
}

fn archive_authorization(url: &Url, token: Option<&str>) -> Result<Option<HeaderValue>> {
    let Some(token) = token
        .map(str::trim)
        .filter(|s| !s.is_empty() && official_archive(url))
    else {
        return Ok(None);
    };
    let mut header =
        HeaderValue::from_str(&format!("Bearer {token}")).context("invalid F1_TV_JWT header")?;
    header.set_sensitive(true);
    Ok(Some(header))
}

/// Download an official session using a subscription token, or a public mirror anonymously.
pub async fn download_session(
    base_url: &str,
    output: impl AsRef<Path>,
    token: Option<&str>,
) -> Result<usize> {
    let base = Url::parse(base_url).context("invalid session URL")?;
    let mut builder = Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60));
    if let Some(auth) = archive_authorization(&base, token)? {
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, auth);
        builder = builder
            .default_headers(headers)
            .redirect(redirect::Policy::custom(|attempt| {
                if !official_archive(attempt.url()) {
                    attempt.error("authenticated archive redirect leaves the official archive")
                } else if attempt.previous().len() >= 10 {
                    attempt.error("too many archive redirects")
                } else {
                    attempt.follow()
                }
            }));
    }
    download_archive(&builder.build()?, base_url, output).await
}

/// Publish the completed recording atomically. A failed download or malformed row
/// leaves any existing recording at the destination intact.
pub async fn download_archive(
    client: &Client,
    base_url: &str,
    output: impl AsRef<Path>,
) -> Result<usize> {
    let base = Url::parse(base_url).context("invalid session URL")?;
    ensure!(
        matches!(base.scheme(), "http" | "https"),
        "expected an HTTP(S) session URL"
    );
    let output = output.as_ref().to_owned();
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let staging = tempfile::Builder::new()
        .prefix(".pit-wall-")
        .tempdir_in(parent)
        .context("creating archive staging directory")?;

    for topic in TOPICS {
        let name = format!("{topic}.jsonStream");
        let mut url = base.clone();
        url.path_segments_mut()
            .map_err(|_| anyhow!("invalid session directory URL"))?
            .pop_if_empty()
            .push(&name);
        download_file(
            client,
            url,
            &staging.path().join(&name),
            matches!(topic, "TimingStats" | "ExtrapolatedClock"),
        )
        .await
        .with_context(|| format!("downloading {name}"))?;
    }

    let (staging, count) = tokio::task::spawn_blocking(move || -> Result<_> {
        let count = merge_streams(staging.path(), &staging.path().join("recording.jsonl.zst"))?;
        Ok((staging, count))
    })
    .await
    .context("archive writer task failed")??;
    // A cancelled download must never publish from a detached blocking task.
    std::fs::rename(staging.path().join("recording.jsonl.zst"), &output)
        .with_context(|| format!("publishing {}", output.display()))?;
    Ok(count)
}

async fn download_file(client: &Client, url: Url, path: &Path, optional: bool) -> Result<()> {
    let response = client.get(url).send().await?;
    // Older or restricted archives may carry TimingData without sector statistics or the session clock.
    if optional
        && matches!(
            response.status(),
            StatusCode::NOT_FOUND
                | StatusCode::GONE
                | StatusCode::UNAUTHORIZED
                | StatusCode::FORBIDDEN
        )
    {
        tokio::fs::File::create(path).await?;
        return Ok(());
    }
    if official_archive(response.url())
        && matches!(
            response.status(),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
        )
    {
        anyhow::bail!(
            "official archive returned {}: set F1_TV_JWT to a valid subscription token",
            response.status()
        );
    }
    let mut response = response.error_for_status()?;
    let mut file = tokio::io::BufWriter::new(tokio::fs::File::create(path).await?);
    while let Some(chunk) = response.chunk().await? {
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    Ok(())
}

fn offset_ms(stamp: &str) -> Option<u64> {
    fn digits(text: &str, width: usize) -> Option<u64> {
        if text.len() != width || !text.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        text.parse().ok()
    }
    let (hours, rest) = stamp.split_once(':')?;
    let (minutes, rest) = rest.split_once(':')?;
    let (seconds, millis) = rest.split_once('.')?;
    let hours = digits(hours, 2)?;
    let minutes = digits(minutes, 2)?;
    let seconds = digits(seconds, 2)?;
    let millis = digits(millis, 3)?;
    (minutes < 60 && seconds < 60)
        .then_some(((hours * 60 + minutes) * 60 + seconds) * 1000 + millis)
}

fn stream_line(line: &str) -> &str {
    line.trim().trim_start_matches('\u{feff}').trim_start()
}

fn parse_payload(topic: &str, json: &str) -> Result<Value> {
    match serde_json::from_str(json) {
        Ok(value) => Ok(value),
        // Some captures store the Base64 text without JSON quotes.
        Err(_)
            if matches!(topic, "Position.z" | "CarData.z")
                && !json.is_empty()
                && STANDARD.decode(json).is_ok() =>
        {
            Ok(Value::String(json.to_owned()))
        }
        Err(error) => Err(error.into()),
    }
}

struct Row {
    time: u64,
    topic: usize,
    line: usize,
    offset: u64,
}

struct TopicReader {
    file: BufReader<File>,
    offset: u64,
}

fn read_stream_row(reader: &mut impl BufRead, text: &mut String, limit: usize) -> Result<usize> {
    text.clear();
    let bytes = reader.take(limit as u64 + 1).read_line(text)?;
    let content = text.strip_suffix('\n').unwrap_or(text);
    ensure!(content.len() <= limit, "archive row exceeds {limit} bytes");
    Ok(bytes)
}

// Only line offsets are sorted in RAM. Payloads stay in the staging files,
// including when an individual topic has out-of-order rows.
fn merge_streams(directory: &Path, output: &Path) -> Result<usize> {
    let mut rows = Vec::new();
    let mut inputs = Vec::with_capacity(TOPICS.len());
    let mut text = String::new();
    for (topic, name) in TOPICS.iter().enumerate() {
        let mut file = BufReader::new(File::open(directory.join(format!("{name}.jsonStream")))?);
        let mut offset = 0;
        for line in 1.. {
            let bytes = read_stream_row(&mut file, &mut text, MAX_RECORD_BYTES)
                .with_context(|| format!("{name}.jsonStream:{line}"))?;
            if bytes == 0 {
                break;
            }
            let content = stream_line(&text);
            if !content.is_empty() {
                let time = content.get(..12).and_then(offset_ms).with_context(|| {
                    format!("{name}.jsonStream:{line}: invalid HH:MM:SS.mmm offset")
                })?;
                rows.push(Row {
                    time,
                    topic,
                    line,
                    offset,
                });
            }
            offset += bytes as u64;
        }
        file.rewind()?;
        inputs.push(TopicReader { file, offset: 0 });
    }
    rows.sort_unstable_by_key(|row| (row.time, row.topic, row.line));

    let mut encoder = zstd::Encoder::new(BufWriter::new(File::create(output)?), 3)?;
    let mut encoded = Vec::new();
    for row in &rows {
        let input = &mut inputs[row.topic];
        if input.offset != row.offset {
            input.file.seek(SeekFrom::Start(row.offset))?;
        }
        input.offset =
            row.offset + read_stream_row(&mut input.file, &mut text, MAX_RECORD_BYTES)? as u64;
        let topic = TOPICS[row.topic];
        let json = stream_line(&text)
            .get(12..)
            .context("indexed stream row changed")?
            .trim();
        let payload = parse_payload(topic, json)
            .with_context(|| format!("{topic}.jsonStream:{}: invalid payload", row.line))?;
        let frame = RawFrame {
            timestamp_ms: row.time,
            topic: topic.to_owned(),
            payload,
        };
        encode_record(&frame, &mut encoded)
            .with_context(|| format!("{topic}.jsonStream:{}", row.line))?;
        encoder.write_all(&encoded)?;
    }
    encoder.finish()?.flush()?;
    Ok(rows.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_token_is_scoped_to_the_official_https_archive() -> Result<()> {
        let official = Url::parse("https://livetiming.formula1.com/static/2024/Race")?;
        let header = archive_authorization(&official, Some("sample-token"))?
            .context("missing authorization")?;
        assert_eq!(header, "Bearer sample-token");
        assert!(header.is_sensitive());
        assert!(archive_authorization(&official, Some("  "))?.is_none());
        for url in [
            "http://livetiming.formula1.com/static/2024/Race",
            "https://livetiming.formula1.com:444/static/2024/Race",
            "https://livetiming.formula1.com.example.org/static/2024/Race",
            "https://example.org/static/2024/Race",
            "https://livetiming.formula1.com/assets",
        ] {
            assert!(archive_authorization(&Url::parse(url)?, Some("sample-token"))?.is_none());
        }
        Ok(())
    }

    #[test]
    fn preserves_string_payloads_and_accepts_bare_base64_on_compressed_topics() -> Result<()> {
        assert_eq!(
            parse_payload("CarData.z", "AQIDBA==")?,
            Value::String("AQIDBA==".into())
        );
        assert_eq!(
            parse_payload("TrackStatus", r#""GREEN""#)?,
            Value::String("GREEN".into())
        );
        assert!(parse_payload("TimingData", "AQIDBA==").is_err());
        assert!(parse_payload("Position.z", "!invalid").is_err());
        Ok(())
    }

    #[test]
    fn archive_row_limit_applies_before_an_unterminated_row_is_buffered() -> Result<()> {
        let mut input: &[u8] = b"1234\n123456789";
        let mut text = String::new();
        assert_eq!(read_stream_row(&mut input, &mut text, 4)?, 5);
        assert!(read_stream_row(&mut input, &mut text, 4).is_err());
        assert_eq!(input, b"6789");
        Ok(())
    }

    #[test]
    fn parses_elapsed_hours_and_rejects_invalid_offsets() {
        assert_eq!(offset_ms("27:01:02.003"), Some(97_262_003));
        for bad in [
            "00:60:00.000",
            "00:00:60.000",
            "00:00:00.01",
            "0x:00:00.000",
            "+1:00:00.000",
        ] {
            assert_eq!(offset_ms(bad), None, "{bad}");
        }
    }
}
