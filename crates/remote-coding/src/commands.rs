//! The PC-only administration commands and what they print: pairing a
//! phone (a QR code in the terminal), listing and revoking devices,
//! switching direct control, and setting up the TOTP secret.
//!
//! TOTP setup takes two steps, so a secret the authenticator app never
//! got cannot lock the user out: `totp-setup` shows a new secret and keeps
//! it aside; `totp-confirm` checks a code from the app against it and only
//! then makes it the one sign-in uses. Until confirmed, the old secret (if
//! any) keeps working.

use std::{error::Error, io};

use qrcode::{QrCode, render::unicode::Dense1x2};
use serde_json::json;

use crate::{
    admin::{self, Reply, Request},
    auth::{self, Audit, DataDir, TOTP_FILE, TotpFile, TotpSecret},
};

/// A secret shown by `totp-setup`, waiting for `totp-confirm`.
const TOTP_PENDING_FILE: &str = "totp-pending.json";

type Outcome = Result<(), Box<dyn Error>>;

/// The data directory these commands work on.
///
/// # Errors
///
/// When there is no `$HOME` nor `$REMOTE_CODING_DATA`, or the directory is
/// not private.
pub(crate) fn data_dir() -> io::Result<DataDir> {
    let path = DataDir::default_path().ok_or_else(|| {
        io::Error::other("set REMOTE_CODING_DATA or HOME: no data directory to use")
    })?;
    DataDir::open(&path)
}

/// A QR code drawn with Unicode half blocks, two rows per line, inverted
/// for a terminal with light text on a dark background (the usual one):
/// the code's dark modules are left blank, its light ones drawn.
pub(crate) fn qr(text: &str) -> Result<String, Box<dyn Error>> {
    Ok(QrCode::new(text.as_bytes())?
        .render::<Dense1x2>()
        .dark_color(Dense1x2::Light)
        .light_color(Dense1x2::Dark)
        .quiet_zone(true)
        .build())
}

fn daemon_reply(request: &Request) -> Result<Reply, Box<dyn Error>> {
    match admin::request(&data_dir()?, request)? {
        Reply::Error { message } => Err(message.into()),
        reply => Ok(reply),
    }
}

/// `remote-coding pair`: through the domain, or through `adb reverse` if
/// `local`.
pub(crate) fn pair(name: &str, local: bool) -> Outcome {
    let Reply::Pairing { url, expires_in } = daemon_reply(&Request::Pair {
        name: name.to_owned(),
        local,
    })?
    else {
        return Err("unexpected answer from the daemon".into());
    };
    println!("{}", qr(&url)?);
    println!("Scan this with the phone's camera (valid for {expires_in} s, one phone):");
    println!("{url}");
    if local {
        println!("The phone must be on adb reverse to this PC first (make phone).");
    }
    println!("Then sign in with a code from the authenticator app.");
    Ok(())
}

/// `remote-coding devices`.
pub(crate) fn devices() -> Outcome {
    let Reply::Devices { devices } = daemon_reply(&Request::Devices)? else {
        return Err("unexpected answer from the daemon".into());
    };
    if devices.is_empty() {
        println!("No paired devices. Pair one with `make pair`.");
        return Ok(());
    }
    println!("{:<10} {:<22} {:<18} last sign-in", "id", "name", "paired");
    for device in devices {
        println!(
            "{:<10} {:<22} {:<18} {}",
            device.id,
            device.name,
            utc(device.paired_at),
            device.last_login.map_or_else(|| "never".to_owned(), utc)
        );
    }
    Ok(())
}

/// `remote-coding devices revoke <id>`.
pub(crate) fn revoke(id: &str) -> Outcome {
    let Reply::Revoked { device } = daemon_reply(&Request::Revoke { id: id.to_owned() })? else {
        return Err("unexpected answer from the daemon".into());
    };
    println!(
        "Revoked {} ({}): its sessions and open connections are gone.",
        device.id, device.name
    );
    Ok(())
}

/// `remote-coding control [on|off]`.
pub(crate) fn control(allowed: Option<bool>) -> Outcome {
    let Reply::Control { allowed } = daemon_reply(&Request::Control { allowed })? else {
        return Err("unexpected answer from the daemon".into());
    };
    if allowed {
        println!("Direct control from the phone: on.");
    } else {
        println!("Direct control from the phone: off (viewing only).");
    }
    Ok(())
}

/// `remote-coding totp-setup`.
pub(crate) fn totp_setup(replace: bool) -> Outcome {
    let secret = new_pending_secret(&data_dir()?, replace)?;
    println!("{}", qr(&secret.uri("pc"))?);
    println!("Scan this with Aegis or Google Authenticator,");
    println!("or type the key by hand: {}", secret.to_base32());
    println!("Then confirm with a code from the app: `make totp-confirm CODE=123456`.");
    Ok(())
}

