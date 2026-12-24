//! `sextant mcp`: a Model Context Protocol server on standard input and output, so that an AI
//! assistant can use Sextant's price checks, modifier tiers, crafting odds, map check, builds,
//! sheets and campaign guide (the tools are in [`crate::engine::mcp_tools`]).
//!
//! The wire format is JSON-RPC 2.0, one message per line. Both eras of the protocol are served:
//! revision 2026-07-28, where every request carries its version in `_meta` and there is no
//! handshake (`server/discover` tells what the server speaks), and the earlier revisions, which
//! open with `initialize`. Standard output carries protocol messages only; what Sextant has to
//! say otherwise goes to standard error.
//!
//! Requests are answered as they finish: a slow price check does not hold up a sheet lookup. A
//! request the client cancels gets no answer.

use std::collections::HashSet;
use std::io::{BufRead, Write};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::config::Config;
use crate::engine::mcp_review;
use crate::engine::mcp_tools::{self, Live, ToolResult, Tools};

/// Revisions where every request names its version (no handshake).
pub const MODERN: &[&str] = &["2026-07-28"];
/// Revisions that open with `initialize`, newest first.
pub const LEGACY: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;

const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const SERVER_INFO_KEY: &str = "io.modelcontextprotocol/serverInfo";

/// The longest message read: far more than any item text or build code.
const MAX_LINE: usize = 8 * 1024 * 1024;
/// How long answers still being worked on are waited for once the client has closed its end.
const DRAIN: Duration = Duration::from_secs(10);
/// How long the tool list may be cached: it only changes with a new version of Sextant.
const LIST_TTL_MS: u64 = 24 * 60 * 60 * 1000;

const INSTRUCTIONS: &str = "Sextant is a Path of Exile 1 and 2 overlay. These tools run its own checks on item text copied from the game with Ctrl+C (English client), on Path of Building codes and build links, and on its built-in reference data. To improve a character, start with saved_builds, then compare_builds against the better version the player names, then simulate_item for each candidate, and price_check for the best few. Settings such as the league come from the user's Sextant configuration. Nothing here signs in to pathofexile.com, and the trade site's rate limit is respected: when a price check has to wait, it says how long instead of waiting.";

/// What the server asks of its tools; [`Tools`] in the app, something smaller in tests.
pub trait Handler: Send + Sync + 'static {
    fn definitions(&self) -> Vec<Value>;
    /// `None` when there is no tool of that name.
    fn call(&self, name: &str, args: &Map<String, Value>) -> Option<ToolResult>;
}

impl Handler for Tools {
    fn definitions(&self) -> Vec<Value> {
        mcp_tools::definitions()
    }

    fn call(&self, name: &str, args: &Map<String, Value>) -> Option<ToolResult> {
        Tools::call(self, name, args)
    }
}

/// `sextant mcp`: serves until the client closes standard input.
pub fn run() -> i32 {
    let (cfg, error) = Config::load();
    if let Some(e) = error {
        crate::status::log(&format!("the settings could not be read, so the defaults are used: {e}"));
    }
    // Before the first request: the app's requests and lockouts count here too, and ours there.
    sextant_net::persist_rate_limits(&Config::state_dir());
    // Requests are counted only for players who turned the anonymous usage counts on; the app
    // sends them with its own report (see `engine::usage::hand_over`).
    let counting = cfg.general.share_usage;
    if counting {
        sextant_net::usage::start(Default::default());
    }
    let tools: Arc<dyn Handler> = Arc::new(Tools::new(Arc::new(Live::new(cfg))));
    let result = serve(std::io::BufReader::new(std::io::stdin()), std::io::stdout(), tools);
    if counting {
        crate::engine::usage::hand_over();
    }
    match result {
        Ok(()) => 0,
        Err(e) => {
            crate::status::log(&format!("the MCP client went away: {e}"));
            1
        }
    }
}

enum Event {
    Line(String),
    TooLong,
    Eof,
    /// A tool call finished: the key of its id, its id, and the answer.
    Done(String, Value, Value),
}

