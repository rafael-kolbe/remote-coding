//! The daemon end to end: a real server on a loopback port, the fake
//! desktop behind it, and a WebSocket client playing the phone.

use std::{sync::Arc, time::Duration};

use desktop::{
    MouseButton, Point, Rect, Size,
    fake::{FakeDesktop, InputEvent},
    input::Press,
};
use futures_util::{SinkExt as _, StreamExt as _};
use protocol::ServerMessage;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, client::IntoClientRequest as _, http::HeaderValue},
};

use super::{AllowedHosts, Desktop, router};

type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// A running daemon on a free loopback port.
struct Daemon {
    port: u16,
    desktop: Arc<FakeDesktop>,
    /// The PWA directory served; deleted with the daemon.
    web: tempfile::TempDir,
}

impl Daemon {
    async fn start(width: u32, height: u32) -> Self {
        let desktop = Arc::new(FakeDesktop::new(Rect::new(
            Point::new(0, 0),
            Size::new(width, height).unwrap(),
        )));
        let web = tempfile::tempdir().unwrap();
        std::fs::write(
            web.path().join("index.html"),
            "<!doctype html><title>pwa</title>",
        )
        .unwrap();
        let app = router(
            Desktop {
                screen: desktop.clone(),
                input: desktop.clone(),
            },
            web.path().to_owned(),
            AllowedHosts::loopback_and(&[]),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { port, desktop, web }
    }

    /// A WebSocket handshake with the given `Origin` (none if `None`).
    async fn connect_from(&self, origin: Option<&str>) -> Result<Client, String> {
        let mut request = format!("ws://localhost:{}/ws", self.port)
            .into_client_request()
            .unwrap();
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert("Origin", HeaderValue::from_str(origin).unwrap());
        }
        connect_async(request)
            .await
            .map(|(client, _)| client)
            .map_err(|error| error.to_string())
    }

    async fn connect(&self) -> Client {
        let origin = format!("http://localhost:{}", self.port);
        self.connect_from(Some(&origin)).await.unwrap()
    }

    /// A raw HTTP/1.1 GET with the given `Host`, returning the response head
    /// and body as text.
    async fn get(&self, path: &str, host: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        let request = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }
}

/// The next message, or `None` if nothing comes within `wait`.
async fn next_within(client: &mut Client, wait: Duration) -> Option<Message> {
    match tokio::time::timeout(wait, client.next()).await {
        Ok(Some(Ok(message))) => Some(message),
        Ok(_) => panic!("the connection closed"),
        Err(_) => None,
    }
}

/// The next server JSON message, skipping frames.
async fn next_json(client: &mut Client) -> ServerMessage {
    loop {
        match next_within(client, Duration::from_secs(5)).await {
            Some(Message::Text(text)) => return serde_json::from_str(&text).unwrap(),
            Some(_) => {}
            None => panic!("no JSON message within 5 s"),
        }
    }
}

/// The next frame, decoded.
async fn next_frame(client: &mut Client) -> image::RgbImage {
    loop {
        match next_within(client, Duration::from_secs(5)).await {
            Some(Message::Binary(jpeg)) => {
                return image::load_from_memory(&jpeg).unwrap().to_rgb8();
            }
            Some(_) => {}
            None => panic!("no frame within 5 s"),
        }
    }
}

async fn send(client: &mut Client, message: Value) {
    client
        .send(Message::Text(message.to_string().into()))
        .await
        .unwrap();
}

/// Sends a message and waits for the server to have handled it, by sending
/// a bad one after it and waiting for that error (messages are handled in
/// order).
async fn send_and_settle(client: &mut Client, message: Value) {
    send(client, message).await;
    send(client, json!({"type": "sync"})).await;
    loop {
        if let ServerMessage::Error { message } = next_json(client).await
            && message.contains("unreadable")
        {
            return;
        }
    }
}

#[tokio::test]
async fn serves_the_pwa_with_protective_headers() {
    let daemon = Daemon::start(800, 600).await;
    let response = daemon.get("/", &format!("localhost:{}", daemon.port)).await;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.contains("<title>pwa</title>"));
    let lower = response.to_lowercase();
    assert!(lower.contains("x-frame-options: deny"), "{response}");
    assert!(lower.contains("content-security-policy:"), "{response}");
}

#[tokio::test]
async fn pages_are_revalidated_and_hashed_build_files_kept() {
    let daemon = Daemon::start(800, 600).await;
    let assets = daemon.web.path().join("assets");
    std::fs::create_dir(&assets).unwrap();
    std::fs::write(assets.join("index-abc123.js"), "export {};").unwrap();
    let host = format!("localhost:{}", daemon.port);

    let page = daemon.get("/", &host).await.to_lowercase();
    assert!(page.contains("cache-control: no-cache"), "{page}");

    let script = daemon
        .get("/assets/index-abc123.js", &host)
        .await
        .to_lowercase();
    assert!(script.starts_with("http/1.1 200"), "{script}");
    assert!(
        script.contains("cache-control: public, max-age=31536000, immutable"),
        "{script}"
    );

    // A build file that does not exist (an old build's, after a deploy) must
    // not be cached as if it would never change.
    let missing = daemon
        .get("/assets/index-gone.js", &host)
        .await
        .to_lowercase();
    assert!(missing.starts_with("http/1.1 404"), "{missing}");
    assert!(!missing.contains("immutable"), "{missing}");
}

