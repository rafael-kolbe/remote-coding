//! Time-based one-time codes (RFC 6238), as Google Authenticator and Aegis
//! make them: HMAC-SHA1, 6 digits, 30-second steps. Written here rather
//! than pulled from a crate: it is a few lines over `hmac`, and the RFC's
//! test vectors pin it down.

use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, KeyInit as _, Mac as _};
use sha1::Sha1;
use subtle::ConstantTimeEq as _;

use super::token::random_bytes;

/// Seconds per code.
pub(crate) const STEP_SECONDS: u64 = 30;
/// Digits per code.
const DIGITS: u32 = 6;
/// Steps before and after the current one still accepted: a phone clock a
/// little off, or a code typed just as it changed.
const DRIFT_STEPS: u64 = 1;

/// The shared secret: 160 bits, the size RFC 4226 recommends for SHA-1.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct TotpSecret(Vec<u8>);

/// Never printed: whoever sees the secret can make every code.
impl std::fmt::Debug for TotpSecret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("TotpSecret(..)")
    }
}

impl TotpSecret {
    /// A new random secret.
    ///
    /// # Errors
    ///
    /// When the system has no randomness to give.
    pub(crate) fn generate() -> std::io::Result<Self> {
        Ok(Self(random_bytes::<20>()?.to_vec()))
    }

    /// The secret as authenticator apps take it (base32, no padding).
    pub(crate) fn to_base32(&self) -> String {
        BASE32_NOPAD.encode(&self.0)
    }

    /// Reads a secret written by [`TotpSecret::to_base32`].
    pub(crate) fn from_base32(text: &str) -> Option<Self> {
        let bytes = BASE32_NOPAD.decode(text.as_bytes()).ok()?;
        (!bytes.is_empty()).then_some(Self(bytes))
    }

    /// The `otpauth://` URI an authenticator app scans.
    pub(crate) fn uri(&self, account: &str) -> String {
        format!(
            "otpauth://totp/remote-coding:{account}?secret={}&issuer=remote-coding&algorithm=SHA1&digits={DIGITS}&period={STEP_SECONDS}",
            self.to_base32()
        )
    }

    /// The code of `step` (RFC 4226 HOTP with the step as counter).
    pub(crate) fn code(&self, step: u64) -> u32 {
        let digest = match Hmac::<Sha1>::new_from_slice(&self.0) {
            Ok(mut mac) => {
                mac.update(&step.to_be_bytes());
                mac.finalize().into_bytes()
            }
            // HMAC takes keys of any length; this branch cannot run.
            Err(_) => return u32::MAX,
        };
        // Dynamic truncation: the low nibble of the last byte picks where
        // to read 31 bits. A 20-byte digest keeps the 4 bytes in range.
        let offset = usize::from(digest[digest.len() - 1] & 0x0f);
        let value = u32::from_be_bytes([
            digest[offset] & 0x7f,
            digest[offset + 1],
            digest[offset + 2],
            digest[offset + 3],
        ]);
        value % 10u32.pow(DIGITS)
    }

    /// The step `code` belongs to, if it is the code of the current step or
    /// one next to it; checked in constant time, every candidate compared.
    pub(crate) fn matching_step(&self, code: &str, now: u64) -> Option<u64> {
        let code = code.trim();
        if code.len() != DIGITS as usize || !code.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let current = step_at(now);
        let mut found = None;
        for step in current.saturating_sub(DRIFT_STEPS)..=current + DRIFT_STEPS {
            let expected = format!("{:0width$}", self.code(step), width = DIGITS as usize);
            if bool::from(expected.as_bytes().ct_eq(code.as_bytes())) {
                found = Some(step);
            }
        }
        found
    }
}

/// The step a unix time falls in.
pub(crate) fn step_at(unix_seconds: u64) -> u64 {
    unix_seconds / STEP_SECONDS
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The key of RFC 4226 and RFC 6238's SHA-1 vectors.
    fn rfc_secret() -> TotpSecret {
        TotpSecret(b"12345678901234567890".to_vec())
    }

    #[test]
    fn matches_the_rfc_4226_hotp_vectors() {
        let expected = [755_224, 287_082, 359_152, 969_429, 338_314];
        for (counter, code) in expected.into_iter().enumerate() {
            assert_eq!(rfc_secret().code(counter as u64), code, "counter {counter}");
        }
    }

    #[test]
    fn matches_the_rfc_6238_totp_vectors() {
        // The RFC lists 8 digits; the last 6 are the 6-digit code.
        for (time, code) in [
            (59, 287_082),
            (1_111_111_109, 81_804),
            (1_234_567_890, 5_924),
            (2_000_000_000, 279_037),
        ] {
            assert_eq!(rfc_secret().code(step_at(time)), code, "time {time}");
        }
    }

    #[test]
    fn accepts_the_current_and_neighbouring_steps_only() {
        let secret = rfc_secret();
        let now = 1_234_567_890;
        let step = step_at(now);
        let text = |step: u64| format!("{:06}", secret.code(step));
        assert_eq!(secret.matching_step(&text(step), now), Some(step));
        assert_eq!(secret.matching_step(&text(step - 1), now), Some(step - 1));
        assert_eq!(secret.matching_step(&text(step + 1), now), Some(step + 1));
        assert_eq!(secret.matching_step(&text(step - 2), now), None);
        assert_eq!(secret.matching_step(&text(step + 2), now), None);
    }

    #[test]
    fn rejects_malformed_codes() {
        let secret = rfc_secret();
        for code in ["", "12345", "1234567", "12a456", "１２３４５６"] {
            assert_eq!(secret.matching_step(code, 59), None, "{code:?}");
        }
        // Surrounding spaces (a paste) are fine.
        assert_eq!(secret.matching_step(" 287082 ", 59), Some(1));
    }

    #[test]
    fn base32_round_trips_and_the_uri_carries_it() {
        let secret = TotpSecret::generate().unwrap();
        let text = secret.to_base32();
        assert_eq!(TotpSecret::from_base32(&text), Some(secret.clone()));
        assert!(secret.uri("pc").contains(&format!("secret={text}")));
        assert!(
            secret
                .uri("pc")
                .starts_with("otpauth://totp/remote-coding:pc?")
        );
        assert_eq!(TotpSecret::from_base32("not base32!"), None);
        assert_eq!(TotpSecret::from_base32(""), None);
    }
}
