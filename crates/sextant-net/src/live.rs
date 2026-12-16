//! The trade site's live search: a WebSocket that names new listings of a search as they are
//! put up. It is the feature behind "Activate Live Search" on the site, and needs the same
//! signed-in session.
//!
//! [`watch`] blocks its thread until told to stop or until the connection ends, and says why it
//! ended ([`LiveEnd`]); reconnecting is the caller's business. The listings themselves are
//! fetched with [`TradeClient::fetch`](crate::TradeClient::fetch), through the rate limiter.

use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{HandshakeError, Message};

use crate::secrets::Secret;

/// How long a connection may take to be made and answered.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(12);
/// How often the thread looks at whether it should stop.
const POLL: Duration = Duration::from_millis(500);
/// A ping goes out after this much silence…
const PING_AFTER: Duration = Duration::from_secs(30);
/// …and a connection silent for this long is taken to be gone.
const DEAD_AFTER: Duration = Duration::from_secs(90);
/// The messages are lists of ids; one larger than this is not one of them.
const MAX_MESSAGE: usize = 1 << 20;
/// More ids than this in one message is a search so broad that nobody could act on it.
const MAX_IDS: usize = 100;

/// Where to connect, and as whom. Made by [`TradeClient::live_target`](crate::TradeClient::live_target),
/// which refuses to make one without a session or for any site but the official one.
#[derive(Clone, Debug)]
pub struct LiveTarget {
    pub(crate) url: String,
    pub(crate) origin: String,
    pub(crate) user_agent: String,
    pub(crate) session: Secret,
}

/// Why a live search ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveEnd {
    /// The caller asked for it.
    Stopped,
    /// The site refused the session.
    SessionRefused,
    /// The site no longer knows the search; searching again gives a new id.
    SearchGone,
    /// Too many connections, or too fast.
    RateLimited(Option<Duration>),
    /// The connection failed or was closed: worth trying again.
    Dropped(String),
    /// The site could not be reached at all (no address, no connection) or answered that it is
    /// down (HTTP 5xx): the network is down or the site is, which can last a while.
    Unreachable(String),
}

/// What a live search reports while it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveEvent {
    /// The site accepted the connection: from here on new listings are reported.
    Ready,
    /// New listings, as ids to fetch.
    New(Vec<String>),
}

/// What a message from the site means. The site has used more than one shape for the same
/// thing, so all of them are read and anything else is ignored.
pub fn parse_message(text: &str) -> Option<LiveEvent> {
    let v: Value = serde_json::from_str(text).ok()?;
    if v.get("auth").and_then(Value::as_bool) == Some(true) {
        return Some(LiveEvent::Ready);
    }
    let ids: Vec<String> = ["new", "result"]
        .into_iter()
        .filter_map(|key| v.get(key))
        .flat_map(|found| match found {
            Value::String(id) => vec![id.clone()],
            Value::Array(list) => list.iter().filter_map(|id| id.as_str().map(str::to_owned)).collect(),
            _ => Vec::new(),
        })
        // An id becomes part of an address, so nothing else is taken for one.
        .filter(|id| !id.is_empty() && id.len() <= 8192 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)))
        .take(MAX_IDS)
        .collect();
    (!ids.is_empty()).then_some(LiveEvent::New(ids))
}

/// Whether the site's answer to a message was a refusal of the session.
fn refused(text: &str) -> bool {
    serde_json::from_str::<Value>(text).ok().and_then(|v| v.get("auth")?.as_bool()) == Some(false)
}

fn dropped(what: impl std::fmt::Display, target: &LiveTarget) -> LiveEnd {
    LiveEnd::Dropped(what.to_string().replace(target.session.expose(), "<redacted>"))
}

