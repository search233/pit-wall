use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum::{
    Router,
    body::Bytes,
    extract,
    http::{HeaderMap, HeaderValue, StatusCode, header::CONTENT_ENCODING},
    routing::get,
};
use pit_wall_backend::ingest::archive::{TOPICS, download_archive, download_session};
use pit_wall_backend::ingest::replay::{PlaybackSpeed, Replay};
use pit_wall_backend::ingest::{
    FrameSource, HttpClient, RawFrame, SourceEvent, decode_compressed_payload,
};
use tokio::net::TcpListener;
use tokio::time::{Instant, advance, timeout};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures")
}

fn reference() -> Result<Vec<RawFrame>> {
    let data = include_bytes!("../../fixtures/session.jsonl.zst");
    let decoded = zstd::Decoder::new(&data[..])?;
    BufReader::new(decoded)
        .lines()
        .map(|line| Ok(serde_json::from_str(&line?)?))
        .collect()
}

async fn fixture_server(replacement: Option<(&str, StatusCode, &'static [u8])>) -> Result<String> {
    let mut files = HashMap::new();
    for topic in TOPICS.into_iter().filter(|&name| name != "TimingStats") {
        let name = format!("{topic}.jsonStream");
        let bytes = fs::read(fixtures().join("archive").join(&name))?;
        let mut headers = HeaderMap::new();
        let bytes = if topic == "Position.z" {
            // HTTP gzip is independent of the Base64/raw-Deflate telemetry inside.
            let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            gzip.write_all(&bytes)?;
            headers.insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            gzip.finish()?
        } else {
            bytes
        };
        files.insert(name, (StatusCode::OK, headers, Bytes::from(bytes)));
    }
    if let Some((name, status, bytes)) = replacement {
        files.insert(
            name.to_owned(),
            (status, HeaderMap::new(), Bytes::from_static(bytes)),
        );
    }
    let router = Router::new().route(
        "/static/2024/Synthetic/Race/{name}",
        get(
            move |extract::Path(name): extract::Path<String>, request: HeaderMap| {
                let response = files.get(&name).cloned().unwrap_or((
                    StatusCode::NOT_FOUND,
                    HeaderMap::new(),
                    Bytes::new(),
                ));
                async move {
                    if request.contains_key(axum::http::header::AUTHORIZATION) {
                        return (StatusCode::FORBIDDEN, HeaderMap::new(), Bytes::new());
                    }
                    response
                }
            },
        ),
    );
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move { axum::serve(listener, router).await });
    Ok(format!("http://{addr}/static/2024/Synthetic/Race"))
}

async fn next_live(source: &mut impl FrameSource) -> Result<RawFrame> {
    match source.next_event().await? {
        Some(SourceEvent::Frame(frame)) => Ok(frame),
        other => bail!("expected a paced frame, received {other:?}"),
    }
}

async fn check_restore(replay: &mut Replay, target: u64, reference: &[RawFrame]) -> Result<()> {
    assert_eq!(
        replay.next_event().await?,
        Some(SourceEvent::Reset {
            target_timestamp_ms: target
        })
    );
    for frame in reference
        .iter()
        .take_while(|frame| frame.timestamp_ms < target)
    {
        assert_eq!(
            replay.next_event().await?,
            Some(SourceEvent::CatchUp(frame.clone()))
        );
    }
    Ok(())
}

fn check_elapsed(start: Instant, milliseconds: u64) {
    let elapsed = start.elapsed();
    assert!(
        elapsed.abs_diff(Duration::from_millis(milliseconds)) <= Duration::from_millis(1),
        "expected {milliseconds} ms, got {elapsed:?}"
    );
}

#[tokio::test]
async fn includes_available_timing_stats_in_the_downloaded_recording() -> Result<()> {
    let url = fixture_server(Some((
        "TimingStats.jsonStream",
        StatusCode::OK,
        br#"00:00:01.100{"Lines":{"44":{"BestSectors":[{"Value":"21.100","Position":1}]}}}"#,
    )))
    .await?;
    let temp = tempfile::tempdir()?;
    let output = temp.path().join("with-stats.jsonl.zst");
    download_archive(&HttpClient::new(), &url, &output).await?;
    let decoded = zstd::Decoder::new(fs::File::open(output)?)?;
    let frames = BufReader::new(decoded)
        .lines()
        .map(|line| Ok(serde_json::from_str::<RawFrame>(&line?)?))
        .collect::<Result<Vec<_>>>()?;
    let stats = frames
        .iter()
        .find(|frame| frame.topic == "TimingStats")
        .context("missing optional statistics")?;
    assert_eq!(stats.timestamp_ms, 1100);
    assert_eq!(
        stats.payload["Lines"]["44"]["BestSectors"][0]["Position"],
        1
    );
    Ok(())
}

