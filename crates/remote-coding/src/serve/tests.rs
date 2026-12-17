//! The daemon end to end: a real server on a loopback port, the fake
//! desktop behind it, a private data directory with a TOTP secret, and a
//! WebSocket client playing the signed-in phone.

use std::{fmt::Write as _, fs, os::unix::fs::PermissionsExt as _, sync::Arc, time::Duration};

use desktop::{
    MouseButton, Point, Rect, Size,
    fake::{FakeDesktop, InputEvent},
    input::Press,
};
use futures_util::{SinkExt as _, StreamExt as _};
use protocol::{ChatEvent, ChatMode, ClaudeActivity, EndReason, ServerMessage};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, client::IntoClientRequest as _, http::HeaderValue},
};

use super::{
    AllowedHosts, Desktop, Entrance, Gate, LOCAL_URL, Options, PairUrls, entrances, router,
};
use crate::auth::{
    self, Auth, DataDir, TOTP_FILE, TotpFile, TotpSecret,
    access::{AccessConfig, testing as access},
};
use protocol::{Way, WayIn};

type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// A running daemon on a free loopback port.
struct Daemon {
    port: u16,
    desktop: Arc<FakeDesktop>,
    auth: Arc<Auth>,
    /// The link to the PC's chat service, until [`Daemon::chat_service`]
    /// starts it.
    chat_link: Option<super::chat::Link>,
    /// The PWA directory served; deleted with the daemon.
    web: tempfile::TempDir,
    /// The data directory; deleted with the daemon.
    data: tempfile::TempDir,
    secret: TotpSecret,
    /// A signed-in session's cookie value, once [`Daemon::sign_in`] ran.
    session: Option<String>,
}

impl Daemon {
    /// A daemon with a phone signed in: what most tests need.
    async fn start(width: u32, height: u32) -> Self {
        let mut daemon = Self::bare(width, height, true).await;
        daemon.sign_in();
        daemon
    }

    /// A daemon on loopback (no Access) with no paired device, and a TOTP
    /// secret only if `totp`.
    async fn bare(width: u32, height: u32, totp: bool) -> Self {
        Self::build(
            width,
            height,
            totp,
            Gate::open(AllowedHosts::loopback_and(&[])),
            None,
        )
        .await
    }

    /// A signed-in daemon as behind the tunnel: only `remote.example`, only
    /// with an Access token, offering the local way in.
    async fn behind_access() -> Self {
        let mut daemon = Self::behind_access_signed_out().await;
        daemon.sign_in();
        daemon
    }

    /// [`Daemon::behind_access`] with no phone paired yet.
    async fn behind_access_signed_out() -> Self {
        Self::build(
            320,
            240,
            true,
            Gate::access(AllowedHosts::only(TUNNEL_HOST), access::verifier()),
            Some(WayIn {
                kind: Way::Local,
                url: LOCAL_URL.into(),
            }),
        )
        .await
    }

