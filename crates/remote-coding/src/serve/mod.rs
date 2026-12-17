//! `remote-coding serve`: the screen daemon. Serves the PWA and, over one
//! WebSocket per phone, streams the screen as JPEG frames and takes direct
//! control (see the `protocol` crate for the messages).
//!
//! Each connection runs its own loop: capture, compare with the last
//! capture, and only if the screen changed scale, encode and send. Sending
//! is awaited before the next capture, so frames never pile up behind a
//! slow link: the phone always gets the newest screen (backpressure by
//! construction). Input is read by a separate task, so a tap is applied
//! while a frame is still on its way.
//!
//! Only a signed-in phone may open the stream (see [`crate::auth`] and
//! [`api`]); [`guard`] keeps web pages on the PC and other origins from
//! reaching it at all. A connection ends when its session is revoked,
//! signed out or expires; direct control can be switched off on the PC
//! while viewing goes on. The same WebSocket carries the chat with Claude
//! Code on the PC (see [`chat`]), which counts as control.
//!
//! The phone comes in one of two ways (an [`Entrance`] each): through the
//! domain (Cloudflare Access, the tunnel, nginx, then TCP on the Docker
//! network), where every request must carry Access's token; or locally,
//! through `adb reverse` into a unix socket in the data directory, which
//! nothing on the network can reach.

mod api;
pub(crate) mod chat;
mod control;
mod guard;
mod pacer;
#[cfg(test)]
mod tests;

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Router,
    extract::{
        Request, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse as _, Response},
    routing::{get, post},
};
use desktop::{Frame, ImageFormat, InputSink, ScaledView, ScreenSource, Size};
use futures_util::{SinkExt as _, StreamExt as _, stream::SplitSink};
use protocol::{ChatEvent, ClaudeActivity, ClientMessage, EndReason, ServerMessage, Way, WayIn};
use serde_json::json;
use tokio::sync::{broadcast, mpsc, watch};
use tower_http::services::ServeDir;

use crate::auth::{
    self, Auth, DataDir, SessionInfo,
    access::{AccessConfig, HttpKeys, Verifier},
};

use chat::ChatHub;
pub(crate) use guard::{AllowedHosts, Gate};
use pacer::Pacer;

/// The largest WebSocket message read from the phone: the longest
/// recording to transcribe, in base64 (far more than the longest text, at
/// four bytes a character), plus room for its JSON.
const MAX_MESSAGE_BYTES: usize = chat::MAX_AUDIO_BASE64 + 1024;

/// What the daemon needs from the desktop.
#[derive(Clone)]
pub(crate) struct Desktop {
    pub(crate) screen: Arc<dyn ScreenSource>,
    pub(crate) input: Arc<dyn InputSink>,
}

/// What every request handler shares.
#[derive(Clone)]
pub(crate) struct AppState {
    desktop: Desktop,
    auth: Arc<Auth>,
    /// The chat with Claude Code on the PC.
    chat: Arc<ChatHub>,
    /// The other way into the PC, offered by the PWA.
    other_way: Option<WayIn>,
}

/// How a connection wants its frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StreamConfig {
    max: Size,
    quality: u8,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            // Until the phone says, a size most phones show sharply.
            max: Size::at_least_one(1280, 1280),
            quality: 70,
        }
    }
}

impl StreamConfig {
    /// The configuration a `Configure` message asks for, within sane
    /// bounds: frames from 64 to 4096 pixels a side, quality 10 to 95
    /// (below, unreadable; above, huge for no visible gain).
    fn from_request(max_width: u32, max_height: u32, quality: u8) -> Self {
        let side = |value: u32| value.clamp(64, 4096);
        Self {
            max: Size::at_least_one(side(max_width), side(max_height)),
            quality: quality.clamp(10, 95),
        }
    }
}

/// Builds the routes of one way in: `/ws` for the stream and the chat, `/api/` for
/// signing in, the PWA's files from `web_dir` for everything else, with a
/// [`cache_policy`], all behind the [`guard`] with `gate`.
pub(crate) fn router(
    desktop: Desktop,
    auth: Arc<Auth>,
    chat: Arc<ChatHub>,
    web_dir: PathBuf,
    gate: Gate,
    other_way: Option<WayIn>,
) -> Router {
    Router::new()
        .route("/ws", get(upgrade))
        .route("/api/session", get(api::status))
        .route("/api/pair", post(api::pair))
        .route("/api/login", post(api::login))
        .route("/api/logout", post(api::logout))
        .with_state(AppState {
            desktop,
            auth,
            chat,
            other_way,
        })
        .fallback_service(ServeDir::new(web_dir))
        .layer(middleware::from_fn(cache_policy))
        .layer(middleware::from_fn_with_state(gate, guard::guard))
}

