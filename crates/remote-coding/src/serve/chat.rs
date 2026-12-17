//! The daemon's side of the chat with Claude Code on the PC (phase 7).
//!
//! Claude Code and the PC's folders are on the host; the daemon runs in the
//! container. So the PC's chat service (`scripts/chat.py`, a user unit on the
//! host) runs Claude Code and listens on a socket in the data directory
//! (`700`, shared with the container), and the daemon is its only client:
//! it passes the phones' [`ChatCommand`]s on, after checking them, and the
//! service's [`ChatEvent`]s back to the phones.
//!
//! On that socket, one JSON object a line: `{"from": <connection>, "command":
//! …}` to the service, `{"to": <connection or null>, "event": …}` back. An
//! event with a `to` is the answer to one phone's request (a folder listing);
//! the rest is the chat itself, for every phone.
//!
//! The daemon keeps the current chat's events, from its [`ChatEvent::Opened`]
//! on, so a phone that connects mid-chat (or opens the app again) sees it
//! whole. The service sends its own copy again whenever the daemon connects,
//! so a restarted daemon has it too.

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use protocol::{ChatCommand, ChatEvent, MAX_TEXT_CHARS};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader},
    net::UnixStream,
    sync::{broadcast, mpsc},
};

/// The service's socket, in the data directory.
pub(crate) const SOCKET: &str = "chat.sock";

/// Events of the current chat kept for phones that come later. A long chat
/// loses its oldest events past this; the newest are what matters on a phone.
const HISTORY: usize = 2000;

/// Events waiting for slow phones. One that falls further behind gets the
/// whole chat again (see [`ChatHub::subscribe`]).
const BACKLOG: usize = 1024;

/// How long between attempts to reach the service while it is not running.
const RETRY: Duration = Duration::from_secs(2);

/// The longest path the daemon passes on; the service checks the rest.
const MAX_PATH_BYTES: usize = 4096;

/// What a phone is told when the service is not running.
const NOT_RUNNING: &str = "O chat não está ligado neste PC: rode make online.";

/// An event and the one connection it is for (`None`: every phone).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct Routed {
    pub(crate) to: Option<u64>,
    pub(crate) event: ChatEvent,
}

#[derive(Serialize)]
struct Outgoing<'a> {
    from: u64,
    command: &'a ChatCommand,
}

/// The link between the phones' connections and the PC's chat service.
pub(crate) struct ChatHub {
    socket: PathBuf,
    next_connection: AtomicU64,
    commands: mpsc::UnboundedSender<(u64, ChatCommand)>,
    events: broadcast::Sender<Routed>,
    /// The current chat's events; locked while a phone subscribes, so none
    /// falls between its copy and its first live event.
    history: Mutex<Vec<ChatEvent>>,
}

/// The half of the hub the link task owns.
pub(crate) struct Link {
    hub: Arc<ChatHub>,
    commands: mpsc::UnboundedReceiver<(u64, ChatCommand)>,
}

impl ChatHub {
    /// A hub for the service listening at `socket`, and the link to run
    /// (with [`Link::run`]) for it to reach the service.
    pub(crate) fn new(socket: PathBuf) -> (Arc<Self>, Link) {
        let (commands, receiver) = mpsc::unbounded_channel();
        let hub = Arc::new(Self {
            socket,
            next_connection: AtomicU64::new(1),
            commands,
            events: broadcast::channel(BACKLOG).0,
            history: Mutex::new(Vec::new()),
        });
        let link = Link {
            hub: Arc::clone(&hub),
            commands: receiver,
        };
        (hub, link)
    }

    /// A number for a new phone connection, for answers meant only for it.
    pub(crate) fn connection_id(&self) -> u64 {
        self.next_connection.fetch_add(1, Ordering::Relaxed)
    }

    fn history(&self) -> MutexGuard<'_, Vec<ChatEvent>> {
        // Only whole events are pushed: a panic cannot leave one half-made.
        self.history.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The current chat so far, and what comes next.
    pub(crate) fn subscribe(&self) -> (Vec<ChatEvent>, broadcast::Receiver<Routed>) {
        let history = self.history();
        (history.clone(), self.events.subscribe())
    }

    /// Passes a phone's command to the service, once it checks out.
    ///
    /// # Errors
    ///
    /// When the command is malformed: what is wrong, for the phone.
    pub(crate) fn send(&self, from: u64, command: ChatCommand) -> Result<(), String> {
        check(&command)?;
        // The link outlives every connection; a send fails only while the
        // daemon stops.
        self.commands
            .send((from, command))
            .map_err(|_| "o daemon está parando".to_owned())
    }

    /// Records an event from the service and hands it to the phones.
    fn deliver(&self, routed: Routed) {
        if routed.to.is_none() {
            let mut history = self.history();
            remember(&mut history, &routed.event);
        }
        // No phone listening is fine: the history keeps it.
        let _ = self.events.send(routed);
    }

