//! End to end with the real plugin client: `plugin/src/link.js`, run by
//! Node from `tests/plugin-client.js`, against the Rust server, over the
//! WebSocket and over the HTTP fallback.
//!
//! Without Node 22 or later on the PATH the tests say why and pass.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use bookworm_link::{Link, LinkConfig, LinkError, LinkEvent, Transport};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, BufReader, Lines};
use tokio::process::{ChildStdout, Command};
use tokio::sync::broadcast;

const WAIT: Duration = Duration::from_secs(15);

/// Whether Node 22 or later is on the PATH; says why not otherwise.
fn node_available() -> bool {
    let output = match std::process::Command::new("node").arg("--version").output() {
        Ok(output) if output.status.success() => output,
        Ok(_) | Err(_) => {
            println!("skipped: `node` is not on the PATH, so the plugin client cannot run");
            return false;
        }
    };
    let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let major: u32 = version
        .trim_start_matches('v')
        .split('.')
        .next()
        .and_then(|major| major.parse().ok())
        .unwrap_or(0);
    if major < 22 {
        println!("skipped: Node {version} lacks the global WebSocket; the plugin client needs Node 22 or later");
        return false;
    }
    true
}

async fn event(events: &mut broadcast::Receiver<LinkEvent>) -> LinkEvent {
    tokio::time::timeout(WAIT, events.recv())
        .await
        .expect("an event in time")
        .unwrap()
}

/// The client's next report.
async fn report(lines: &mut Lines<BufReader<ChildStdout>>) -> Value {
    let line = tokio::time::timeout(WAIT, lines.next_line())
        .await
        .expect("a report in time")
        .unwrap()
        .expect("the client is still running");
    serde_json::from_str(&line).unwrap()
}

async fn run(transport: Transport) {
    let dir = TempDir::new().unwrap();
    let staging = dir.path().join("data/staging");
    let mut config = LinkConfig::new(dir.path().join("data/link.json"), &staging);
    config.ports = vec![0];
    config.websocket = transport == Transport::Websocket;
    config.http_gone_after = Duration::from_millis(500);
    config.log = Some(std::sync::Arc::new(|line: &str| eprintln!("link: {line}")));
    let link = Link::start(config).await.unwrap();
    let mut events = link.subscribe();

    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plugin-client.js");
    let mut child = Command::new("node")
        .arg(&script)
        .arg(dir.path().join("data/link.json"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();

    // The plugin accepts the link file, apart from the test's port.
    let config = report(&mut lines).await;
    assert_eq!(config["event"], "config");
    assert_eq!(config["port"], link.port());
    assert_eq!(config["staging"], staging.to_str().unwrap());

    let LinkEvent::Connected(plugin) = event(&mut events).await else {
        panic!("the plugin did not connect")
    };
    assert_eq!(plugin.transport, transport);
    assert_eq!(plugin.plugin.as_deref(), Some("0.1.0"));
    assert_eq!(plugin.indesign.as_deref(), Some("21.0"));
    eprintln!("Origin sent by Node's {transport:?} client: {:?}", plugin.origin);
    let connected = report(&mut lines).await;
    assert_eq!(connected["event"], "connected");
    assert_eq!(connected["transport"], transport.as_str());

    // The plugin's snapshot request arrives as an event.
    assert_eq!(
        event(&mut events).await,
        LinkEvent::Snapshot {
            document: "/Books/a.indd".into()
        }
    );
    assert_eq!(report(&mut lines).await, json!({"event": "notified", "sent": true}));

    let pong = link.request("ping", Value::Null, WAIT, |_| {}).await.unwrap();
    assert_eq!(pong["ok"], true);
    let status = link.request("status", Value::Null, WAIT, |_| {}).await.unwrap();
    assert_eq!(status["indesign"], "21.0");
    assert_eq!(status["openDocuments"], 2);
    let body = json!({
        "staged": staging.join("j1/ch01.indd"),
        "idml": staging.join("j1/out/text.idml"),
        "pagemap": staging.join("j1/out/pagemap.json"),
    });
    let mut stages = Vec::new();
    let exported = link
        .request("export", body.clone(), WAIT, |stage| stages.push(stage.to_string()))
        .await
        .unwrap();
    assert_eq!(exported["idml"], body["idml"]);
    assert_eq!(exported["ms"], 20);
    assert_eq!(stages, ["opening", "exporting"]);
    match link.request("format-disk", Value::Null, WAIT, |_| {}).await {
        Err(LinkError::Plugin(message)) => assert_eq!(message, "unknown request: format-disk"),
        other => panic!("unexpected {other:?}"),
    }
    // The plugin refuses unknown requests before its jobs see them.
    for kind in ["ping", "status", "export"] {
        assert_eq!(report(&mut lines).await, json!({"event": "request", "type": kind}));
    }

    // The plugin stops, as when InDesign quits.
    drop(child.stdin.take());
    assert_eq!(report(&mut lines).await["event"], "stopped");
    assert!(matches!(event(&mut events).await, LinkEvent::Disconnected(_)));
    assert_eq!(link.plugin(), None);
    let status = tokio::time::timeout(WAIT, child.wait()).await.unwrap().unwrap();
    assert!(status.success());
    link.shutdown().await;
}

#[tokio::test]
async fn the_plugin_client_over_the_websocket() {
    if node_available() {
        run(Transport::Websocket).await;
    }
}

#[tokio::test]
async fn the_plugin_client_over_http() {
    if node_available() {
        run(Transport::Http).await;
    }
}
