//! The server: listeners on the loopback addresses, the HTTP fallback and
//! the WebSocket, as `plugin/tools/agent-server.js` serves them.

use std::convert::Infallible;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::frame::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{self, Message as WsMessage};

use crate::protocol::{self, MAX_MESSAGE_BYTES, Message};
use crate::state::{PollStart, Shared, plugin_info};
use crate::{LinkError, Transport};

type Body = Full<Bytes>;

/// Listens on every host on the first port free on all of them. A host
/// after the first is skipped when the system lacks it, as `::1` without
/// IPv6.
pub(crate) async fn listen(
    hosts: &[IpAddr],
    ports: &[u16],
    log: impl Fn(&str),
) -> Result<(u16, Vec<TcpListener>), LinkError> {
    'ports: for &port in ports {
        let mut opened = Vec::new();
        let mut chosen = port;
        for (index, &host) in hosts.iter().enumerate() {
            let address = SocketAddr::new(host, chosen);
            match TcpListener::bind(address).await {
                Ok(listener) => {
                    chosen = listener
                        .local_addr()
                        .map_err(|source| LinkError::Listen { address, source })?
                        .port();
                    opened.push(listener);
                }
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                    log(&format!("port {port} is taken on {host}"));
                    continue 'ports;
                }
                Err(error) if index > 0 && host_missing(&error) => {
                    log(&format!("not listening on {host}: {error}"));
                }
                Err(source) => return Err(LinkError::Listen { address, source }),
            }
        }
        return Ok((chosen, opened));
    }
    Err(LinkError::PortsTaken(ports.to_vec()))
}

/// Whether a bind failed because the system lacks the address or its
/// family.
fn host_missing(error: &io::Error) -> bool {
    // EAFNOSUPPORT.
    const NO_FAMILY: i32 = if cfg!(target_os = "linux") { 97 } else { 47 };
    matches!(
        error.kind(),
        io::ErrorKind::AddrNotAvailable | io::ErrorKind::Unsupported
    ) || error.raw_os_error() == Some(NO_FAMILY)
}

