//! The link protocol, version 1, as `plugin/src/protocol.js` defines it.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};
use subtle::ConstantTimeEq;

/// The protocol version both sides state in `hello` and `welcome`.
pub const PROTOCOL_VERSION: u64 = 1;
/// The WebSocket sub-protocol the plugin asks for.
pub const SUBPROTOCOL: &str = "bookworm.v1";
/// The ports the plugin may use, in the order the agent tries them. The
/// plugin's manifest lists exactly these.
pub const DEFAULT_PORTS: [u16; 3] = [47811, 47812, 47813];
/// The HTTP header that carries the secret on the HTTP fallback.
pub const SECRET_HEADER: &str = "X-BookWorm-Secret";
/// The longest time the agent holds a `/v1/next` request open.
pub const LONG_POLL_SECONDS: u64 = 25;

pub(crate) const PATH_LINK: &str = "/v1/link";
pub(crate) const PATH_HELLO: &str = "/v1/hello";
pub(crate) const PATH_NEXT: &str = "/v1/next";
pub(crate) const PATH_REPLY: &str = "/v1/reply";
pub(crate) const PATH_EVENT: &str = "/v1/event";

/// The largest message the agent accepts, on either transport.
pub(crate) const MAX_MESSAGE_BYTES: usize = 1 << 20;

/// A message: a JSON object with a string `type` and `id`.
pub(crate) type Message = Map<String, Value>;

/// Parses a message from the plugin. Like the plugin's own `parse`, it
/// refuses anything but an object with a string `type` and `id`.
pub(crate) fn parse(text: &[u8]) -> Result<Message, String> {
    let value: Value = serde_json::from_slice(text).map_err(|error| error.to_string())?;
    let Value::Object(message) = value else {
        return Err("message is not an object".into());
    };
    if !message.get("type").is_some_and(Value::is_string) || !message.get("id").is_some_and(Value::is_string) {
        return Err("message lacks a type or an id".into());
    }
    Ok(message)
}

/// The message's `type`.
pub(crate) fn kind(message: &Message) -> &str {
    message.get("type").and_then(Value::as_str).unwrap_or("")
}

/// A string field of a message, if it is a string.
pub(crate) fn text<'a>(message: &'a Message, field: &str) -> Option<&'a str> {
    message.get(field).and_then(Value::as_str)
}

/// A new message ID: `a`, the time in milliseconds and a counter, so IDs
/// differ within one process and across restarts.
pub(crate) fn new_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed) + 1;
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis());
    format!("a{millis:x}.{count:x}")
}

/// Compares a secret the plugin sent with the agent's, in constant time
/// for secrets of the same length.
pub(crate) fn same_secret(given: &[u8], secret: &str) -> bool {
    bool::from(given.ct_eq(secret.as_bytes()))
}

/// Whether an `Origin` header is a web page's: it starts with `http://` or
/// `https://`, in any case. The Node server decides the same way; other
/// origins, such as `null` or none at all, pass.
pub(crate) fn is_web_origin(origin: &[u8]) -> bool {
    let starts = |prefix: &[u8]| origin.len() >= prefix.len() && origin[..prefix.len()].eq_ignore_ascii_case(prefix);
    starts(b"http://") || starts(b"https://")
}

/// Why a hello was refused.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    NotHello,
    Secret,
    Protocol(String),
}

/// Checks a hello and returns the welcome to send.
pub(crate) fn welcome(hello: &Message, secret: &str, agent: &str) -> Result<Message, Refusal> {
    if kind(hello) != "hello" {
        return Err(Refusal::NotHello);
    }
    let given = text(hello, "secret").map(str::as_bytes);
    if !given.is_some_and(|given| same_secret(given, secret)) {
        return Err(Refusal::Secret);
    }
    let protocol = hello.get("protocol");
    if protocol.and_then(Value::as_f64) != Some(PROTOCOL_VERSION as f64) {
        let shown = protocol.map_or_else(|| "none".to_string(), Value::to_string);
        return Err(Refusal::Protocol(shown));
    }
    let mut welcome = Map::new();
    welcome.insert("type".into(), "welcome".into());
    welcome.insert("id".into(), new_id().into());
    welcome.insert("replyTo".into(), hello.get("id").cloned().unwrap_or(Value::Null));
    welcome.insert("protocol".into(), PROTOCOL_VERSION.into());
    welcome.insert("agent".into(), agent.into());
    Ok(welcome)
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NotHello => f.write_str("the first message is not a hello"),
            Refusal::Secret => f.write_str("wrong or missing secret"),
            Refusal::Protocol(version) => write!(f, "protocol {version}, the agent speaks {PROTOCOL_VERSION}"),
        }
    }
}