/// Where the PWA's hashed build files live: a new build has new names.
const ASSETS: &str = "/assets/";

/// Tells the browser how long it may keep what it got. Left to guess, it
/// keeps `index.html` for a while and keeps opening an old build after a
/// deploy. So everything is revalidated on each load (cheap: `ServeDir`
/// answers 304 when unchanged), except the hashed build files, which never
/// change under their name.
async fn cache_policy(request: Request, next: Next) -> Response {
    let immutable = request.uri().path().starts_with(ASSETS);
    let mut response = next.run(request).await;
    let policy = if immutable && response.status().is_success() {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(policy));
    response
}

/// Where the PWA is on the phone when it comes through `adb reverse`
/// (`adb reverse tcp:8084 localfilesystem:…/local.sock`).
pub(crate) const LOCAL_URL: &str = "http://localhost:8084";

/// The local socket's file name in the data directory.
pub(crate) const LOCAL_SOCKET: &str = "local.sock";

/// How `remote-coding serve` was asked to run.
pub(crate) struct Options {
    /// TCP address to listen on, if any.
    pub(crate) listen: Option<SocketAddr>,
    /// Whether to listen on the local socket too, for `adb reverse`.
    pub(crate) local_socket: bool,
    /// The built PWA.
    pub(crate) web_dir: PathBuf,
    /// The PWA's address through the domain (or on loopback, without
    /// Access), for pairing QR codes and the host the tunnel's requests
    /// name.
    pub(crate) public_url: String,
    /// The Access application that guards the TCP address.
    pub(crate) access: Option<AccessConfig>,
}

/// One way in, and what it demands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Entrance {
    /// TCP behind the tunnel: Access's token on every request, and only
    /// the public host name.
    Tunnel {
        /// Where to listen (the Docker network, in the container).
        listen: SocketAddr,
        /// The public host name.
        host: String,
        /// The Access application.
        access: AccessConfig,
    },
    /// TCP on loopback without Access: running outside the container.
    Loopback {
        /// Where to listen.
        listen: SocketAddr,
    },
    /// The unix socket in the data directory, for `adb reverse`.
    Local,
}

/// The ways in `options` ask for, and the URL each pairs phones at.
///
/// # Errors
///
/// When TCP would be reachable from outside the PC without Access (the
/// one way the daemon would be open to the network), the public URL does
/// not fit, or there is nothing to listen on.
pub(crate) fn entrances(options: &Options) -> Result<Vec<Entrance>, String> {
    let mut entrances = Vec::new();
    match (options.listen, &options.access) {
        (Some(listen), Some(access)) => {
            let host = options
                .public_url
                .strip_prefix("https://")
                .map(|rest| rest.trim_end_matches('/'))
                .filter(|host| !host.is_empty() && !host.contains(['/', '?', '#', '@']))
                .ok_or_else(|| {
                    format!(
                        "behind Cloudflare Access the public URL must be https://<host>, not {:?}",
                        options.public_url
                    )
                })?;
            entrances.push(Entrance::Tunnel {
                listen,
                host: host.to_ascii_lowercase(),
                access: access.clone(),
            });
        }
        (Some(listen), None) if listen.ip().is_loopback() => {
            entrances.push(Entrance::Loopback { listen });
        }
        (Some(listen), None) => {
            return Err(format!(
                "listening on {listen} needs Cloudflare Access (--access-team and \
                 --access-aud): only loopback may go without it"
            ));
        }
        (None, _) => {}
    }
    if options.local_socket {
        entrances.push(Entrance::Local);
    }
    if entrances.is_empty() {
        return Err("nothing to listen on: give --listen, --local-socket, or both".into());
    }
    Ok(entrances)
}

/// Where each way in pairs phones: the URLs pairing QR codes open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PairUrls {
    /// Through TCP (the domain, or loopback).
    pub(crate) remote: Option<String>,
    /// Through the local socket.
    pub(crate) local: Option<String>,
}