/// Accepts connections until the link shuts down.
pub(crate) async fn accept(shared: Arc<Shared>, listener: TcpListener) {
    loop {
        match listener.accept().await {
            Ok((stream, remote)) => {
                let shared_for_task = Arc::clone(&shared);
                shared.spawn(serve(shared_for_task, stream, remote));
            }
            Err(error) => {
                shared.log(&format!("accept failed: {error}"));
                // Out of file descriptors, perhaps: wait before trying again.
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

async fn serve(shared: Arc<Shared>, stream: TcpStream, remote: SocketAddr) {
    let _ = stream.set_nodelay(true);
    let service = service_fn(move |request| {
        let shared = Arc::clone(&shared);
        async move { Ok::<_, Infallible>(handle(shared, remote, request).await) }
    });
    let _ = http1::Builder::new()
        .timer(TokioTimer::new())
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades()
        .await;
}

fn empty(status: StatusCode) -> Response<Body> {
    let mut response = Response::new(Body::default());
    *response.status_mut() = status;
    response
}

fn json(message: String) -> Response<Body> {
    let mut response = Response::new(Body::from(message));
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}

/// Whether the request asks to switch protocols, as Node decides it.
fn is_upgrade(headers: &HeaderMap) -> bool {
    headers.contains_key(header::UPGRADE)
        && headers.get_all(header::CONNECTION).iter().any(|value| {
            value.to_str().is_ok_and(|value| {
                value
                    .split(',')
                    .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
            })
        })
}

fn origin(headers: &HeaderMap) -> Option<&HeaderValue> {
    headers.get(header::ORIGIN)
}

fn origin_text(headers: &HeaderMap) -> Option<String> {
    origin(headers).map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
}

/// Refuses a web page's request, logging it.
fn web_origin(shared: &Shared, headers: &HeaderMap, what: &str) -> bool {
    match origin(headers) {
        Some(value) if protocol::is_web_origin(value.as_bytes()) => {
            shared.log(&format!("{what} refused: web origin {value:?}"));
            true
        }
        _ => false,
    }
}

async fn handle(shared: Arc<Shared>, remote: SocketAddr, request: Request<Incoming>) -> Response<Body> {
    if is_upgrade(request.headers()) {
        return upgrade(shared, remote, request);
    }
    let path = request.uri().path().to_string();
    if web_origin(&shared, request.headers(), &format!("HTTP {path}")) {
        return empty(StatusCode::FORBIDDEN);
    }
    let secret = request.headers().get(protocol::SECRET_HEADER);
    if !secret.is_some_and(|given| protocol::same_secret(given.as_bytes(), &shared.settings.secret)) {
        shared.log(&format!("HTTP {path} from {remote} refused: wrong or missing secret"));
        return empty(StatusCode::FORBIDDEN);
    }
    match (request.method(), path.as_str()) {
        (&Method::POST, protocol::PATH_HELLO) => {
            let origin = origin_text(request.headers());
            let hello = match read_message(request).await {
                Ok(hello) => hello,
                Err(status) => return empty(status),
            };
            match protocol::welcome(&hello, &shared.settings.secret, &shared.settings.agent) {
                Ok(welcome) => {
                    shared.connect(plugin_info(Transport::Http, &hello, remote, origin), None);
                    json(serde_json::Value::Object(welcome).to_string())
                }
                Err(refusal) => {
                    shared.log(&format!("hello refused: {refusal}"));
                    empty(StatusCode::FORBIDDEN)
                }
            }
        }
        (&Method::GET, protocol::PATH_NEXT) => {
            let wait = protocol::long_poll_wait(request.uri().query(), shared.settings.max_wait);
            match shared.start_poll() {
                PollStart::NoSession => empty(StatusCode::CONFLICT),
                PollStart::Ready(text) => json(text),
                PollStart::Wait(mut poll) => match poll.wait(wait).await {
                    Some(text) => json(text),
                    None => empty(StatusCode::NO_CONTENT),
                },
            }
        }
        (&Method::POST, protocol::PATH_REPLY | protocol::PATH_EVENT) => match read_message(request).await {
            Ok(message) => {
                shared.handle_message(message);
                empty(StatusCode::NO_CONTENT)
            }
            Err(status) => empty(status),
        },
        _ => empty(StatusCode::NOT_FOUND),
    }
}

/// Reads a message from a request body: 413 when it is too large, 400
/// when it is not a message.
async fn read_message(request: Request<Incoming>) -> Result<Message, StatusCode> {
    let body = Limited::new(request.into_body(), MAX_MESSAGE_BYTES);
    let bytes = match body.collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(error) if error.is::<http_body_util::LengthLimitError>() => return Err(StatusCode::PAYLOAD_TOO_LARGE),
        Err(_) => return Err(StatusCode::BAD_REQUEST),
    };
    protocol::parse(&bytes).map_err(|_| StatusCode::BAD_REQUEST)
}

/// Answers a WebSocket handshake, with the Node server's checks in its
/// order.
fn upgrade(shared: Arc<Shared>, remote: SocketAddr, mut request: Request<Incoming>) -> Response<Body> {
    let refuse = |status: StatusCode, why: &str| {
        shared.log(&format!("WebSocket from {remote} refused: {why}"));
        let mut response = empty(status);
        response
            .headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
        response
    };
    if !shared.settings.websocket {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "WebSocket switched off");
    }
    let headers = request.headers();
    if web_origin(&shared, headers, "WebSocket") {
        return refuse(StatusCode::FORBIDDEN, "web origin");
    }
    let path = request.uri().path();
    if path != protocol::PATH_LINK {
        return refuse(StatusCode::NOT_FOUND, &format!("path {path}"));
    }
    let key = headers.get(header::SEC_WEBSOCKET_KEY);
    let version_13 = headers.get(header::SEC_WEBSOCKET_VERSION).is_some_and(|v| v == "13");
    let websocket = headers
        .get(header::UPGRADE)
        .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"websocket"));
    let Some(key) = key.filter(|_| version_13 && websocket) else {
        return refuse(StatusCode::BAD_REQUEST, "not a WebSocket handshake");
    };
    let offered = headers.get_all(header::SEC_WEBSOCKET_PROTOCOL).iter().any(|value| {
        value
            .to_str()
            .is_ok_and(|value| value.split(',').any(|name| name.trim() == protocol::SUBPROTOCOL))
    });
    if !offered {
        return refuse(
            StatusCode::BAD_REQUEST,
            &format!("sub-protocol {} not offered", protocol::SUBPROTOCOL),
        );
    }
    let accept = derive_accept_key(key.as_bytes());
    let origin = origin_text(headers);

    let upgraded = hyper::upgrade::on(&mut request);
    let task_shared = Arc::clone(&shared);
    shared.spawn(async move {
        match upgraded.await {
            Ok(upgraded) => {
                let config = WebSocketConfig::default()
                    .max_message_size(Some(MAX_MESSAGE_BYTES))
                    .max_frame_size(Some(MAX_MESSAGE_BYTES));
                let socket = WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, Some(config)).await;
                run_socket(task_shared, socket, remote, origin).await;
            }
            Err(error) => task_shared.log(&format!("WebSocket from {remote}: upgrade failed: {error}")),
        }
    });

    let mut response = empty(StatusCode::SWITCHING_PROTOCOLS);
    let headers = response.headers_mut();
    headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(
        header::SEC_WEBSOCKET_ACCEPT,
        HeaderValue::from_str(&accept).expect("an accept key is base64"),
    );
    headers.insert(
        header::SEC_WEBSOCKET_PROTOCOL,
        HeaderValue::from_static(protocol::SUBPROTOCOL),
    );
    response
}

