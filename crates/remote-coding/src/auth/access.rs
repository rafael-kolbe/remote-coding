//! Cloudflare Access, checked again at the origin.
//!
//! Access stops strangers at Cloudflare's edge, and the tunnel is the only
//! way in from the internet; but anything that reaches the daemon some other
//! way (another container on the proxy network, a misrouted tunnel, a
//! forgotten port) would skip it. So every request that comes through the
//! tunnel must carry the JWT Access signs for each request
//! (`Cf-Access-Jwt-Assertion`), and it is checked here: signature by one of
//! the team's published keys, the application's audience, the team as
//! issuer, and not expired.
//!
//! The keys are fetched from the team's certs endpoint and kept; a token
//! signed with a key not seen yet triggers one refetch (Access rotates its
//! keys), at most once a minute so a flood of made-up key ids cannot make
//! the daemon hammer Cloudflare.

use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};

use jsonwebtoken::{Algorithm, DecodingKey, Validation, jwk::JwkSet};
use serde::Deserialize;
use tokio::sync::Mutex;

/// The header Access adds to every request it lets through.
pub(crate) const JWT_HEADER: &str = "cf-access-jwt-assertion";

/// Least time between two fetches of the keys.
const REFETCH_AFTER: Duration = Duration::from_secs(60);

/// Clock difference tolerated between Cloudflare and this PC.
const LEEWAY_SECONDS: u64 = 60;

/// Which Access application guards the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AccessConfig {
    /// The team's domain, `<team>.cloudflareaccess.com`.
    pub(crate) team_domain: String,
    /// The application's audience tag (AUD), from its overview page.
    pub(crate) audience: String,
}

impl AccessConfig {
    /// The configuration, from the team domain (with or without
    /// `https://`) and the audience tag.
    ///
    /// # Errors
    ///
    /// When either is empty or the domain is not a bare host name.
    pub(crate) fn new(team_domain: &str, audience: &str) -> Result<Self, String> {
        let team_domain = team_domain
            .trim()
            .trim_start_matches("https://")
            .trim_end_matches('/')
            .to_ascii_lowercase();
        let audience = audience.trim().to_owned();
        let host_like = !team_domain.is_empty()
            && team_domain
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
        if !host_like {
            return Err(format!(
                "the Access team domain must be like myteam.cloudflareaccess.com, not {team_domain:?}"
            ));
        }
        if audience.is_empty() {
            return Err("the Access audience tag is empty".into());
        }
        Ok(Self {
            team_domain,
            audience,
        })
    }

    /// Who signs the tokens, as their `iss` claim says it.
    fn issuer(&self) -> String {
        format!("https://{}", self.team_domain)
    }

    /// Where the team publishes its signing keys.
    pub(crate) fn certs_url(&self) -> String {
        format!("https://{}/cdn-cgi/access/certs", self.team_domain)
    }
}

/// Why a request was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AccessError {
    /// No token: the request did not come through Access.
    Missing,
    /// Not a token signed by the team's keys for this application, or
    /// expired.
    Invalid(String),
    /// The keys could not be fetched, so nothing can be checked.
    KeysUnavailable(String),
}

impl std::fmt::Display for AccessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => write!(f, "no Cloudflare Access token"),
            Self::Invalid(why) => write!(f, "invalid Cloudflare Access token: {why}"),
            Self::KeysUnavailable(why) => {
                write!(f, "Cloudflare Access keys unavailable: {why}")
            }
        }
    }
}

/// Who Access let through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AccessIdentity {
    /// The e-mail address they signed in to Access with, when the token
    /// names one (service tokens do not).
    pub(crate) email: Option<String>,
}

/// The claims read beyond the ones [`Validation`] checks.
#[derive(Deserialize)]
struct Claims {
    email: Option<String>,
}

/// Where the signing keys come from: the team's certs endpoint, or a fixed
/// set in tests.
pub(crate) trait KeySource: Send + Sync {
    /// The current keys.
    fn fetch(&self) -> Pin<Box<dyn Future<Output = Result<JwkSet, String>> + Send + '_>>;
}

/// The keys from a certs endpoint over HTTPS.
pub(crate) struct HttpKeys {
    url: String,
    client: reqwest::Client,
}

