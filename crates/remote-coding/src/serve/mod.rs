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
//! while viewing goes on.

mod api;
mod control;
mod guard;
mod pacer;
#[cfg(test)]
mod tests;

use std::{
    net::SocketAddr,
    path::PathBuf,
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
use protocol::{ClientMessage, EndReason, MAX_TEXT_CHARS, ServerMessage};
use serde_json::json;
use tokio::sync::{mpsc, watch};
use tower_http::services::ServeDir;

use crate::auth::{self, Auth, SessionInfo};

pub(crate) use guard::AllowedHosts;
use pacer::Pacer;

/// The largest WebSocket message read from the phone: the longest text
/// message, at four bytes a character, plus room for its JSON.
const MAX_MESSAGE_BYTES: usize = MAX_TEXT_CHARS * 4 + 1024;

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

/// Builds the daemon's routes: `/ws` for the stream, `/api/` for signing
/// in, the PWA's files from `web_dir` for everything else, with a
/// [`cache_policy`], all behind the [`guard`].
pub(crate) fn router(
    desktop: Desktop,
    auth: Arc<Auth>,
    web_dir: PathBuf,
    allowed: AllowedHosts,
) -> Router {
    Router::new()
        .route("/ws", get(upgrade))
        .route("/api/session", get(api::status))
        .route("/api/pair", post(api::pair))
        .route("/api/login", post(api::login))
        .route("/api/logout", post(api::logout))
        .with_state(AppState { desktop, auth })
        .fallback_service(ServeDir::new(web_dir))
        .layer(middleware::from_fn(cache_policy))
        .layer(middleware::from_fn_with_state(allowed, guard::guard))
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

/// How `remote-coding serve` was asked to run.
pub(crate) struct Options {
    /// Address to listen on.
    pub(crate) listen: SocketAddr,
    /// The built PWA.
    pub(crate) web_dir: PathBuf,
    /// Host names allowed besides loopback.
    pub(crate) allow_hosts: Vec<String>,
    /// The PWA's address, for pairing QR codes.
    pub(crate) public_url: String,
}

/// Starts the daemon against the X desktop in `$DISPLAY` and the data
/// directory, and serves until Ctrl+C or SIGTERM (`docker stop`).
///
/// # Errors
///
/// When the X server cannot be reached, the data directory is unusable,
/// another daemon runs, or the address cannot be bound.
pub(crate) fn start(options: Options) -> Result<(), Box<dyn std::error::Error>> {
    let x11 = Arc::new(desktop::X11Desktop::connect()?);
    let desktop = Desktop {
        screen: x11.clone(),
        input: x11,
    };
    let dir = crate::commands::data_dir()?;
    // Control starts on (decided with the user); `control off` on the PC.
    let auth = Arc::new(Auth::open(dir.clone(), true)?);
    let allowed = AllowedHosts::loopback_and(&options.allow_hosts);
    // Several threads: one phone's encoding must not stall another's input.
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async move {
            let admin = crate::admin::bind(&dir)?;
            tokio::spawn(crate::admin::serve(
                admin,
                Arc::clone(&auth),
                options.public_url,
            ));
            run(desktop, auth, options.listen, options.web_dir, allowed).await
        })?;
    Ok(())
}

/// Serves on `listen` until Ctrl+C or SIGTERM.
///
/// # Errors
///
/// When the address cannot be bound or the server fails.
pub(crate) async fn run(
    desktop: Desktop,
    auth: Arc<Auth>,
    listen: SocketAddr,
    web_dir: PathBuf,
    allowed: AllowedHosts,
) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(listen).await?;
    eprintln!(
        "remote-coding: serving {} on http://{listen}",
        web_dir.display()
    );
    axum::serve(listener, router(desktop, auth, web_dir, allowed))
        .with_graceful_shutdown(shutdown())
        .await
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

/// How long the last notice of an ended session may take to go out.
const FAREWELL: Duration = Duration::from_secs(2);

/// One phone, from connect to disconnect.
async fn connection(socket: WebSocket, state: AppState, session: SessionInfo) {
    let AppState { desktop, auth } = state;
    let device = session.device.as_str().to_owned();
    let mut live = auth.connect(&session);
    let mut control = auth.control();
    let (sender, mut receiver) = socket.split();
    let (config_tx, config_rx) = watch::channel(StreamConfig::default());
    let (notices, notices_rx) = mpsc::channel::<ServerMessage>(NOTICES);
    let _ = notices.try_send(ServerMessage::Control {
        allowed: *control.borrow_and_update(),
    });
    let mut frames = tokio::spawn(stream_frames(
        sender,
        desktop.screen.clone(),
        config_rx,
        notices_rx,
    ));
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
        };
        let text = match message {
            Some(Ok(Message::Text(text))) => text,
            Some(Ok(Message::Close(_)) | Err(_)) | None => break None,
            // Pings are answered by axum; binary from the phone means nothing.
            Some(Ok(_)) => continue,
        };
        let outcome = match serde_json::from_str::<ClientMessage>(&text) {
            Err(error) => Err(format!("unreadable message: {error}")),
            Ok(ClientMessage::Configure {
                max_width,
                max_height,
                quality,
            }) => {
                config_tx.send_replace(StreamConfig::from_request(max_width, max_height, quality));
                Ok(())
            }
            Ok(_) if !*control.borrow() => {
                Err("direct control is switched off on the PC; viewing only".to_owned())
            }
            Ok(input) => {
                if let Some(mut event) = control::describe(&input) {
                    event["device"] = json!(device);
                    auth.audit().record("input", event);
                }
                let change = control::Held::change(&input);
                // Awaited before the next message, so input keeps its order.
                let (screen, sink) = (desktop.screen.clone(), desktop.input.clone());
                let applied = tokio::task::spawn_blocking(move || {
                    control::apply(screen.as_ref(), sink.as_ref(), input)
                })
                .await
                .unwrap_or_else(|error| Err(format!("input did not finish: {error}")));
                if let (Ok(()), Some(change)) = (&applied, change) {
                    held.record(change);
                }
                applied
            }
        };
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
                let last = matches!(notice, ServerMessage::Ended { .. });
                if send_json(&mut sender, &notice).await.is_err() || last {
                    let _ = sender.close().await;
                    return;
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
