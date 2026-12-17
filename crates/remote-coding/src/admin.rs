//! The PC-only channel to the running daemon: `remote-coding pair`,
//! `devices` and `control` reach it over a unix socket in the data
//! directory, and so does the MCP server, to tell the phones what Claude
//! does. Revoking a device, switching control off or showing Claude's work
//! must act on the daemon's open connections, which only the daemon holds.
//!
//! Never over the network: the socket lives in the data directory (mode
//! `700`), so only the PC's user, in front of it, can use it. One request
//! per connection: a JSON line in, a JSON line out.

use std::{
    io::{self, BufRead as _, BufReader, Write as _},
    os::unix::net::UnixStream,
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _},
    net::UnixListener,
};

use protocol::{ClaudeActivity, MAX_ACTIVITY_DETAIL_CHARS, MAX_ACTIVITY_TOOL_CHARS};

use crate::{
    auth::{self, Auth, AuthError, DataDir, DeviceSummary},
    serve::PairUrls,
};

/// The socket's file name in the data directory.
const SOCKET: &str = "admin.sock";
/// The longest request read: requests are a few dozen bytes.
const MAX_REQUEST_BYTES: u64 = 4096;
/// The longest device name kept.
const MAX_NAME_CHARS: usize = 40;

/// What the PC asks the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub(crate) enum Request {
    /// Start pairing a device with this name.
    Pair {
        /// The name to list it under.
        name: String,
        /// Pair through the local socket (`adb reverse`) instead of the
        /// domain: each way in is its own web origin, with its own cookies.
        #[serde(default)]
        local: bool,
    },
    /// List the paired devices.
    Devices,
    /// Unpair a device and drop its connections.
    Revoke {
        /// Its id, from [`Request::Devices`].
        id: String,
    },
    /// Switch direct control on or off (`None`: only tell).
    Control {
        /// The new setting.
        allowed: Option<bool>,
    },
    /// Claude started or ended a desktop tool call (from the MCP server):
    /// passed on to the connected phones.
    Activity {
        /// The MCP tool.
        tool: String,
        /// A short detail (see [`ClaudeActivity::detail`]).
        #[serde(default)]
        detail: Option<String>,
        /// True when it starts, false when it ends.
        running: bool,
    },
}

/// The daemon's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub(crate) enum Reply {
    /// Show this URL as a QR code; it pairs one phone.
    Pairing {
        /// The PWA's address with the one-time code.
        url: String,
        /// Seconds it stays valid.
        expires_in: u64,
    },
    /// The paired devices.
    Devices {
        /// One per device.
        devices: Vec<DeviceSummary>,
    },
    /// This device was unpaired.
    Revoked {
        /// The device.
        device: DeviceSummary,
    },
    /// Whether direct control is allowed now.
    Control {
        /// The setting.
        allowed: bool,
    },
    /// Passed on.
    Noted,
    /// The request failed.
    Error {
        /// Why.
        message: String,
    },
}

/// Binds the socket in `dir` (see [`DataDir::bind_socket`]).
///
/// # Errors
///
/// When another daemon is running, the path is not a socket, or binding
/// fails.
pub(crate) fn bind(dir: &DataDir) -> io::Result<UnixListener> {
    dir.bind_socket(SOCKET)
}

/// Answers requests until the daemon stops, pairing phones at `urls`.
pub(crate) async fn serve(listener: UnixListener, auth: Arc<Auth>, urls: PairUrls) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            continue;
        };
        let (auth, urls) = (Arc::clone(&auth), urls.clone());
        tokio::spawn(async move {
            let (reader, mut writer) = stream.into_split();
            let mut line = String::new();
            let reply = match tokio::io::BufReader::new(reader.take(MAX_REQUEST_BYTES))
                .read_line(&mut line)
                .await
            {
                Ok(_) => match serde_json::from_str::<Request>(&line) {
                    Ok(request) => answer(&auth, &urls, request, auth::now()),
                    Err(error) => Reply::Error {
                        message: format!("unreadable request: {error}"),
                    },
                },
                Err(error) => Reply::Error {
                    message: error.to_string(),
                },
            };
            // Serializing these plain enums cannot fail.
            let mut text = serde_json::to_string(&reply).unwrap_or_default();
            text.push('\n');
            let _ = writer.write_all(text.as_bytes()).await;
        });
    }
}