    async fn build(
        width: u32,
        height: u32,
        totp: bool,
        gate: Gate,
        other_way: Option<WayIn>,
    ) -> Self {
        let desktop = Arc::new(FakeDesktop::new(Rect::new(
            Point::new(0, 0),
            Size::new(width, height).unwrap(),
        )));
        let web = tempfile::tempdir().unwrap();
        fs::write(
            web.path().join("index.html"),
            "<!doctype html><title>pwa</title>",
        )
        .unwrap();
        let data = tempfile::tempdir().unwrap();
        fs::set_permissions(data.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let dir = DataDir::open(data.path()).unwrap();
        let secret = TotpSecret::generate().unwrap();
        if totp {
            dir.write_json(
                TOTP_FILE,
                &TotpFile {
                    secret: secret.to_base32(),
                    confirmed: true,
                },
            )
            .unwrap();
        }
        let (chat, chat_link) = super::chat::ChatHub::new(dir.file(super::chat::SOCKET));
        let auth = Arc::new(Auth::open(dir, true).unwrap());
        let app = router(
            Desktop {
                screen: desktop.clone(),
                input: desktop.clone(),
            },
            Arc::clone(&auth),
            chat,
            web.path().to_owned(),
            gate,
            other_way,
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            port,
            desktop,
            auth,
            chat_link: Some(chat_link),
            web,
            data,
            secret,
            session: None,
        }
    }

    /// A fake PC chat service on the daemon's socket, and the daemon's link
    /// to it started.
    async fn chat_service(&mut self) -> FakeChatService {
        let listener =
            tokio::net::UnixListener::bind(self.data.path().join(super::chat::SOCKET)).unwrap();
        self.start_chat_link();
        let (stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .expect("the daemon connects to the chat service")
            .unwrap();
        let (reader, writer) = stream.into_split();
        FakeChatService {
            lines: tokio::io::BufReader::new(reader).lines(),
            writer,
            _listener: listener,
        }
    }

    /// Starts the link to the chat service (none listening, unless
    /// [`Daemon::chat_service`] set one up).
    fn start_chat_link(&mut self) {
        if let Some(link) = self.chat_link.take() {
            tokio::spawn(link.run());
        }
    }

    /// The TOTP code for now.
    fn code(&self) -> String {
        format!(
            "{:06}",
            self.secret.code(auth::now() / auth::TOTP_STEP_SECONDS)
        )
    }

    /// Pairs a phone and signs it in, straight through [`Auth`].
    fn sign_in(&mut self) {
        let now = auth::now();
        let (code, _) = self.auth.start_pairing("test", now).unwrap();
        let (device, _) = self.auth.pair(code.as_str(), now).unwrap();
        let (session, _) = self
            .auth
            .login(Some(device.as_str()), &self.code(), now)
            .unwrap();
        self.session = Some(session.as_str().to_owned());
    }

    fn origin(&self) -> String {
        format!("http://localhost:{}", self.port)
    }

    fn host(&self) -> String {
        format!("localhost:{}", self.port)
    }

    /// A WebSocket handshake with the given `Origin` and session cookie.
    async fn handshake(
        &self,
        origin: Option<&str>,
        session: Option<&str>,
    ) -> Result<Client, String> {
        let mut request = format!("ws://localhost:{}/ws", self.port)
            .into_client_request()
            .unwrap();
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert("Origin", HeaderValue::from_str(origin).unwrap());
        }
        if let Some(session) = session {
            request.headers_mut().insert(
                "Cookie",
                HeaderValue::from_str(&format!("rc_session={session}")).unwrap(),
            );
        }
        connect_async(request)
            .await
            .map(|(client, _)| client)
            .map_err(|error| error.to_string())
    }

    /// A handshake with the signed-in session and the given `Origin`.
    async fn connect_from(&self, origin: Option<&str>) -> Result<Client, String> {
        self.handshake(origin, self.session.as_deref()).await
    }

    async fn connect(&self) -> Client {
        self.connect_from(Some(&self.origin())).await.unwrap()
    }

    /// A raw HTTP/1.1 GET with the given `Host`, returning the response head
    /// and body as text.
    async fn get(&self, path: &str, host: &str) -> String {
        self.http("GET", path, host, &[], "").await
    }

    /// A raw HTTP/1.1 request, returning the response head and body as text.
    async fn http(
        &self,
        method: &str,
        path: &str,
        host: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        let mut request =
            format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
        for (name, value) in headers {
            write!(request, "{name}: {value}\r\n").unwrap();
        }
        if !body.is_empty() {
            write!(
                request,
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            )
            .unwrap();
        }
        request.push_str("\r\n");
        request.push_str(body);
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }

    /// A same-origin API call, as the PWA makes it, with these cookies.
    async fn api(&self, method: &str, path: &str, cookies: &str, body: &str) -> String {
        let origin = self.origin();
        let mut headers = vec![("Origin", origin.as_str())];
        if !cookies.is_empty() {
            headers.push(("Cookie", cookies));
        }
        self.http(method, path, &self.host(), &headers, body).await
    }
}

/// The value a response sets for cookie `name`.
fn set_cookie(response: &str, name: &str) -> Option<String> {
    response.lines().find_map(|line| {
        let value = line
            .strip_prefix("set-cookie: ")
            .or_else(|| line.strip_prefix("Set-Cookie: "))?;
        let (pair, _) = value.split_once(';')?;
        let (key, value) = pair.split_once('=')?;
        (key == name).then(|| value.to_owned())
    })
}

/// The JSON body of a raw response.
fn body(response: &str) -> Value {
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    serde_json::from_str(body).unwrap_or(Value::Null)
}

/// The next message, or `None` if nothing comes within `wait`.
async fn next_within(client: &mut Client, wait: Duration) -> Option<Message> {
    match tokio::time::timeout(wait, client.next()).await {
        Ok(Some(Ok(message))) => Some(message),
        Ok(_) => panic!("the connection closed"),
        Err(_) => None,
    }
}

/// The next server JSON message, skipping frames and the control state
/// (sent at connect; [`next_control`] waits for it).
async fn next_json(client: &mut Client) -> ServerMessage {
    loop {
        match next_within(client, Duration::from_secs(5)).await {
            Some(Message::Text(text)) => match serde_json::from_str(&text).unwrap() {
                ServerMessage::Control { .. } => {}
                message => return message,
            },
            Some(_) => {}
            None => panic!("no JSON message within 5 s"),
        }
    }
}

/// The next control state the server announces.
async fn next_control(client: &mut Client) -> bool {
    loop {
        match next_within(client, Duration::from_secs(5)).await {
            Some(Message::Text(text)) => {
                if let ServerMessage::Control { allowed } = serde_json::from_str(&text).unwrap() {
                    return allowed;
                }
            }
            Some(_) => {}
            None => panic!("no control message within 5 s"),
        }
    }
}

/// The next activity message, skipping frames and other messages.
async fn next_activity(client: &mut Client) -> ClaudeActivity {
    loop {
        match next_within(client, Duration::from_secs(5)).await {
            Some(Message::Text(text)) => {
                if let ServerMessage::Activity { activity } = serde_json::from_str(&text).unwrap() {
                    return activity;
                }
            }
            Some(_) => {}
            None => panic!("no activity message within 5 s"),
        }
    }
}

/// The PC's chat service, as the daemon sees it: lines in, lines out.
struct FakeChatService {
    lines: tokio::io::Lines<tokio::io::BufReader<tokio::net::unix::OwnedReadHalf>>,
    writer: tokio::net::unix::OwnedWriteHalf,
    _listener: tokio::net::UnixListener,
}

impl FakeChatService {
    /// The next command from the daemon.
    async fn command(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(5), self.lines.next_line())
            .await
            .expect("a command within 5 s")
            .unwrap()
            .expect("the daemon is still connected");
        serde_json::from_str(&line).unwrap()
    }

