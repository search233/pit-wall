use std::io::{self, BufRead, Write};
use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use pit_wall_backend::ingest::archive::download_session;
use pit_wall_backend::ingest::replay::{PlaybackSpeed, Recording, Replay, ReplayControl};
use pit_wall_backend::ingest::{FrameSource, SourceEvent};
use pit_wall_backend::state::RaceStateMachine;
use pit_wall_backend::strategy::pit_ghost::predict_pit_exit;
use tracing_subscriber::util::SubscriberInitExt;

const USAGE: &str = "pit-wall-backend serve [IP:PORT] [--live [--record <new-file.jsonl.zst>]] (default 127.0.0.1:3000)
pit-wall-backend download <session-url> <output.jsonl.zst>
pit-wall-backend replay <input.jsonl.zst> [--state]
pit-wall-backend pit-ghost <input.jsonl.zst> <timestamp-ms> <driver-number> [pit-loss-seconds]
pit-wall-backend --license
During replay, enter play, pause, speed <1|5|10|20>, or seek <milliseconds> on stdin.";

fn apply_command(control: &ReplayControl, line: &str) -> Result<()> {
    let words: Vec<_> = line.split_whitespace().collect();
    match words.as_slice() {
        [] => {}
        ["play"] => control.play(),
        ["pause"] => control.pause(),
        ["seek", ms] => control.seek(ms.parse().context("seek requires unsigned milliseconds")?),
        ["speed", rate] => {
            let rate = rate
                .strip_suffix('x')
                .unwrap_or(rate)
                .parse::<f64>()
                .context("invalid speed")?;
            let speed = PlaybackSpeed::from_multiplier(rate)
                .context("supported speeds are 1x, 5x, 10x and 20x")?;
            control.set_speed(speed);
        }
        _ => bail!("expected play, pause, speed <rate>, or seek <milliseconds>"),
    }
    Ok(())
}

async fn replay_file(path: &str, emit_state: bool) -> Result<()> {
    let mut replay = Replay::open(path).await?;
    let control = replay.control();
    control.play();
    // A terminal read may block indefinitely. Keep it off Tokio's blocking pool
    // so EOF on the recording can terminate the process without another keypress.
    std::thread::Builder::new()
        .name("replay-controls".into())
        .spawn(move || {
            for line in io::stdin().lock().lines() {
                match line {
                    Ok(line) => {
                        if let Err(error) = apply_command(&control, &line) {
                            tracing::warn!(%error, "invalid replay command");
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%error, "reading replay command");
                        break;
                    }
                }
            }
        })?;

    let mut output = io::stdout().lock();
    let mut machine = RaceStateMachine::default();
    while let Some(event) = replay.next_event().await? {
        if emit_state {
            let projected = match event {
                SourceEvent::Frame(frame) => {
                    if !machine.apply_recorded(frame)? {
                        continue;
                    }
                    SourceEvent::Frame(machine.snapshot())
                }
                SourceEvent::CatchUp(frame) => {
                    if !machine.apply_recorded(frame)? {
                        continue;
                    }
                    SourceEvent::CatchUp(machine.snapshot())
                }
                reset @ SourceEvent::Reset { .. } => machine.apply_event(reset)?,
            };
            serde_json::to_writer(&mut output, &projected)?;
        } else {
            serde_json::to_writer(&mut output, &event)?;
        }
        writeln!(output)?;
        output.flush()?;
    }
    Ok(())
}

async fn pit_ghost_at(
    path: &str,
    timestamp_ms: u64,
    driver: &str,
    loss: Option<f64>,
) -> Result<()> {
    let mut recording = Recording::open(path).await?;
    let mut machine = RaceStateMachine::default();
    while let Some(frame) = recording.read_frame().await? {
        if frame.timestamp_ms > timestamp_ms {
            break;
        }
        machine.apply_recorded(frame)?;
    }
    let prediction = predict_pit_exit(&machine.race_state(), driver, loss)?;
    let mut output = io::stdout().lock();
    serde_json::to_writer(&mut output, &prediction)?;
    writeln!(output)?;
    Ok(())
}

