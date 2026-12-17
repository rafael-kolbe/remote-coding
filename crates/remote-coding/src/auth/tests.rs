//! The authentication rules, with the clock moved by hand: pairing, TOTP
//! sign-in, the lockout, sessions, revocation and sign-out, persistence.

use std::{fs, os::unix::fs::PermissionsExt as _, sync::Arc};

use super::*;

/// A fixed "now": the tests move time from here.
const T0: u64 = 1_800_000_000;

struct Fixture {
    _root: tempfile::TempDir,
    dir: DataDir,
    auth: Arc<Auth>,
    secret: TotpSecret,
}

impl Fixture {
    /// An empty data directory with a confirmed TOTP secret.
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let dir = DataDir::open(root.path()).unwrap();
        let secret = TotpSecret::generate().unwrap();
        dir.write_json(
            TOTP_FILE,
            &TotpFile {
                secret: secret.to_base32(),
                confirmed: true,
            },
        )
        .unwrap();
        let auth = Arc::new(Auth::open(dir.clone(), true).unwrap());
        Self {
            _root: root,
            dir,
            auth,
            secret,
        }
    }

    fn code(&self, now: u64) -> String {
        format!("{:06}", self.secret.code(totp::step_at(now)))
    }

    /// A paired device's token.
    fn paired(&self, now: u64) -> Token {
        let (code, _) = self.auth.start_pairing("phone", now).unwrap();
        self.auth.pair(code.as_str(), now).unwrap().0
    }

    /// A signed-in session's token.
    fn signed_in(&self, now: u64) -> (Token, Token) {
        let device = self.paired(now);
        let (session, _) = self
            .auth
            .login(Some(device.as_str()), &self.code(now), now)
            .unwrap();
        (device, session)
    }

    fn reopened(&self) -> Auth {
        Auth::open(self.dir.clone(), true).unwrap()
    }
}

#[test]
fn a_pairing_code_pairs_once() {
    let fixture = Fixture::new();
    let (code, expires) = fixture.auth.start_pairing("pixel", T0).unwrap();
    assert_eq!(expires, T0 + PAIRING_SECONDS);
    let (token, device) = fixture.auth.pair(code.as_str(), T0 + 10).unwrap();
    assert_eq!(device.name, "pixel");
    assert!(fixture.auth.device_known(Some(token.as_str())));
    assert!(matches!(
        fixture.auth.pair(code.as_str(), T0 + 11),
        Err(AuthError::Rejected)
    ));
    assert_eq!(fixture.auth.devices().len(), 1);
}

#[test]
fn pairing_refuses_wrong_expired_and_replaced_codes() {
    let fixture = Fixture::new();
    assert!(matches!(
        fixture.auth.pair("anything", T0),
        Err(AuthError::Rejected)
    ));
    let (code, _) = fixture.auth.start_pairing("a", T0).unwrap();
    assert!(matches!(
        fixture.auth.pair(code.as_str(), T0 + PAIRING_SECONDS),
        Err(AuthError::Rejected)
    ));
    let (old, _) = fixture.auth.start_pairing("b", T0).unwrap();
    let (new, _) = fixture.auth.start_pairing("c", T0).unwrap();
    assert!(matches!(
        fixture.auth.pair(old.as_str(), T0),
        Err(AuthError::Rejected)
    ));
    assert!(fixture.auth.pair(new.as_str(), T0).is_ok());
}

#[test]
fn signing_in_takes_a_paired_device_and_the_current_code() {
    let fixture = Fixture::new();
    let device = fixture.paired(T0);
    let (session, info) = fixture
        .auth
        .login(Some(device.as_str()), &fixture.code(T0), T0)
        .unwrap();
    assert_eq!(info.expires, T0 + SESSION_SECONDS);
    let found = fixture.auth.session(session.as_str(), T0 + 1).unwrap();
    assert_eq!(found.device, info.device);
    assert_eq!(
        fixture.auth.devices()[0].last_login,
        Some(T0),
        "the device list shows the sign-in"
    );
}

#[test]
fn signing_in_refuses_unknown_devices_and_wrong_codes() {
    let fixture = Fixture::new();
    let code = fixture.code(T0);
    assert!(matches!(
        fixture.auth.login(None, &code, T0),
        Err(AuthError::UnknownDevice)
    ));
    assert!(matches!(
        fixture.auth.login(Some("not-a-device"), &code, T0),
        Err(AuthError::UnknownDevice)
    ));
    let device = fixture.paired(T0);
    let wrong = format!(
        "{:06}",
        (fixture.secret.code(totp::step_at(T0)) + 1) % 1_000_000
    );
    assert!(matches!(
        fixture.auth.login(Some(device.as_str()), &wrong, T0),
        Err(AuthError::Rejected)
    ));
    let stale = fixture.code(T0 - 5 * totp::STEP_SECONDS);
    assert!(matches!(
        fixture.auth.login(Some(device.as_str()), &stale, T0),
        Err(AuthError::Rejected)
    ));
}