fn connect(target: &LiveTarget) -> Result<(TcpStream, tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>), LiveEnd> {
    let fail = |what: String| dropped(what, target);
    let mut request = target.url.as_str().into_client_request().map_err(|_| fail("not a usable address".into()))?;
    let uri = request.uri().clone();
    let host = uri.host().unwrap_or_default().to_owned();
    let port = uri.port_u16().unwrap_or(if uri.scheme_str() == Some("ws") { 80 } else { 443 });
    let headers = request.headers_mut();
    let plain = |v: &str| HeaderValue::from_str(v).map_err(|_| fail("a request header could not be written".into()));
    headers.insert("Origin", plain(&target.origin)?);
    headers.insert("User-Agent", plain(&target.user_agent)?);
    let mut cookie = plain(&format!("POESESSID={}", target.session.expose()))?;
    cookie.set_sensitive(true);
    headers.insert("Cookie", cookie);

    let unreachable = |what: String| match dropped(what, target) {
        LiveEnd::Dropped(why) => LiveEnd::Unreachable(why),
        other => other,
    };
    let addresses = (host.as_str(), port).to_socket_addrs().map_err(|e| unreachable(format!("{host}: {e}")))?;
    let mut last = format!("{host} has no address");
    let mut tcp = None;
    for address in addresses {
        match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
            Ok(stream) => {
                tcp = Some(stream);
                break;
            }
            Err(e) => last = e.to_string(),
        }
    }
    let tcp = tcp.ok_or_else(|| unreachable(last))?;
    let timeouts = |t| tcp.set_read_timeout(Some(t)).and_then(|()| tcp.set_write_timeout(Some(CONNECT_TIMEOUT)));
    timeouts(CONNECT_TIMEOUT).map_err(|e| fail(e.to_string()))?;
    crate::usage::count(&target.url);
    // A second handle on the same socket, to change its timeout once TLS has taken the first.
    let handle = tcp.try_clone().map_err(|e| fail(e.to_string()))?;
    let config = WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE)).max_frame_size(Some(MAX_MESSAGE));
    // Redirects are not followed, so the cookie goes nowhere but to the address above.
    match tungstenite::client_tls_with_config(request, tcp, Some(config), None) {
        Ok((socket, _)) => {
            handle.set_read_timeout(Some(POLL)).map_err(|e| fail(e.to_string()))?;
            Ok((handle, socket))
        }
        Err(HandshakeError::Failure(tungstenite::Error::Http(response))) => Err(match response.status().as_u16() {
            401 | 403 => LiveEnd::SessionRefused,
            404 => LiveEnd::SearchGone,
            429 => LiveEnd::RateLimited(response.headers().get("retry-after").and_then(|v| crate::ratelimit::retry_after(v.to_str().ok()?))),
            status @ 500..=599 => LiveEnd::Unreachable(format!("the trade site answered HTTP {status}")),
            status => fail(format!("the trade site answered HTTP {status}")),
        }),
        Err(HandshakeError::Failure(e)) => Err(fail(e.to_string())),
        Err(HandshakeError::Interrupted(_)) => Err(fail("the trade site did not answer in time".into())),
    }
}