/// Reads one line of at most [`MAX_LINE`] bytes; `Ok(None)` at the end. A longer line is read to
/// its end and reported as too long.
fn read_line(input: &mut impl BufRead) -> std::io::Result<Option<Result<String, ()>>> {
    let mut line: Vec<u8> = Vec::new();
    let mut too_long = false;
    loop {
        let buf = input.fill_buf()?;
        if buf.is_empty() {
            return Ok((!line.is_empty() || too_long).then(|| if too_long { Err(()) } else { Ok(String::from_utf8_lossy(&line).into_owned()) }));
        }
        let (part, done) = match buf.iter().position(|b| *b == b'\n') {
            Some(i) => (&buf[..i], i + 1),
            None => (buf, buf.len()),
        };
        let end = done > part.len();
        if !too_long && line.len() + part.len() <= MAX_LINE {
            line.extend_from_slice(part);
        } else {
            too_long = true;
            line.clear();
        }
        input.consume(done);
        if end {
            return Ok(Some(if too_long { Err(()) } else { Ok(String::from_utf8_lossy(&line).into_owned()) }));
        }
    }
}

/// Serves `input` until it ends, writing to `out`. Fails only when `out` can no longer be written.
pub fn serve<R: BufRead + Send + 'static, W: Write>(mut input: R, out: W, handler: Arc<dyn Handler>) -> std::io::Result<()> {
    let (tx, rx) = mpsc::channel();
    {
        let tx = tx.clone();
        std::thread::Builder::new()
            .name("sextant-mcp-read".into())
            .spawn(move || {
                loop {
                    let event = match read_line(&mut input) {
                        Ok(Some(Ok(line))) => Event::Line(line),
                        Ok(Some(Err(()))) => Event::TooLong,
                        Ok(None) | Err(_) => break,
                    };
                    if tx.send(event).is_err() {
                        return;
                    }
                }
                let _ = tx.send(Event::Eof);
            })
            .expect("a thread");
    }
    let mut server = Server { out, handler, tx, running: HashSet::new(), cancelled: HashSet::new(), legacy: None };
    let mut closed: Option<Instant> = None;
    loop {
        let event = match closed {
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(at) => rx.recv_timeout(DRAIN.saturating_sub(at.elapsed())),
        };
        match event {
            Ok(Event::Line(line)) => server.message(&line)?,
            Ok(Event::TooLong) => server.write(&error(Value::Null, INVALID_REQUEST, "The message is too long.", None))?,
            Ok(Event::Eof) => closed = Some(Instant::now()),
            Ok(Event::Done(key, id, result)) => {
                server.running.remove(&key);
                if !server.cancelled.remove(&key) {
                    server.write(&json!({ "jsonrpc": "2.0", "id": id, "result": result }))?;
                }
            }
            Err(_) => break,
        }
        if closed.is_some() && server.running.is_empty() {
            break;
        }
    }
    Ok(())
}

struct Server<W: Write> {
    out: W,
    handler: Arc<dyn Handler>,
    tx: Sender<Event>,
    /// Tool calls being worked on, and those of them the client cancelled, by id.
    running: HashSet<String>,
    cancelled: HashSet<String>,
    /// The version an `initialize` agreed on.
    legacy: Option<String>,
}

fn error(id: Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut e = json!({ "code": code, "message": message });
    if let Some(d) = data {
        e["data"] = d;
    }
    json!({ "jsonrpc": "2.0", "id": id, "error": e })
}

fn server_info() -> Value {
    json!({ "name": "sextant", "title": "Sextant", "version": env!("CARGO_PKG_VERSION") })
}

fn supported() -> Vec<&'static str> {
    MODERN.iter().chain(LEGACY).copied().collect()
}

/// A result as revision 2026-07-28 wants it: its type, and who answered.
fn modern(mut result: Value) -> Value {
    result["resultType"] = json!("complete");
    result["_meta"] = json!({ SERVER_INFO_KEY: server_info() });
    result
}

/// A tool's answer: its JSON as text for every client, and as structured content for those that
/// read it. A failure the assistant can act on is a result marked as an error.
pub fn tool_result(result: ToolResult) -> Value {
    match result {
        Ok(value) => json!({
            "content": [{ "type": "text", "text": serde_json::to_string_pretty(&value).unwrap_or_default() }],
            "structuredContent": value,
            "isError": false,
        }),
        Err(message) => json!({ "content": [{ "type": "text", "text": message }], "isError": true }),
    }
}

impl<W: Write> Server<W> {
    fn write(&mut self, message: &Value) -> std::io::Result<()> {
        // serde_json escapes newlines inside strings, so a message stays on one line.
        let mut line = serde_json::to_vec(message).unwrap_or_default();
        line.push(b'\n');
        self.out.write_all(&line)?;
        self.out.flush()
    }