#[test]
fn a_totp_code_works_once() {
    let fixture = Fixture::new();
    let device = fixture.paired(T0);
    let code = fixture.code(T0);
    assert!(fixture.auth.login(Some(device.as_str()), &code, T0).is_ok());
    assert!(matches!(
        fixture.auth.login(Some(device.as_str()), &code, T0 + 1),
        Err(AuthError::Rejected)
    ));
    // Nor an older one still inside the drift window.
    let previous = fixture.code(T0 - totp::STEP_SECONDS);
    assert!(matches!(
        fixture.auth.login(Some(device.as_str()), &previous, T0 + 1),
        Err(AuthError::Rejected)
    ));
    // The next step's code is fresh.
    let later = T0 + totp::STEP_SECONDS;
    assert!(
        fixture
            .auth
            .login(Some(device.as_str()), &fixture.code(later), later)
            .is_ok()
    );
}

#[test]
fn the_used_step_survives_a_restart() {
    let fixture = Fixture::new();
    let device = fixture.paired(T0);
    let code = fixture.code(T0);
    fixture
        .auth
        .login(Some(device.as_str()), &code, T0)
        .unwrap();
    assert!(matches!(
        fixture.reopened().login(Some(device.as_str()), &code, T0),
        Err(AuthError::Rejected)
    ));
}

#[test]
fn no_sign_in_without_a_confirmed_totp_secret() {
    let fixture = Fixture::new();
    let device = fixture.paired(T0);
    fixture
        .dir
        .write_json(
            TOTP_FILE,
            &TotpFile {
                secret: fixture.secret.to_base32(),
                confirmed: false,
            },
        )
        .unwrap();
    assert!(!fixture.auth.totp_ready());
    assert!(matches!(
        fixture
            .auth
            .login(Some(device.as_str()), &fixture.code(T0), T0),
        Err(AuthError::TotpNotSetUp)
    ));
    fs::remove_file(fixture.dir.file(TOTP_FILE)).unwrap();
    assert!(matches!(
        fixture
            .auth
            .login(Some(device.as_str()), &fixture.code(T0), T0),
        Err(AuthError::TotpNotSetUp)
    ));
}

#[test]
fn too_many_failures_block_even_the_right_code() {
    let fixture = Fixture::new();
    let device = fixture.paired(T0);
    for _ in 0..MAX_FAILURES {
        assert!(
            fixture
                .auth
                .login(Some(device.as_str()), "000000", T0)
                .is_err()
        );
    }
    assert_eq!(fixture.auth.locked_for(T0), Some(LOCKOUT_SECONDS));
    let code = fixture.code(T0);
    assert!(matches!(
        fixture.auth.login(Some(device.as_str()), &code, T0 + 1),
        Err(AuthError::Locked { .. })
    ));
    // Pairing is blocked too.
    let (pairing, _) = fixture.auth.start_pairing("x", T0).unwrap();
    assert!(matches!(
        fixture.auth.pair(pairing.as_str(), T0 + 1),
        Err(AuthError::Locked { .. })
    ));
    let after = T0 + LOCKOUT_SECONDS;
    assert_eq!(fixture.auth.locked_for(after), None);
    assert!(
        fixture
            .auth
            .login(Some(device.as_str()), &fixture.code(after), after)
            .is_ok()
    );
}

#[test]
fn unknown_devices_and_bad_pairing_codes_count_as_failures() {
    let fixture = Fixture::new();
    for attempt in 0..MAX_FAILURES {
        if attempt % 2 == 0 {
            let _ = fixture.auth.login(Some("stolen?"), "123456", T0);
        } else {
            let _ = fixture.auth.pair("guess", T0);
        }
    }
    assert!(fixture.auth.locked_for(T0).is_some());
}

#[test]
fn a_success_resets_the_failure_count() {
    let fixture = Fixture::new();
    let device = fixture.paired(T0);
    for _ in 0..MAX_FAILURES - 1 {
        let _ = fixture.auth.login(Some(device.as_str()), "000000", T0);
    }
    fixture
        .auth
        .login(Some(device.as_str()), &fixture.code(T0), T0)
        .unwrap();
    let _ = fixture.auth.login(Some(device.as_str()), "000000", T0);
    assert_eq!(fixture.auth.locked_for(T0), None);
}

#[test]
fn sessions_expire_after_a_day() {
    let fixture = Fixture::new();
    let (_, session) = fixture.signed_in(T0);
    assert!(
        fixture
            .auth
            .session(session.as_str(), T0 + SESSION_SECONDS - 1)
            .is_some()
    );
    assert!(
        fixture
            .auth
            .session(session.as_str(), T0 + SESSION_SECONDS)
            .is_none()
    );
    assert!(fixture.auth.session("made-up", T0).is_none());
}