/// Carries out one request; pairing uses the way in it asks for, if the
/// daemon has it.
pub(crate) fn answer(auth: &Auth, urls: &PairUrls, request: Request, now: u64) -> Reply {
    let error = |error: AuthError| Reply::Error {
        message: error.to_string(),
    };
    match request {
        Request::Pair { name, local } => {
            // Checked first, so no code is spent on a way that is not there.
            let way = if local { &urls.local } else { &urls.remote };
            let Some(base) = way else {
                return Reply::Error {
                    message: if local {
                        "this daemon has no local socket: start it with --local-socket".into()
                    } else {
                        "this daemon listens only on the local socket: pair with --local".into()
                    },
                };
            };
            let name: String = name
                .chars()
                .filter(|c| !c.is_control())
                .take(MAX_NAME_CHARS)
                .collect();
            let name = if name.trim().is_empty() {
                "phone".to_owned()
            } else {
                name.trim().to_owned()
            };
            match auth.start_pairing(&name, now) {
                Ok((code, expires)) => Reply::Pairing {
                    // In the fragment: browsers never send it to a server,
                    // so it stays out of every log on the way.
                    url: format!("{}/#pair={}", base.trim_end_matches('/'), code.as_str()),
                    expires_in: expires.saturating_sub(now),
                },
                Err(failure) => error(failure),
            }
        }
        Request::Devices => Reply::Devices {
            devices: auth.devices(),
        },
        Request::Revoke { id } => match auth.revoke(id.trim()) {
            Ok(device) => Reply::Revoked { device },
            Err(failure) => error(failure),
        },
        Request::Control { allowed } => {
            if let Some(allowed) = allowed {
                auth.set_control(allowed);
            }
            Reply::Control {
                allowed: *auth.control().borrow(),
            }
        }
        Request::Activity {
            tool,
            detail,
            running,
        } => match activity(&tool, detail.as_deref(), running) {
            Some(activity) => {
                auth.set_activity(activity);
                Reply::Noted
            }
            None => Reply::Error {
                message: format!("not a tool name: {tool:?}"),
            },
        },
    }
}

/// What the phones are shown of a tool call: a tool name as the MCP
/// server has them, and a detail without control characters, both short.
/// The phone shows them as text, never markup; this keeps them small and
/// on one line.
fn activity(tool: &str, detail: Option<&str>, running: bool) -> Option<ClaudeActivity> {
    let valid = !tool.is_empty()
        && tool.chars().count() <= MAX_ACTIVITY_TOOL_CHARS
        && tool.chars().all(|c| c.is_ascii_lowercase() || c == '_');
    if !valid {
        return None;
    }
    let detail = detail
        .map(|text| {
            text.chars()
                .filter(|c| !c.is_control())
                .take(MAX_ACTIVITY_DETAIL_CHARS)
                .collect::<String>()
        })
        .filter(|text| !text.trim().is_empty());
    Some(ClaudeActivity {
        tool: tool.to_owned(),
        detail,
        running,
    })
}