/// Runs one WebSocket: waits for the hello, then passes messages both ways
/// until it closes.
async fn run_socket<S>(shared: Arc<Shared>, socket: WebSocketStream<S>, remote: SocketAddr, origin: Option<String>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut sink, mut stream) = socket.split();
    let (outgoing, mut queue) = mpsc::unbounded_channel::<String>();
    let mut session: Option<u64> = None;
    let hello_timer = tokio::time::sleep(shared.settings.hello_timeout);
    tokio::pin!(hello_timer);

    // Each arm says whether to go on, and how to close otherwise.
    let close: Option<(u16, &str)> = loop {
        tokio::select! {
            () = &mut hello_timer, if session.is_none() => {
                shared.log(&format!("WebSocket from {remote}: no hello"));
                break Some((1008, "no hello"));
            }
            Some(text) = queue.recv() => {
                if sink.send(WsMessage::text(text)).await.is_err() {
                    break None;
                }
            }
            incoming = stream.next() => match incoming {
                None => break None,
                Some(Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed)) => break None,
                Some(Err(tungstenite::Error::Io(_))) => break None,
                Some(Err(error)) => {
                    shared.log(&format!("WebSocket from {remote}: {error}"));
                    break Some((1002, "protocol error"));
                }
                Some(Ok(WsMessage::Text(text))) => {
                    let message = match protocol::parse(text.as_bytes()) {
                        Ok(message) => message,
                        Err(error) => {
                            shared.log(&format!("bad message from the plugin: {error}"));
                            continue;
                        }
                    };
                    if session.is_some() {
                        shared.handle_message(message);
                        continue;
                    }
                    match protocol::welcome(&message, &shared.settings.secret, &shared.settings.agent) {
                        Ok(welcome) => {
                            let welcome = serde_json::Value::Object(welcome).to_string();
                            if sink.send(WsMessage::text(welcome)).await.is_err() {
                                break None;
                            }
                            let info = plugin_info(Transport::Websocket, &message, remote, origin.clone());
                            session = Some(shared.connect(info, Some(outgoing.clone())));
                        }
                        Err(refusal) => {
                            shared.log(&format!("hello refused: {refusal}"));
                            break Some((1008, "hello refused"));
                        }
                    }
                }
                Some(Ok(WsMessage::Binary(_))) => {
                    shared.log(&format!("WebSocket from {remote}: only text messages are accepted"));
                    break Some((1002, "protocol error"));
                }
                // Tungstenite answers pings and close frames itself.
                Some(Ok(_)) => {}
            },
        }
    };
    shared.socket_closed(session);
    if let Some((code, reason)) = close {
        let frame = CloseFrame {
            code: CloseCode::from(code),
            reason: reason.into(),
        };
        if sink.send(WsMessage::Close(Some(frame))).await.is_ok() {
            // Let the plugin answer the close, briefly.
            let drain = async { while let Some(Ok(_)) = stream.next().await {} };
            let _ = tokio::time::timeout(Duration::from_secs(1), drain).await;
        }
    }
}