#[test]
fn devices_and_sessions_survive_a_restart_pairing_codes_do_not() {
    let fixture = Fixture::new();
    let (device, session) = fixture.signed_in(T0);
    let (pending, _) = fixture.auth.start_pairing("later", T0).unwrap();
    let reopened = fixture.reopened();
    assert!(reopened.device_known(Some(device.as_str())));
    assert!(reopened.session(session.as_str(), T0 + 5).is_some());
    assert!(matches!(
        reopened.pair(pending.as_str(), T0),
        Err(AuthError::Rejected)
    ));
}

#[test]
fn the_state_file_holds_no_token() {
    let fixture = Fixture::new();
    let (device, session) = fixture.signed_in(T0);
    let saved = fs::read_to_string(fixture.dir.file(STATE_FILE)).unwrap();
    assert!(!saved.contains(device.as_str()));
    assert!(!saved.contains(session.as_str()));
    assert!(saved.contains(device.hash().short()));
    let audit = fs::read_to_string(fixture.dir.file("audit.jsonl")).unwrap();
    assert!(!audit.contains(device.as_str()));
    assert!(!audit.contains(session.as_str()));
    let mode = fs::metadata(fixture.dir.file(STATE_FILE))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn revoking_a_device_ends_its_sessions_and_connections() {
    let fixture = Fixture::new();
    let (device, session) = fixture.signed_in(T0);
    let (other_device, other_session) = fixture.signed_in(T0 + totp::STEP_SECONDS);
    let info = fixture.auth.session(session.as_str(), T0).unwrap();
    let other_info = fixture.auth.session(other_session.as_str(), T0).unwrap();
    let live = fixture.auth.connect(&info);
    let other_live = fixture.auth.connect(&other_info);

    let revoked = fixture.auth.revoke(info.device.as_str()).unwrap();
    assert_eq!(revoked.id, info.device.as_str());
    assert_eq!(*live.ended.borrow(), Some(EndReason::Revoked));
    assert_eq!(*other_live.ended.borrow(), None, "other devices go on");
    assert!(fixture.auth.session(session.as_str(), T0).is_none());
    assert!(!fixture.auth.device_known(Some(device.as_str())));
    assert!(fixture.auth.device_known(Some(other_device.as_str())));
    assert!(fixture.reopened().session(session.as_str(), T0).is_none());
    assert!(matches!(
        fixture.auth.revoke(info.device.as_str()),
        Err(AuthError::NotFound)
    ));
}

#[test]
fn signing_out_ends_that_session_only() {
    let fixture = Fixture::new();
    let (device, session) = fixture.signed_in(T0);
    let later = T0 + totp::STEP_SECONDS;
    let (second, _) = fixture
        .auth
        .login(Some(device.as_str()), &fixture.code(later), later)
        .unwrap();
    let info = fixture.auth.session(session.as_str(), later).unwrap();
    let second_info = fixture.auth.session(second.as_str(), later).unwrap();
    let live = fixture.auth.connect(&info);
    let second_live = fixture.auth.connect(&second_info);

    fixture.auth.logout(session.as_str()).unwrap();
    assert_eq!(*live.ended.borrow(), Some(EndReason::LoggedOut));
    assert_eq!(*second_live.ended.borrow(), None);
    assert!(fixture.auth.session(session.as_str(), later).is_none());
    assert!(fixture.auth.session(second.as_str(), later).is_some());
    assert!(fixture.auth.device_known(Some(device.as_str())));
}

#[test]
fn closed_connections_unregister() {
    let fixture = Fixture::new();
    let (_, session) = fixture.signed_in(T0);
    let info = fixture.auth.session(session.as_str(), T0).unwrap();
    drop(fixture.auth.connect(&info));
    assert!(locked(&fixture.auth.live).entries.is_empty());
}

#[test]
fn control_starts_as_asked_and_reports_changes() {
    let fixture = Fixture::new();
    let mut control = fixture.auth.control();
    assert!(*control.borrow_and_update());
    fixture.auth.set_control(false);
    assert!(control.has_changed().unwrap());
    assert!(!*control.borrow_and_update());
    let off = Auth::open(fixture.dir, false).unwrap();
    assert!(!*off.control().borrow());
}

#[test]
fn the_audit_log_records_each_step() {
    let fixture = Fixture::new();
    let (_, session) = fixture.signed_in(T0);
    let _ = fixture.auth.login(Some("x"), "000000", T0);
    fixture.auth.set_control(false);
    fixture.auth.logout(session.as_str()).unwrap();
    let id = fixture.auth.devices()[0].id.clone();
    fixture.auth.revoke(&id).unwrap();
    let text = fs::read_to_string(fixture.dir.file("audit.jsonl")).unwrap();
    let events: Vec<String> = text
        .lines()
        .map(|line| {
            serde_json::from_str::<serde_json::Value>(line).unwrap()["event"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(
        events,
        [
            "pairing_started",
            "paired",
            "login",
            "failure",
            "control",
            "logout",
            "revoked"
        ]
    );
}
