use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::{
    net::TcpStream,
    time::{Instant, MissedTickBehavior, interval_at, sleep, timeout},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{
        Error, Message,
        client::IntoClientRequest,
        handshake::client::Request,
        http::{HeaderValue, StatusCode, header::AUTHORIZATION},
        protocol::WebSocketConfig,
    },
};

const BOT: &str = "wss://livechat-bot-0m01.onrender.com";
const HEARTBEAT: Duration = Duration::from_secs(30);
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BYTES: usize = 64 * 1024;

pub enum Event {
    Connected,
    Disconnected,
    Unauthorized,
    Message(String),
}

pub async fn run(token: Option<String>, notify: impl Fn(Event)) {
    let mut retry = 5;
    loop {
        let mut connected = None;
        let result = session(BOT, token.as_deref(), HEARTBEAT, |event| {
            if matches!(event, Event::Connected) {
                connected = Some(Instant::now());
            }
            notify(event);
        })
        .await;
        if result.as_ref().is_err_and(unauthorized) {
            notify(Event::Unauthorized);
            retry = 60;
        } else {
            notify(Event::Disconnected);
            if connected.is_some_and(|start| start.elapsed() >= HEARTBEAT) {
                retry = 5;
            }
        }
        sleep(Duration::from_secs(retry)).await;
        retry = (retry * 2).min(60);
    }
}

fn unauthorized(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<StatusCode>(),
        Some(&StatusCode::UNAUTHORIZED | &StatusCode::FORBIDDEN)
    )
}

fn request(url: &str, token: Option<&str>) -> anyhow::Result<Request> {
    let mut request = url.into_client_request()?;
    if let Some(token) = token.filter(|token| !token.is_empty()) {
        let uri = request.uri();
        let local_test =
            cfg!(test) && uri.scheme_str() == Some("ws") && uri.host() == Some("127.0.0.1");
        anyhow::ensure!(
            url == BOT || local_test,
            "Destination WebSocket non autorisée"
        );
        if token.len() > 256 || !token.bytes().all(|b| b.is_ascii_graphic()) {
            anyhow::bail!(StatusCode::UNAUTHORIZED);
        }
        let mut value = HeaderValue::from_str(&format!("Bearer {token}"))?;
        value.set_sensitive(true);
        request.headers_mut().insert(AUTHORIZATION, value);
    }
    Ok(request)
}

pub(crate) async fn connect(
    url: &str,
    token: Option<&str>,
) -> anyhow::Result<WebSocketStream<MaybeTlsStream<TcpStream>>> {
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_BYTES))
        .max_frame_size(Some(MAX_BYTES));
    let connect = connect_async_with_config(request(url, token)?, Some(config), false);
    // Ne jamais propager les en-têtes ou le corps renvoyés par le serveur.
    let (socket, _) =
        timeout(Duration::from_secs(60), connect)
            .await?
            .map_err(|error| match error {
                Error::Http(response) => anyhow::anyhow!(response.status()),
                _ => anyhow::anyhow!("Échec de la connexion WebSocket"),
            })?;
    Ok(socket)
}

async fn session(
    url: &str,
    token: Option<&str>,
    period: Duration,
    mut notify: impl FnMut(Event),
) -> anyhow::Result<()> {
    let mut socket = connect(url, token).await?;
    notify(Event::Connected);

    let mut timer = interval_at(Instant::now() + period, period);
    timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut awaiting_pong = false;
    // Toutes les 5 s en usage réel. Un réveil très en retard trahit un gel ou une mise en veille,
    // après quoi la connexion peut sembler ouverte alors qu’elle est morte.
    let mut watch = interval_at(Instant::now() + period / 6, period / 6);
    watch.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut awake = Instant::now();
    loop {
        tokio::select! {
            _ = timer.tick() => {
                if awaiting_pong {
                    anyhow::bail!("Aucune réponse au ping WebSocket");
                }
                timeout(IO_TIMEOUT, socket.send(Message::Ping(Default::default()))).await??;
                awaiting_pong = true;
            }
            _ = watch.tick() => {
                if awake.elapsed() > period * 2 / 3 {
                    anyhow::bail!("Reprise après un gel ou une mise en veille");
                }
                awake = Instant::now();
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
    use tokio_tungstenite::{accept_async, accept_hdr_async, tungstenite::http::Response};

    #[test]
    fn token_stays_private() {
        let token = Some("test-secret");
        let signed = request(BOT, token).unwrap();
        assert!(signed.headers()[AUTHORIZATION].is_sensitive());
        assert!(!format!("{signed:?}").contains("test-secret"));
        for url in [
            "ws://example.org",
            "wss://example.org",
            "ws://127.0.0.1.example.org",
        ] {
            assert!(request(url, token).is_err());
        }
        assert!(
            !request(BOT, Some(""))
                .unwrap()
                .headers()
                .contains_key(AUTHORIZATION)
        );
        assert!(request(BOT, Some(&"a".repeat(256))).is_ok());
        for invalid in [" a", "a ", "a b", "a\tb", "a\r\nb", "é", &"a".repeat(257)] {
            assert!(unauthorized(&request(BOT, Some(invalid)).unwrap_err()));
        }
    }

    #[tokio::test]
    async fn handshake() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        for (token, status) in [
            (None, 101u16),
            (Some("test-secret"), 101),
            (Some("test-secret"), 302),
            (None, 401),
            (Some("test-secret"), 403),
            (Some("test-secret"), 503),
        ] {
            let bot = async {
                let (stream, _) = listener.accept().await.unwrap();
                let result = accept_hdr_async(stream, |req: &Request, response| {
                    assert_eq!(req.uri().path_and_query().unwrap(), "/");
                    assert_eq!(
                        req.headers()
                            .get(AUTHORIZATION)
                            .map(|h| h.to_str().unwrap()),
                        token.map(|_| "Bearer test-secret")
                    );
                    if status == 101 {
                        return Ok(response);
                    }
                    Err(Response::builder()
                        .status(status)
                        .header("Location", url.as_str())
                        .header("X-Private", "test-secret")
                        .body(Some("private content".into()))
                        .unwrap())
                })
                .await;
                assert_eq!(result.is_ok(), status == 101);
            };
            let ((), result) = timeout(Duration::from_secs(5), async {
                tokio::join!(bot, connect(&url, token))
            })
            .await
            .unwrap();
            if status == 101 {
                result.unwrap();
            } else {
                let error = result.unwrap_err();
                assert_eq!(error.downcast_ref::<StatusCode>().unwrap().as_u16(), status);
                assert_eq!(unauthorized(&error), matches!(status, 401 | 403));
                let diagnostic = format!("{error:?}");
                assert!(!diagnostic.contains("test-secret"));
                assert!(!diagnostic.contains("private content"));
            }
        }
    }

    #[tokio::test]
    #[ignore = "Contacte le bot de production par WebSocket"]
    async fn production_bot() -> anyhow::Result<()> {
        let mut socket = connect(BOT, None).await?;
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
    async fn freeze_drops_the_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let bot = async {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            socket.send(Message::text("gel")).await.unwrap();
            while let Some(Ok(_)) = socket.next().await {}
        };
        let client = session(&url, None, Duration::from_secs(3), |event| {
            if matches!(event, Event::Message(_)) {
                std::thread::sleep(Duration::from_millis(2600));
            }
        });
        let ((), result) = timeout(Duration::from_secs(8), async { tokio::join!(bot, client) })
            .await
            .unwrap();
        assert!(result.unwrap_err().to_string().contains("gel"));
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
        let client = session(&url, None, Duration::from_secs(1), |event| {
            events.push(event)
        });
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
