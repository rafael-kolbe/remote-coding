//! Who may see and control the desktop from a phone.
//!
//! A phone becomes a known *device* by pairing: `remote-coding pair` on the
//! PC shows a QR code with a one-time code, valid for two minutes, and
//! reading it proves the phone was in front of the PC. The phone gets a
//! device token. A device token and a TOTP code then open a *session* of
//! 24 hours, the only thing that opens the screen stream.
//!
//! The PC keeps only hashes of tokens (see `token.rs`), in the data
//! directory. Too many wrong codes block every attempt for a while.
//! Revoking a device on the PC removes its sessions and ends its open
//! connections at once; so does signing out, for that session.
//!
//! Every method takes the time as unix seconds, so the tests can move it.

pub(crate) mod access;
mod audit;
mod store;
mod token;
mod totp;

#[cfg(test)]
mod tests;

use std::{
    collections::HashMap,
    fmt, io,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use data_encoding::HEXLOWER;
use protocol::ClaudeActivity;
pub(crate) use protocol::EndReason;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::watch;

pub(crate) use audit::{Audit, now};
pub(crate) use store::DataDir;
pub(crate) use token::{Token, TokenHash};
/// For tests elsewhere that make codes.
#[cfg(test)]
pub(crate) use totp::STEP_SECONDS as TOTP_STEP_SECONDS;
pub(crate) use totp::TotpSecret;

/// How long a session lasts, from sign-in; no inactivity limit (decided
/// with the user: one TOTP code a day).
pub(crate) const SESSION_SECONDS: u64 = 24 * 60 * 60;
/// How long a pairing code shown on the PC stays valid.
pub(crate) const PAIRING_SECONDS: u64 = 2 * 60;
/// Wrong codes in a row before attempts are blocked.
pub(crate) const MAX_FAILURES: u32 = 5;
/// How long they stay blocked.
pub(crate) const LOCKOUT_SECONDS: u64 = 5 * 60;

/// Devices, sessions and the last TOTP step used; written by the daemon.
const STATE_FILE: &str = "state.json";
/// The TOTP secret; written by `totp-setup` and `totp-confirm`.
pub(crate) const TOTP_FILE: &str = "totp.json";

/// A paired device's name on the PC: 8 hex digits, not a secret.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct DeviceId(String);

impl DeviceId {
    fn generate() -> io::Result<Self> {
        Ok(Self(HEXLOWER.encode(&token::random_bytes::<4>()?)))
    }

    /// The id as shown and typed on the PC.
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Device {
    id: DeviceId,
    name: String,
    token: TokenHash,
    paired_at: u64,
    last_login: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Session {
    token: TokenHash,
    device: DeviceId,
    expires: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Persisted {
    devices: Vec<Device>,
    sessions: Vec<Session>,
    /// TOTP steps up to this one were used already: a code is good once,
    /// so one seen over a shoulder or in a log is worthless afterwards.
    last_totp_step: Option<u64>,
}

/// The TOTP file. `confirmed` turns true once a code from the
/// authenticator app was checked against it: until then the app may not
/// have it, and signing in would lock the user out.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TotpFile {
    /// The secret, base32 (as the authenticator app shows it).
    pub(crate) secret: String,
    /// Whether a code from the app matched it.
    pub(crate) confirmed: bool,
}

/// A paired device, as `remote-coding devices` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DeviceSummary {
    /// Its id, for `devices revoke`.
    pub(crate) id: String,
    /// The name given when pairing.
    pub(crate) name: String,
    /// When it was paired (unix seconds).
    pub(crate) paired_at: u64,
    /// When it last signed in (unix seconds).
    pub(crate) last_login: Option<u64>,
}

impl From<&Device> for DeviceSummary {
    fn from(device: &Device) -> Self {
        Self {
            id: device.id.0.clone(),
            name: device.name.clone(),
            paired_at: device.paired_at,
            last_login: device.last_login,
        }
    }
}

/// A valid session, as a request presented it.
#[derive(Debug, Clone)]
pub(crate) struct SessionInfo {
    /// Its token's hash.
    pub(crate) token: TokenHash,
    /// The device it belongs to.
    pub(crate) device: DeviceId,
    /// When it ends (unix seconds).
    pub(crate) expires: u64,
}

/// Why an authentication step was refused.
#[derive(Debug)]
pub(crate) enum AuthError {
    /// Too many failures: nothing is checked until this has passed.
    Locked {
        /// Seconds left.
        seconds: u64,
    },
    /// Wrong, expired or reused code.
    Rejected,
    /// No device with that token.
    UnknownDevice,
    /// The PC has no confirmed TOTP secret.
    TotpNotSetUp,
    /// No device with that id.
    NotFound,
    /// The data directory could not be read or written.
    Storage(io::Error),
}

impl fmt::Display for AuthError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Locked { seconds } => {
                write!(formatter, "too many wrong codes: try again in {seconds} s")
            }
            Self::Rejected => formatter.write_str("wrong, expired or already used code"),
            Self::UnknownDevice => formatter.write_str("this device is not paired"),
            Self::TotpNotSetUp => {
                formatter.write_str("no TOTP secret yet: run `remote-coding totp-setup` on the PC")
            }
            Self::NotFound => formatter.write_str("no device with that id"),
            Self::Storage(error) => write!(formatter, "cannot use the data directory: {error}"),
        }
    }
}