impl HttpKeys {
    /// Keys from `url`.
    ///
    /// # Errors
    ///
    /// When the HTTP client cannot be built (no TLS roots).
    pub(crate) fn new(url: String) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|error| error.to_string())?;
        Ok(Self { url, client })
    }
}

impl KeySource for HttpKeys {
    fn fetch(&self) -> Pin<Box<dyn Future<Output = Result<JwkSet, String>> + Send + '_>> {
        Box::pin(async move {
            let response = self
                .client
                .get(&self.url)
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(|error| error.to_string())?;
            response
                .json::<JwkSet>()
                .await
                .map_err(|error| error.to_string())
        })
    }
}

/// The keys as last fetched.
struct Keys {
    by_id: Vec<(String, DecodingKey)>,
    fetched: Option<Instant>,
}

/// Checks Access tokens for one application.
pub(crate) struct Verifier {
    validation: Validation,
    source: Box<dyn KeySource>,
    keys: Mutex<Keys>,
}

impl Verifier {
    /// A verifier for `config`, with keys from `source` (fetched on first
    /// use: the network may not be up yet when the daemon starts).
    pub(crate) fn new(config: &AccessConfig, source: Box<dyn KeySource>) -> Arc<Self> {
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_audience(&[&config.audience]);
        validation.set_issuer(&[config.issuer()]);
        validation.set_required_spec_claims(&["exp", "iss", "aud"]);
        validation.validate_nbf = true;
        validation.leeway = LEEWAY_SECONDS;
        Arc::new(Self {
            validation,
            source,
            keys: Mutex::new(Keys {
                by_id: Vec::new(),
                fetched: None,
            }),
        })
    }

    /// Checks the token of one request.
    ///
    /// # Errors
    ///
    /// See [`AccessError`].
    pub(crate) async fn verify(&self, token: Option<&str>) -> Result<AccessIdentity, AccessError> {
        let token = token
            .filter(|token| !token.is_empty())
            .ok_or(AccessError::Missing)?;
        let header = jsonwebtoken::decode_header(token)
            .map_err(|error| AccessError::Invalid(error.to_string()))?;
        let kid = header
            .kid
            .ok_or_else(|| AccessError::Invalid("no key id".into()))?;
        let key = self.key(&kid).await?;
        let data = jsonwebtoken::decode::<Claims>(token, &key, &self.validation)
            .map_err(|error| AccessError::Invalid(error.to_string()))?;
        Ok(AccessIdentity {
            email: data.claims.email,
        })
    }

    /// The key `kid`, refetching the set once if it is not known yet.
    async fn key(&self, kid: &str) -> Result<DecodingKey, AccessError> {
        let mut keys = self.keys.lock().await;
        if let Some(key) = find(&keys, kid) {
            return Ok(key);
        }
        let due = keys
            .fetched
            .is_none_or(|fetched| fetched.elapsed() >= REFETCH_AFTER);
        if !due {
            return Err(if keys.by_id.is_empty() {
                AccessError::KeysUnavailable("the last fetch failed".into())
            } else {
                AccessError::Invalid("unknown key id".into())
            });
        }
        keys.fetched = Some(Instant::now());
        let set = self
            .source
            .fetch()
            .await
            .map_err(AccessError::KeysUnavailable)?;
        keys.by_id = set
            .keys
            .iter()
            .filter_map(|jwk| {
                let id = jwk.common.key_id.clone()?;
                DecodingKey::from_jwk(jwk).ok().map(|key| (id, key))
            })
            .collect();
        find(&keys, kid).ok_or_else(|| AccessError::Invalid("unknown key id".into()))
    }
}

fn find(keys: &Keys, kid: &str) -> Option<DecodingKey> {
    keys.by_id
        .iter()
        .find(|(id, _)| id == kid)
        .map(|(_, key)| key.clone())
}

#[cfg(test)]
pub(crate) mod testing {
    //! Tokens signed like Access signs them, with test-only keys
    //! (`test-keys/`, generated for these tests and used nowhere else).

    use std::sync::atomic::{AtomicUsize, Ordering};

    use jsonwebtoken::{EncodingKey, Header};
    use serde_json::{Value, json};

    use super::*;

    /// The team every test token is for.
    pub(crate) const TEAM: &str = "testteam.cloudflareaccess.com";
    /// The application every test token is for.
    pub(crate) const AUDIENCE: &str = "test-audience-tag";