#[tokio::test]
async fn downloads_archive_without_optional_stats_and_replays_the_reference_timeline() -> Result<()>
{
    let url = fixture_server(None).await?;
    let temp = tempfile::tempdir()?;
    let output = temp.path().join("session.jsonl.zst");
    // A custom archive remains anonymous even when the CLI has an F1 token.
    let expected = reference()?;
    assert_eq!(
        download_session(&url, &output, Some("test-token")).await?,
        expected.len()
    );
    let mut replay = Replay::open(&output).await?;
    tokio::time::pause();
    replay.control().play();
    for frame in &expected {
        assert_eq!(next_live(&mut replay).await?, *frame);
    }
    assert_eq!(replay.next_event().await?, None);

    for (topic, pointer, value) in [
        ("Position.z", "/Position/0/Entries/44/X", 120),
        ("CarData.z", "/Entries/0/Cars/44/Channels/2", 216),
        ("CarData.z", "/Entries/0/Cars/44/Channels/3", 5),
    ] {
        let encoded = expected
            .iter()
            .find(|f| f.topic == topic)
            .and_then(|f| f.payload.as_str())
            .context("missing compressed fixture")?;
        let body = decode_compressed_payload(encoded, 4096)?;
        assert_eq!(body.pointer(pointer).and_then(|v| v.as_i64()), Some(value));
        assert!(decode_compressed_payload(encoded, 4).is_err());
    }
    assert!(decode_compressed_payload("bad!", 4096).is_err());
    Ok(())
}

