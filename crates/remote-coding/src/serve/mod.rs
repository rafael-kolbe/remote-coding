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
//! No authentication yet (phase 3): it listens on loopback only, and
//! [`guard`] keeps web pages on the PC from reaching it.

mod control;
mod guard;
mod pacer;
#[cfg(test)]
mod tests;

use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Instant};

use axum::{
    Router,
    extract::{
        Request, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderValue, header},
    middleware::{self, Next},
    response::Response,
    routing::get,
};
use desktop::{Frame, ImageFormat, InputSink, ScaledView, ScreenSource, Size};
use futures_util::{SinkExt as _, StreamExt as _, stream::SplitSink};
use protocol::{ClientMessage, MAX_TEXT_CHARS, ServerMessage};
use tokio::sync::{mpsc, watch};
use tower_http::services::ServeDir;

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

/// Builds the daemon's routes: `/ws` for the stream, the PWA's files from
/// `web_dir` for everything else, with a [`cache_policy`], all behind the
/// [`guard`].
pub(crate) fn router(desktop: Desktop, web_dir: PathBuf, allowed: AllowedHosts) -> Router {
    Router::new()
        .route("/ws", get(upgrade))
        .with_state(desktop)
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

/// Starts the daemon against the X desktop in `$DISPLAY` and serves until
/// Ctrl+C or SIGTERM (`docker stop`).
///
/// # Errors
///
/// When the X server cannot be reached or the address cannot be bound.
pub(crate) fn start(
    listen: SocketAddr,
    web_dir: PathBuf,
    allowed_hosts: &[String],
) -> Result<(), Box<dyn std::error::Error>> {
    let x11 = Arc::new(desktop::X11Desktop::connect()?);
    let desktop = Desktop {
        screen: x11.clone(),
        input: x11,
    };
    let allowed = AllowedHosts::loopback_and(allowed_hosts);
    // Several threads: one phone's encoding must not stall another's input.
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run(desktop, listen, web_dir, allowed))?;
    Ok(())
}

/// Serves on `listen` until Ctrl+C or SIGTERM.
///
/// # Errors
///
/// When the address cannot be bound or the server fails.
pub(crate) async fn run(
    desktop: Desktop,
    listen: SocketAddr,
    web_dir: PathBuf,
    allowed: AllowedHosts,
) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(listen).await?;
    eprintln!(
        "remote-coding: serving {} on http://{listen}",
        web_dir.display()
    );
    axum::serve(listener, router(desktop, web_dir, allowed))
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

async fn upgrade(State(desktop): State<Desktop>, upgrade: WebSocketUpgrade) -> Response {
    upgrade
        .max_message_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| connection(socket, desktop))
}

/// One phone, from connect to disconnect.
async fn connection(socket: WebSocket, desktop: Desktop) {
    let (sender, mut receiver) = socket.split();
    let (config_tx, config_rx) = watch::channel(StreamConfig::default());
    let (errors_tx, errors_rx) = mpsc::channel::<String>(16);
    let frames = tokio::spawn(stream_frames(
        sender,
        desktop.screen.clone(),
        config_rx,
        errors_rx,
    ));

    while let Some(Ok(message)) = receiver.next().await {
        let text = match message {
            Message::Text(text) => text,
            Message::Close(_) => break,
            // Pings are answered by axum; binary from the phone means nothing.
            _ => continue,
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
            Ok(input) => {
                // Awaited before the next message, so input keeps its order.
                let (screen, sink) = (desktop.screen.clone(), desktop.input.clone());
                tokio::task::spawn_blocking(move || {
                    control::apply(screen.as_ref(), sink.as_ref(), input)
                })
                .await
                .unwrap_or_else(|error| Err(format!("input did not finish: {error}")))
            }
        };
        if let Err(error) = outcome {
            // A full queue means the phone is flooding us with bad input;
            // dropping the extra error messages is fine.
            let _ = errors_tx.try_send(error);
        }
    }
    frames.abort();
}

type Sender = SplitSink<WebSocket, Message>;

/// The capture loop of one connection; ends when the phone goes away.
async fn stream_frames(
    mut sender: Sender,
    screen: Arc<dyn ScreenSource>,
    mut config: watch::Receiver<StreamConfig>,
    mut errors: mpsc::Receiver<String>,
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
            Some(error) = errors.recv() => {
                if send_json(&mut sender, &ServerMessage::Error { message: error }).await.is_err() {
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
