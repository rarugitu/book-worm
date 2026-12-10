//! The link's protocol, over real sockets on the loopback addresses, with
//! test clients standing in for the plugin.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use bookworm_link::{Link, LinkConfig, LinkError, LinkEvent, Transport};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const WAIT: Duration = Duration::from_secs(5);

struct Test {
    link: Link,
    events: broadcast::Receiver<LinkEvent>,
    _dir: TempDir,
}

fn config(dir: &TempDir) -> LinkConfig {
    let mut config = LinkConfig::new(dir.path().join("data/link.json"), dir.path().join("data/staging"));
    config.ports = vec![0];
    config.max_wait = Duration::from_secs(2);
    config.http_gone_after = Duration::from_millis(400);
    config.hello_timeout = Duration::from_millis(500);
    config
}

async fn start_with(change: impl FnOnce(&mut LinkConfig)) -> Test {
    let dir = TempDir::new().unwrap();
    let mut config = config(&dir);
    change(&mut config);
    let link = Link::start(config).await.unwrap();
    let events = link.subscribe();
    Test {
        link,
        events,
        _dir: dir,
    }
}

async fn start() -> Test {
    start_with(|_| {}).await
}

impl Test {
    async fn event(&mut self) -> LinkEvent {
        tokio::time::timeout(WAIT, self.events.recv())
            .await
            .expect("an event in time")
            .unwrap()
    }

    fn secret(&self) -> String {
        self.link.secret().to_string()
    }
}

fn hello(secret: &str) -> Value {
    json!({"type": "hello", "id": "p1", "protocol": 1, "secret": secret, "plugin": "0.1.0", "indesign": "21.0"})
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Opens a WebSocket with the given extra headers and sub-protocol.
async fn open(
    port: u16,
    path: &str,
    protocol: Option<&str>,
    origin: Option<&str>,
) -> Result<Socket, tungstenite::Error> {
    let mut request = format!("ws://127.0.0.1:{port}{path}").into_client_request().unwrap();
    if let Some(protocol) = protocol {
        request
            .headers_mut()
            .insert("Sec-WebSocket-Protocol", HeaderValue::from_str(protocol).unwrap());
    }
    if let Some(origin) = origin {
        request
            .headers_mut()
            .insert("Origin", HeaderValue::from_str(origin).unwrap());
    }
    tokio_tungstenite::connect_async(request)
        .await
        .map(|(socket, _)| socket)
}

fn refused_with(outcome: Result<Socket, tungstenite::Error>) -> u16 {
    match outcome {
        Err(tungstenite::Error::Http(response)) => response.status().as_u16(),
        Err(error) => panic!("unexpected error {error}"),
        Ok(_) => panic!("the handshake succeeded"),
    }
}

async fn send(socket: &mut Socket, message: Value) {
    socket.send(Message::text(message.to_string())).await.unwrap();
}

/// The next text message, or `None` when the socket closes.
async fn receive(socket: &mut Socket) -> Option<Value> {
    loop {
        match tokio::time::timeout(WAIT, socket.next())
            .await
            .expect("a message in time")
        {
            Some(Ok(Message::Text(text))) => return Some(serde_json::from_str(text.as_str()).unwrap()),
            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return None,
            Some(Ok(_)) => {}
        }
    }
}

/// The code the agent closes the socket with.
async fn close_code(socket: &mut Socket) -> Option<CloseCode> {
    loop {
        match tokio::time::timeout(WAIT, socket.next())
            .await
            .expect("a close in time")
        {
            Some(Ok(Message::Close(frame))) => return frame.map(|frame| frame.code),
            None | Some(Err(_)) => return None,
            Some(Ok(_)) => {}
        }
    }
}

/// A WebSocket plugin, welcomed.
async fn plugin(test: &mut Test) -> Socket {
    let mut socket = open(test.link.port(), "/v1/link", Some("bookworm.v1"), None)
        .await
        .unwrap();
    send(&mut socket, hello(&test.secret())).await;
    let welcome = receive(&mut socket).await.unwrap();
    assert_eq!(welcome["type"], "welcome");
    match test.event().await {
        LinkEvent::Connected(info) => assert_eq!(info.transport, Transport::Websocket),
        other => panic!("unexpected {other:?}"),
    }
    socket
}

/// Answers requests as the plugin's jobs do, until the socket closes.
async fn answer(mut socket: Socket) {
    while let Some(request) = receive(&mut socket).await {
        let id = request["id"].clone();
        match request["type"].as_str().unwrap() {
            "ping" => {
                send(
                    &mut socket,
                    json!({"type": "result", "id": "p2", "replyTo": id, "ok": true}),
                )
                .await
            }
            "export" => {
                for stage in ["opening", "exporting"] {
                    send(
                        &mut socket,
                        json!({"type": "progress", "id": "p3", "replyTo": id, "stage": stage}),
                    )
                    .await;
                }
                let idml = request["idml"].clone();
                send(
                    &mut socket,
                    json!({"type": "result", "id": "p4", "replyTo": id, "ok": true, "idml": idml}),
                )
                .await;
            }
            "silence" => {}
            other => {
                let error = format!("unknown request: {other}");
                send(
                    &mut socket,
                    json!({"type": "error", "id": "p5", "replyTo": id, "ok": false, "error": error}),
                )
                .await;
            }
        }
    }
}

struct HttpReply {
    status: u16,
    body: String,
}

impl HttpReply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

/// One HTTP request on its own connection.
async fn http(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> HttpReply {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut response))
        .await
        .expect("an HTTP answer in time")
        .unwrap();
    let text = String::from_utf8(response).unwrap();
    let status = text[9..12].parse().unwrap();
    let body = text.split_once("\r\n\r\n").map_or("", |(_, body)| body).to_string();
    HttpReply { status, body }
}