fn new_pending_secret(dir: &DataDir, replace: bool) -> Result<TotpSecret, Box<dyn Error>> {
    if !replace
        && let Some(TotpFile {
            confirmed: true, ..
        }) = dir.read_json::<TotpFile>(TOTP_FILE)?
    {
        return Err(
            "TOTP is already set up. To make a new secret (the current one keeps \
                    working until the new one is confirmed), run `totp-setup --replace`"
                .into(),
        );
    }
    let secret = TotpSecret::generate()?;
    dir.write_json(
        TOTP_PENDING_FILE,
        &TotpFile {
            secret: secret.to_base32(),
            confirmed: false,
        },
    )?;
    Ok(secret)
}

/// `remote-coding totp-confirm <code>`.
pub(crate) fn totp_confirm(code: &str) -> Outcome {
    confirm_pending_secret(data_dir()?, code, auth::now())?;
    println!("TOTP is set up: phones sign in with codes from that app.");
    Ok(())
}

fn confirm_pending_secret(dir: DataDir, code: &str, now: u64) -> Outcome {
    let Some(pending) = dir.read_json::<TotpFile>(TOTP_PENDING_FILE)? else {
        return Err("no secret waiting: run `make totp-setup` first".into());
    };
    let secret = TotpSecret::from_base32(&pending.secret)
        .ok_or("the waiting secret is unreadable: run `make totp-setup` again")?;
    if secret.matching_step(code, now).is_none() {
        return Err("that code does not match: check the app's clock and try the next code".into());
    }
    dir.write_json(
        TOTP_FILE,
        &TotpFile {
            secret: pending.secret,
            confirmed: true,
        },
    )?;
    std::fs::remove_file(dir.file(TOTP_PENDING_FILE))?;
    Audit::new(dir).record("totp_set_up", json!({}));
    Ok(())
}

/// A unix time as `YYYY-MM-DD HH:MM` UTC.
fn utc(unix: u64) -> String {
    let days = unix / 86_400;
    let seconds = unix % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        seconds / 3600,
        seconds % 3600 / 60
    )
}

/// Days since 1970-01-01 to a calendar date (Howard Hinnant's algorithm,
/// for dates after the epoch).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt as _};

    use super::*;

    fn private_dir() -> (tempfile::TempDir, DataDir) {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let dir = DataDir::open(root.path()).unwrap();
        (root, dir)
    }

    fn code(secret: &TotpSecret, now: u64) -> String {
        format!("{:06}", secret.code(now / auth::TOTP_STEP_SECONDS))
    }

    #[test]
    fn a_secret_counts_only_once_confirmed_with_a_code() {
        let (_root, dir) = private_dir();
        let secret = new_pending_secret(&dir, false).unwrap();
        assert_eq!(
            dir.read_json::<TotpFile>(TOTP_FILE)
                .unwrap()
                .map(|f| f.confirmed),
            None
        );
        assert!(confirm_pending_secret(dir.clone(), "12345", 1_000_000).is_err());
        assert!(
            !dir.read_json::<TotpFile>(TOTP_FILE)
                .unwrap()
                .is_some_and(|f| f.confirmed)
        );
        confirm_pending_secret(dir.clone(), &code(&secret, 1_000_000), 1_000_000).unwrap();
        let saved = dir.read_json::<TotpFile>(TOTP_FILE).unwrap().unwrap();
        assert!(saved.confirmed);
        assert_eq!(saved.secret, secret.to_base32());
        assert!(!dir.file(TOTP_PENDING_FILE).exists());
        assert!(
            confirm_pending_secret(dir, "123456", 1_000_000).is_err(),
            "nothing left to confirm"
        );
    }

    #[test]
    fn replacing_keeps_the_old_secret_until_the_new_one_is_confirmed() {
        let (_root, dir) = private_dir();
        let first = new_pending_secret(&dir, false).unwrap();
        confirm_pending_secret(dir.clone(), &code(&first, 5_000), 5_000).unwrap();
        assert!(
            new_pending_secret(&dir, false).is_err(),
            "no silent replacement"
        );
        let second = new_pending_secret(&dir, true).unwrap();
        let saved = dir.read_json::<TotpFile>(TOTP_FILE).unwrap().unwrap();
        assert_eq!(
            saved.secret,
            first.to_base32(),
            "still the first until confirmed"
        );
        confirm_pending_secret(dir.clone(), &code(&second, 9_000), 9_000).unwrap();
        let saved = dir.read_json::<TotpFile>(TOTP_FILE).unwrap().unwrap();
        assert_eq!(saved.secret, second.to_base32());
    }

    #[test]
    fn formats_dates_in_utc() {
        assert_eq!(utc(0), "1970-01-01 00:00");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00");
        assert_eq!(utc(1_797_482_403), "2026-12-17 04:40");
    }

    #[test]
    fn draws_a_qr_code_with_half_blocks() {
        let drawn = qr("http://localhost:8084/#pair=abc").unwrap();
        assert!(drawn.lines().count() > 10);
        assert!(drawn.contains('█') || drawn.contains('▀') || drawn.contains('▄'));
    }
}