impl PairUrls {
    /// The URLs of `entrances`.
    pub(crate) fn of(entrances: &[Entrance], public_url: &str) -> Self {
        let mut urls = Self::default();
        for entrance in entrances {
            match entrance {
                Entrance::Tunnel { .. } | Entrance::Loopback { .. } => {
                    urls.remote = Some(public_url.trim_end_matches('/').to_owned());
                }
                Entrance::Local => urls.local = Some(LOCAL_URL.to_owned()),
            }
        }
        urls
    }
}

/// Starts the daemon against the X desktop in `$DISPLAY` and the data
/// directory, and serves until Ctrl+C or SIGTERM (`docker stop`).
///
/// # Errors
///
/// When the ways in are unsafe or unusable, the X server cannot be
/// reached, the data directory is unusable, another daemon runs, or an
/// address cannot be bound.
pub(crate) fn start(options: Options) -> Result<(), Box<dyn std::error::Error>> {
    let entrances = entrances(&options)?;
    let x11 = Arc::new(desktop::X11Desktop::connect()?);
    let desktop = Desktop {
        screen: x11.clone(),
        input: x11,
    };
    let dir = crate::commands::data_dir()?;
    // Control starts on (decided with the user); `control off` on the PC.
    let auth = Arc::new(Auth::open(dir.clone(), true)?);
    let urls = PairUrls::of(&entrances, &options.public_url);
    // Several threads: one phone's encoding must not stall another's input.
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async move {
            let admin = crate::admin::bind(&dir)?;
            tokio::spawn(crate::admin::serve(admin, Arc::clone(&auth), urls.clone()));
            let (chat, link) = ChatHub::new(dir.file(chat::SOCKET));
            tokio::spawn(link.run());
            run(
                desktop,
                auth,
                chat,
                &dir,
                &entrances,
                &urls,
                &options.web_dir,
            )
            .await
        })?;
    Ok(())
}

/// Serves every way in until Ctrl+C or SIGTERM.
///
/// # Errors
///
/// When an address cannot be bound or a server fails.
async fn run(
    desktop: Desktop,
    auth: Arc<Auth>,
    chat: Arc<ChatHub>,
    dir: &DataDir,
    entrances: &[Entrance],
    urls: &PairUrls,
    web_dir: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut servers = tokio::task::JoinSet::new();
    for entrance in entrances {
        let app = |gate, other_way| {
            router(
                desktop.clone(),
                Arc::clone(&auth),
                Arc::clone(&chat),
                web_dir.to_owned(),
                gate,
                other_way,
            )
        };
        let local_way = urls.local.clone().map(|url| WayIn {
            kind: Way::Local,
            url,
        });
        match entrance {
            Entrance::Tunnel {
                listen,
                host,
                access,
            } => {
                let verifier = Verifier::new(access, Box::new(HttpKeys::new(access.certs_url())?));
                let app = app(Gate::access(AllowedHosts::only(host), verifier), local_way);
                let listener = tokio::net::TcpListener::bind(listen).await?;
                eprintln!("remote-coding: serving https://{host} (Cloudflare Access) on {listen}");
                servers.spawn(async move {
                    axum::serve(listener, app)
                        .with_graceful_shutdown(shutdown())
                        .await
                });
            }
            Entrance::Loopback { listen } => {
                let app = app(Gate::open(AllowedHosts::loopback_and(&[])), None);
                let listener = tokio::net::TcpListener::bind(listen).await?;
                eprintln!("remote-coding: serving http://{listen} (loopback, no Access)");
                servers.spawn(async move {
                    axum::serve(listener, app)
                        .with_graceful_shutdown(shutdown())
                        .await
                });
            }
            Entrance::Local => {
                let domain_way = entrances
                    .iter()
                    .any(|entrance| matches!(entrance, Entrance::Tunnel { .. }))
                    .then(|| urls.remote.clone())
                    .flatten()
                    .map(|url| WayIn {
                        kind: Way::Domain,
                        url,
                    });
                let app = app(Gate::open(AllowedHosts::loopback_and(&[])), domain_way);
                let listener = dir.bind_socket(LOCAL_SOCKET)?;
                eprintln!(
                    "remote-coding: serving {} (for adb reverse)",
                    dir.file(LOCAL_SOCKET).display()
                );
                servers.spawn(async move {
                    axum::serve(listener, app)
                        .with_graceful_shutdown(shutdown())
                        .await
                });
            }
        }
    }
    eprintln!("remote-coding: PWA from {}", web_dir.display());
    // One way in failing stops the daemon: half a daemon is a surprise.
    while let Some(result) = servers.join_next().await {
        result??;
        servers.abort_all();
    }
    Ok(())
}