    /// The service went away: a chat under way ended with it.
    fn lost(&self) {
        let open = !matches!(self.history().last(), None | Some(ChatEvent::Closed { .. }));
        if open {
            self.deliver(Routed {
                to: None,
                event: ChatEvent::Closed {
                    reason: Some("o serviço do chat parou no PC".into()),
                },
            });
        }
    }

    /// Tells one connection something went wrong with its command.
    fn refuse(&self, to: u64, message: &str) {
        let _ = self.events.send(Routed {
            to: Some(to),
            event: ChatEvent::Error {
                message: message.to_owned(),
            },
        });
    }
}

/// Adds `event` to the current chat's history: a new chat starts it over,
/// text continuing an answer joins the text before it. Answers to one
/// phone's question (folders, conversations, errors) are not the chat's.
fn remember(history: &mut Vec<ChatEvent>, event: &ChatEvent) {
    match event {
        ChatEvent::Dirs { .. } | ChatEvent::Sessions { .. } | ChatEvent::Error { .. } => {}
        ChatEvent::Opened { .. } => {
            history.clear();
            history.push(event.clone());
        }
        ChatEvent::Text { text } => {
            if let Some(ChatEvent::Text { text: before }) = history.last_mut() {
                before.push_str(text);
            } else {
                history.push(event.clone());
            }
        }
        _ => history.push(event.clone()),
    }
    if history.len() > HISTORY {
        // The first event says which chat it is: it stays.
        history.remove(1);
    }
}