/// Connects and reports new listings to `on` until `stop` is set or the connection ends.
pub fn watch(target: &LiveTarget, stop: &AtomicBool, mut on: impl FnMut(LiveEvent)) -> LiveEnd {
    if stop.load(Ordering::Relaxed) {
        return LiveEnd::Stopped;
    }
    // `_tcp` is the second handle on the socket; it goes when the function does.
    let (_tcp, mut socket) = match connect(target) {
        Ok(open) => open,
        Err(end) => return end,
    };
    let (mut heard, mut pinged) = (Instant::now(), Instant::now());
    loop {
        if stop.load(Ordering::Relaxed) {
            let _ = socket.close(None);
            let _ = socket.flush();
            return LiveEnd::Stopped;
        }
        match socket.read() {
            Ok(message) => {
                heard = Instant::now();
                match message {
                    Message::Text(text) if refused(&text) => return LiveEnd::SessionRefused,
                    Message::Text(text) => {
                        if let Some(event) = parse_message(&text) {
                            on(event);
                            // Loading the listings can take a while; the site was not silent.
                            heard = Instant::now();
                        }
                    }
                    Message::Close(frame) => return dropped(frame.map_or_else(|| "the trade site closed the connection".to_owned(), |f| format!("the trade site closed the connection ({})", f.code)), target),
                    // Pings are answered by the next read or write.
                    _ => {}
                }
            }
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {
                let now = Instant::now();
                if now.duration_since(heard) > DEAD_AFTER {
                    return dropped("the connection went silent", target);
                }
                if now.duration_since(heard) > PING_AFTER && now.duration_since(pinged) > PING_AFTER {
                    pinged = now;
                    if let Err(e) = socket.send(Message::Ping(Default::default())) {
                        return dropped(e, target);
                    }
                }
            }
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => return dropped("the trade site closed the connection", target),
            Err(e) => return dropped(e, target),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::mpsc;
    use tungstenite::handshake::server::{ErrorResponse, Request, Response};

    const COOKIE: &str = "0123456789abcdef0123456789abcdef";

    fn target(port: u16) -> LiveTarget {
        LiveTarget { url: format!("ws://127.0.0.1:{port}/api/trade/live/Standard/abc"), origin: "https://www.pathofexile.com".into(), user_agent: "test".into(), session: Secret::new(COOKIE) }
    }

    /// A stand-in for the site: answers one connection with `serve`.
    fn site(serve: impl FnOnce(TcpStream) + Send + 'static) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || serve(listener.accept().unwrap().0));
        port
    }

    #[test]
    fn every_known_message_shape_is_read_and_the_rest_ignored() {
        assert_eq!(parse_message(r#"{"auth":true}"#), Some(LiveEvent::Ready));
        assert_eq!(parse_message(r#"{"new":["aa","bb"]}"#), Some(LiveEvent::New(vec!["aa".into(), "bb".into()])));
        assert_eq!(parse_message(r#"{"result":"eyJ0.eyJz_-.c2ln","count":1}"#), Some(LiveEvent::New(vec!["eyJ0.eyJz_-.c2ln".into()])));
        assert_eq!(parse_message(r#"{"result":["cc"],"count":1}"#), Some(LiveEvent::New(vec!["cc".into()])));
        for odd in ["", "[]", "null", "{}", r#"{"new":[]}"#, r#"{"new":7}"#, r#"{"auth":false}"#, r#"{"new":["../../account","a b","x?y"]}"#] {
            assert_eq!(parse_message(odd), None, "{odd}");
        }
        assert!(refused(r#"{"auth":false}"#) && !refused(r#"{"auth":true}"#) && !refused("{}"));
        let many = format!(r#"{{"new":[{}]}}"#, vec!["\"id\""; 5000].join(","));
        assert!(matches!(parse_message(&many), Some(LiveEvent::New(ids)) if ids.len() == MAX_IDS));
    }

    #[test]
    fn new_listings_arrive_and_stopping_hangs_up() {
        let (tx, rx) = mpsc::channel();
        let port = site(move |tcp| {
            #[allow(clippy::result_large_err)]
            let look = |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
                let header = |name: &str| req.headers().get(name).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
                tx.send((req.uri().path().to_owned(), header("cookie"), header("origin"))).unwrap();
                Ok(resp)
            };
            let mut socket = tungstenite::accept_hdr(tcp, look).unwrap();
            socket.send(Message::text(r#"{"auth":true}"#)).unwrap();
            socket.send(Message::text("not json")).unwrap();
            socket.send(Message::text(r#"{"new":["first"]}"#)).unwrap();
            // Wait for the close, so the listing was read before the socket goes.
            while socket.read().is_ok() {}
        });
        let stop = Arc::new(AtomicBool::new(false));
        let mut seen = Vec::new();
        let end = watch(&target(port), &stop, |e| {
            if matches!(e, LiveEvent::New(_)) {
                stop.store(true, Ordering::Relaxed);
            }
            seen.push(e);
        });
        assert_eq!(end, LiveEnd::Stopped);
        assert_eq!(seen, [LiveEvent::Ready, LiveEvent::New(vec!["first".into()])]);
        assert_eq!(rx.recv().unwrap(), ("/api/trade/live/Standard/abc".into(), format!("POESESSID={COOKIE}"), "https://www.pathofexile.com".into()));
    }

    #[test]
    fn refusals_are_told_apart() {
        for (answer, expect) in [
            ("HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n", LiveEnd::SessionRefused),
            ("HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n", LiveEnd::SessionRefused),
            ("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n", LiveEnd::SearchGone),
            ("HTTP/1.1 429 Too Many Requests\r\nRetry-After: 30\r\nContent-Length: 0\r\n\r\n", LiveEnd::RateLimited(Some(Duration::from_secs(30)))),
            // A broken answer must not become a time no clock can hold.
            ("HTTP/1.1 429 Too Many Requests\r\nRetry-After: 18446744073709551615\r\nContent-Length: 0\r\n\r\n", LiveEnd::RateLimited(Some(Duration::from_secs(6 * 3600)))),
            // A site that is down is waited out like a network that is.
            ("HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n", LiveEnd::Unreachable("the trade site answered HTTP 503".into())),
            // A redirect is an answer like any other: the cookie does not follow it.
            ("HTTP/1.1 302 Found\r\nLocation: http://evil.example/\r\nContent-Length: 0\r\n\r\n", LiveEnd::Dropped("the trade site answered HTTP 302".into())),
        ] {
            let port = site(move |mut tcp| {
                use std::io::{Read, Write};
                let _ = tcp.read(&mut [0; 2048]);
                let _ = tcp.write_all(answer.as_bytes());
            });
            assert_eq!(watch(&target(port), &AtomicBool::new(false), |_| {}), expect);
        }
        let port = site(|tcp| {
            let mut socket = tungstenite::accept(tcp).unwrap();
            socket.send(Message::text(r#"{"auth":false}"#)).unwrap();
            while socket.read().is_ok() {}
        });
        assert_eq!(watch(&target(port), &AtomicBool::new(false), |_| {}), LiveEnd::SessionRefused);
    }

    #[test]
    fn a_lost_connection_says_so_without_the_cookie() {
        let port = site(|tcp| drop(tungstenite::accept(tcp).unwrap()));
        assert!(matches!(watch(&target(port), &AtomicBool::new(false), |_| {}), LiveEnd::Dropped(_)));
        let LiveEnd::Dropped(why) = dropped(format!("odd error about {COOKIE}"), &target(1)) else { unreachable!() };
        assert!(!why.contains(COOKIE), "{why}");
        assert!(!format!("{:?}", target(1)).contains(COOKIE));
        assert_eq!(watch(&target(1), &AtomicBool::new(true), |_| {}), LiveEnd::Stopped);
    }

    #[test]
    fn a_site_that_cannot_be_reached_is_told_from_a_dropped_connection() {
        // A port nobody listens on any more: the connection is refused.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert!(matches!(watch(&target(port), &AtomicBool::new(false), |_| {}), LiveEnd::Unreachable(_)));
    }

    /// One connection to the real site, with a session it cannot know: what comes back must be
    /// an answer from the site (so the address, TLS and headers are right), and never `Ready`.
    #[test]
    #[ignore = "connects to www.pathofexile.com"]
    fn the_real_site_answers() {
        let target = LiveTarget {
            url: "wss://www.pathofexile.com/api/trade/live/Standard/NeK6wvKsw".into(),
            origin: "https://www.pathofexile.com".into(),
            user_agent: crate::http::DEFAULT_USER_AGENT.into(),
            session: Secret::new("0".repeat(32)),
        };
        let stop = AtomicBool::new(false);
        let mut events = Vec::new();
        let end = watch(&target, &stop, |e| {
            events.push(e);
            stop.store(true, Ordering::Relaxed);
        });
        eprintln!("{end:?} after {events:?}");
        assert!(matches!(end, LiveEnd::SessionRefused | LiveEnd::SearchGone | LiveEnd::RateLimited(_)), "{end:?}");
        assert_eq!(events, []);
    }
}