async fn shutdown() {
    let ctrl_c = tokio::signal::ctrl_c();
    match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(mut term) => {
            tokio::select! {
                _ = ctrl_c => {}
                _ = term.recv() => {}
            }
        }
        Err(_) => {
            let _ = ctrl_c.await;
        }
    }
}

/// `GET /ws`: only with a valid session.
async fn upgrade(
    State(state): State<AppState>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let Some(session) = api::session_of(&state, &headers, auth::now()) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    upgrade
        .max_message_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| connection(socket, state, session))
}

/// Room for notices waiting to go to the phone. A full queue means the
/// phone floods us with bad input; dropping extra error messages is fine.
const NOTICES: usize = 16;

/// The longest a still screen leaves the stream silent: Cloudflare closes
/// a `WebSocket` idle for 100 s, and nginx after its read timeout. Shorter in
/// tests, which wait for it.
const KEEPALIVE: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    Duration::from_secs(30)
};

/// How long the last notice of an ended session may take to go out.
const FAREWELL: Duration = Duration::from_secs(2);

/// Sends chat events to the phone, awaited: a chat missing events would
/// read wrong.
async fn replay_chat(notices: &mpsc::Sender<ServerMessage>, events: Vec<ChatEvent>) {
    for event in events {
        let _ = notices.send(ServerMessage::Chat { event }).await;
    }
}

/// Passes on one event from the chat hub, if it is for every phone or this
/// one; `false` once the hub is gone.
async fn pass_on_chat(
    chat: &ChatHub,
    me: u64,
    notices: &mpsc::Sender<ServerMessage>,
    events: &mut broadcast::Receiver<chat::Routed>,
    routed: Result<chat::Routed, broadcast::error::RecvError>,
) -> bool {
    match routed {
        Ok(routed) if routed.to.is_none_or(|to| to == me) => {
            replay_chat(notices, vec![routed.event]).await;
        }
        Ok(_) => {}
        // Too far behind: the whole chat again, from its start.
        Err(broadcast::error::RecvError::Lagged(_)) => {
            let (so_far, newer) = chat.subscribe();
            *events = newer;
            replay_chat(notices, so_far).await;
        }
        Err(broadcast::error::RecvError::Closed) => return false,
    }
    true
}

/// One phone, from connect to disconnect.
async fn connection(socket: WebSocket, state: AppState, session: SessionInfo) {
    let AppState {
        desktop,
        auth,
        chat,
        ..
    } = state;
    let device = session.device.as_str().to_owned();
    let mut live = auth.connect(&session);
    let mut control = auth.control();
    let (sender, mut receiver) = socket.split();
    let (config_tx, config_rx) = watch::channel(StreamConfig::default());
    let (notices, notices_rx) = mpsc::channel::<ServerMessage>(NOTICES);
    let _ = notices.try_send(ServerMessage::Control {
        allowed: *control.borrow_and_update(),
    });
    let me = chat.connection_id();
    let (chat_so_far, mut chat_events) = chat.subscribe();
    let mut activity = auth.activity();
    // A call that ended before this phone came is old news; one running is not.
    pass_on_activity(&notices, &mut activity, true);
    let mut frames = tokio::spawn(stream_frames(
        sender,
        desktop.screen.clone(),
        config_rx,
        notices_rx,
    ));
    // Now that the frame task drains the notices.
    replay_chat(&notices, chat_so_far).await;
    auth.audit()
        .record("connected", json!({ "device": device }));
    let expiry = tokio::time::sleep(Duration::from_secs(
        session.expires.saturating_sub(auth::now()),
    ));
    tokio::pin!(expiry);
    let mut held = control::Held::default();

    let ended = loop {
        let message = tokio::select! {
            message = receiver.next() => message,
            changed = live.ended.changed() => {
                match (changed, *live.ended.borrow()) {
                    (Ok(()), Some(reason)) => break Some(reason),
                    // The registry went away: the daemon is stopping.
                    (Err(_), _) => break None,
                    (Ok(()), None) => continue,
                }
            }
            () = &mut expiry => break Some(EndReason::Expired),
            changed = control.changed() => {
                if changed.is_ok() {
                    let allowed = *control.borrow_and_update();
                    if !allowed {
                        // Viewing only from now on: nothing may stay pressed.
                        release_held(&desktop, &mut held).await;
                    }
                    let _ = notices.try_send(ServerMessage::Control { allowed });
                }
                continue;
            }
            routed = chat_events.recv() => {
                if pass_on_chat(&chat, me, &notices, &mut chat_events, routed).await {
                    continue;
                }
                // The hub lives as long as the daemon.
                break None;
            }
            changed = activity.changed() => {
                if changed.is_ok() {
                    pass_on_activity(&notices, &mut activity, false);
                }
                continue;
            }
        };
        let text = match message {
            Some(Ok(Message::Text(text))) => text,
            Some(Ok(Message::Close(_)) | Err(_)) | None => break None,
            // Pings are answered by axum; binary from the phone means nothing.
            Some(Ok(_)) => continue,
        };
        let phone = Phone {
            desktop: &desktop,
            auth: &auth,
            chat: &chat,
            me,
            device: &device,
            config: &config_tx,
        };
        let allowed = *control.borrow();
        let outcome = phone.act(&text, allowed, &mut held).await;
        if let Err(error) = outcome {
            let _ = notices.try_send(ServerMessage::Error { message: error });
        }
    };

    release_held(&desktop, &mut held).await;
    if let Some(reason) = ended {
        // The frame loop sends it, closes the socket and stops.
        let _ = notices.send(ServerMessage::Ended { reason }).await;
        if tokio::time::timeout(FAREWELL, &mut frames).await.is_err() {
            frames.abort();
        }
    } else {
        frames.abort();
    }
    auth.audit()
        .record("disconnected", json!({ "device": device, "reason": ended }));
}

