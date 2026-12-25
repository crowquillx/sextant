//! Minimal blocking HTTP abstraction so clients can be tested without a network.

use crate::error::NetError;
use std::fmt;
use std::time::Duration;

/// Default `User-Agent` sent by every client in this crate.
pub const DEFAULT_USER_AGENT: &str = concat!("sextant-overlay/", env!("CARGO_PKG_VERSION"), " (contact: tancodes@proton.me)");

/// HTTP verb used by this crate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// `GET`
    Get,
    /// `POST`
    Post,
}

/// A request handed to a [`Transport`].
#[derive(Clone, PartialEq, Eq)]
pub struct HttpRequest {
    /// Verb.
    pub method: Method,
    /// Absolute URL.
    pub url: String,
    /// Header name/value pairs.
    pub headers: Vec<(String, String)>,
    /// Body for `POST`.
    pub body: Option<String>,
}

impl HttpRequest {
    /// A `GET` request.
    pub fn get(url: impl Into<String>) -> Self {
        Self { method: Method::Get, url: url.into(), headers: Vec::new(), body: None }
    }

    /// A `POST` request with a JSON body.
    pub fn post_json(url: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            method: Method::Post,
            url: url.into(),
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: Some(body.into()),
        }
    }

    /// Adds a header.
    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_string(), value.into()));
        self
    }
}

// Hand-written so a session cookie can never end up in logs.
impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let headers: Vec<(&str, &str)> = self
            .headers
            .iter()
            .map(|(k, v)| {
                let secret = k.eq_ignore_ascii_case("cookie") || k.eq_ignore_ascii_case("authorization");
                (k.as_str(), if secret { "<redacted>" } else { v.as_str() })
            })
            .collect();
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("headers", &headers)
            .field("body", &self.body)
            .finish()
    }
}

/// A response returned by a [`Transport`]; any status code is a valid response.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HttpResponse {
    /// Status code.
    pub status: u16,
    /// Header name/value pairs (names in any case).
    pub headers: Vec<(String, String)>,
    /// Body decoded as text.
    pub body: String,
}

impl HttpResponse {
    /// Case-insensitive header lookup.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// Whether the status is 2xx.
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// A response whose body is kept as raw bytes (images).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HttpBytes {
    /// Status code.
    pub status: u16,
    /// Header name/value pairs (names in any case).
    pub headers: Vec<(String, String)>,
    /// Raw body.
    pub body: Vec<u8>,
}

impl HttpBytes {
    /// Case-insensitive header lookup.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// Something that can perform a blocking HTTP exchange.
pub trait Transport: Send + Sync {
    /// Sends the request. Non-2xx statuses are returned as `Ok`; only
    /// connection-level failures are errors.
    fn execute(&self, req: &HttpRequest) -> Result<HttpResponse, NetError>;

    /// Like [`Transport::execute`] but returns the body as bytes and fails with
    /// [`NetError::Decode`] when it is larger than `max_bytes`.
    ///
    /// [`HttpResponse::body`] is text and cannot carry binary data, so a transport
    /// has to implement this itself; the default refuses.
    fn execute_bytes(&self, req: &HttpRequest, max_bytes: u64) -> Result<HttpBytes, NetError> {
        let _ = (req, max_bytes);
        Err(NetError::InvalidInput("this transport cannot download binary data".into()))
    }
}

/// Real transport backed by `ureq` (rustls, gzip, optional HTTP/SOCKS proxy).
pub struct UreqTransport {
    agent: ureq::Agent,
}

impl UreqTransport {
    /// Builds a transport. `proxy` accepts `http://`, `socks4://`, `socks5://` URLs.
    pub fn new(proxy: Option<&str>, timeout: Duration) -> Result<Self, NetError> {
        Self::build(proxy, timeout, None)
    }

    /// Like [`UreqTransport::new`] but never follows redirects: a 3xx comes back as the
    /// response. Used wherever a request carries a session cookie or is restricted to
    /// an allow-list of hosts, so a redirect can never carry it somewhere else.
    pub fn without_redirects(proxy: Option<&str>, timeout: Duration) -> Result<Self, NetError> {
        Self::build(proxy, timeout, Some(0))
    }

    fn build(proxy: Option<&str>, timeout: Duration, max_redirects: Option<u32>) -> Result<Self, NetError> {
        let proxy = match proxy {
            Some(p) if !p.trim().is_empty() => Some(
                ureq::Proxy::new(p.trim()).map_err(|e| NetError::InvalidInput(format!("proxy URL: {e}")))?,
            ),
            _ => None,
        };
        let mut builder = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(timeout)).proxy(proxy);
        if let Some(n) = max_redirects {
            builder = builder.max_redirects(n);
        }
        let agent: ureq::Agent = builder.build().into();
        Ok(Self { agent })
    }