async fn http_hello(test: &mut Test) {
    let secret = test.secret();
    let reply = http(
        test.link.port(),
        "POST",
        "/v1/hello",
        &[("X-BookWorm-Secret", &secret)],
        &hello(&secret).to_string(),
    )
    .await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.json()["type"], "welcome");
    match test.event().await {
        LinkEvent::Connected(info) => assert_eq!(info.transport, Transport::Http),
        other => panic!("unexpected {other:?}"),
    }
}

async fn next(test: &Test, wait: &str) -> HttpReply {
    let secret = test.secret();
    let path = format!("/v1/next?wait={wait}");
    http(test.link.port(), "GET", &path, &[("X-BookWorm-Secret", &secret)], "").await
}

async fn post(test: &Test, path: &str, message: Value) -> u16 {
    let secret = test.secret();
    http(
        test.link.port(),
        "POST",
        path,
        &[("X-BookWorm-Secret", &secret)],
        &message.to_string(),
    )
    .await
    .status
}

#[tokio::test]
async fn websocket_handshake_requests_and_events() {
    let mut test = start().await;
    let mut socket = open(test.link.port(), "/v1/link", Some("bookworm.v1"), None)
        .await
        .unwrap();
    send(&mut socket, hello(&test.secret())).await;
    let welcome = receive(&mut socket).await.unwrap();
    assert_eq!(welcome["type"], "welcome");
    assert_eq!(welcome["replyTo"], "p1");
    assert_eq!(welcome["protocol"], 1);
    assert!(welcome["agent"].as_str().unwrap().starts_with("bookworm-link"));
    let LinkEvent::Connected(info) = test.event().await else {
        panic!("no connection")
    };
    assert_eq!(info.plugin.as_deref(), Some("0.1.0"));
    assert_eq!(info.indesign.as_deref(), Some("21.0"));
    assert_eq!(info.origin, None);
    assert_eq!(
        serde_json::to_value(&info).unwrap(),
        json!({"transport": "websocket", "plugin": "0.1.0", "indesign": "21.0"})
    );
    assert_eq!(test.link.plugin(), Some(info));

    // The plugin's own messages arrive as events.
    send(
        &mut socket,
        json!({"type": "snapshot", "id": "p9", "document": "/Books/a.indd"}),
    )
    .await;
    assert_eq!(
        test.event().await,
        LinkEvent::Snapshot {
            document: "/Books/a.indd".into()
        }
    );
    send(&mut socket, json!({"type": "notice", "id": "p10"})).await;
    assert_eq!(
        test.event().await,
        LinkEvent::Message(json!({"type": "notice", "id": "p10"}))
    );

    let plugin = tokio::spawn(answer(socket));
    let pong = test.link.request("ping", Value::Null, WAIT, |_| {}).await.unwrap();
    assert_eq!(pong["type"], "result");
    assert_eq!(pong["ok"], true);

    let mut stages = Vec::new();
    let exported = test
        .link
        .request("export", json!({"idml": "/s/x.idml"}), WAIT, |stage| {
            stages.push(stage.to_string())
        })
        .await
        .unwrap();
    assert_eq!(exported["idml"], "/s/x.idml");
    assert_eq!(stages, ["opening", "exporting"]);

    match test.link.request("format-disk", Value::Null, WAIT, |_| {}).await {
        Err(LinkError::Plugin(message)) => assert_eq!(message, "unknown request: format-disk"),
        other => panic!("unexpected {other:?}"),
    }
    assert!(matches!(
        test.link.request("ping", json!([1]), WAIT, |_| {}).await,
        Err(LinkError::BadBody)
    ));

    plugin.abort();
    assert!(matches!(test.event().await, LinkEvent::Disconnected(_)));
    assert_eq!(test.link.plugin(), None);
}