/// What one phone's connection acts with.
struct Phone<'a> {
    desktop: &'a Desktop,
    auth: &'a Auth,
    chat: &'a ChatHub,
    /// This connection, to the chat hub.
    me: u64,
    device: &'a str,
    config: &'a watch::Sender<StreamConfig>,
}

impl Phone<'_> {
    /// Acts on one message from the phone; `allowed` is the control switch.
    async fn act(&self, text: &str, allowed: bool, held: &mut control::Held) -> Result<(), String> {
        match serde_json::from_str::<ClientMessage>(text) {
            Err(error) => Err(format!("unreadable message: {error}")),
            Ok(ClientMessage::Configure {
                max_width,
                max_height,
                quality,
            }) => {
                self.config
                    .send_replace(StreamConfig::from_request(max_width, max_height, quality));
                Ok(())
            }
            Ok(_) if !allowed => {
                Err("direct control is switched off on the PC; viewing only".to_owned())
            }
            Ok(ClientMessage::Chat { command }) => {
                let mut event = chat::describe(&command);
                event["device"] = json!(self.device);
                self.auth.audit().record("chat", event);
                self.chat.send(self.me, command)
            }
            Ok(input) => {
                if let Some(mut event) = control::describe(&input) {
                    event["device"] = json!(self.device);
                    self.auth.audit().record("input", event);
                }
                // Awaited before the next message, so input keeps its order.
                apply_input(self.desktop, held, input).await
            }
        }
    }
}

/// Acts on one input message from the phone, keeping track of the buttons
/// it leaves pressed.
async fn apply_input(
    desktop: &Desktop,
    held: &mut control::Held,
    input: ClientMessage,
) -> Result<(), String> {
    let change = control::Held::change(&input);
    let (screen, sink) = (desktop.screen.clone(), desktop.input.clone());
    let applied =
        tokio::task::spawn_blocking(move || control::apply(screen.as_ref(), sink.as_ref(), input))
            .await
            .unwrap_or_else(|error| Err(format!("input did not finish: {error}")));
    if let (Ok(()), Some(change)) = (&applied, change) {
        held.record(change);
    }
    applied
}

/// Tells the phone what Claude does now (only when a tool runs, with
/// `only_running`). A phone too far behind to take it misses a step of a
/// display, nothing more.
fn pass_on_activity(
    notices: &mpsc::Sender<ServerMessage>,
    activity: &mut watch::Receiver<Option<ClaudeActivity>>,
    only_running: bool,
) {
    let now = activity.borrow_and_update().clone();
    if let Some(now) = now.filter(|now| now.running || !only_running) {
        let _ = notices.try_send(ServerMessage::Activity { activity: now });
    }
}

