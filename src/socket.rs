use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::{
    net::TcpStream,
    time::{Instant, MissedTickBehavior, interval_at, sleep, timeout},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

const BOT: &str = "wss://livechat-bot-0m01.onrender.com";
const HEARTBEAT: Duration = Duration::from_secs(30);
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BYTES: usize = 64 * 1024;

pub enum Event {
    Connected,
    Disconnected,
    Message(String),
}

pub async fn run(notify: impl Fn(Event)) {
    let mut retry = 5;
    loop {
        let mut connected = None;
        if let Err(error) = session(BOT, HEARTBEAT, |event| {
            if matches!(event, Event::Connected) {
                connected = Some(Instant::now());
            }
            notify(event);
        })
        .await
        {
            eprintln!("[WebSocket] {error}");
        }
        notify(Event::Disconnected);
        if connected.is_some_and(|start| start.elapsed() >= HEARTBEAT) {
            retry = 5;
        }
        sleep(Duration::from_secs(retry)).await;
        retry = (retry * 2).min(60);
    }
}

async fn connect(url: &str) -> anyhow::Result<WebSocketStream<MaybeTlsStream<TcpStream>>> {
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_BYTES))
        .max_frame_size(Some(MAX_BYTES));
    let connect = connect_async_with_config(url, Some(config), false);
    let (socket, _) = timeout(Duration::from_secs(60), connect).await??;
    Ok(socket)
}

async fn session(url: &str, period: Duration, mut notify: impl FnMut(Event)) -> anyhow::Result<()> {
    let mut socket = connect(url).await?;
    notify(Event::Connected);

    let mut timer = interval_at(Instant::now() + period, period);
    timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut awaiting_pong = false;
    loop {
        tokio::select! {
            _ = timer.tick() => {
                if awaiting_pong {
                    anyhow::bail!("Aucune réponse au ping WebSocket");
                }
                timeout(IO_TIMEOUT, socket.send(Message::Ping(Default::default()))).await??;
                awaiting_pong = true;
            }
            frame = socket.next() => match frame.transpose()? {
                Some(Message::Text(text)) => notify(Event::Message(text.to_string())),
                Some(Message::Pong(_)) => awaiting_pong = false,
                Some(Message::Ping(_)) => timeout(IO_TIMEOUT, socket.flush()).await??,
                Some(Message::Close(_)) => {
                    timeout(IO_TIMEOUT, socket.flush()).await??;
                    return Ok(());
                }
                None => return Ok(()),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    #[tokio::test]
    #[ignore = "Contacte le bot de production par WebSocket"]
    async fn production_bot() -> anyhow::Result<()> {
        let mut socket = connect(BOT).await?;
        let ping = b"livechat".as_slice();
        let pong = timeout(IO_TIMEOUT, async {
            socket.send(Message::Ping(ping.into())).await?;
            while let Some(frame) = socket.next().await {
                match frame? {
                    Message::Pong(data) if data == ping => return Ok(()),
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            anyhow::bail!("Connexion fermée avant le pong attendu")
        })
        .await;
        timeout(IO_TIMEOUT, async {
            socket.close(None).await?;
            while let Some(frame) = socket.next().await {
                if frame?.is_close() {
                    return Ok(());
                }
            }
            anyhow::bail!("Fermeture WebSocket non confirmée")
        })
        .await??;
        pong?
    }

    #[tokio::test]
    async fn local_bot() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let bot = async {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            socket.send(Message::binary(vec![1])).await.unwrap();
            socket.send(Message::text("message")).await.unwrap();
            socket.send(Message::Ping(vec![2].into())).await.unwrap();
            assert_eq!(
                socket.next().await.unwrap().unwrap(),
                Message::Pong(vec![2].into())
            );
            assert!(socket.next().await.unwrap().unwrap().is_ping());
            socket.flush().await.unwrap();
            socket.close(None).await.unwrap();
            assert!(socket.next().await.unwrap().unwrap().is_close());
        };
        let mut events = Vec::new();
        let client = session(&url, Duration::from_millis(250), |event| events.push(event));
        timeout(Duration::from_secs(5), async {
            let ((), result) = tokio::join!(bot, client);
            result.unwrap();
        })
        .await
        .unwrap();
        assert!(
            matches!(events.as_slice(), [Event::Connected, Event::Message(s)] if s == "message")
        );
    }
}