/// The `wait` of a long poll, as the Node server reads it: a number of
/// seconds, anything else counting as none, capped at `max`.
pub(crate) fn long_poll_wait(query: Option<&str>, max: std::time::Duration) -> std::time::Duration {
    let wait = query
        .into_iter()
        .flat_map(|query| query.split('&'))
        .find_map(|pair| pair.strip_prefix("wait="))
        .and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|seconds| *seconds > 0.0)
        .unwrap_or(0.0);
    std::time::Duration::from_secs_f64(wait.min(max.as_secs_f64()))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;

    const SECRET: &str = "kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk";

    fn message(value: Value) -> Message {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn parse_wants_an_object_with_type_and_id() {
        assert!(parse(br#"{"type":"ping","id":"a1"}"#).is_ok());
        assert!(parse(b"[]").is_err());
        assert!(parse(b"null").is_err());
        assert!(parse(br#"{"type":"ping"}"#).is_err());
        assert!(parse(br#"{"type":1,"id":"a1"}"#).is_err());
        assert!(parse(b"{").is_err());
    }

    #[test]
    fn ids_differ() {
        assert_ne!(new_id(), new_id());
        assert!(new_id().starts_with('a'));
    }

    #[test]
    fn web_origins() {
        assert!(is_web_origin(b"https://example.com"));
        assert!(is_web_origin(b"HTTP://localhost:3000"));
        assert!(!is_web_origin(b"null"));
        assert!(!is_web_origin(b"file://"));
        assert!(!is_web_origin(b"uxp://"));
        assert!(!is_web_origin(b"http:"));
    }

    #[test]
    fn secrets() {
        assert!(same_secret(SECRET.as_bytes(), SECRET));
        assert!(!same_secret(b"k", SECRET));
        assert!(!same_secret(&SECRET.as_bytes()[1..], SECRET));
        assert!(!same_secret("x".repeat(43).as_bytes(), SECRET));
    }

    #[test]
    fn welcome_checks_the_hello() {
        let hello = json!({"type": "hello", "id": "p1", "protocol": 1, "secret": SECRET});
        let answer = welcome(&message(hello.clone()), SECRET, "test").unwrap();
        assert_eq!(answer["type"], "welcome");
        assert_eq!(answer["replyTo"], "p1");
        assert_eq!(answer["protocol"], 1);
        assert_eq!(answer["agent"], "test");

        let mut wrong = hello.clone();
        wrong["secret"] = json!("x".repeat(43));
        assert_eq!(welcome(&message(wrong), SECRET, "t"), Err(Refusal::Secret));
        let mut missing = hello.clone();
        missing.as_object_mut().unwrap().remove("secret");
        assert_eq!(welcome(&message(missing), SECRET, "t"), Err(Refusal::Secret));
        let mut old = hello.clone();
        old["protocol"] = json!(2);
        assert_eq!(welcome(&message(old), SECRET, "t"), Err(Refusal::Protocol("2".into())));
        let mut other = hello;
        other["type"] = json!("ping");
        assert_eq!(welcome(&message(other), SECRET, "t"), Err(Refusal::NotHello));
    }

    #[test]
    fn long_poll_waits() {
        let max = Duration::from_secs(25);
        assert_eq!(long_poll_wait(Some("wait=5"), max), Duration::from_secs(5));
        assert_eq!(long_poll_wait(Some("x=1&wait=0.5"), max), Duration::from_millis(500));
        assert_eq!(long_poll_wait(Some("wait=600"), max), max);
        assert_eq!(long_poll_wait(Some("wait=-3"), max), Duration::ZERO);
        assert_eq!(long_poll_wait(Some("wait=soon"), max), Duration::ZERO);
        assert_eq!(long_poll_wait(None, max), Duration::ZERO);
    }
}
