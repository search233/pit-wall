use std::future::Future;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use pit_wall_backend::buffer::DelayRing;
use pit_wall_backend::server::ws;
use pit_wall_backend::state::{PitWallFrame, RaceState};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Barrier;
use tokio::task::JoinSet;
use tokio::time::advance;
use tokio_tungstenite::tungstenite::{Error, Message, protocol::frame::coding::CloseCode};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn listen(ring: DelayRing) -> Result<String> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move { axum::serve(listener, ws::router(ring)).await });
    Ok(format!("ws://{addr}/ws/live"))
}

fn frame(sequence: u32) -> Arc<PitWallFrame> {
    Arc::new(PitWallFrame {
        pit_predictions: Default::default(),
        sequence,
        timestamp: Utc::now(),
        source_utc: None,
        timestamp_ms: u64::from(sequence) * 1000,
        state: RaceState::default(),
    })
}

async fn receive(client: &mut Client) -> Result<Message> {
    client
        .next()
        .await
        .context("server closed WebSocket")?
        .context("reading WebSocket message")
}

async fn sequence(client: &mut Client) -> Result<u32> {
    let message = receive(client).await?;
    let frame: PitWallFrame = serde_json::from_str(message.to_text()?)?;
    Ok(frame.sequence)
}

async fn set_delay(client: &mut Client, delay_ms: u64) -> Result<()> {
    let json = serde_json::to_string(&ws::SetDelay { delay_ms })?;
    client.send(Message::text(json)).await?;
    Ok(())
}

// A live Tokio blocking task inhibits clock auto-advance while sockets wait for
// kernel I/O. Its wall-clock deadline also detects deadlocks in a frozen runtime.
async fn with_frozen_io(test: impl Future<Output = Result<()>>) -> Result<()> {
    let (release, wait) = mpsc::channel::<()>();
    let watchdog = tokio::task::spawn_blocking(move || wait.recv_timeout(Duration::from_secs(12)));
    let result = tokio::select! {
        result = test => result,
        _ = watchdog => bail!("loopback WebSocket test timed out"),
    };
    drop(release);
    result
}

#[tokio::test(start_paused = true)]
async fn fifty_live_sockets_change_cursors_immediately_and_keep_them_on_ticks() -> Result<()> {
    const CLIENTS: u64 = 50;
    let ring = DelayRing::default();
    let mut allocations = Vec::new();
    for second in 0..=240 {
        let snapshot = frame(second);
        allocations.push(Arc::downgrade(&snapshot));
        ring.push(snapshot).await;
        if second < 240 {
            advance(Duration::from_secs(1)).await;
        }
    }
    assert_eq!(ring.len().await, 181);
    assert!(
        allocations[..60]
            .iter()
            .all(|frame| frame.strong_count() == 0)
    );

    with_frozen_io(async {
        let url = listen(ring.clone()).await?;
        let ready = Arc::new(Barrier::new(CLIENTS as usize + 1));
        let mut clients = JoinSet::new();
        for id in 0..CLIENTS {
            let url = url.clone();
            let ready = ready.clone();
            clients.spawn(async move {
                let mut delay_ms = id * 120_000 / (CLIENTS - 1);
                let (mut client, _) = connect_async(format!("{url}?delay_ms={delay_ms}")).await?;
                assert_eq!(
                    u64::from(sequence(&mut client).await?),
                    (240_000 - delay_ms) / 1000
                );
                for round in 1..=12 {
                    delay_ms = ((id + 17 * round) % CLIENTS) * 120_000 / (CLIENTS - 1);
                    set_delay(&mut client, delay_ms).await?;
                    // All 600 changes complete at this exact same virtual instant.
                    assert_eq!(
                        u64::from(sequence(&mut client).await?),
                        (240_000 - delay_ms) / 1000
                    );
                }
                ready.wait().await;
                assert_eq!(
                    u64::from(sequence(&mut client).await?),
                    (240_201 - delay_ms) / 1000
                );
                client.close(None).await?;
                Ok::<(), anyhow::Error>(())
            });
        }
        tokio::select! {
            _ = ready.wait() => {},
            early = clients.join_next() => {
                let finished = early.context("missing clients")?;
                finished??;
                bail!("a client disconnected before the periodic tick");
            }
        }
        advance(Duration::from_millis(201)).await;
        while let Some(client) = clients.join_next().await {
            client??;
        }
        ring.clear().await;
        assert!(allocations.iter().all(|frame| frame.strong_count() == 0));
        Ok(())
    })
    .await
}