#[tokio::test]
async fn requests_without_a_plugin_fail_at_once() {
    let test = start().await;
    let outcome = test.link.request("ping", Value::Null, WAIT, |_| {}).await;
    assert!(matches!(outcome, Err(LinkError::NotConnected)));
}

#[tokio::test]
async fn a_hello_with_the_wrong_secret_or_protocol_is_closed() {
    let mut test = start().await;
    let port = test.link.port();
    for hello in [
        hello(&"x".repeat(64)),
        json!({"type": "hello", "id": "p1", "protocol": 1}),
        json!({"type": "hello", "id": "p1", "protocol": 2, "secret": test.secret()}),
        json!({"type": "ping", "id": "p1", "protocol": 1, "secret": test.secret()}),
    ] {
        let mut socket = open(port, "/v1/link", Some("bookworm.v1"), None).await.unwrap();
        send(&mut socket, hello).await;
        assert_eq!(close_code(&mut socket).await, Some(CloseCode::Policy));
    }
    assert!(test.events.try_recv().is_err(), "nobody connected");
    assert_eq!(test.link.plugin(), None);
}

#[tokio::test]
async fn a_socket_without_a_hello_is_closed() {
    let test = start().await;
    let mut socket = open(test.link.port(), "/v1/link", Some("bookworm.v1"), None)
        .await
        .unwrap();
    // Not a message: ignored, as the Node server does.
    socket.send(Message::text("not json")).await.unwrap();
    let started = Instant::now();
    assert_eq!(close_code(&mut socket).await, Some(CloseCode::Policy));
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn binary_messages_are_a_protocol_error() {
    let mut test = start().await;
    let mut socket = plugin(&mut test).await;
    socket.send(Message::binary(vec![1, 2, 3])).await.unwrap();
    assert_eq!(close_code(&mut socket).await, Some(CloseCode::Protocol));
    assert!(matches!(test.event().await, LinkEvent::Disconnected(_)));
}

#[tokio::test]
async fn handshakes_the_agent_refuses() {
    let test = start().await;
    let port = test.link.port();
    assert_eq!(refused_with(open(port, "/v1/link", None, None).await), 400);
    assert_eq!(refused_with(open(port, "/v1/link", Some("other.v1"), None).await), 400);
    assert_eq!(
        refused_with(open(port, "/v1/other", Some("bookworm.v1"), None).await),
        404
    );
    let web = open(port, "/v1/link", Some("bookworm.v1"), Some("https://example.com")).await;
    assert_eq!(refused_with(web), 403);
    // Origins that are not a web page's pass, as in the Node server.
    let mut socket = open(port, "/v1/link", Some("other.v1, bookworm.v1"), Some("null"))
        .await
        .unwrap();
    send(&mut socket, hello(test.link.secret())).await;
    assert_eq!(receive(&mut socket).await.unwrap()["type"], "welcome");
    assert_eq!(test.link.plugin().unwrap().origin.as_deref(), Some("null"));

    let off = start_with(|config| config.websocket = false).await;
    assert_eq!(
        refused_with(open(off.link.port(), "/v1/link", Some("bookworm.v1"), None).await),
        503
    );
}

#[tokio::test]
async fn timeouts_and_disconnects_fail_requests() {
    let mut test = start().await;
    let mut socket = plugin(&mut test).await;
    let outcome = test
        .link
        .request("ping", Value::Null, Duration::from_millis(200), |_| {})
        .await;
    assert!(matches!(outcome, Err(LinkError::Timeout(_))));
    // A late answer to it is only logged.
    let late = receive(&mut socket).await.unwrap();
    send(
        &mut socket,
        json!({"type": "result", "id": "p2", "replyTo": late["id"], "ok": true}),
    )
    .await;

    let link = test.link.clone();
    let request = tokio::spawn(async move { link.request("export", Value::Null, WAIT, |_| {}).await });
    let sent = receive(&mut socket).await.unwrap();
    assert_eq!(sent["type"], "export");
    drop(socket);
    assert!(matches!(request.await.unwrap(), Err(LinkError::Disconnected)));
    assert!(matches!(test.event().await, LinkEvent::Disconnected(_)));
}

#[tokio::test]
async fn a_second_hello_replaces_the_first() {
    let mut test = start().await;
    let first = plugin(&mut test).await;
    let second = plugin(&mut test).await;
    assert!(test.link.plugin().is_some());
    // Requests go to the newer plugin, which answers them.
    let answering = tokio::spawn(answer(second));
    test.link.request("ping", Value::Null, WAIT, |_| {}).await.unwrap();
    // The first socket closing is no disconnect: it is no longer the session.
    drop(first);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(test.events.try_recv().is_err());
    assert!(test.link.plugin().is_some());
    answering.abort();
    assert!(matches!(test.event().await, LinkEvent::Disconnected(_)));
}

#[tokio::test]
async fn http_refuses_bad_requests() {
    let test = start().await;
    let port = test.link.port();
    let secret = test.secret();
    let with_secret = [("X-BookWorm-Secret", secret.as_str())];
    assert_eq!(http(port, "GET", "/v1/next", &[], "").await.status, 403);
    let wrong = [("X-BookWorm-Secret", "y".repeat(64))];
    let wrong = [(wrong[0].0, wrong[0].1.as_str())];
    assert_eq!(http(port, "GET", "/v1/next", &wrong, "").await.status, 403);
    assert_eq!(
        http(port, "GET", "/v1/next", &with_secret, "").await.status,
        409,
        "hello first"
    );
    let web = [with_secret[0], ("Origin", "https://example.com")];
    assert_eq!(http(port, "GET", "/v1/next", &web, "").await.status, 403);
    assert_eq!(http(port, "GET", "/elsewhere", &with_secret, "").await.status, 404);
    assert_eq!(http(port, "GET", "/v1/hello", &with_secret, "").await.status, 404);
    assert_eq!(http(port, "POST", "/v1/hello", &with_secret, "{").await.status, 400);
    assert_eq!(http(port, "POST", "/v1/reply", &with_secret, "[]").await.status, 400);
    let big = format!("{{\"type\":\"x\",\"id\":\"y\",\"pad\":\"{}\"}}", "z".repeat(1 << 20));
    assert_eq!(http(port, "POST", "/v1/event", &with_secret, &big).await.status, 413);
    let bad_hello = hello(&"x".repeat(64)).to_string();
    assert_eq!(
        http(port, "POST", "/v1/hello", &with_secret, &bad_hello).await.status,
        403
    );
    assert_eq!(test.link.plugin(), None);
}

#[tokio::test]
async fn http_long_polling_carries_requests_and_events() {
    let mut test = start().await;
    http_hello(&mut test).await;
    assert_eq!(test.link.plugin().unwrap().transport, Transport::Http);

    // A request made while no poll is open waits in the queue.
    let link = test.link.clone();
    let request = tokio::spawn(async move {
        let mut stages = Vec::new();
        let result = link
            .request("export", json!({"idml": "/s/y.idml"}), WAIT, |stage| {
                stages.push(stage.to_string())
            })
            .await;
        (result, stages)
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let polled = next(&test, "1").await;
    assert_eq!(polled.status, 200);
    let sent = polled.json();
    assert_eq!(sent["type"], "export");
    assert_eq!(sent["idml"], "/s/y.idml");
    let id = sent["id"].clone();
    assert_eq!(
        post(
            &test,
            "/v1/reply",
            json!({"type": "progress", "id": "p2", "replyTo": id, "stage": "exporting"})
        )
        .await,
        204
    );
    assert_eq!(
        post(
            &test,
            "/v1/reply",
            json!({"type": "result", "id": "p3", "replyTo": id, "ok": true, "ms": 7})
        )
        .await,
        204
    );
    let (result, stages) = request.await.unwrap();
    assert_eq!(result.unwrap()["ms"], 7);
    assert_eq!(stages, ["exporting"]);

    // A request made while a poll is open answers it at once.
    let poll = tokio::spawn({
        let port = test.link.port();
        let secret = test.secret();
        async move { http(port, "GET", "/v1/next?wait=2", &[("X-BookWorm-Secret", &secret)], "").await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let link = test.link.clone();
    let ping = tokio::spawn(async move { link.request("ping", Value::Null, WAIT, |_| {}).await });
    let polled = poll.await.unwrap();
    assert_eq!(polled.status, 200);
    let id = polled.json()["id"].clone();
    post(
        &test,
        "/v1/reply",
        json!({"type": "error", "id": "p4", "replyTo": id, "ok": false, "error": "busy"}),
    )
    .await;
    assert!(matches!(ping.await.unwrap(), Err(LinkError::Plugin(message)) if message == "busy"));

    assert_eq!(
        post(
            &test,
            "/v1/event",
            json!({"type": "snapshot", "id": "p5", "document": "/Books/b.indd"})
        )
        .await,
        204
    );
    assert_eq!(
        test.event().await,
        LinkEvent::Snapshot {
            document: "/Books/b.indd".into()
        }
    );
}

#[tokio::test]
async fn long_polls_end_empty_and_a_second_one_takes_over() {
    let mut test = start().await;
    http_hello(&mut test).await;
    let started = Instant::now();
    assert_eq!(next(&test, "0.3").await.status, 204);
    assert!(started.elapsed() >= Duration::from_millis(300));
    // The wait is capped at max_wait, 2 seconds here.
    let started = Instant::now();
    assert_eq!(next(&test, "600").await.status, 204);
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_secs(2) && waited < Duration::from_secs(4),
        "{waited:?}"
    );

    // A second poll answers the first with 204 and is the one held.
    let first = tokio::spawn({
        let port = test.link.port();
        let secret = test.secret();
        async move {
            let started = Instant::now();
            let reply = http(port, "GET", "/v1/next?wait=2", &[("X-BookWorm-Secret", &secret)], "").await;
            (reply.status, started.elapsed())
        }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let second = tokio::spawn({
        let port = test.link.port();
        let secret = test.secret();
        async move { http(port, "GET", "/v1/next?wait=2", &[("X-BookWorm-Secret", &secret)], "").await }
    });
    let (status, waited) = first.await.unwrap();
    assert_eq!(status, 204);
    assert!(waited < Duration::from_secs(1), "{waited:?}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let link = test.link.clone();
    let ping = tokio::spawn(async move { link.request("ping", Value::Null, WAIT, |_| {}).await });
    let polled = second.await.unwrap();
    assert_eq!(polled.json()["type"], "ping");
    let id = polled.json()["id"].clone();
    post(
        &test,
        "/v1/reply",
        json!({"type": "result", "id": "p2", "replyTo": id, "ok": true}),
    )
    .await;
    ping.await.unwrap().unwrap();
}

#[tokio::test]
async fn an_http_plugin_that_stops_polling_is_gone() {
    let mut test = start().await;
    http_hello(&mut test).await;
    // A request already sent fails when the plugin goes.
    let link = test.link.clone();
    let request = tokio::spawn(async move { link.request("export", Value::Null, WAIT, |_| {}).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(next(&test, "0").await.json()["type"], "export");
    let started = Instant::now();
    assert!(matches!(test.event().await, LinkEvent::Disconnected(_)));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(matches!(request.await.unwrap(), Err(LinkError::Disconnected)));
    assert_eq!(test.link.plugin(), None);
    assert_eq!(next(&test, "0").await.status, 409);
}

#[tokio::test]
async fn a_dropped_long_poll_counts_as_gone() {
    let mut test = start_with(|config| config.max_wait = Duration::from_secs(20)).await;
    http_hello(&mut test).await;
    let mut stream = TcpStream::connect(("127.0.0.1", test.link.port())).await.unwrap();
    let request = format!(
        "GET /v1/next?wait=20 HTTP/1.1\r\nHost: x\r\nX-BookWorm-Secret: {}\r\n\r\n",
        test.secret()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    // Held: no disconnect while the poll is open.
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(test.events.try_recv().is_err());
    assert!(test.link.plugin().is_some());
    let started = Instant::now();
    drop(stream);
    assert!(matches!(test.event().await, LinkEvent::Disconnected(_)));
    assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
}

#[tokio::test]
async fn the_next_port_is_used_when_the_first_is_taken() {
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let test = start_with(|config| config.ports = vec![port, 0]).await;
    assert_ne!(test.link.port(), port);
    assert!(
        test.link
            .addresses()
            .iter()
            .all(|address| address.port() == test.link.port())
    );
    assert!(test.link.addresses().iter().all(|address| address.ip().is_loopback()));

    let dir = TempDir::new().unwrap();
    let mut config = config(&dir);
    config.ports = vec![port];
    assert!(matches!(Link::start(config).await, Err(LinkError::PortsTaken(ports)) if ports == [port]));
}

#[tokio::test]
async fn bad_configurations_are_refused() {
    let dir = TempDir::new().unwrap();
    let mut relative = config(&dir);
    relative.staging = "staging".into();
    assert!(matches!(Link::start(relative).await, Err(LinkError::Config(_))));
    let mut parent = config(&dir);
    parent.staging = dir.path().join("a/../staging");
    assert!(matches!(Link::start(parent).await, Err(LinkError::Config(_))));
    let mut open = config(&dir);
    open.hosts = vec!["0.0.0.0".parse().unwrap()];
    assert!(matches!(Link::start(open).await, Err(LinkError::Config(_))));
}

#[cfg(unix)]
#[tokio::test]
async fn the_link_file_is_private_and_keeps_its_secret() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new().unwrap();
    let config = config(&dir);
    let file = config.link_file.clone();
    let link = Link::start(config.clone()).await.unwrap();
    let mode = |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&file), 0o600);
    assert_eq!(mode(file.parent().unwrap()), 0o700);
    let written: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(written["port"], link.port());
    assert_eq!(written["secret"], link.secret());
    assert_eq!(written["staging"], config.staging.to_str().unwrap());
    assert!(link.secret().len() >= 32);
    let secret = link.secret().to_string();
    link.shutdown().await;
    // No temporary file is left behind.
    assert_eq!(std::fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);

    // The secret survives a restart, and a file left readable to others is
    // made private again.
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    let again = Link::start(config.clone()).await.unwrap();
    assert_eq!(again.secret(), secret);
    assert_eq!(mode(&file), 0o600);
    again.shutdown().await;

    // A secret too short for the plugin, or a broken file, is replaced.
    for broken in [json!({"port": 47811, "secret": "short"}).to_string(), "{".to_string()] {
        std::fs::write(&file, broken).unwrap();
        let replaced = Link::start(config.clone()).await.unwrap();
        assert_ne!(replaced.secret(), secret);
        assert!(replaced.secret().len() >= 32);
        replaced.shutdown().await;
    }
}

#[tokio::test]
async fn shutdown_fails_requests_and_closes_the_port() {
    let mut test = start().await;
    let mut socket = plugin(&mut test).await;
    let link = test.link.clone();
    let request = tokio::spawn(async move { link.request("silence", Value::Null, WAIT, |_| {}).await });
    assert_eq!(receive(&mut socket).await.unwrap()["type"], "silence");
    test.link.shutdown().await;
    assert!(matches!(request.await.unwrap(), Err(LinkError::Closed)));
    assert!(matches!(test.event().await, LinkEvent::Disconnected(_)));
    assert!(receive(&mut socket).await.is_none());
    let address: SocketAddr = ([127, 0, 0, 1], test.link.port()).into();
    assert!(TcpStream::connect(address).await.is_err());
    assert!(matches!(
        test.link.request("ping", Value::Null, WAIT, |_| {}).await,
        Err(LinkError::Closed)
    ));
}

#[test]
fn requests_from_a_blocking_thread() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let (mut test, socket) = runtime.block_on(async {
        let mut test = start().await;
        let socket = plugin(&mut test).await;
        (test, socket)
    });
    runtime.spawn(answer(socket));
    let link = test.link.clone();
    let mut stages = Vec::new();
    let result = std::thread::spawn(move || {
        link.request_blocking("export", json!({"idml": "/s/z.idml"}), WAIT, |stage| {
            stages.push(stage.to_string());
        })
        .map(|result| (result, stages))
    })
    .join()
    .unwrap();
    let (result, stages) = result.unwrap();
    assert_eq!(result["idml"], "/s/z.idml");
    assert_eq!(stages, ["opening", "exporting"]);
    runtime.block_on(test.link.shutdown());
    assert!(matches!(runtime.block_on(test.event()), LinkEvent::Disconnected(_)));
}