    /// A key pair: `trusted` is the team's, `attacker` is not.
    pub(crate) struct TestKey {
        der: &'static [u8],
        jwk: &'static str,
        kid: &'static str,
    }

    pub(crate) const TRUSTED: TestKey = TestKey {
        der: include_bytes!("test-keys/trusted.der"),
        jwk: include_str!("test-keys/trusted.jwk.json"),
        kid: "trusted-kid",
    };

    pub(crate) const ATTACKER: TestKey = TestKey {
        der: include_bytes!("test-keys/attacker.der"),
        jwk: include_str!("test-keys/attacker.jwk.json"),
        kid: "attacker-kid",
    };

    /// The config of the test application.
    pub(crate) fn config() -> AccessConfig {
        AccessConfig::new(TEAM, AUDIENCE).unwrap()
    }

    /// Claims as Access sends them, valid for the next ten minutes.
    pub(crate) fn claims() -> Value {
        let now = jsonwebtoken::get_current_timestamp();
        json!({
            "aud": [AUDIENCE],
            "iss": format!("https://{TEAM}"),
            "email": "me@example.com",
            "iat": now,
            "nbf": now,
            "exp": now + 600,
            "sub": "user-id",
        })
    }

    /// `claims` signed by `key`, naming `kid` as the key.
    pub(crate) fn sign_as(key: &TestKey, kid: &str, claims: &Value) -> String {
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some(kid.to_owned());
        jsonwebtoken::encode(&header, claims, &EncodingKey::from_rsa_der(key.der)).unwrap()
    }

    /// `claims` signed by the team's key.
    pub(crate) fn sign(claims: &Value) -> String {
        sign_as(&TRUSTED, TRUSTED.kid, claims)
    }

    /// A valid token.
    pub(crate) fn token() -> String {
        sign(&claims())
    }

    /// A key source with the team's public key, counting fetches.
    #[derive(Default)]
    pub(crate) struct FixedKeys {
        pub(crate) fetches: AtomicUsize,
        pub(crate) failing: bool,
    }