#[tokio::test]
async fn refuses_requests_for_other_hosts() {
    let daemon = Daemon::start(800, 600).await;
    // A page on a domain that resolves to 127.0.0.1 (DNS rebinding).
    let response = daemon.get("/", "evil.example").await;
    assert!(response.starts_with("HTTP/1.1 403"), "{response}");
    let response = daemon.get("/ws", "evil.example").await;
    assert!(response.starts_with("HTTP/1.1 403"), "{response}");
}

#[tokio::test]
async fn refuses_websockets_from_other_origins() {
    let daemon = Daemon::start(800, 600).await;
    for origin in ["https://evil.example", "http://localhost:1", "null"] {
        let error = daemon.connect_from(Some(origin)).await.unwrap_err();
        assert!(error.contains("403"), "{origin}: {error}");
    }
    // Programs on the PC send no Origin; they could drive X directly anyway.
    assert!(daemon.connect_from(None).await.is_ok());
}

#[tokio::test]
async fn sends_the_view_then_a_frame_that_matches_it() {
    let daemon = Daemon::start(1920, 1080).await;
    let mut client = daemon.connect().await;
    let ServerMessage::View {
        screen_width,
        screen_height,
        image_width,
        image_height,
        ..
    } = next_json(&mut client).await
    else {
        panic!("the first message is the view");
    };
    assert_eq!((screen_width, screen_height), (1920, 1080));
    assert_eq!((image_width, image_height), (1280, 720));
    let frame = next_frame(&mut client).await;
    assert_eq!(frame.dimensions(), (1280, 720));
}

#[tokio::test]
async fn configure_changes_the_frame_size() {
    let daemon = Daemon::start(1920, 1080).await;
    let mut client = daemon.connect().await;
    next_frame(&mut client).await;
    send(
        &mut client,
        json!({"type": "configure", "max_width": 480, "max_height": 480, "quality": 50}),
    )
    .await;
    let ServerMessage::View {
        image_width,
        image_height,
        ..
    } = next_json(&mut client).await
    else {
        panic!("a new view comes before the resized frame");
    };
    assert_eq!((image_width, image_height), (480, 270));
    assert_eq!(next_frame(&mut client).await.dimensions(), (480, 270));
    // Never larger than the screen, however much is asked.
    send(
        &mut client,
        json!({"type": "configure", "max_width": 100_000, "max_height": 100_000, "quality": 50}),
    )
    .await;
    let ServerMessage::View { image_width, .. } = next_json(&mut client).await else {
        panic!("expected a view");
    };
    assert_eq!(image_width, 1920);
}

#[tokio::test]
async fn sends_frames_only_when_the_screen_changes() {
    let daemon = Daemon::start(320, 240).await;
    let mut client = daemon.connect().await;
    next_frame(&mut client).await;
    // A still screen: nothing more, well past several capture periods.
    assert!(
        next_within(&mut client, Duration::from_millis(400))
            .await
            .is_none()
    );
    daemon.desktop.change_screen();
    next_frame(&mut client).await;
}

#[tokio::test]
async fn applies_input_in_screen_coordinates() {
    let daemon = Daemon::start(1920, 1080).await;
    let mut client = daemon.connect().await;
    send(
        &mut client,
        json!({"type": "click", "x": 1900, "y": 1000, "button": "right", "count": 1}),
    )
    .await;
    send(
        &mut client,
        json!({"type": "scroll", "x": 10, "y": 10, "direction": "down", "amount": 1}),
    )
    .await;
    send(&mut client, json!({"type": "key", "keys": "ctrl+c"})).await;
    send_and_settle(&mut client, json!({"type": "text", "text": "olá"})).await;
    let events = daemon.desktop.events();
    assert_eq!(events[0], InputEvent::Move(Point::new(1900, 1000)));
    assert_eq!(
        events[1],
        InputEvent::Button(MouseButton::Right, Press::Down)
    );
    assert!(events.contains(&InputEvent::Button(MouseButton::WheelDown, Press::Down)));
    assert_eq!(events.last(), Some(&InputEvent::Text("olá".into())));
}

#[tokio::test]
async fn bad_input_is_answered_with_an_error_and_the_connection_stays() {
    let daemon = Daemon::start(800, 600).await;
    let mut client = daemon.connect().await;
    // The view and the first frame, so the replies below are all errors.
    next_frame(&mut client).await;
    let rejected = [
        json!({"type": "click", "x": 800, "y": 10, "button": "left", "count": 1}),
        json!({"type": "click", "x": 10, "y": 10, "button": "left", "count": 9}),
        json!({"type": "move", "x": -1, "y": 0}),
        json!({"type": "key", "keys": "ctrl+nokey"}),
        json!({"type": "text", "text": "a".repeat(5001)}),
        json!({"type": "scroll", "x": 1, "y": 1, "direction": "up", "amount": 0}),
    ];
    for message in rejected {
        send(&mut client, message.clone()).await;
        let reply = next_json(&mut client).await;
        assert!(
            matches!(reply, ServerMessage::Error { .. }),
            "{message}: {reply:?}"
        );
    }
    assert_eq!(daemon.desktop.events(), []);
    send_and_settle(&mut client, json!({"type": "move", "x": 5, "y": 5})).await;
    assert_eq!(
        daemon.desktop.events(),
        [InputEvent::Move(Point::new(5, 5))]
    );
}
