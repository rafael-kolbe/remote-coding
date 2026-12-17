//! The PC-only channel to the running daemon: `remote-coding pair`,
//! `devices` and `control` reach it over a unix socket in the data
//! directory. Revoking a device or switching control off must act on the
//! daemon's open connections, which only the daemon holds.
//!
//! Never over the network: the socket lives in the data directory (mode
//! `700`), so only the PC's user, in front of it, can use it. One request
//! per connection: a JSON line in, a JSON line out.

use std::{
    io::{self, BufRead as _, BufReader, Write as _},
    os::unix::{fs::FileTypeExt as _, fs::PermissionsExt as _, net::UnixStream},
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _},
    net::UnixListener,
};

use crate::auth::{self, Auth, AuthError, DataDir, DeviceSummary};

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
    /// The request failed.
    Error {
        /// Why.
        message: String,
    },
}

/// Binds the socket in `dir`. A socket left by a daemon that died is
/// replaced; one a running daemon answers on is not.
///
/// # Errors
///
/// When another daemon is running, the path is not a socket, or binding
/// fails.
pub(crate) fn bind(dir: &DataDir) -> io::Result<UnixListener> {
    let path = dir.file(SOCKET);
    if let Ok(metadata) = std::fs::symlink_metadata(&path) {
        if !metadata.file_type().is_socket() {
            return Err(io::Error::other(format!(
                "{} exists and is not a socket",
                path.display()
            )));
        }
        if UnixStream::connect(&path).is_ok() {
            return Err(io::Error::other(
                "another remote-coding daemon is running with this data directory",
            ));
        }
        std::fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Answers requests until the daemon stops.
pub(crate) async fn serve(listener: UnixListener, auth: Arc<Auth>, public_url: String) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            continue;
        };
        let (auth, public_url) = (Arc::clone(&auth), public_url.clone());
        tokio::spawn(async move {
            let (reader, mut writer) = stream.into_split();
            let mut line = String::new();
            let reply = match tokio::io::BufReader::new(reader.take(MAX_REQUEST_BYTES))
                .read_line(&mut line)
                .await
            {
                Ok(_) => match serde_json::from_str::<Request>(&line) {
                    Ok(request) => answer(&auth, &public_url, request, auth::now()),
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

/// Carries out one request.
pub(crate) fn answer(auth: &Auth, public_url: &str, request: Request, now: u64) -> Reply {
    let error = |error: AuthError| Reply::Error {
        message: error.to_string(),
    };
    match request {
        Request::Pair { name } => {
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
                    url: format!(
                        "{}/#pair={}",
                        public_url.trim_end_matches('/'),
                        code.as_str()
                    ),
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
    }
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
    use std::fs;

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
        let Reply::Pairing { url, expires_in } = answer(
            &auth,
            "http://localhost:8084/",
            Request::Pair {
                name: "pixel\u{7}".into(),
            },
            1000,
        ) else {
            panic!("not a pairing reply");
        };
        assert_eq!(expires_in, auth::PAIRING_SECONDS);
        let code = url.strip_prefix("http://localhost:8084/#pair=").unwrap();
        auth.pair(code, 1001).unwrap();
        assert_eq!(
            auth.devices()[0].name,
            "pixel",
            "control characters dropped"
        );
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
        let Reply::Devices { devices } = answer(&auth, "", Request::Devices, 0) else {
            panic!("not a device list");
        };
        assert_eq!(devices.len(), 1);
        let id = devices[0].id.clone();
        assert!(matches!(
            answer(&auth, "", Request::Revoke { id: id.clone() }, 0),
            Reply::Revoked { .. }
        ));
        assert!(matches!(
            answer(&auth, "", Request::Revoke { id }, 0),
            Reply::Error { .. }
        ));
        assert_eq!(
            answer(
                &auth,
                "",
                Request::Control {
                    allowed: Some(false)
                },
                0
            ),
            Reply::Control { allowed: false }
        );
        assert_eq!(
            answer(&auth, "", Request::Control { allowed: None }, 0),
            Reply::Control { allowed: false }
        );
    }

    #[tokio::test]
    async fn the_socket_is_private_and_answers_the_cli() {
        let (_root, dir) = data_dir();
        let auth = Arc::new(Auth::open(dir.clone(), true).unwrap());
        let listener = bind(&dir).unwrap();
        let mode = fs::metadata(dir.file(SOCKET)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        tokio::spawn(serve(listener, auth, "http://x".into()));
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
