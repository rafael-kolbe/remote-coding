//! The sign-in API the PWA calls before it may open the stream:
//!
//! - `GET /api/session`: where the phone stands (see [`SessionState`]);
//! - `POST /api/pair`: the code from the pairing QR, for a device token;
//! - `POST /api/login`: a TOTP code (with the device token), for a session;
//! - `POST /api/logout`: ends the session.
//!
//! Tokens travel in cookies the page's scripts cannot read (`HttpOnly`),
//! sent only by the PWA's own pages (`SameSite=Strict`) and only over
//! secure connections (`Secure`; `localhost` counts as one). The [`guard`]
//! in front refuses requests from other origins, so no other page can make
//! the phone's browser call these.
//!
//! [`guard`]: super::guard

use axum::{
    Extension, Json,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use protocol::{ApiError, ApiErrorKind, CodeRequest, SessionState, SessionStatus};

use super::AppState;
use crate::auth::{self, AuthError, SESSION_SECONDS, SessionInfo, access::AccessIdentity};

/// Cookie with the device token.
pub(crate) const DEVICE_COOKIE: &str = "rc_device";
/// Cookie with the session token.
pub(crate) const SESSION_COOKIE: &str = "rc_session";
/// Chrome keeps no cookie longer than 400 days; pairing again after that
/// is fine.
const DEVICE_COOKIE_SECONDS: u64 = 400 * 24 * 60 * 60;

/// The value of cookie `name` in a request.
pub(crate) fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value)
}

/// A `Set-Cookie` value. `value` is a token (URL-safe base64) or empty.
fn set_cookie(name: &str, value: &str, max_age: u64, path: &str) -> HeaderValue {
    let cookie = format!(
        "{name}={value}; Max-Age={max_age}; Path={path}; HttpOnly; Secure; SameSite=Strict"
    );
    // Names, paths and URL-safe base64 are all valid header characters.
    HeaderValue::from_str(&cookie).unwrap_or_else(|_| HeaderValue::from_static(""))
}

/// The valid session a request carries, if any.
pub(crate) fn session_of(state: &AppState, headers: &HeaderMap, now: u64) -> Option<SessionInfo> {
    cookie(headers, SESSION_COOKIE).and_then(|token| state.auth.session(token, now))
}

/// `GET /api/session`.
pub(crate) async fn status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Json<SessionStatus> {
    let now = auth::now();
    let session_state = if session_of(&state, &headers, now).is_some() {
        SessionState::Ready
    } else if !state.auth.device_known(cookie(&headers, DEVICE_COOKIE)) {
        SessionState::Unpaired
    } else if !state.auth.totp_ready() {
        SessionState::TotpMissing
    } else {
        SessionState::SignIn
    };
    Json(SessionStatus {
        state: session_state,
        locked_seconds: state.auth.locked_for(now).map(saturating_u32),
        other_way: state.other_way.clone(),
    })
}

/// `POST /api/pair`.
pub(crate) async fn pair(
    State(state): State<AppState>,
    Json(request): Json<CodeRequest>,
) -> Response {
    match state.auth.pair(&request.code, auth::now()) {
        Ok((token, _)) => (
            StatusCode::NO_CONTENT,
            [(
                header::SET_COOKIE,
                // Only the API reads it: the stream needs a session.
                set_cookie(DEVICE_COOKIE, token.as_str(), DEVICE_COOKIE_SECONDS, "/api"),
            )],
        )
            .into_response(),
        Err(error) => refusal(&error),
    }
}

/// `POST /api/login`. Through the tunnel, the audit log also gets who
/// Access let through.
pub(crate) async fn login(
    State(state): State<AppState>,
    identity: Option<Extension<AccessIdentity>>,
    headers: HeaderMap,
    Json(request): Json<CodeRequest>,
) -> Response {
    match state
        .auth
        .login(cookie(&headers, DEVICE_COOKIE), &request.code, auth::now())
    {
        Ok((token, session)) => {
            if let Some(Extension(identity)) = identity {
                state.auth.audit().record(
                    "access_login",
                    serde_json::json!({
                        "device": session.device.as_str(),
                        "email": identity.email,
                    }),
                );
            }
            (
                StatusCode::NO_CONTENT,
                [(
                    header::SET_COOKIE,
                    set_cookie(SESSION_COOKIE, token.as_str(), SESSION_SECONDS, "/"),
                )],
            )
                .into_response()
        }
        Err(error) => refusal(&error),
    }
}

/// `POST /api/logout`.
pub(crate) async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(token) = cookie(&headers, SESSION_COOKIE)
        && let Err(error) = state.auth.logout(token)
    {
        return refusal(&AuthError::Storage(error));
    }
    (
        StatusCode::NO_CONTENT,
        [(header::SET_COOKIE, set_cookie(SESSION_COOKIE, "", 0, "/"))],
    )
        .into_response()
}

fn refusal(error: &AuthError) -> Response {
    let (status, kind, locked_seconds) = match error {
        AuthError::Locked { seconds } => (
            StatusCode::TOO_MANY_REQUESTS,
            ApiErrorKind::Locked,
            Some(saturating_u32(*seconds)),
        ),
        AuthError::Rejected => (StatusCode::UNAUTHORIZED, ApiErrorKind::BadCode, None),
        AuthError::UnknownDevice => (StatusCode::UNAUTHORIZED, ApiErrorKind::Unpaired, None),
        AuthError::TotpNotSetUp => (StatusCode::CONFLICT, ApiErrorKind::TotpMissing, None),
        AuthError::NotFound => (StatusCode::NOT_FOUND, ApiErrorKind::BadRequest, None),
        AuthError::Storage(_) => {
            eprintln!("remote-coding: {error}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                ApiErrorKind::Internal,
                None,
            )
        }
    };
    (
        status,
        Json(ApiError {
            error: kind,
            locked_seconds,
        }),
    )
        .into_response()
}

fn saturating_u32(value: u64) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_cookie_among_several_headers_and_pairs() {
        let mut headers = HeaderMap::new();
        headers.append(
            header::COOKIE,
            HeaderValue::from_static("a=1; rc_device=dev"),
        );
        headers.append(header::COOKIE, HeaderValue::from_static("rc_session=ses"));
        assert_eq!(cookie(&headers, DEVICE_COOKIE), Some("dev"));
        assert_eq!(cookie(&headers, SESSION_COOKIE), Some("ses"));
        assert_eq!(cookie(&headers, "rc"), None);
        assert_eq!(cookie(&HeaderMap::new(), SESSION_COOKIE), None);
    }

    #[test]
    fn cookies_are_out_of_reach_of_scripts_and_other_sites() {
        let value = set_cookie(SESSION_COOKIE, "abc", 60, "/");
        let text = value.to_str().unwrap();
        for attribute in [
            "HttpOnly",
            "Secure",
            "SameSite=Strict",
            "Max-Age=60",
            "Path=/",
        ] {
            assert!(text.contains(attribute), "{text}");
        }
    }
}