#[tokio::test(start_paused = true)]
async fn missing_history_never_falls_forward_and_bad_delays_are_rejected() -> Result<()> {
    with_frozen_io(async {
        let ring = DelayRing::default();
        ring.push(frame(7)).await;
        let url = listen(ring).await?;
        let (mut client, _) = connect_async(format!("{url}?delay_ms=180000")).await?;
        set_delay(&mut client,1000).await?;
        // Ordering on one socket makes the pong a barrier after the cursor update.
        client.send(Message::Ping(Vec::new().into())).await?;
        assert!(matches!(receive(&mut client).await?, Message::Pong(_)));
        set_delay(&mut client,0).await?;
        assert_eq!(sequence(&mut client).await?,7);
        set_delay(&mut client,180001).await?;
        assert!(matches!(receive(&mut client).await?, Message::Close(Some(close)) if close.code == CloseCode::Policy));
        let bad = connect_async(format!("{url}?delay_ms=180001")).await;
        assert!(matches!(bad, Err(Error::Http(response)) if response.status().as_u16()==400));
        Ok(())
    }).await
}

#[tokio::test(start_paused = true)]
async fn reset_reaches_all_opted_in_viewers_before_any_new_timeline_frame() -> Result<()> {
    with_frozen_io(async {
        let ring = DelayRing::default();
        ring.push(frame(42)).await;
        advance(Duration::from_secs(10)).await;
        let url = listen(ring.clone()).await?;
        let (mut current, _) =
            connect_async(format!("{url}?delay_ms=0&timeline_resets=true")).await?;
        let (mut delayed, _) =
            connect_async(format!("{url}?delay_ms=5000&timeline_resets=true")).await?;
        assert_eq!(sequence(&mut current).await?, 42);
        assert_eq!(sequence(&mut delayed).await?, 42);

        ring.clear().await;
        for client in [&mut current, &mut delayed] {
            let reset: serde_json::Value = serde_json::from_str(receive(client).await?.to_text()?)?;
            assert_eq!(reset, serde_json::json!({"type": "timeline_reset"}));
        }
        ring.push(frame(1)).await;
        advance(Duration::from_millis(200)).await;
        assert_eq!(sequence(&mut current).await?, 1);
        delayed.send(Message::Ping(Vec::new().into())).await?;
        assert!(matches!(receive(&mut delayed).await?, Message::Pong(_)));
        Ok(())
    })
    .await
}

#[tokio::test(start_paused = true)]
async fn opt_in_cursor_ack_precedes_new_frames_even_when_history_is_empty() -> Result<()> {
    let ring = DelayRing::default();
    ring.push(frame(8)).await;
    with_frozen_io(async {
        let url = listen(ring).await?;
        let (mut client, _) = connect_async(format!("{url}?delay_ms=0&confirm_delay=true")).await?;
        assert_eq!(sequence(&mut client).await?, 8);
        for delay in [180_000, 0] {
            set_delay(&mut client, delay).await?;
            let ack: ws::SetDelay = serde_json::from_str(receive(&mut client).await?.to_text()?)?;
            assert_eq!(ack.delay_ms, delay);
        }
        assert_eq!(sequence(&mut client).await?, 8);
        Ok(())
    })
    .await
}