    /// Sends an event, for one connection or (`to` null) for every phone.
    async fn event(&mut self, to: Option<u64>, event: Value) {
        let mut line = json!({ "to": to, "event": event }).to_string();
        line.push('\n');
        self.writer.write_all(line.as_bytes()).await.unwrap();
    }
}

/// The next chat event, skipping frames and other messages.
async fn next_chat(client: &mut Client) -> ChatEvent {
    loop {
        match next_within(client, Duration::from_secs(5)).await {
            Some(Message::Text(text)) => {
                if let ServerMessage::Chat { event } = serde_json::from_str(&text).unwrap() {
                    return event;
                }
            }
            Some(_) => {}
            None => panic!("no chat event within 5 s"),
        }
    }
}

/// The reason the server gives when it ends the connection, which it must
/// then close.
async fn ending(client: &mut Client) -> EndReason {
    let reason = loop {
        match tokio::time::timeout(Duration::from_secs(5), client.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                if let ServerMessage::Ended { reason } = serde_json::from_str(&text).unwrap() {
                    break reason;
                }
            }
            Ok(Some(Ok(_))) => {}
            other => panic!("closed without saying why: {other:?}"),
        }
    };
    loop {
        match tokio::time::timeout(Duration::from_secs(5), client.next()).await {
            Ok(Some(Ok(Message::Close(_)) | Err(_)) | None) => return reason,
            Ok(Some(Ok(_))) => {}
            Err(elapsed) => panic!("the server did not close after ending the session: {elapsed}"),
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
    fs::create_dir(&assets).unwrap();
    fs::write(assets.join("index-abc123.js"), "export {};").unwrap();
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
    next_control(&mut client).await;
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

#[tokio::test]
async fn the_stream_needs_a_valid_session() {
    let daemon = Daemon::start(320, 240).await;
    let origin = daemon.origin();
    for session in [None, Some("made-up-token")] {
        let error = daemon.handshake(Some(&origin), session).await.unwrap_err();
        assert!(error.contains("401"), "{session:?}: {error}");
    }
}

#[tokio::test]
async fn a_phone_pairs_and_signs_in_over_the_api() {
    let daemon = Daemon::bare(320, 240, true).await;
    let state = |response: &str| body(response)["state"].clone();
    assert_eq!(
        state(&daemon.api("GET", "/api/session", "", "").await),
        "unpaired"
    );

    let (code, _) = daemon.auth.start_pairing("pixel", auth::now()).unwrap();
    let paired = daemon
        .api(
            "POST",
            "/api/pair",
            "",
            &json!({ "code": code.as_str() }).to_string(),
        )
        .await;
    assert!(paired.starts_with("HTTP/1.1 204"), "{paired}");
    let cookie_line = paired
        .lines()
        .find(|line| line.to_lowercase().starts_with("set-cookie: rc_device="))
        .unwrap();
    for attribute in ["HttpOnly", "Secure", "SameSite=Strict", "Path=/api"] {
        assert!(cookie_line.contains(attribute), "{cookie_line}");
    }
    let device = set_cookie(&paired, "rc_device").unwrap();
    let device_cookie = format!("rc_device={device}");
    assert_eq!(
        state(&daemon.api("GET", "/api/session", &device_cookie, "").await),
        "sign_in"
    );

    let wrong = daemon
        .api("POST", "/api/login", &device_cookie, r#"{"code":"abcdef"}"#)
        .await;
    assert!(wrong.starts_with("HTTP/1.1 401"), "{wrong}");
    assert_eq!(body(&wrong)["error"], "bad_code");

    let login = daemon
        .api(
            "POST",
            "/api/login",
            &device_cookie,
            &json!({ "code": daemon.code() }).to_string(),
        )
        .await;
    assert!(login.starts_with("HTTP/1.1 204"), "{login}");
    let session = set_cookie(&login, "rc_session").unwrap();
    let both = format!("{device_cookie}; rc_session={session}");
    assert_eq!(
        state(&daemon.api("GET", "/api/session", &both, "").await),
        "ready"
    );
    let mut client = daemon
        .handshake(Some(&daemon.origin()), Some(&session))
        .await
        .unwrap();
    next_frame(&mut client).await;
}

#[tokio::test]
async fn without_a_totp_secret_the_phone_is_told_to_set_it_up() {
    let daemon = Daemon::bare(320, 240, false).await;
    let (code, _) = daemon.auth.start_pairing("pixel", auth::now()).unwrap();
    let paired = daemon
        .api(
            "POST",
            "/api/pair",
            "",
            &json!({ "code": code.as_str() }).to_string(),
        )
        .await;
    let device_cookie = format!("rc_device={}", set_cookie(&paired, "rc_device").unwrap());
    let status = daemon.api("GET", "/api/session", &device_cookie, "").await;
    assert_eq!(body(&status)["state"], "totp_missing");
    let login = daemon
        .api("POST", "/api/login", &device_cookie, r#"{"code":"123456"}"#)
        .await;
    assert!(login.starts_with("HTTP/1.1 409"), "{login}");
    assert_eq!(body(&login)["error"], "totp_missing");
}

#[tokio::test]
async fn bad_pairing_codes_and_unpaired_logins_are_refused_then_locked_out() {
    let daemon = Daemon::bare(320, 240, true).await;
    let pair = daemon
        .api("POST", "/api/pair", "", r#"{"code":"guess"}"#)
        .await;
    assert!(pair.starts_with("HTTP/1.1 401"), "{pair}");
    assert_eq!(body(&pair)["error"], "bad_code");
    let login = daemon
        .api(
            "POST",
            "/api/login",
            "rc_device=stolen",
            r#"{"code":"123456"}"#,
        )
        .await;
    assert!(login.starts_with("HTTP/1.1 401"), "{login}");
    assert_eq!(body(&login)["error"], "unpaired");
    for _ in 2..auth::MAX_FAILURES {
        daemon
            .api("POST", "/api/pair", "", r#"{"code":"guess"}"#)
            .await;
    }
    let locked = daemon
        .api("POST", "/api/pair", "", r#"{"code":"guess"}"#)
        .await;
    assert!(locked.starts_with("HTTP/1.1 429"), "{locked}");
    assert_eq!(body(&locked)["error"], "locked");
    assert!(body(&locked)["locked_seconds"].as_u64().unwrap() > 0);
    let status = daemon.api("GET", "/api/session", "", "").await;
    assert!(body(&status)["locked_seconds"].as_u64().unwrap() > 0);
}

#[tokio::test]
async fn the_api_refuses_other_origins() {
    let daemon = Daemon::bare(320, 240, true).await;
    let (code, _) = daemon.auth.start_pairing("pixel", auth::now()).unwrap();
    let host = daemon.host();
    let response = daemon
        .http(
            "POST",
            "/api/pair",
            &host,
            &[("Origin", "https://evil.example")],
            &json!({ "code": code.as_str() }).to_string(),
        )
        .await;
    assert!(response.starts_with("HTTP/1.1 403"), "{response}");
    assert_eq!(daemon.auth.devices(), []);
}

#[tokio::test]
async fn revoking_the_device_ends_its_stream_at_once() {
    let daemon = Daemon::start(320, 240).await;
    let mut client = daemon.connect().await;
    next_frame(&mut client).await;
    let id = daemon.auth.devices()[0].id.clone();
    daemon.auth.revoke(&id).unwrap();
    assert_eq!(ending(&mut client).await, EndReason::Revoked);
    let error = daemon
        .connect_from(Some(&daemon.origin()))
        .await
        .unwrap_err();
    assert!(error.contains("401"), "{error}");
}

#[tokio::test]
async fn signing_out_ends_the_stream_and_the_session() {
    let daemon = Daemon::start(320, 240).await;
    let mut client = daemon.connect().await;
    next_frame(&mut client).await;
    let session = daemon.session.clone().unwrap();
    let response = daemon
        .api("POST", "/api/logout", &format!("rc_session={session}"), "")
        .await;
    assert!(response.starts_with("HTTP/1.1 204"), "{response}");
    assert_eq!(set_cookie(&response, "rc_session").as_deref(), Some(""));
    assert_eq!(ending(&mut client).await, EndReason::LoggedOut);
    let error = daemon
        .connect_from(Some(&daemon.origin()))
        .await
        .unwrap_err();
    assert!(error.contains("401"), "{error}");
}

fn opened() -> ChatEvent {
    ChatEvent::Opened {
        cwd: "/home/me/p".into(),
        mode: ChatMode::Ask,
    }
}

#[tokio::test]
async fn chat_commands_reach_the_service_and_its_events_every_phone() {
    let mut daemon = Daemon::start(320, 240).await;
    let mut service = daemon.chat_service().await;
    let mut phone = daemon.connect().await;
    let mut other = daemon.connect().await;
    send(
        &mut phone,
        json!({"type": "chat", "command": {"op": "send", "text": "oi, Claude"}}),
    )
    .await;
    let command = service.command().await;
    assert_eq!(
        command["command"],
        json!({"op": "send", "text": "oi, Claude"})
    );
    let from = command["from"].as_u64().unwrap();

    service
        .event(
            None,
            json!({"kind": "opened", "cwd": "/home/me/p", "mode": "ask"}),
        )
        .await;
    service
        .event(
            Some(from),
            json!({"kind": "dirs", "path": "/home/me", "parent": null, "dirs": ["p"]}),
        )
        .await;
    service
        .event(None, json!({"kind": "text", "text": "Olá"}))
        .await;
    assert_eq!(next_chat(&mut phone).await, opened());
    assert!(matches!(
        next_chat(&mut phone).await,
        ChatEvent::Dirs { .. }
    ));
    assert_eq!(
        next_chat(&mut phone).await,
        ChatEvent::Text {
            text: "Olá".into()
        }
    );
    assert_eq!(next_chat(&mut other).await, opened());
    assert_eq!(
        next_chat(&mut other).await,
        ChatEvent::Text {
            text: "Olá".into()
        },
        "an answer to one phone goes to that phone only"
    );

    // A phone that comes now sees the chat so far, its text joined.
    service
        .event(None, json!({"kind": "text", "text": "!"}))
        .await;
    next_chat(&mut phone).await;
    let mut late = daemon.connect().await;
    assert_eq!(next_chat(&mut late).await, opened());
    assert_eq!(
        next_chat(&mut late).await,
        ChatEvent::Text {
            text: "Olá!".into()
        }
    );
    let log = fs::read_to_string(daemon.data.path().join("audit.jsonl")).unwrap();
    assert!(
        log.contains(r#""op":"send""#) && !log.contains("oi, Claude"),
        "{log}"
    );
}

#[tokio::test]
async fn chat_commands_are_refused_viewing_only_or_malformed() {
    let mut daemon = Daemon::start(320, 240).await;
    let mut service = daemon.chat_service().await;
    let mut phone = daemon.connect().await;
    assert!(next_control(&mut phone).await);
    send(
        &mut phone,
        json!({"type": "chat", "command": {"op": "send", "text": "   "}}),
    )
    .await;
    let ServerMessage::Error { message } = next_json(&mut phone).await else {
        panic!("an empty message is refused");
    };
    assert!(message.contains("vazia"), "{message}");
    daemon.auth.set_control(false);
    assert!(!next_control(&mut phone).await);
    send(
        &mut phone,
        json!({"type": "chat", "command": {"op": "open", "cwd": "/home/me", "mode": "auto", "resume": null}}),
    )
    .await;
    let ServerMessage::Error { message } = next_json(&mut phone).await else {
        panic!("chat with control off is refused");
    };
    assert!(message.contains("switched off"), "{message}");
    daemon.auth.set_control(true);
    assert!(next_control(&mut phone).await);
    send(
        &mut phone,
        json!({"type": "chat", "command": {"op": "interrupt"}}),
    )
    .await;
    assert_eq!(
        service.command().await["command"],
        json!({"op": "interrupt"}),
        "only the command allowed reached the service"
    );
}

#[tokio::test]
async fn without_the_service_the_phone_is_told_how_to_start_it() {
    let mut daemon = Daemon::start(320, 240).await;
    daemon.start_chat_link();
    let mut phone = daemon.connect().await;
    send(
        &mut phone,
        json!({"type": "chat", "command": {"op": "list_dirs", "path": null}}),
    )
    .await;
    let ChatEvent::Error { message } = next_chat(&mut phone).await else {
        panic!("not an error");
    };
    assert!(message.contains("make online"), "{message}");
}

#[tokio::test]
async fn without_the_service_whisper_is_only_unavailable() {
    let mut daemon = Daemon::start(320, 240).await;
    daemon.start_chat_link();
    let mut phone = daemon.connect().await;
    send(
        &mut phone,
        json!({"type": "chat", "command": {"op": "voice_status"}}),
    )
    .await;
    let ChatEvent::Voice { whisper, detail } = next_chat(&mut phone).await else {
        panic!("not a voice status");
    };
    assert!(!whisper);
    assert!(detail.contains("make online"), "{detail}");
}

#[tokio::test]
async fn a_recording_larger_than_any_text_reaches_the_service() {
    let mut daemon = Daemon::start(320, 240).await;
    let mut service = daemon.chat_service().await;
    let mut phone = daemon.connect().await;
    let audio = "A".repeat(200_000);
    send(
        &mut phone,
        json!({"type": "chat", "command": {"op": "transcribe", "audio": audio, "mime": "audio/webm"}}),
    )
    .await;
    let command = service.command().await;
    assert_eq!(command["command"]["op"], "transcribe");
    assert_eq!(
        command["command"]["audio"].as_str().map(str::len),
        Some(200_000)
    );
}

#[tokio::test]
async fn a_chat_ends_when_the_service_stops() {
    let mut daemon = Daemon::start(320, 240).await;
    let mut service = daemon.chat_service().await;
    let mut phone = daemon.connect().await;
    service
        .event(
            None,
            json!({"kind": "opened", "cwd": "/home/me/p", "mode": "ask"}),
        )
        .await;
    assert_eq!(next_chat(&mut phone).await, opened());
    drop(service);
    let ChatEvent::Closed { reason } = next_chat(&mut phone).await else {
        panic!("not closed");
    };
    assert!(reason.is_some_and(|reason| reason.contains("parou")));
}

#[tokio::test]
async fn phones_see_what_claude_does() {
    let daemon = Daemon::start(320, 240).await;
    let activity = |running| ClaudeActivity {
        tool: "paste".into(),
        detail: Some("12".into()),
        running,
    };
    let mut early = daemon.connect().await;
    daemon.auth.set_activity(activity(true));
    assert_eq!(next_activity(&mut early).await, activity(true));
    let mut late = daemon.connect().await;
    assert_eq!(
        next_activity(&mut late).await,
        activity(true),
        "a phone that comes while a tool runs is told"
    );
    daemon.auth.set_activity(activity(false));
    assert_eq!(next_activity(&mut early).await, activity(false));
    assert_eq!(next_activity(&mut late).await, activity(false));
}

#[tokio::test]
async fn a_tool_that_ended_before_the_phone_came_is_not_shown() {
    let daemon = Daemon::start(320, 240).await;
    daemon.auth.set_activity(ClaudeActivity {
        tool: "click".into(),
        detail: None,
        running: false,
    });
    let mut client = daemon.connect().await;
    loop {
        match next_within(&mut client, Duration::from_millis(500)).await {
            Some(Message::Text(text)) => assert!(
                !matches!(
                    serde_json::from_str(&text).unwrap(),
                    ServerMessage::Activity { .. }
                ),
                "{text}"
            ),
            Some(_) => {}
            None => break,
        }
    }
}

#[tokio::test]
async fn with_control_off_input_is_refused_and_viewing_goes_on() {
    let daemon = Daemon::start(320, 240).await;
    let mut client = daemon.connect().await;
    assert!(next_control(&mut client).await, "control starts on");
    daemon.auth.set_control(false);
    assert!(!next_control(&mut client).await);
    send(&mut client, json!({"type": "move", "x": 5, "y": 5})).await;
    let ServerMessage::Error { message } = next_json(&mut client).await else {
        panic!("input with control off is answered with an error");
    };
    assert!(message.contains("switched off"), "{message}");
    assert_eq!(daemon.desktop.events(), []);
    daemon.desktop.change_screen();
    next_frame(&mut client).await;
    daemon.auth.set_control(true);
    assert!(next_control(&mut client).await);
    send_and_settle(&mut client, json!({"type": "move", "x": 5, "y": 5})).await;
    assert_eq!(
        daemon.desktop.events(),
        [InputEvent::Move(Point::new(5, 5))]
    );
}

#[tokio::test]
async fn input_is_audited_without_the_typed_text() {
    let daemon = Daemon::start(320, 240).await;
    let mut client = daemon.connect().await;
    send_and_settle(&mut client, json!({"type": "text", "text": "s3cret-pass"})).await;
    let log = fs::read_to_string(daemon.data.path().join("audit.jsonl")).unwrap();
    assert!(!log.contains("s3cret-pass"), "{log}");
    let input = log
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|event| event["event"] == "input")
        .unwrap();
    assert_eq!(input["kind"], "text");
    assert_eq!(input["chars"], 11);
    assert!(log.contains("\"connected\""));
}

#[tokio::test]
async fn a_drag_presses_moves_and_releases_and_audits_only_its_ends() {
    let daemon = Daemon::start(320, 240).await;
    let mut client = daemon.connect().await;
    for message in [
        json!({"type": "press", "x": 10, "y": 20, "button": "left"}),
        json!({"type": "move", "x": 50, "y": 60}),
        json!({"type": "move", "x": 90, "y": 100}),
        json!({"type": "release", "x": 100, "y": 110, "button": "left"}),
    ] {
        send_and_settle(&mut client, message).await;
    }
    assert_eq!(
        daemon.desktop.events(),
        [
            InputEvent::Move(Point::new(10, 20)),
            InputEvent::Button(MouseButton::Left, Press::Down),
            InputEvent::Move(Point::new(50, 60)),
            InputEvent::Move(Point::new(90, 100)),
            InputEvent::Move(Point::new(100, 110)),
            InputEvent::Button(MouseButton::Left, Press::Up),
        ]
    );
    let log = fs::read_to_string(daemon.data.path().join("audit.jsonl")).unwrap();
    let kinds: Vec<String> = log
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|event| event["event"] == "input")
        .map(|event| event["kind"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(kinds, ["press", "release"]);
}

/// Waits until the fake desktop has recorded `event` last.
async fn last_event_becomes(daemon: &Daemon, event: InputEvent) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while daemon.desktop.events().last() != Some(&event) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("never got {event:?}: {:?}", daemon.desktop.events()));
}

#[tokio::test]
async fn a_button_left_down_is_released_when_the_phone_goes_away() {
    let daemon = Daemon::start(320, 240).await;
    let mut client = daemon.connect().await;
    send_and_settle(
        &mut client,
        json!({"type": "press", "x": 10, "y": 20, "button": "left"}),
    )
    .await;
    drop(client);
    last_event_becomes(&daemon, InputEvent::Button(MouseButton::Left, Press::Up)).await;
}

#[tokio::test]
async fn a_button_left_down_is_released_when_control_is_switched_off() {
    let daemon = Daemon::start(320, 240).await;
    let mut client = daemon.connect().await;
    assert!(next_control(&mut client).await);
    send_and_settle(
        &mut client,
        json!({"type": "press", "x": 10, "y": 20, "button": "right"}),
    )
    .await;
    daemon.auth.set_control(false);
    assert!(!next_control(&mut client).await);
    last_event_becomes(&daemon, InputEvent::Button(MouseButton::Right, Press::Up)).await;
    // The release is not repeated when the connection ends.
    drop(client);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let ups = daemon
        .desktop
        .events()
        .iter()
        .filter(|event| matches!(event, InputEvent::Button(_, Press::Up)))
        .count();
    assert_eq!(ups, 1);
}

/// The public host name of [`Daemon::behind_access`].
const TUNNEL_HOST: &str = "remote.example";

/// The status line of a raw response.
fn status_line(response: &str) -> &str {
    response.lines().next().unwrap_or_default()
}

#[tokio::test]
async fn behind_the_tunnel_every_request_needs_an_access_token() {
    let daemon = Daemon::behind_access().await;
    let origin = format!("https://{TUNNEL_HOST}");
    let token = access::token();
    let forged = access::sign_as(&access::ATTACKER, "trusted-kid", &access::claims());
    for path in ["/", "/api/session", "/ws"] {
        for (what, headers) in [
            ("no token", vec![("Origin", origin.as_str())]),
            (
                "forged token",
                vec![
                    ("Origin", origin.as_str()),
                    ("Cf-Access-Jwt-Assertion", forged.as_str()),
                ],
            ),
        ] {
            let response = daemon.http("GET", path, TUNNEL_HOST, &headers, "").await;
            assert!(
                status_line(&response).contains("403"),
                "{path}, {what}: {response}"
            );
        }
    }
    let headers = [("Cf-Access-Jwt-Assertion", token.as_str())];
    let page = daemon.http("GET", "/", TUNNEL_HOST, &headers, "").await;
    assert!(status_line(&page).contains("200"), "{page}");
    // A valid token does not make other host names acceptable.
    for host in ["localhost:8084", "evil.example"] {
        let response = daemon.http("GET", "/", host, &headers, "").await;
        assert!(status_line(&response).contains("403"), "{host}: {response}");
    }
}

#[tokio::test]
async fn behind_the_tunnel_a_signed_in_phone_streams_and_is_offered_the_local_way() {
    let daemon = Daemon::behind_access().await;
    let token = access::token();
    let status = daemon
        .http(
            "GET",
            "/api/session",
            TUNNEL_HOST,
            &[("Cf-Access-Jwt-Assertion", token.as_str())],
            "",
        )
        .await;
    let status = body(&status);
    assert_eq!(
        status["other_way"],
        json!({"kind": "local", "url": "http://localhost:8084"})
    );
    let mut request = format!("ws://127.0.0.1:{}/ws", daemon.port)
        .into_client_request()
        .unwrap();
    let headers = request.headers_mut();
    headers.insert("Host", HeaderValue::from_static(TUNNEL_HOST));
    headers.insert("Origin", HeaderValue::from_static("https://remote.example"));
    headers.insert(
        "Cf-Access-Jwt-Assertion",
        HeaderValue::from_str(&token).unwrap(),
    );
    headers.insert(
        "Cookie",
        HeaderValue::from_str(&format!("rc_session={}", daemon.session.clone().unwrap())).unwrap(),
    );
    let (mut client, _) = connect_async(request).await.unwrap();
    assert!(next_control(&mut client).await);
}

#[tokio::test]
async fn sign_ins_through_the_tunnel_audit_who_access_let_through() {
    let daemon = Daemon::behind_access_signed_out().await;
    let now = auth::now();
    let (code, _) = daemon.auth.start_pairing("pixel", now).unwrap();
    let (device, _) = daemon.auth.pair(code.as_str(), now).unwrap();
    let token = access::token();
    let cookie = format!("rc_device={}", device.as_str());
    let response = daemon
        .http(
            "POST",
            "/api/login",
            TUNNEL_HOST,
            &[
                ("Origin", "https://remote.example"),
                ("Cf-Access-Jwt-Assertion", token.as_str()),
                ("Cookie", cookie.as_str()),
            ],
            &format!(r#"{{"code":"{}"}}"#, daemon.code()),
        )
        .await;
    assert!(status_line(&response).contains("204"), "{response}");
    let log = fs::read_to_string(daemon.data.path().join("audit.jsonl")).unwrap();
    let event = log
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|event| event["event"] == "access_login")
        .unwrap();
    assert_eq!(event["email"], "me@example.com");
}

#[tokio::test]
async fn the_local_socket_serves_loopback_names_only_and_offers_the_domain() {
    let data = tempfile::tempdir().unwrap();
    fs::set_permissions(data.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let dir = DataDir::open(data.path()).unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "pwa").unwrap();
    let desktop = Arc::new(FakeDesktop::new(Rect::new(
        Point::new(0, 0),
        Size::new(320, 240).unwrap(),
    )));
    let app = router(
        Desktop {
            screen: desktop.clone(),
            input: desktop,
        },
        Arc::new(Auth::open(dir.clone(), true).unwrap()),
        super::chat::ChatHub::new(dir.file(super::chat::SOCKET)).0,
        web.path().to_owned(),
        Gate::open(AllowedHosts::loopback_and(&[])),
        Some(WayIn {
            kind: Way::Domain,
            url: "https://remote.example".into(),
        }),
    );
    let listener = dir.bind_socket(super::LOCAL_SOCKET).unwrap();
    let path = dir.file(super::LOCAL_SOCKET);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let get = |host: &'static str| {
        let path = path.clone();
        async move {
            let mut stream = tokio::net::UnixStream::connect(path).await.unwrap();
            let request =
                format!("GET /api/session HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).await.unwrap();
            response
        }
    };
    let response = get("localhost:8084").await;
    let status = body(&response);
    assert_eq!(status["other_way"]["kind"], "domain");
    assert!(status_line(&get("remote.example").await).contains("403"));
}

fn options(listen: Option<&str>, local_socket: bool, access: bool, public_url: &str) -> Options {
    Options {
        listen: listen.map(|listen| listen.parse().unwrap()),
        local_socket,
        web_dir: "web/dist".into(),
        public_url: public_url.into(),
        access: access.then(|| AccessConfig::new(access::TEAM, access::AUDIENCE).unwrap()),
    }
}

#[test]
fn tcp_beyond_loopback_is_refused_without_access() {
    for listen in ["0.0.0.0:8084", "172.18.0.5:8084", "[::]:8084"] {
        let error =
            entrances(&options(Some(listen), true, false, "http://localhost:8084")).unwrap_err();
        assert!(error.contains("Cloudflare Access"), "{listen}: {error}");
    }
    assert!(
        entrances(&options(None, false, false, "")).is_err(),
        "nothing to listen on"
    );
}

#[test]
fn behind_access_the_public_url_must_be_a_bare_https_host() {
    for url in [
        "http://remote.example",
        "https://",
        "https://remote.example/path",
        "https://user@remote.example",
        "remote.example",
    ] {
        assert!(
            entrances(&options(Some("0.0.0.0:8084"), false, true, url)).is_err(),
            "{url}"
        );
    }
}

#[test]
fn the_ways_in_and_where_each_pairs() {
    let both = options(Some("0.0.0.0:8084"), true, true, "https://Remote.Example/");
    let ways = entrances(&both).unwrap();
    assert_eq!(
        ways,
        [
            Entrance::Tunnel {
                listen: "0.0.0.0:8084".parse().unwrap(),
                host: "remote.example".into(),
                access: AccessConfig::new(access::TEAM, access::AUDIENCE).unwrap(),
            },
            Entrance::Local,
        ]
    );
    assert_eq!(
        PairUrls::of(&ways, &both.public_url),
        PairUrls {
            remote: Some("https://Remote.Example".into()),
            local: Some(LOCAL_URL.into()),
        }
    );
    let development = options(
        Some("127.0.0.1:8084"),
        false,
        false,
        "http://localhost:8084",
    );
    assert_eq!(
        entrances(&development).unwrap(),
        [Entrance::Loopback {
            listen: "127.0.0.1:8084".parse().unwrap()
        }]
    );
    let local_only = options(None, true, false, "");
    assert_eq!(entrances(&local_only).unwrap(), [Entrance::Local]);
    assert_eq!(PairUrls::of(&[Entrance::Local], "").remote, None);
}

#[tokio::test]
async fn a_still_screen_keeps_the_stream_alive_with_pings() {
    let daemon = Daemon::start(320, 240).await;
    let mut client = daemon.connect().await;
    next_frame(&mut client).await;
    let ping = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(Message::Ping(_)) = next_within(&mut client, Duration::from_secs(5)).await {
                return;
            }
        }
    })
    .await;
    assert!(ping.is_ok(), "no ping while the screen stood still");
}