    impl KeySource for FixedKeys {
        fn fetch(&self) -> Pin<Box<dyn Future<Output = Result<JwkSet, String>> + Send + '_>> {
            self.fetches.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if self.failing {
                    return Err("unreachable".into());
                }
                let jwk = serde_json::from_str(TRUSTED.jwk).map_err(|e| e.to_string())?;
                Ok(JwkSet { keys: vec![jwk] })
            })
        }
    }

    /// Shared, so a test can count the fetches of a verifier's source.
    impl KeySource for Arc<FixedKeys> {
        fn fetch(&self) -> Pin<Box<dyn Future<Output = Result<JwkSet, String>> + Send + '_>> {
            self.as_ref().fetch()
        }
    }

    /// A verifier that trusts [`TRUSTED`].
    pub(crate) fn verifier() -> Arc<Verifier> {
        Verifier::new(&config(), Box::new(FixedKeys::default()))
    }

    /// The JWK of the attacker's key: unused by the team.
    pub(crate) fn attacker_jwk() -> &'static str {
        ATTACKER.jwk
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use axum::{Json, Router, routing::get};
    use serde_json::{Value, json};

    use super::{testing::*, *};

    #[test]
    fn config_takes_the_team_with_or_without_scheme_and_refuses_junk() {
        let config = AccessConfig::new("https://MyTeam.cloudflareaccess.com/", " aud ").unwrap();
        assert_eq!(config.team_domain, "myteam.cloudflareaccess.com");
        assert_eq!(config.audience, "aud");
        assert_eq!(
            config.certs_url(),
            "https://myteam.cloudflareaccess.com/cdn-cgi/access/certs"
        );
        assert!(AccessConfig::new("", "aud").is_err());
        assert!(AccessConfig::new("evil.example/path?x", "aud").is_err());
        assert!(AccessConfig::new("team.cloudflareaccess.com", "  ").is_err());
    }

    #[tokio::test]
    async fn a_token_access_signed_for_this_application_passes() {
        let identity = verifier().verify(Some(&token())).await.unwrap();
        assert_eq!(identity.email.as_deref(), Some("me@example.com"));
    }

    #[tokio::test]
    async fn a_request_without_a_token_is_refused() {
        let verifier = verifier();
        assert_eq!(verifier.verify(None).await, Err(AccessError::Missing));
        assert_eq!(verifier.verify(Some("")).await, Err(AccessError::Missing));
    }

    #[tokio::test]
    async fn tokens_that_are_not_the_teams_for_this_application_are_refused() {
        let verifier = verifier();
        let with = |change: &dyn Fn(&mut Value)| {
            let mut claims = claims();
            change(&mut claims);
            sign(&claims)
        };
        let now = jsonwebtoken::get_current_timestamp();
        let refused = [
            ("garbage", "not.a.jwt".to_owned()),
            (
                "another application",
                with(&|c| c["aud"] = json!(["other-aud"])),
            ),
            (
                "another team",
                with(&|c| c["iss"] = json!("https://evil.cloudflareaccess.com")),
            ),
            ("expired", with(&|c| c["exp"] = json!(now - 3600))),
            ("not valid yet", with(&|c| c["nbf"] = json!(now + 3600))),
            (
                "no expiry",
                with(&|c| drop(c.as_object_mut().unwrap().remove("exp"))),
            ),
            // Signed by someone else, claiming the team's key id.
            (
                "forged signature",
                sign_as(&ATTACKER, "trusted-kid", &claims()),
            ),
            // Signed by someone else with their own key id.
            ("unknown key", sign_as(&ATTACKER, "attacker-kid", &claims())),
        ];
        for (what, token) in refused {
            let result = verifier.verify(Some(&token)).await;
            assert!(
                matches!(result, Err(AccessError::Invalid(_))),
                "{what}: {result:?}"
            );
        }
    }

    #[tokio::test]
    async fn an_unsigned_token_is_refused() {
        let mut claims = claims();
        claims["email"] = json!("attacker@example.com");
        let body = data_encoding::BASE64URL_NOPAD.encode(claims.to_string().as_bytes());
        let header = data_encoding::BASE64URL_NOPAD
            .encode(br#"{"alg":"none","typ":"JWT","kid":"trusted-kid"}"#);
        let token = format!("{header}.{body}.");
        assert!(matches!(
            verifier().verify(Some(&token)).await,
            Err(AccessError::Invalid(_))
        ));
    }

    #[tokio::test]
    async fn unknown_key_ids_refetch_at_most_once_a_minute() {
        let source = Arc::new(FixedKeys::default());
        let verifier = Verifier::new(&config(), Box::new(Arc::clone(&source)));
        verifier.verify(Some(&token())).await.unwrap();
        verifier.verify(Some(&token())).await.unwrap();
        for _ in 0..5 {
            let made_up = sign_as(&ATTACKER, "made-up-kid", &claims());
            assert!(verifier.verify(Some(&made_up)).await.is_err());
        }
        assert_eq!(source.fetches.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn unreachable_keys_refuse_everything() {
        let verifier = Verifier::new(
            &config(),
            Box::new(FixedKeys {
                failing: true,
                ..FixedKeys::default()
            }),
        );
        for _ in 0..2 {
            assert!(matches!(
                verifier.verify(Some(&token())).await,
                Err(AccessError::KeysUnavailable(_))
            ));
        }
    }

    #[tokio::test]
    async fn keys_are_fetched_over_http_as_cloudflare_publishes_them() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let certs: Value = json!({
            "keys": [
                serde_json::from_str::<Value>(TRUSTED_JWK).unwrap(),
                serde_json::from_str::<Value>(attacker_jwk()).unwrap(),
            ],
            "public_cert": {"kid": "trusted-kid", "cert": "-----BEGIN CERTIFICATE-----…"},
            "public_certs": [],
        });
        let app = Router::new().route(
            "/cdn-cgi/access/certs",
            get(move || async move { Json(certs) }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await });
        let source =
            HttpKeys::new(format!("http://127.0.0.1:{port}/cdn-cgi/access/certs")).unwrap();
        let set = source.fetch().await.unwrap();
        assert_eq!(set.keys.len(), 2);
        let verifier = Verifier::new(&config(), Box::new(source));
        verifier.verify(Some(&token())).await.unwrap();
    }

    const TRUSTED_JWK: &str = include_str!("test-keys/trusted.jwk.json");
}
