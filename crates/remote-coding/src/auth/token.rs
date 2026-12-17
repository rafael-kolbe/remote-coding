//! Random secrets (device tokens, session tokens, pairing codes) and how the
//! PC keeps them: only as a SHA-256 hash, so the files in the data
//! directory are useless to whoever reads them. Each secret is 256 random
//! bits, so the hash needs no salt or slow function: there is nothing to
//! guess.

use std::fmt;

use data_encoding::{BASE64URL_NOPAD, HEXLOWER};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;

/// Random bytes from the operating system.
///
/// # Errors
///
/// When the system has no randomness to give (never on a working Linux).
pub(crate) fn random_bytes<const N: usize>() -> std::io::Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|error| std::io::Error::other(error.to_string()))?;
    Ok(bytes)
}

/// A secret handed to the phone once (in a cookie or a QR code) and never
/// stored: URL-safe base64 of 32 random bytes.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Token(String);

impl Token {
    /// A new random token.
    ///
    /// # Errors
    ///
    /// When the system has no randomness to give.
    pub(crate) fn generate() -> std::io::Result<Self> {
        Ok(Self(BASE64URL_NOPAD.encode(&random_bytes::<32>()?)))
    }

    /// The token as sent to the phone.
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    /// What the PC keeps of it.
    pub(crate) fn hash(&self) -> TokenHash {
        TokenHash::of(&self.0)
    }
}

/// Never printed: a token in a log line is a stolen token.
impl fmt::Debug for Token {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Token(..)")
    }
}

/// The SHA-256 of a token, in hex: what the data directory holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct TokenHash(String);

impl TokenHash {
    /// The hash of a presented secret, to look it up.
    pub(crate) fn of(secret: &str) -> Self {
        Self(HEXLOWER.encode(&Sha256::digest(secret.as_bytes())))
    }

    /// Equality in constant time: how long the comparison takes says
    /// nothing about how much of it matched.
    pub(crate) fn matches(&self, other: &Self) -> bool {
        self.0.as_bytes().ct_eq(other.0.as_bytes()).into()
    }

    /// A short, non-secret name for logs: the first 8 hex digits.
    pub(crate) fn short(&self) -> &str {
        self.0.get(..8).unwrap_or(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_long_random_and_url_safe() {
        let first = Token::generate().unwrap();
        let second = Token::generate().unwrap();
        assert_ne!(first, second);
        assert_eq!(first.as_str().len(), 43);
        assert!(
            first
                .as_str()
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
    }

    #[test]
    fn a_token_matches_its_hash_and_nothing_else() {
        let token = Token::generate().unwrap();
        assert!(token.hash().matches(&TokenHash::of(token.as_str())));
        assert!(!token.hash().matches(&TokenHash::of("guess")));
        assert!(!token.hash().matches(&Token::generate().unwrap().hash()));
    }

    #[test]
    fn debug_output_never_shows_the_token() {
        let token = Token::generate().unwrap();
        assert!(!format!("{token:?}").contains(token.as_str()));
    }

    #[test]
    fn the_short_name_is_a_prefix_of_the_hash() {
        let hash = TokenHash::of("x");
        assert_eq!(hash.short().len(), 8);
        assert!(hash.0.starts_with(hash.short()));
    }
}