/// Sends `request` to the daemon using `dir` and waits for its reply.
///
/// # Errors
///
/// When no daemon answers (it is not running) or the exchange fails.
pub(crate) fn request(dir: &DataDir, request: &Request) -> io::Result<Reply> {
    let path = dir.file(SOCKET);
    let mut stream = UnixStream::connect(&path).map_err(|error| {
        io::Error::other(format!(
            "the screen daemon is not running ({}: {error}); start it with `make up`",
            path.display()
        ))
    })?;
    let mut text = serde_json::to_string(request).map_err(io::Error::other)?;
    text.push('\n');
    stream.write_all(text.as_bytes())?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    serde_json::from_str(&line).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt as _};

    use super::*;
    use crate::auth::{TOTP_FILE, TotpFile, TotpSecret};

    fn data_dir() -> (tempfile::TempDir, DataDir) {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let dir = DataDir::open(root.path()).unwrap();
        (root, dir)
    }

    #[test]
    fn pairing_answers_a_url_with_the_code_in_the_fragment() {
        let (_root, dir) = data_dir();
        let auth = Auth::open(dir, true).unwrap();
        let urls = PairUrls {
            remote: Some("https://remote.example/".into()),
            local: None,
        };
        let Reply::Pairing { url, expires_in } = answer(
            &auth,
            &urls,
            Request::Pair {
                name: "pixel\u{7}".into(),
                local: false,
            },
            1000,
        ) else {
            panic!("not a pairing reply");
        };
        assert_eq!(expires_in, auth::PAIRING_SECONDS);
        let code = url.strip_prefix("https://remote.example/#pair=").unwrap();
        auth.pair(code, 1001).unwrap();
        assert_eq!(
            auth.devices()[0].name,
            "pixel",
            "control characters dropped"
        );
    }

    #[test]
    fn pairs_through_the_way_asked_for_and_only_one_the_daemon_has() {
        let (_root, dir) = data_dir();
        let auth = Auth::open(dir, true).unwrap();
        let pair = |urls: &PairUrls, local| {
            answer(
                &auth,
                urls,
                Request::Pair {
                    name: "pixel".into(),
                    local,
                },
                1000,
            )
        };
        let both = PairUrls {
            remote: Some("https://remote.example".into()),
            local: Some("http://localhost:8084".into()),
        };
        let Reply::Pairing { url, .. } = pair(&both, true) else {
            panic!("no local pairing");
        };
        assert!(url.starts_with("http://localhost:8084/#pair="), "{url}");
        let local_only = PairUrls {
            remote: None,
            ..both.clone()
        };
        assert!(matches!(pair(&local_only, false), Reply::Error { .. }));
        let remote_only = PairUrls {
            local: None,
            ..both
        };
        assert!(matches!(pair(&remote_only, true), Reply::Error { .. }));
    }

    #[test]
    fn lists_revokes_and_switches_control() {
        let (_root, dir) = data_dir();
        dir.write_json(
            TOTP_FILE,
            &TotpFile {
                secret: TotpSecret::generate().unwrap().to_base32(),
                confirmed: true,
            },
        )
        .unwrap();
        let auth = Auth::open(dir, true).unwrap();
        let (code, _) = auth.start_pairing("a", 0).unwrap();
        auth.pair(code.as_str(), 0).unwrap();
        let Reply::Devices { devices } = answer(&auth, &PairUrls::default(), Request::Devices, 0)
        else {
            panic!("not a device list");
        };
        assert_eq!(devices.len(), 1);
        let id = devices[0].id.clone();
        assert!(matches!(
            answer(
                &auth,
                &PairUrls::default(),
                Request::Revoke { id: id.clone() },
                0
            ),
            Reply::Revoked { .. }
        ));
        assert!(matches!(
            answer(&auth, &PairUrls::default(), Request::Revoke { id }, 0),
            Reply::Error { .. }
        ));
        assert_eq!(
            answer(
                &auth,
                &PairUrls::default(),
                Request::Control {
                    allowed: Some(false)
                },
                0
            ),
            Reply::Control { allowed: false }
        );
        assert_eq!(
            answer(
                &auth,
                &PairUrls::default(),
                Request::Control { allowed: None },
                0
            ),
            Reply::Control { allowed: false }
        );
    }

    #[test]
    fn activity_reaches_the_phones_only_short_and_clean() {
        let (_root, dir) = data_dir();
        let auth = Auth::open(dir, true).unwrap();
        let mut phones = auth.activity();
        let tell = |tool: &str, detail: Option<&str>| {
            answer(
                &auth,
                &PairUrls::default(),
                Request::Activity {
                    tool: tool.into(),
                    detail: detail.map(Into::into),
                    running: true,
                },
                0,
            )
        };
        assert_eq!(tell("paste", Some("120")), Reply::Noted);
        assert!(phones.has_changed().unwrap());
        assert_eq!(
            *phones.borrow_and_update(),
            Some(ClaudeActivity {
                tool: "paste".into(),
                detail: Some("120".into()),
                running: true,
            })
        );
        let long = format!("Slack\n{}", "x".repeat(100));
        assert_eq!(tell("open_app", Some(&long)), Reply::Noted);
        let detail = phones.borrow_and_update().clone().unwrap().detail.unwrap();
        assert_eq!(detail.chars().count(), MAX_ACTIVITY_DETAIL_CHARS);
        assert!(detail.starts_with("Slackxxx"), "{detail}");
        for bad in ["", "Click", "<b>", "click now", &"a".repeat(33)] {
            assert!(matches!(tell(bad, None), Reply::Error { .. }), "{bad:?}");
        }
        assert!(!phones.has_changed().unwrap(), "refused ones are not shown");
    }

    #[tokio::test]
    async fn the_socket_is_private_and_answers_the_cli() {
        let (_root, dir) = data_dir();
        let auth = Arc::new(Auth::open(dir.clone(), true).unwrap());
        let listener = bind(&dir).unwrap();
        let mode = fs::metadata(dir.file(SOCKET)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        tokio::spawn(serve(listener, auth, PairUrls::default()));
        let reply = tokio::task::spawn_blocking(move || request(&dir, &Request::Devices))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply, Reply::Devices { devices: vec![] });
    }

    #[tokio::test]
    async fn a_second_daemon_is_refused_and_a_dead_ones_socket_replaced() {
        let (_root, dir) = data_dir();
        let first = bind(&dir).unwrap();
        let error = bind(&dir).unwrap_err();
        assert!(error.to_string().contains("another"), "{error}");
        drop(first);
        // The file is still there, but nothing listens: a crashed daemon.
        assert!(dir.file(SOCKET).exists());
        bind(&dir).unwrap();
    }

    #[test]
    fn without_a_daemon_the_cli_says_how_to_start_it() {
        let (_root, dir) = data_dir();
        let error = request(&dir, &Request::Devices).unwrap_err();
        assert!(error.to_string().contains("make up"), "{error}");
    }

    #[test]
    fn a_non_socket_in_the_way_is_not_deleted() {
        let (_root, dir) = data_dir();
        fs::write(dir.file(SOCKET), "keep me").unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let error = runtime.block_on(async { bind(&dir).unwrap_err() });
        assert!(error.to_string().contains("not a socket"));
        assert_eq!(fs::read_to_string(dir.file(SOCKET)).unwrap(), "keep me");
    }
}