impl std::error::Error for AuthError {}

impl From<io::Error> for AuthError {
    fn from(error: io::Error) -> Self {
        Self::Storage(error)
    }
}

struct Pairing {
    code: TokenHash,
    name: String,
    expires: u64,
}

#[derive(Default)]
struct Failures {
    count: u32,
    locked_until: u64,
}

struct State {
    persisted: Persisted,
    pairing: Option<Pairing>,
    failures: Failures,
}

struct LiveEntry {
    device: DeviceId,
    session: TokenHash,
    end: watch::Sender<Option<EndReason>>,
}

#[derive(Default)]
struct LiveConnections {
    next: u64,
    entries: HashMap<u64, LiveEntry>,
}

/// The daemon's authentication state; shared by the HTTP handlers, the
/// connections and the admin socket.
pub(crate) struct Auth {
    dir: DataDir,
    audit: Audit,
    state: Mutex<State>,
    live: Mutex<LiveConnections>,
    control: watch::Sender<bool>,
    /// Claude's latest desktop tool call, for the phones to show.
    activity: watch::Sender<Option<ClaudeActivity>>,
}

/// Locks a mutex even if a thread panicked holding it: the state behind
/// these is valid after every statement, and refusing every request
/// afterwards would lock the user out.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Auth {
    /// The state saved in `dir`, with direct control starting as
    /// `control_allowed`.
    ///
    /// # Errors
    ///
    /// When the saved state cannot be read.
    pub(crate) fn open(dir: DataDir, control_allowed: bool) -> io::Result<Self> {
        let persisted = dir.read_json::<Persisted>(STATE_FILE)?.unwrap_or_default();
        Ok(Self {
            audit: Audit::new(dir.clone()),
            dir,
            state: Mutex::new(State {
                persisted,
                pairing: None,
                failures: Failures::default(),
            }),
            live: Mutex::new(LiveConnections::default()),
            control: watch::Sender::new(control_allowed),
            activity: watch::Sender::new(None),
        })
    }

    /// The audit log.
    pub(crate) fn audit(&self) -> &Audit {
        &self.audit
    }

    fn save(&self, state: &State) -> io::Result<()> {
        self.dir.write_json(STATE_FILE, &state.persisted)
    }

    fn check_lock(state: &State, now: u64) -> Result<(), AuthError> {
        if now < state.failures.locked_until {
            return Err(AuthError::Locked {
                seconds: state.failures.locked_until - now,
            });
        }
        Ok(())
    }

    /// Counts a failure, blocking attempts once there are too many, and
    /// gives back `error` to return.
    fn fail(&self, state: &mut State, now: u64, step: &str, error: AuthError) -> AuthError {
        state.failures.count += 1;
        self.audit.record(
            "failure",
            json!({ "step": step, "reason": error.to_string(), "in_a_row": state.failures.count }),
        );
        if state.failures.count >= MAX_FAILURES {
            state.failures = Failures {
                count: 0,
                locked_until: now + LOCKOUT_SECONDS,
            };
            self.audit
                .record("locked", json!({ "seconds": LOCKOUT_SECONDS }));
        }
        error
    }

    /// Seconds left of a block after too many failures, if any.
    pub(crate) fn locked_for(&self, now: u64) -> Option<u64> {
        let state = locked(&self.state);
        (now < state.failures.locked_until).then(|| state.failures.locked_until - now)
    }

    /// Starts pairing a device called `name`: the code to show on the PC
    /// and when it expires. A new code replaces one not yet used.
    ///
    /// # Errors
    ///
    /// When no random code can be made.
    pub(crate) fn start_pairing(&self, name: &str, now: u64) -> Result<(Token, u64), AuthError> {
        let code = Token::generate()?;
        let expires = now + PAIRING_SECONDS;
        locked(&self.state).pairing = Some(Pairing {
            code: code.hash(),
            name: name.to_owned(),
            expires,
        });
        self.audit.record(
            "pairing_started",
            json!({ "name": name, "expires": expires }),
        );
        Ok((code, expires))
    }

    /// Pairs the phone presenting `code`: its new device token.
    ///
    /// # Errors
    ///
    /// [`AuthError::Locked`] while blocked; [`AuthError::Rejected`] for a
    /// wrong, expired or used code; storage errors.
    pub(crate) fn pair(&self, code: &str, now: u64) -> Result<(Token, DeviceSummary), AuthError> {
        let mut state = locked(&self.state);
        Self::check_lock(&state, now)?;
        let presented = TokenHash::of(code.trim());
        let valid = state
            .pairing
            .as_ref()
            .is_some_and(|pairing| pairing.code.matches(&presented) && now < pairing.expires);
        if !valid {
            return Err(self.fail(&mut state, now, "pair", AuthError::Rejected));
        }
        let Some(pairing) = state.pairing.take() else {
            return Err(AuthError::Rejected);
        };
        let token = Token::generate()?;
        let mut id = DeviceId::generate()?;
        while state.persisted.devices.iter().any(|device| device.id == id) {
            id = DeviceId::generate()?;
        }
        let device = Device {
            id,
            name: pairing.name,
            token: token.hash(),
            paired_at: now,
            last_login: None,
        };
        let summary = DeviceSummary::from(&device);
        state.persisted.devices.push(device);
        state.failures.count = 0;
        self.save(&state)?;
        self.audit.record(
            "paired",
            json!({ "device": summary.id, "name": summary.name }),
        );
        Ok((token, summary))
    }

    fn find_device(persisted: &Persisted, token: &str) -> Option<usize> {
        let presented = TokenHash::of(token);
        // Every device compared, no early exit: the time taken says
        // nothing about which one matched.
        let mut found = None;
        for (index, device) in persisted.devices.iter().enumerate() {
            if device.token.matches(&presented) {
                found = Some(index);
            }
        }
        found
    }

    /// Whether `device_token` belongs to a paired device.
    pub(crate) fn device_known(&self, device_token: Option<&str>) -> bool {
        device_token
            .is_some_and(|token| Self::find_device(&locked(&self.state).persisted, token).is_some())
    }

    /// Whether the PC has a confirmed TOTP secret.
    pub(crate) fn totp_ready(&self) -> bool {
        matches!(
            self.dir.read_json::<TotpFile>(TOTP_FILE),
            Ok(Some(TotpFile {
                confirmed: true,
                ..
            }))
        )
    }

    /// Opens a session for the device presenting `device_token` with TOTP
    /// `code`: the session token and what it grants.
    ///
    /// # Errors
    ///
    /// [`AuthError::Locked`] while blocked; [`AuthError::UnknownDevice`];
    /// [`AuthError::TotpNotSetUp`]; [`AuthError::Rejected`] for a wrong or
    /// reused code; storage errors.
    pub(crate) fn login(
        &self,
        device_token: Option<&str>,
        code: &str,
        now: u64,
    ) -> Result<(Token, SessionInfo), AuthError> {
        let mut state = locked(&self.state);
        Self::check_lock(&state, now)?;
        let Some(index) = device_token.and_then(|token| Self::find_device(&state.persisted, token))
        else {
            return Err(self.fail(&mut state, now, "login", AuthError::UnknownDevice));
        };
        let secret = match self.dir.read_json::<TotpFile>(TOTP_FILE)? {
            Some(TotpFile {
                secret,
                confirmed: true,
            }) => TotpSecret::from_base32(&secret)
                .ok_or_else(|| io::Error::other(format!("{TOTP_FILE}: unreadable secret")))?,
            _ => return Err(AuthError::TotpNotSetUp),
        };
        let last = state.persisted.last_totp_step;
        let Some(step) = secret
            .matching_step(code, now)
            .filter(|step| last.is_none_or(|last| *step > last))
        else {
            return Err(self.fail(&mut state, now, "login", AuthError::Rejected));
        };
        let token = Token::generate()?;
        let session = Session {
            token: token.hash(),
            device: state.persisted.devices[index].id.clone(),
            expires: now + SESSION_SECONDS,
        };
        state.persisted.last_totp_step = Some(step);
        state.persisted.devices[index].last_login = Some(now);
        state.persisted.sessions.retain(|old| old.expires > now);
        state.persisted.sessions.push(session.clone());
        state.failures.count = 0;
        self.save(&state)?;
        self.audit.record(
            "login",
            json!({ "device": session.device.as_str(), "session": session.token.short() }),
        );
        Ok((
            token,
            SessionInfo {
                token: session.token,
                device: session.device,
                expires: session.expires,
            },
        ))
    }

    /// The session `token` opens, if it is valid now.
    pub(crate) fn session(&self, token: &str, now: u64) -> Option<SessionInfo> {
        let presented = TokenHash::of(token);
        let state = locked(&self.state);
        let mut found = None;
        for session in &state.persisted.sessions {
            if session.token.matches(&presented) && session.expires > now {
                found = Some(SessionInfo {
                    token: session.token.clone(),
                    device: session.device.clone(),
                    expires: session.expires,
                });
            }
        }
        found
    }

    /// Ends the session `token`, and its open connections.
    ///
    /// # Errors
    ///
    /// When the state cannot be saved.
    pub(crate) fn logout(&self, token: &str) -> io::Result<()> {
        let presented = TokenHash::of(token);
        let mut state = locked(&self.state);
        let before = state.persisted.sessions.len();
        state
            .persisted
            .sessions
            .retain(|session| !session.token.matches(&presented));
        if state.persisted.sessions.len() != before {
            self.save(&state)?;
            self.audit
                .record("logout", json!({ "session": presented.short() }));
        }
        drop(state);
        self.end_connections(
            |entry| entry.session.matches(&presented),
            EndReason::LoggedOut,
        );
        Ok(())
    }

    /// The paired devices.
    pub(crate) fn devices(&self) -> Vec<DeviceSummary> {
        locked(&self.state)
            .persisted
            .devices
            .iter()
            .map(DeviceSummary::from)
            .collect()
    }

    /// Unpairs device `id`: its token and sessions stop working and its
    /// open connections end now.
    ///
    /// # Errors
    ///
    /// [`AuthError::NotFound`]; storage errors.
    pub(crate) fn revoke(&self, id: &str) -> Result<DeviceSummary, AuthError> {
        let mut state = locked(&self.state);
        let index = state
            .persisted
            .devices
            .iter()
            .position(|device| device.id.as_str() == id)
            .ok_or(AuthError::NotFound)?;
        let device = state.persisted.devices.remove(index);
        state
            .persisted
            .sessions
            .retain(|session| session.device != device.id);
        self.save(&state)?;
        drop(state);
        self.end_connections(|entry| entry.device == device.id, EndReason::Revoked);
        self.audit.record(
            "revoked",
            json!({ "device": device.id.as_str(), "name": device.name }),
        );
        Ok(DeviceSummary::from(&device))
    }

    /// Registers an open connection of `session`, ended (through
    /// [`LiveConnection::ended`]) by a revocation or sign-out.
    pub(crate) fn connect(self: &Arc<Self>, session: &SessionInfo) -> LiveConnection {
        let (end, ended) = watch::channel(None);
        let mut live = locked(&self.live);
        let id = live.next;
        live.next += 1;
        live.entries.insert(
            id,
            LiveEntry {
                device: session.device.clone(),
                session: session.token.clone(),
                end,
            },
        );
        LiveConnection {
            auth: Arc::clone(self),
            id,
            ended,
        }
    }

    fn end_connections(&self, which: impl Fn(&LiveEntry) -> bool, reason: EndReason) {
        for entry in locked(&self.live)
            .entries
            .values()
            .filter(|entry| which(entry))
        {
            entry.end.send_replace(Some(reason));
        }
    }

    /// Whether direct control is allowed now, and its changes.
    pub(crate) fn control(&self) -> watch::Receiver<bool> {
        self.control.subscribe()
    }

    /// Allows or forbids direct control from the phone (viewing goes on).
    pub(crate) fn set_control(&self, allowed: bool) {
        self.control.send_replace(allowed);
        self.audit.record("control", json!({ "allowed": allowed }));
    }

    /// Claude's latest desktop tool call, and its changes.
    pub(crate) fn activity(&self) -> watch::Receiver<Option<ClaudeActivity>> {
        self.activity.subscribe()
    }

    /// Tells the connected phones what Claude does now. Not audited here:
    /// the MCP server records each tool call itself.
    pub(crate) fn set_activity(&self, activity: ClaudeActivity) {
        self.activity.send_replace(Some(activity));
    }
}

/// An open connection, registered with [`Auth`] while it lives.
pub(crate) struct LiveConnection {
    auth: Arc<Auth>,
    id: u64,
    /// Becomes `Some` when the connection must end.
    pub(crate) ended: watch::Receiver<Option<EndReason>>,
}

impl Drop for LiveConnection {
    fn drop(&mut self) {
        locked(&self.auth.live).entries.remove(&self.id);
    }
}