async fn shutdown_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = term.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

#[cfg(windows)]
async fn open_dashboard(url: String) {
    let Some(system_root) = std::env::var_os("SystemRoot") else {
        tracing::warn!("Open the printed dashboard URL in your browser");
        return;
    };
    let launcher = PathBuf::from(system_root)
        .join("System32")
        .join("rundll32.exe");
    let result = tokio::process::Command::new(launcher)
        .args(["url.dll,FileProtocolHandler", &url])
        .status()
        .await;
    if !result.is_ok_and(|status| status.success()) {
        tracing::warn!("Open {url} in your browser");
    }
}

async fn serve(args: &[String], desktop: bool) -> Result<()> {
    let (bind, options) = match args.split_first() {
        Some((address, tail)) if !address.starts_with('-') => (address.as_str(), tail),
        _ => ("127.0.0.1:3000", args),
    };
    let live_output = match options {
        [] => None,
        [live] if live == "--live" => Some(None),
        [live, record, path] if live == "--live" && record == "--record" => {
            Some(Some(PathBuf::from(path)))
        }
        _ => bail!("{USAGE}"),
    };
    let address: SocketAddr = bind.parse().context("expected a listen IP and port")?;
    let listener = match tokio::net::TcpListener::bind(address).await {
        Err(error) if desktop && error.kind() == io::ErrorKind::AddrInUse => {
            tokio::net::TcpListener::bind((address.ip(), 0)).await
        }
        result => result,
    }
    .with_context(|| format!("binding pit wall server to {address}"))?;
    let (app, playback) = pit_wall_backend::server::service();
    if let Some(path) = live_output {
        playback.start_live(path).await?;
    } else if desktop && let Err(error) = playback.start_live(None).await {
        tracing::warn!(%error, "live timing unavailable; opening the race preview");
    }
    let bound = listener.local_addr()?;
    if desktop {
        let executable = std::env::current_exe()?;
        let directory = executable
            .parent()
            .context("locating the portable application folder")?;
        std::env::set_current_dir(directory)?;
        let url = format!("http://{bound}/");
        println!("F1 Pit Wall\n{url}\nPress Ctrl+C in this window to stop.");
        #[cfg(windows)]
        if io::IsTerminal::is_terminal(&io::stdout()) {
            tokio::spawn(open_dashboard(url));
        }
    }
    tracing::info!(address = %bound, "pit wall server listening");
    let result = tokio::select! {
        served = axum::serve(listener, app).into_future() => served,
        signal = shutdown_signal() => signal,
    };
    // Keep the runtime alive while accepted frames and the Zstd footer are written.
    playback.shutdown().await?;
    result.context("running pit wall server")
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .finish()
        .try_init()?;
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        #[cfg(feature = "portable")]
        [] => serve(&[], true).await?,
        #[cfg(not(feature = "portable"))]
        [] => tracing::info!("F1 Pit Wall initialized\n{USAGE}"),
        [flag] if flag == "--license" => print!("{}", include_str!("../../LICENSE")),
        [flag] if flag == "--help" || flag == "-h" => println!("{USAGE}"),
        [cmd, options @ ..] if cmd == "serve" => serve(options, false).await?,
        [cmd, url, path] if cmd == "download" => {
            let token = std::env::var("F1_TV_JWT").ok();
            let frames = download_session(url, path, token.as_deref()).await?;
            tracing::info!(frames, path, "saved timing archive");
        }
        [cmd, path] if cmd == "replay" => replay_file(path, false).await?,
        [cmd, path, flag] if cmd == "replay" && flag == "--state" => {
            replay_file(path, true).await?
        }
        [cmd, path, ms, driver, loss @ ..] if cmd == "pit-ghost" && loss.len() <= 1 => {
            let timestamp = ms
                .parse()
                .context("expected unsigned session milliseconds")?;
            let loss = loss
                .first()
                .map(|s| s.parse())
                .transpose()
                .context("invalid pit-loss seconds")?;
            pit_ghost_at(path, timestamp, driver, loss).await?;
        }
        _ => bail!("{USAGE}"),
    }
    Ok(())
}