    fn message(&mut self, line: &str) -> std::io::Result<()> {
        if line.trim().is_empty() {
            return Ok(());
        }
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return self.write(&error(Value::Null, PARSE_ERROR, "Parse error.", None));
        };
        let Some(obj) = message.as_object() else {
            // Batches were taken out of the protocol in 2025-06-18.
            return self.write(&error(Value::Null, INVALID_REQUEST, "Expected one JSON-RPC message, not a batch.", None));
        };
        let id = obj.get("id").cloned();
        let id_ok = id.as_ref().is_none_or(|i| i.is_string() || i.is_i64() || i.is_u64());
        let method = obj.get("method").and_then(Value::as_str);
        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") || !id_ok {
            return self.write(&error(if id_ok { id.unwrap_or(Value::Null) } else { Value::Null }, INVALID_REQUEST, "Not a JSON-RPC 2.0 message.", None));
        }
        let Some(method) = method else {
            // An answer: this server asks the client nothing, so there is nothing to match it to.
            if obj.contains_key("result") || obj.contains_key("error") {
                return Ok(());
            }
            return self.write(&error(id.unwrap_or(Value::Null), INVALID_REQUEST, "The message has no method.", None));
        };
        let params = match obj.get("params") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(p)) => p.clone(),
            Some(_) => return self.write(&error(id.unwrap_or(Value::Null), INVALID_PARAMS, "params must be an object.", None)),
        };
        match id {
            None => {
                self.notification(method, &params);
                Ok(())
            }
            Some(id) => self.request(id, method, &params),
        }
    }

    fn notification(&mut self, method: &str, params: &Map<String, Value>) {
        if method == "notifications/cancelled"
            && let Some(key) = params.get("requestId").map(|id| id.to_string())
            && self.running.contains(&key)
        {
            self.cancelled.insert(key);
        }
        // `notifications/initialized` and anything else need nothing.
    }

    fn request(&mut self, id: Value, method: &str, params: &Map<String, Value>) -> std::io::Result<()> {
        let asked = params.get("_meta").and_then(|m| m.get(VERSION_KEY)).and_then(Value::as_str);
        // `initialize` is how an older client opens, whatever else it sends.
        let era = match asked {
            Some(v) if MODERN.contains(&v) && method != "initialize" => Some(v),
            Some(v) if !LEGACY.contains(&v) && method != "initialize" => {
                return self.write(&error(id, UNSUPPORTED_PROTOCOL_VERSION, "Unsupported protocol version", Some(json!({ "supported": supported(), "requested": v }))));
            }
            _ => None,
        };
        let wrap = |r: Value| if era.is_some() { modern(r) } else { r };
        let answer = |result: Value| json!({ "jsonrpc": "2.0", "id": id.clone(), "result": result });
        match method {
            "initialize" => {
                let wanted = params.get("protocolVersion").and_then(Value::as_str).unwrap_or_default();
                let version = LEGACY.iter().find(|v| **v == wanted).copied().unwrap_or(LEGACY[0]);
                self.legacy = Some(version.to_owned());
                self.write(&answer(json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false }, "prompts": { "listChanged": false } },
                    "serverInfo": server_info(),
                    "instructions": INSTRUCTIONS,
                })))
            }
            // Taken out in 2026-07-28; older clients still ask.
            "ping" if era.is_none() => self.write(&answer(json!({}))),
            "server/discover" => self.write(&answer(modern(json!({
                "supportedVersions": supported(),
                "capabilities": { "tools": { "listChanged": false }, "prompts": { "listChanged": false } },
                "instructions": INSTRUCTIONS,
                "ttlMs": LIST_TTL_MS,
                "cacheScope": "public",
            })))),
            "tools/list" => {
                let mut result = json!({ "tools": self.handler.definitions() });
                if era.is_some() {
                    result["ttlMs"] = json!(LIST_TTL_MS);
                    result["cacheScope"] = json!("public");
                }
                self.write(&answer(wrap(result)))
            }
            "prompts/list" => {
                let mut result = json!({ "prompts": mcp_review::prompts() });
                if era.is_some() {
                    result["ttlMs"] = json!(LIST_TTL_MS);
                    result["cacheScope"] = json!("public");
                }
                self.write(&answer(wrap(result)))
            }
            "prompts/get" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
                let none = Map::new();
                match mcp_review::prompt(name, params.get("arguments").and_then(Value::as_object).unwrap_or(&none)) {
                    Some(Ok(result)) => self.write(&answer(wrap(result))),
                    Some(Err(why)) => self.write(&error(id, INVALID_PARAMS, &why, None)),
                    None => self.write(&error(id, INVALID_PARAMS, &format!("Unknown prompt: {name}"), None)),
                }
            }
            "tools/call" => {
                let Some(name) = params.get("name").and_then(Value::as_str) else {
                    return self.write(&error(id, INVALID_PARAMS, "tools/call needs the tool's name.", None));
                };
                let args = match params.get("arguments") {
                    None | Some(Value::Null) => Map::new(),
                    Some(Value::Object(a)) => a.clone(),
                    Some(_) => return self.write(&error(id, INVALID_PARAMS, "arguments must be an object.", None)),
                };
                if !self.handler.definitions().iter().any(|d| d["name"] == name) {
                    return self.write(&error(id, INVALID_PARAMS, &format!("Unknown tool: {name}"), None));
                }
                let key = id.to_string();
                if !self.running.insert(key.clone()) {
                    return self.write(&error(id, INVALID_REQUEST, "A request with this id is still being worked on.", None));
                }
                let (handler, tx, name, modern_era) = (self.handler.clone(), self.tx.clone(), name.to_owned(), era.is_some());
                std::thread::Builder::new()
                    .name("sextant-mcp-tool".into())
                    .spawn(move || {
                        let called = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler.call(&name, &args)));
                        let result = match called {
                            Ok(Some(r)) => r,
                            Ok(None) => Err(format!("Unknown tool: {name}")),
                            Err(_) => Err("Sextant failed while working on this; the details are on its standard error.".to_owned()),
                        };
                        let result = tool_result(result);
                        let _ = tx.send(Event::Done(key, id, if modern_era { modern(result) } else { result }));
                    })
                    .expect("a thread");
                Ok(())
            }
            _ => self.write(&error(id, METHOD_NOT_FOUND, &format!("Method not found: {method}"), None)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Two tools: one that answers at once, one that waits for a signal so cancelling can be tried.
    struct Echo {
        gate: Mutex<Option<mpsc::Receiver<()>>>,
    }

    impl Handler for Echo {
        fn definitions(&self) -> Vec<Value> {
            vec![
                json!({ "name": "echo", "description": "Says it back.", "inputSchema": { "type": "object" } }),
                json!({ "name": "slow", "description": "Waits.", "inputSchema": { "type": "object" } }),
            ]
        }

        fn call(&self, name: &str, args: &Map<String, Value>) -> Option<ToolResult> {
            match name {
                "echo" => Some(match args.get("say") {
                    Some(v) => Ok(json!({ "said": v })),
                    None => Err("“say” is required.".into()),
                }),
                "slow" => {
                    let gate = self.gate.lock().unwrap().take();
                    if let Some(g) = gate {
                        let _ = g.recv_timeout(Duration::from_secs(5));
                    }
                    Some(Ok(json!({ "slow": true })))
                }
                _ => None,
            }
        }
    }

    /// Runs the server over these lines and returns what it wrote, one message per line.
    fn session(lines: &[Value], handler: Arc<dyn Handler>) -> Vec<Value> {
        let input: String = lines.iter().map(|l| format!("{l}\n")).collect();
        let mut out: Vec<u8> = Vec::new();
        serve(std::io::Cursor::new(input.into_bytes()), &mut out, handler).unwrap();
        let text = String::from_utf8(out).unwrap();
        text.lines().map(|l| serde_json::from_str(l).expect("every line is one JSON message")).collect()
    }

    fn echo() -> Arc<dyn Handler> {
        Arc::new(Echo { gate: Mutex::new(None) })
    }

    fn by_id(out: &[Value], id: i64) -> &Value {
        out.iter().find(|m| m["id"] == id).unwrap_or_else(|| panic!("no answer to {id}: {out:?}"))
    }

    fn meta() -> Value {
        json!({ VERSION_KEY: "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {} })
    }

    #[test]
    fn an_older_client_opens_with_initialize() {
        let out = session(
            &[
                json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } } }),
                json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
                json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
                json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "echo", "arguments": { "say": "hi\nthere" } } }),
                json!({ "jsonrpc": "2.0", "id": 4, "method": "ping" }),
            ],
            echo(),
        );
        assert_eq!(out.len(), 4, "the notification gets no answer: {out:?}");
        let init = &by_id(&out, 1)["result"];
        assert_eq!(init["protocolVersion"], "2025-06-18");
        assert_eq!(init["serverInfo"]["name"], "sextant");
        assert_eq!(init["capabilities"]["tools"]["listChanged"], false);
        let list = &by_id(&out, 2)["result"];
        assert_eq!(list["tools"][0]["name"], "echo");
        assert!(list.get("resultType").is_none(), "older revisions do not know it");
        let call = &by_id(&out, 3)["result"];
        assert_eq!(call["isError"], false);
        assert_eq!(call["structuredContent"]["said"], "hi\nthere");
        assert!(call["content"][0]["text"].as_str().unwrap().contains("hi\\nthere"));
        assert_eq!(by_id(&out, 4)["result"], json!({}));
    }

    #[test]
    fn an_unknown_older_version_gets_the_newest_older_one() {
        let out = session(&[json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2099-01-01" } })], echo());
        assert_eq!(out[0]["result"]["protocolVersion"], LEGACY[0]);
    }

    #[test]
    fn a_current_client_names_its_version_on_every_request() {
        let out = session(
            &[
                json!({ "jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": { "_meta": meta() } }),
                json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": { "_meta": meta() } }),
                json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "_meta": meta(), "name": "echo", "arguments": {} } }),
                json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/list", "params": { "_meta": { VERSION_KEY: "1900-01-01" } } }),
                json!({ "jsonrpc": "2.0", "id": 5, "method": "ping", "params": { "_meta": meta() } }),
            ],
            echo(),
        );
        let discover = &by_id(&out, 1)["result"];
        assert_eq!(discover["supportedVersions"][0], "2026-07-28");
        assert!(discover["supportedVersions"].as_array().unwrap().contains(&json!("2025-11-25")));
        assert_eq!((discover["resultType"].as_str(), discover["cacheScope"].as_str()), (Some("complete"), Some("public")));
        assert_eq!(discover["_meta"][SERVER_INFO_KEY]["name"], "sextant");
        let list = &by_id(&out, 2)["result"];
        assert_eq!(list["resultType"], "complete");
        assert!(list["ttlMs"].as_u64().unwrap() > 0);
        let call = &by_id(&out, 3)["result"];
        assert_eq!((call["resultType"].as_str(), call["isError"].as_bool()), (Some("complete"), Some(true)));
        assert_eq!(call["content"][0]["text"], "“say” is required.");
        let refused = &by_id(&out, 4)["error"];
        assert_eq!(refused["code"], UNSUPPORTED_PROTOCOL_VERSION);
        assert_eq!(refused["data"]["requested"], "1900-01-01");
        assert_eq!(by_id(&out, 5)["error"]["code"], METHOD_NOT_FOUND, "ping is gone in 2026-07-28");
    }

    #[test]
    fn broken_messages_get_the_right_errors() {
        let input = "not json\n[1,2]\n{\"jsonrpc\":\"1.0\",\"id\":1,\"method\":\"x\"}\n\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"resources/list\"}\n{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"nope\"}}\n{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"echo\",\"arguments\":[1]}}\n{\"jsonrpc\":\"2.0\",\"id\":5,\"result\":{}}\n{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"tools/list\",\"params\":7}";
        let mut out: Vec<u8> = Vec::new();
        serve(std::io::Cursor::new(input.as_bytes().to_vec()), &mut out, echo()).unwrap();
        let out: Vec<Value> = String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let codes: Vec<(Value, i64)> = out.iter().map(|m| (m["id"].clone(), m["error"]["code"].as_i64().unwrap())).collect();
        assert_eq!(
            codes,
            [
                (Value::Null, PARSE_ERROR),
                (Value::Null, INVALID_REQUEST),
                (json!(1), INVALID_REQUEST),
                (json!(2), METHOD_NOT_FOUND),
                (json!(3), INVALID_PARAMS),
                (json!(4), INVALID_PARAMS),
                (json!(6), INVALID_PARAMS),
            ]
        );
    }

    #[test]
    fn a_cancelled_call_gets_no_answer_and_others_do_not_wait_for_it() {
        let (open, gate) = mpsc::channel();
        let handler = Arc::new(Echo { gate: Mutex::new(Some(gate)) });
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        // Input arrives a line at a time, the way a client writes it.
        struct Pipe(mpsc::Receiver<Vec<u8>>, Vec<u8>);
        impl std::io::Read for Pipe {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.1.is_empty() {
                    match self.0.recv() {
                        Ok(b) => self.1 = b,
                        Err(_) => return Ok(0),
                    }
                }
                let n = buf.len().min(self.1.len());
                buf[..n].copy_from_slice(&self.1[..n]);
                self.1.drain(..n);
                Ok(n)
            }
        }
        let send = |v: Value| tx.send(format!("{v}\n").into_bytes()).unwrap();
        send(json!({ "jsonrpc": "2.0", "id": "a", "method": "tools/call", "params": { "name": "slow" } }));
        send(json!({ "jsonrpc": "2.0", "id": "b", "method": "tools/call", "params": { "name": "echo", "arguments": { "say": 1 } } }));
        send(json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": "a", "reason": "changed my mind" } }));
        let server = std::thread::spawn(move || {
            let mut out: Vec<u8> = Vec::new();
            serve(std::io::BufReader::new(Pipe(rx, Vec::new())), &mut out, handler).unwrap();
            out
        });
        // Let the cancellation arrive before the slow call ends, then close the input.
        std::thread::sleep(Duration::from_millis(200));
        open.send(()).unwrap();
        drop(tx);
        let out = String::from_utf8(server.join().unwrap()).unwrap();
        let out: Vec<Value> = out.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0]["id"], "b");
    }

    #[test]
    fn an_overlong_line_is_refused_and_the_next_one_read() {
        let mut input = vec![b'x'; MAX_LINE + 10];
        input.extend_from_slice(b"\n{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n");
        let mut out: Vec<u8> = Vec::new();
        serve(std::io::Cursor::new(input), &mut out, echo()).unwrap();
        let out: Vec<Value> = String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(out[0]["error"]["code"], INVALID_REQUEST);
        assert_eq!(out[1]["result"], json!({}));
    }

    /// The real tools over the protocol, on recorded data: the definitions are valid for both eras.
    #[test]
    fn the_real_tool_list_goes_out_whole() {
        let out = session(&[json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })], Arc::new(ToolsOnly));
        let tools = out[0]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), mcp_tools::definitions().len());
        for t in tools {
            assert!(t["name"].as_str().unwrap().chars().all(|c| c.is_ascii_lowercase() || c == '_'), "{t}");
        }
        let out = session(&[json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "campaign_step", "arguments": { "zone": "The Coast", "game": "poe1" } } })], Arc::new(ToolsOnly));
        assert_eq!(out[0]["result"]["structuredContent"]["visits"][0]["act"], 1, "{out:?}");
    }

    #[test]
    fn the_review_prompt_is_offered_and_filled_in() {
        let out = session(
            &[
                json!({ "jsonrpc": "2.0", "id": 1, "method": "prompts/list" }),
                json!({ "jsonrpc": "2.0", "id": 2, "method": "prompts/get", "params": { "name": "review_character", "arguments": { "target": "https://pobb.in/abc", "budget": "5 divine" } } }),
                json!({ "jsonrpc": "2.0", "id": 3, "method": "prompts/get", "params": { "name": "review_character" } }),
                json!({ "jsonrpc": "2.0", "id": 4, "method": "prompts/get", "params": { "name": "nope" } }),
            ],
            echo(),
        );
        assert_eq!(by_id(&out, 1)["result"]["prompts"][0]["name"], "review_character");
        let text = by_id(&out, 2)["result"]["messages"][0]["content"]["text"].as_str().unwrap();
        assert!(text.contains("https://pobb.in/abc") && text.contains("5 divine") && text.contains("simulate_item"), "{text}");
        assert_eq!((by_id(&out, 3)["error"]["code"].as_i64(), by_id(&out, 4)["error"]["code"].as_i64()), (Some(INVALID_PARAMS), Some(INVALID_PARAMS)));
    }

    /// The tools that need no data from anywhere.
    struct ToolsOnly;

    impl Handler for ToolsOnly {
        fn definitions(&self) -> Vec<Value> {
            mcp_tools::definitions()
        }

        fn call(&self, name: &str, args: &Map<String, Value>) -> Option<ToolResult> {
            mcp_tools::offline_call(name, args)
        }
    }
}