    fn call(&self, req: &HttpRequest) -> Result<ureq::http::Response<ureq::Body>, NetError> {
        let result = match req.method {
            Method::Get => {
                let mut b = self.agent.get(&req.url);
                for (k, v) in &req.headers {
                    b = b.header(k.as_str(), v.as_str());
                }
                b.call()
            }
            Method::Post => {
                let mut b = self.agent.post(&req.url);
                for (k, v) in &req.headers {
                    b = b.header(k.as_str(), v.as_str());
                }
                b.send(req.body.as_deref().unwrap_or(""))
            }
        };
        if !result.as_ref().is_err_and(before_connecting) {
            crate::usage::count(&req.url);
        }
        result.map_err(map_ureq_error)
    }
}

/// Largest response body accepted (the PoE1 stats document is ~2 MB, gem prices ~4 MB).
const MAX_BODY: u64 = 64 * 1024 * 1024;

impl Transport for UreqTransport {
    fn execute(&self, req: &HttpRequest) -> Result<HttpResponse, NetError> {
        let HttpBytes { status, headers, body } = self.execute_bytes(req, MAX_BODY)?;
        Ok(HttpResponse { status, headers, body: body_text(body) })
    }

    fn execute_bytes(&self, req: &HttpRequest, max_bytes: u64) -> Result<HttpBytes, NetError> {
        let mut resp = self.call(req)?;
        let status = resp.status().as_u16();
        let headers = resp
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
            .collect();
        let body = resp.body_mut().with_config().limit(max_bytes).read_to_vec().map_err(|e| match e {
            ureq::Error::BodyExceedsLimit(_) => NetError::Decode("response body too large".into()),
            other => map_ureq_error(other),
        })?;
        Ok(HttpBytes { status, headers, body })
    }
}

/// A body as text. One that is not UTF-8 (a page in Latin-1, a stray byte) is read with
/// replacement characters rather than failing the request as if the network were down.
fn body_text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn map_ureq_error(e: ureq::Error) -> NetError {
    match e {
        ureq::Error::StatusCode(status) => NetError::Http { status, message: String::new() },
        ureq::Error::BadUri(u) => NetError::InvalidInput(format!("bad URL: {u}")),
        other if before_connecting(&other) => NetError::Offline(format!("{}{other}", crate::error::NOT_CONNECTED)),
        other => NetError::Offline(other.to_string()),
    }
}

/// Failures that happen before a request can reach the server (see [`NetError::never_sent`]).
fn before_connecting(e: &ureq::Error) -> bool {
    use std::io::ErrorKind;
    match e {
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => true,
        ureq::Error::Timeout(t) => matches!(t, ureq::Timeout::Resolve | ureq::Timeout::Connect),
        ureq::Error::Io(io) => matches!(io.kind(), ErrorKind::ConnectionRefused | ErrorKind::NetworkUnreachable | ErrorKind::HostUnreachable | ErrorKind::AddrNotAvailable | ErrorKind::NotConnected),
        _ => false,
    }
}

/// Percent-encodes a path segment or query value (everything except RFC 3986 unreserved).
pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Undoes percent-encoding. A stray `%` stays as it is; bytes that are not UTF-8 are replaced.
pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(a), Some(b)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push((a * 16 + b) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    /// Scripted transport: pops queued responses and records requests.
    #[derive(Default)]
    pub struct MockTransport {
        pub responses: Mutex<VecDeque<Result<HttpResponse, NetError>>>,
        pub requests: Mutex<Vec<HttpRequest>>,
    }

    impl MockTransport {
        pub fn push(&self, status: u16, headers: &[(&str, &str)], body: &str) {
            self.responses.lock().unwrap().push_back(Ok(HttpResponse {
                status,
                headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
                body: body.to_string(),
            }));
        }
        pub fn push_err(&self, e: NetError) {
            self.responses.lock().unwrap().push_back(Err(e));
        }
        pub fn sent(&self) -> Vec<HttpRequest> {
            self.requests.lock().unwrap().clone()
        }
    }

    impl Transport for MockTransport {
        fn execute(&self, req: &HttpRequest) -> Result<HttpResponse, NetError> {
            self.requests.lock().unwrap().push(req.clone());
            self.responses.lock().unwrap().pop_front().unwrap_or_else(|| Err(NetError::Offline("no scripted response".into())))
        }
        fn execute_bytes(&self, req: &HttpRequest, _max_bytes: u64) -> Result<HttpBytes, NetError> {
            self.execute(req).map(|r| HttpBytes { status: r.status, headers: r.headers, body: r.body.into_bytes() })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_redacts_cookie() {
        let r = HttpRequest::get("https://x/").header("Cookie", "POESESSID=secretvalue").header("User-Agent", "ua");
        let s = format!("{r:?}");
        assert!(!s.contains("secretvalue"));
        assert!(s.contains("<redacted>"));
        assert!(s.contains("ua"));
    }

    #[test]
    fn a_body_that_is_not_utf8_is_still_text() {
        assert_eq!(body_text(b"Caf\xe9 {}".to_vec()), "Caf\u{FFFD} {}");
        assert_eq!(body_text("Kingsmarch ✓".as_bytes().to_vec()), "Kingsmarch ✓");
    }

    #[test]
    fn encodes_league_names() {
        assert_eq!(url_encode("Runes of Aldur"), "Runes%20of%20Aldur");
        assert_eq!(url_encode("HC/x?"), "HC%2Fx%3F");
    }
}