/// Lets go of the buttons a connection left pressed (a drag cut short).
async fn release_held(desktop: &Desktop, held: &mut control::Held) {
    let buttons = held.take();
    if buttons.is_empty() {
        return;
    }
    let sink = desktop.input.clone();
    let released =
        tokio::task::spawn_blocking(move || control::release(sink.as_ref(), &buttons)).await;
    if let Ok(Err(error)) | Err(error) = released.map_err(|e| e.to_string()) {
        eprintln!("remote-coding: could not release a held mouse button: {error}");
    }
}

type Sender = SplitSink<WebSocket, Message>;

/// The capture loop of one connection, which also sends the notices; ends
/// when the phone goes away, or after sending [`ServerMessage::Ended`]
/// (closing the socket).
async fn stream_frames(
    mut sender: Sender,
    screen: Arc<dyn ScreenSource>,
    mut config: watch::Receiver<StreamConfig>,
    mut notices: mpsc::Receiver<ServerMessage>,
) {
    let mut pacer = Pacer::default();
    let mut last: Option<(Frame, ScaledView, StreamConfig)> = None;
    let mut quiet_since = Instant::now();
    loop {
        let started = Instant::now();
        let wanted = *config.borrow_and_update();
        let source = screen.clone();
        let captured = tokio::task::spawn_blocking(move || {
            let area = source.bounds()?;
            Ok::<_, desktop::Error>((source.capture(area)?, area))
        })
        .await;
        let changed = match captured {
            Ok(Ok((frame, area))) => {
                let view = ScaledView::fit(area, wanted.max);
                let changed =
                    last.as_ref()
                        .is_none_or(|(previous, previous_view, previous_config)| {
                            *previous != frame
                                || *previous_view != view
                                || *previous_config != wanted
                        });
                if changed {
                    if last
                        .as_ref()
                        .is_none_or(|(_, previous_view, _)| *previous_view != view)
                        && send_json(&mut sender, &view_message(view)).await.is_err()
                    {
                        return;
                    }
                    let to_send = frame.clone();
                    let format = ImageFormat::Jpeg {
                        quality: wanted.quality,
                    };
                    let encoded =
                        tokio::task::spawn_blocking(move || to_send.scaled_to(view).encode(format))
                            .await;
                    match encoded {
                        Ok(Ok(jpeg)) => {
                            if sender.send(Message::Binary(jpeg.into())).await.is_err() {
                                return;
                            }
                            quiet_since = Instant::now();
                        }
                        Ok(Err(error)) => report(&mut sender, error.to_string()).await,
                        Err(error) => report(&mut sender, error.to_string()).await,
                    }
                }
                last = Some((frame, view, wanted));
                changed
            }
            Ok(Err(error)) => {
                report(&mut sender, format!("cannot capture the screen: {error}")).await;
                false
            }
            Err(error) => {
                report(&mut sender, format!("capture did not finish: {error}")).await;
                false
            }
        };
        if quiet_since.elapsed() >= KEEPALIVE {
            if sender.send(Message::Ping(Vec::new().into())).await.is_err() {
                return;
            }
            quiet_since = Instant::now();
        }
        let wait = pacer.next_wait(changed, started.elapsed());
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            changed = config.changed() => {
                if changed.is_err() {
                    return;
                }
                pacer.wake();
            }
            Some(notice) = notices.recv() => {
                // Every notice waiting, not one per capture: a chat answer
                // arrives in many small pieces.
                let mut next = Some(notice);
                while let Some(notice) = next {
                    let last = matches!(notice, ServerMessage::Ended { .. });
                    if send_json(&mut sender, &notice).await.is_err() || last {
                        let _ = sender.close().await;
                        return;
                    }
                    next = notices.try_recv().ok();
                }
            }
        }
    }
}

fn view_message(view: ScaledView) -> ServerMessage {
    let area = view.area();
    ServerMessage::View {
        screen_x: area.origin.x,
        screen_y: area.origin.y,
        screen_width: area.size.width(),
        screen_height: area.size.height(),
        image_width: view.image().width(),
        image_height: view.image().height(),
    }
}

async fn send_json(sender: &mut Sender, message: &ServerMessage) -> Result<(), axum::Error> {
    // Serializing these plain structs cannot fail.
    let text = serde_json::to_string(message).unwrap_or_default();
    sender.send(Message::Text(text.into())).await
}

/// Tells the phone about a failure; a send error here ends the loop on the
/// next frame anyway, so it is not handled twice.
async fn report(sender: &mut Sender, message: String) {
    let _ = send_json(sender, &ServerMessage::Error { message }).await;
    // Do not spin on a failing desktop.
    tokio::time::sleep(pacer::SLOW).await;
}
