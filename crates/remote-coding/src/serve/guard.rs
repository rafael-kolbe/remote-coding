//! Who may talk to the daemon at all, before any authentication: requests
//! must name an allowed host and, from a browser, come from the same origin.
//!
//! Without this, any web page open in a browser on the PC could open the
//! WebSocket to `127.0.0.1:8084` and drive the desktop (cross-site
//! WebSocket hijacking), and a page on a domain that resolves to 127.0.0.1
//! could do it with a matching origin (DNS rebinding). Checking `Host`
//! defeats the second; checking `Origin` against `Host` the first.
//!
//! Behind the tunnel, the gate also demands Cloudflare Access's token on
//! every request (see [`crate::auth::access`]).

use std::sync::Arc;

use crate::auth::access::{self, Verifier};
use axum::{
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};

/// Host names (without port) requests may be addressed to.
#[derive(Debug, Clone)]
pub(crate) struct AllowedHosts(Vec<String>);

impl AllowedHosts {
    /// Only `host`: the public name, behind the tunnel.
    pub(crate) fn only(host: &str) -> Self {
        Self(vec![host.to_ascii_lowercase()])
    }

    /// The loopback names, plus `extra`.
    pub(crate) fn loopback_and(extra: &[String]) -> Self {
        let mut hosts: Vec<String> = ["localhost", "127.0.0.1", "[::1]"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        hosts.extend(extra.iter().map(|host| host.to_ascii_lowercase()));
        Self(hosts)
    }

    fn allows(&self, host: &str) -> bool {
        let name = hostname(host).to_ascii_lowercase();
        self.0.contains(&name)
    }
}

/// `host` without its port: `localhost:8084` → `localhost`,
/// `[::1]:8084` → `[::1]`.
fn hostname(host: &str) -> &str {
    if host.starts_with('[') {
        return host.find(']').map_or(host, |end| &host[..=end]);
    }
    host.split(':').next().unwrap_or(host)
}

/// Whether a request with these headers may go on. `Origin` is checked only
/// when present: browsers always send it on WebSocket handshakes and
/// cross-origin requests; programs on the PC that leave it out could drive
/// the X server directly anyway.
pub(crate) fn admits(allowed: &AllowedHosts, headers: &HeaderMap) -> Result<(), &'static str> {
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .ok_or("no Host header")?;
    if !allowed.allows(host) {
        return Err("host not allowed");
    }
    if let Some(origin) = headers.get(header::ORIGIN) {
        let origin = origin.to_str().map_err(|_| "unreadable Origin header")?;
        let origin_host = origin
            .strip_prefix("http://")
            .or_else(|| origin.strip_prefix("https://"))
            .ok_or("origin is not a web page")?;
        if !origin_host.eq_ignore_ascii_case(host) {
            return Err("cross-origin request");
        }
    }
    Ok(())
}

/// What one way in demands of every request.
#[derive(Clone)]
pub(crate) struct Gate {
    allowed: AllowedHosts,
    access: Option<Arc<Verifier>>,
}

impl Gate {
    /// Host and origin checks only: loopback and the local socket.
    pub(crate) const fn open(allowed: AllowedHosts) -> Self {
        Self {
            allowed,
            access: None,
        }
    }

    /// Host and origin checks, and a valid Access token: the tunnel.
    pub(crate) const fn access(allowed: AllowedHosts, verifier: Arc<Verifier>) -> Self {
        Self {
            allowed,
            access: Some(verifier),
        }
    }
}

/// Middleware: refuses requests [`admits`] rejects or, behind the tunnel,
/// without a valid Access token, and adds the headers that keep the PWA
/// from being framed (a page could otherwise overlay it and steer taps) or
/// from loading anything but itself. Who Access let through goes into the
/// request's extensions, for the audit log.
pub(crate) async fn guard(State(gate): State<Gate>, mut request: Request, next: Next) -> Response {
    if let Err(reason) = admits(&gate.allowed, request.headers()) {
        return (StatusCode::FORBIDDEN, reason).into_response();
    }
    if let Some(verifier) = &gate.access {
        let token = request
            .headers()
            .get(access::JWT_HEADER)
            .and_then(|value| value.to_str().ok());
        match verifier.verify(token).await {
            Ok(identity) => {
                request.extensions_mut().insert(identity);
            }
            Err(error) => {
                // Access stops strangers at Cloudflare: a refusal here means
                // something reached the daemon around it. Never the token.
                eprintln!(
                    "remote-coding: refused {} {}: {error}",
                    request.method(),
                    request.uri().path()
                );
                return (StatusCode::FORBIDDEN, "Cloudflare Access required").into_response();
            }
        }
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; img-src 'self' blob: data:; connect-src 'self'; \
             frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        ),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(header::HeaderName, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(name.clone(), HeaderValue::from_str(value).unwrap());
        }
        map
    }

    #[test]
    fn hostname_strips_ports_and_keeps_ipv6_brackets() {
        assert_eq!(hostname("localhost:8084"), "localhost");
        assert_eq!(hostname("127.0.0.1"), "127.0.0.1");
        assert_eq!(hostname("[::1]:8084"), "[::1]");
    }

    #[test]
    fn admits_loopback_hosts_from_their_own_origin() {
        let allowed = AllowedHosts::loopback_and(&[]);
        for host in [
            "localhost:8084",
            "127.0.0.1:8084",
            "[::1]:8084",
            "LOCALHOST:8084",
        ] {
            assert!(
                admits(&allowed, &headers(&[(header::HOST, host)])).is_ok(),
                "{host}"
            );
        }
        let same = headers(&[
            (header::HOST, "localhost:8084"),
            (header::ORIGIN, "http://localhost:8084"),
        ]);
        assert!(admits(&allowed, &same).is_ok());
    }

    #[test]
    fn rejects_foreign_hosts_and_cross_origin_requests() {
        let allowed = AllowedHosts::loopback_and(&[]);
        let rejected = [
            headers(&[]),
            headers(&[(header::HOST, "evil.example:8084")]),
            headers(&[(header::HOST, "localhost.evil.example")]),
            headers(&[
                (header::HOST, "localhost:8084"),
                (header::ORIGIN, "https://evil.example"),
            ]),
            headers(&[
                (header::HOST, "localhost:8084"),
                (header::ORIGIN, "http://localhost:9999"),
            ]),
            headers(&[(header::HOST, "localhost:8084"), (header::ORIGIN, "null")]),
            headers(&[
                (header::HOST, "localhost:8084"),
                (header::ORIGIN, "file://"),
            ]),
        ];
        for request in rejected {
            assert!(admits(&allowed, &request).is_err(), "{request:?}");
        }
    }

    #[test]
    fn extra_hosts_are_allowed_too() {
        let allowed = AllowedHosts::loopback_and(&["Remote.Example.com".into()]);
        let request = headers(&[
            (header::HOST, "remote.example.com"),
            (header::ORIGIN, "https://remote.example.com"),
        ]);
        assert!(admits(&allowed, &request).is_ok());
    }
}