#[tokio::test]
async fn download_failure_leaves_prior_recording_and_cleans_staging_files() -> Result<()> {
    let client = HttpClient::builder().no_proxy().build()?;
    for (status, body, diagnostic) in [
        (StatusCode::NOT_FOUND, &b""[..], "404"),
        (StatusCode::OK, &b"00:99:00.000{}"[..], "offset"),
        (
            StatusCode::OK,
            &b"00:00:03.000{broken"[..],
            "invalid payload",
        ),
    ] {
        let url = fixture_server(Some(("CarData.z.jsonStream", status, body))).await?;
        let temp = tempfile::tempdir()?;
        let output = temp.path().join("session.jsonl.zst");
        fs::write(&output, b"existing recording")?;
        let error = download_archive(&client, &format!("{url}/"), &output)
            .await
            .err()
            .context("invalid session unexpectedly succeeded")?;
        let message = format!("{error:#}");
        assert!(
            message.contains("CarData.z.jsonStream") && message.contains(diagnostic),
            "{message}"
        );
        assert_eq!(fs::read(&output)?, b"existing recording");
        assert_eq!(fs::read_dir(temp.path())?.count(), 1);
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn ten_x_deadlines_track_session_time_without_cumulative_drift() -> Result<()> {
    let mut replay = Replay::open(fixtures().join("session.jsonl.zst")).await?;
    let control = replay.control();
    control.set_speed(PlaybackSpeed::X10);
    let start = Instant::now();
    control.play();
    for frame in reference()? {
        assert_eq!(next_live(&mut replay).await?, frame);
        check_elapsed(start, frame.timestamp_ms / 10);
    }
    assert_eq!(replay.next_event().await?, None);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn pause_resume_and_rate_changes_preserve_the_fraction_of_a_gap() -> Result<()> {
    let mut replay = Replay::open(fixtures().join("session.jsonl.zst")).await?;
    let control = replay.control();
    control.play();
    let frames = reference()?;
    for _ in frames.iter().take_while(|f| f.timestamp_ms == 0) {
        assert_eq!(next_live(&mut replay).await?.timestamp_ms, 0);
    }
    advance(Duration::from_millis(250)).await;
    control.pause();
    assert!(
        timeout(Duration::from_secs(10), replay.next_event())
            .await
            .is_err()
    );
    control.set_speed(PlaybackSpeed::X5);
    control.play();
    let resumed = Instant::now();
    for _ in frames.iter().filter(|f| f.timestamp_ms == 1000) {
        assert_eq!(next_live(&mut replay).await?.timestamp_ms, 1000);
    }
    check_elapsed(resumed, 150); // 750 media milliseconds at 5x.
    advance(Duration::from_millis(20)).await;
    control.set_speed(PlaybackSpeed::X20);
    let changed = Instant::now();
    assert_eq!(next_live(&mut replay).await?.timestamp_ms, 1500);
    check_elapsed(changed, 20); // 400 media milliseconds at 20x.
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn forward_backward_and_eof_seeks_restore_the_exact_prefix() -> Result<()> {
    let frames = reference()?;
    let mut replay = Replay::open(fixtures().join("session.jsonl.zst")).await?;
    let control = replay.control();
    control.set_speed(PlaybackSpeed::X20);
    control.play();
    assert_eq!(next_live(&mut replay).await?, frames[0]);
    control.pause();

    control.seek(1600);
    check_restore(&mut replay, 1600, &frames).await?;
    assert!(
        timeout(Duration::from_secs(2), replay.next_event())
            .await
            .is_err()
    );
    control.play();
    let resumed = Instant::now();
    assert_eq!(
        Some(&next_live(&mut replay).await?),
        frames.iter().find(|f| f.timestamp_ms >= 1600)
    );
    check_elapsed(resumed, 20);

    control.seek(1000);
    check_restore(&mut replay, 1000, &frames).await?;
    for frame in frames.iter().filter(|f| f.timestamp_ms >= 1000) {
        assert_eq!(next_live(&mut replay).await?, *frame);
    }
    assert_eq!(replay.next_event().await?, None);

    control.seek(3001);
    check_restore(&mut replay, 3001, &frames).await?;
    assert_eq!(replay.next_event().await?, None);
    control.seek(0);
    check_restore(&mut replay, 0, &frames).await?;
    assert_eq!(next_live(&mut replay).await?, frames[0]);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn seeks_interrupt_pending_deadlines_and_supersede_unfinished_restores() -> Result<()> {
    let frames = reference()?;
    let mut replay = Replay::open(fixtures().join("session.jsonl.zst")).await?;
    let control = replay.control();
    control.play();
    for _ in frames.iter().take_while(|f| f.timestamp_ms == 0) {
        next_live(&mut replay).await?;
    }
    let start = Instant::now();
    let (event, ()) = tokio::join!(replay.next_event(), async {
        tokio::time::sleep_until(start + Duration::from_millis(100)).await;
        control.seek(3000);
    });
    check_elapsed(start, 100);
    assert_eq!(
        event?,
        Some(SourceEvent::Reset {
            target_timestamp_ms: 3000
        })
    );
    assert_eq!(
        replay.next_event().await?,
        Some(SourceEvent::CatchUp(frames[0].clone()))
    );
    control.seek(1500);
    control.seek(0);
    check_restore(&mut replay, 0, &frames).await?;
    assert_eq!(next_live(&mut replay).await?, frames[0]);
    Ok(())
}

#[test]
fn cli_state_and_pit_prediction_reach_frames_after_bad_telemetry() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("bad-telemetry.zst");
    let rows = [
        serde_json::json!({"timestamp_ms":0, "topic":"LapCount", "payload":{"CurrentLap":1}}),
        serde_json::json!({"timestamp_ms":1, "topic":"Position.z", "payload":"invalid"}),
        serde_json::json!({"timestamp_ms":2, "topic":"TimingData", "payload":{"Lines":{"44":{"Position":1}}}}),
    ];
    let jsonl = rows
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&path, zstd::encode_all(jsonl.as_bytes(), 1)?)?;
    let binary = env!("CARGO_BIN_EXE_pit-wall-backend");
    let replay = Command::new(binary)
        .arg("replay")
        .arg(&path)
        .arg("--state")
        .output()?;
    assert!(
        replay.status.success(),
        "{}",
        String::from_utf8_lossy(&replay.stderr)
    );
    let events: Vec<serde_json::Value> = serde_json::Deserializer::from_slice(&replay.stdout)
        .into_iter()
        .collect::<serde_json::Result<_>>()?;
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[1]
            .pointer("/data/state/drivers/0/number")
            .and_then(|v| v.as_str()),
        Some("44")
    );

    let ghost = Command::new(binary)
        .arg("pit-ghost")
        .arg(&path)
        .args(["2", "44", "0"])
        .output()?;
    assert!(
        ghost.status.success(),
        "{}",
        String::from_utf8_lossy(&ghost.stderr)
    );
    let prediction: serde_json::Value = serde_json::from_slice(&ghost.stdout)?;
    assert_eq!(prediction["projected_position"], 1);
    Ok(())
}

#[tokio::test]
async fn malformed_zstd_json_and_backwards_timestamps_return_errors() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("invalid.jsonl.zst");
    for data in [
        b"not a Zstd stream".to_vec(),
        zstd::encode_all(&b"{broken}\n"[..], 1)?,
    ] {
        fs::write(&path, data)?;
        let mut replay = Replay::open(&path).await?;
        replay.control().play();
        assert!(replay.next_event().await.is_err());
    }
    let rows = b"{\"timestamp_ms\":1,\"topic\":\"LapCount\",\"payload\":{}}\n{\"timestamp_ms\":0,\"topic\":\"LapCount\",\"payload\":{}}\n";
    fs::write(&path, zstd::encode_all(&rows[..], 1)?)?;
    let mut replay = Replay::open(&path).await?;
    replay.control().play();
    assert_eq!(next_live(&mut replay).await?.timestamp_ms, 1);
    let error = replay
        .next_event()
        .await
        .err()
        .context("accepted a decreasing timestamp")?;
    assert!(error.to_string().contains("line 2"));
    Ok(())
}