/// Whether a command is well-formed enough to pass on. The service decides
/// the rest (whether a folder is inside the home and not hidden): only it
/// can see the PC's folders.
fn check(command: &ChatCommand) -> Result<(), String> {
    let path_ok =
        |path: &str| path.starts_with('/') && path.len() <= MAX_PATH_BYTES && !path.contains('\0');
    let id_ok = |id: &str| {
        !id.is_empty()
            && id.len() <= 128
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    match command {
        ChatCommand::ListDirs { path } => {
            if path.as_deref().is_some_and(|path| !path_ok(path)) {
                return Err("caminho inválido".into());
            }
        }
        ChatCommand::Sessions { cwd } => {
            if !path_ok(cwd) {
                return Err("caminho inválido".into());
            }
        }
        ChatCommand::Open { cwd, resume, .. } => {
            if !path_ok(cwd) {
                return Err("caminho inválido".into());
            }
            if resume.as_deref().is_some_and(|id| !id_ok(id)) {
                return Err("sessão inválida".into());
            }
        }
        ChatCommand::Send { text } => {
            let length = text.chars().count();
            if text.trim().is_empty() {
                return Err("mensagem vazia".into());
            }
            if length > MAX_TEXT_CHARS {
                return Err(format!(
                    "mensagem longa demais ({length} caracteres, no máximo {MAX_TEXT_CHARS})"
                ));
            }
        }
        ChatCommand::Answer { request_id, .. } => {
            if !id_ok(request_id) {
                return Err("pedido inválido".into());
            }
        }
        ChatCommand::Interrupt | ChatCommand::Close => {}
    }
    Ok(())
}

/// What the audit log keeps of a chat command: what was asked and where,
/// never the message itself (only its length, as with typed text).
pub(crate) fn describe(command: &ChatCommand) -> Value {
    match command {
        ChatCommand::ListDirs { .. } => json!({ "op": "list_dirs" }),
        ChatCommand::Sessions { cwd } => json!({ "op": "sessions", "cwd": cwd }),
        ChatCommand::Open { cwd, mode, resume } => {
            json!({ "op": "open", "cwd": cwd, "mode": mode, "resume": resume })
        }
        ChatCommand::Send { text } => json!({ "op": "send", "chars": text.chars().count() }),
        ChatCommand::Interrupt => json!({ "op": "interrupt" }),
        ChatCommand::Answer { request_id, allow } => {
            json!({ "op": "answer", "request_id": request_id, "allow": allow })
        }
        ChatCommand::Close => json!({ "op": "close" }),
    }
}

impl Link {
    /// Keeps the service reached until the daemon stops: connects, passes
    /// commands and events while connected, and while it is not, answers
    /// every command with [`NOT_RUNNING`] and tries again every [`RETRY`].
    pub(crate) async fn run(mut self) {
        loop {
            if let Ok(stream) = UnixStream::connect(&self.hub.socket).await {
                // The service sends its chat again on connecting.
                self.hub.history().clear();
                if self.serve(stream).await.is_none() {
                    return;
                }
                self.hub.lost();
            } else {
                let wait = tokio::time::sleep(RETRY);
                tokio::pin!(wait);
                loop {
                    tokio::select! {
                        () = &mut wait => break,
                        command = self.commands.recv() => match command {
                            Some((from, _)) => self.hub.refuse(from, NOT_RUNNING),
                            None => return,
                        },
                    }
                }
            }
        }
    }

    /// One connection to the service, until it breaks (`Some`) or the
    /// daemon stops (`None`).
    async fn serve(&mut self, stream: UnixStream) -> Option<()> {
        let (reader, mut writer) = stream.into_split();
        let mut lines = BufReader::new(reader).lines();
        loop {
            tokio::select! {
                line = lines.next_line() => match line {
                    Ok(Some(line)) => {
                        // A line the protocol does not know is skipped: the
                        // service may be newer than the daemon.
                        if let Ok(routed) = serde_json::from_str::<Routed>(&line) {
                            self.hub.deliver(routed);
                        }
                    }
                    Ok(None) | Err(_) => return Some(()),
                },
                command = self.commands.recv() => {
                    let (from, command) = command?;
                    // Serializing these plain types cannot fail.
                    let mut text =
                        serde_json::to_string(&Outgoing { from, command: &command }).unwrap_or_default();
                    text.push('\n');
                    if writer.write_all(text.as_bytes()).await.is_err() {
                        self.hub.refuse(from, NOT_RUNNING);
                        return Some(());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use protocol::ChatMode;

    use super::*;

    fn text(text: &str) -> ChatEvent {
        ChatEvent::Text { text: text.into() }
    }

    fn opened(cwd: &str) -> ChatEvent {
        ChatEvent::Opened {
            cwd: cwd.into(),
            mode: ChatMode::Ask,
        }
    }

    #[test]
    fn history_holds_the_current_chat_with_its_text_joined() {
        let mut history = Vec::new();
        remember(&mut history, &opened("/home/me/a"));
        remember(&mut history, &ChatEvent::UserText { text: "oi".into() });
        remember(&mut history, &text("Ol"));
        remember(&mut history, &text("á!"));
        remember(&mut history, &ChatEvent::TurnEnd { error: None });
        remember(&mut history, &text("Mais"));
        assert_eq!(
            history,
            [
                opened("/home/me/a"),
                ChatEvent::UserText { text: "oi".into() },
                text("Olá!"),
                ChatEvent::TurnEnd { error: None },
                text("Mais"),
            ]
        );
        remember(
            &mut history,
            &ChatEvent::Error {
                message: "x".into(),
            },
        );
        remember(
            &mut history,
            &ChatEvent::Sessions {
                cwd: "/home/me/a".into(),
                sessions: Vec::new(),
            },
        );
        assert_eq!(history.len(), 5, "errors and lists are for the moment");
        remember(&mut history, &opened("/home/me/b"));
        assert_eq!(history, [opened("/home/me/b")], "a new chat starts over");
    }

    #[test]
    fn a_long_chat_keeps_its_start_and_its_newest_events() {
        let mut history = Vec::new();
        remember(&mut history, &opened("/p"));
        for n in 0..HISTORY + 10 {
            remember(
                &mut history,
                &ChatEvent::UserText {
                    text: n.to_string(),
                },
            );
        }
        assert_eq!(history.len(), HISTORY);
        assert_eq!(history[0], opened("/p"));
        assert_eq!(
            history.last(),
            Some(&ChatEvent::UserText {
                text: (HISTORY + 9).to_string()
            })
        );
    }

    #[test]
    fn malformed_commands_are_refused() {
        let open = |cwd: &str, resume: Option<&str>| ChatCommand::Open {
            cwd: cwd.into(),
            mode: ChatMode::Ask,
            resume: resume.map(Into::into),
        };
        assert!(
            check(&open(
                "/home/me/p",
                Some("1ee54360-c6f4-40f3-a651-7743a605ea08")
            ))
            .is_ok()
        );
        for bad in [
            open("relative/path", None),
            open("/home/me/\0p", None),
            open(&format!("/{}", "a".repeat(MAX_PATH_BYTES)), None),
            open("/home/me/p", Some("../../etc")),
            open("/home/me/p", Some("")),
            ChatCommand::ListDirs {
                path: Some("~/x".into()),
            },
            ChatCommand::Sessions {
                cwd: "projetos".into(),
            },
            ChatCommand::Send {
                text: "  \n".into(),
            },
            ChatCommand::Send {
                text: "a".repeat(MAX_TEXT_CHARS + 1),
            },
            ChatCommand::Answer {
                request_id: "id with spaces".into(),
                allow: true,
            },
        ] {
            assert!(check(&bad).is_err(), "{bad:?}");
        }
        assert!(check(&ChatCommand::ListDirs { path: None }).is_ok());
        assert!(check(&ChatCommand::Interrupt).is_ok());
    }

    #[test]
    fn the_audit_keeps_no_message() {
        let described = describe(&ChatCommand::Send {
            text: "minha senha é hunter2".into(),
        });
        assert_eq!(described, json!({ "op": "send", "chars": 21 }));
    }
}
