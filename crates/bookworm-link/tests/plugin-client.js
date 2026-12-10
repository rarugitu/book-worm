"use strict";

// The real plugin client, plugin/src/link.js, run in Node against the Rust
// link server by tests/plugin_client.rs. Needs Node 22 or later, for the
// global WebSocket and fetch.
//
//   node plugin-client.js LINK_FILE
//
// It reads the link file the server wrote and checks it as the plugin
// does, connects, sends a snapshot request, and answers ping, status and
// export as the plugin's jobs do. It reports on standard output, one JSON
// object per line, and stops when standard input closes.

const fs = require("node:fs");
const path = require("node:path");

const plugin = path.join(__dirname, "..", "..", "..", "plugin", "src");
const { Link } = require(path.join(plugin, "link.js"));
const protocol = require(path.join(plugin, "protocol.js"));
const { readLinkConfig } = require(path.join(plugin, "config.js"));

const VERSIONS = { plugin: "0.1.0", indesign: "21.0" };

function report(event) {
  process.stdout.write(`${JSON.stringify(event)}\n`);
}

function log(line) {
  process.stderr.write(`plugin-client: ${line}\n`);
}

// The plugin's own checks, except the port: tests use ports of their own,
// so no real agent is disturbed.
function loadConfig(linkFile) {
  const written = JSON.parse(fs.readFileSync(linkFile, "utf-8"));
  const checked = readLinkConfig({
    home: "/nowhere",
    readText: () => JSON.stringify({ ...written, port: protocol.PORTS[0] }),
  });
  return { ...checked, port: written.port };
}

async function handle(request, progress) {
  report({ event: "request", type: request.type });
  switch (request.type) {
    case "ping":
      return {};
    case "status":
      return { plugin: VERSIONS.plugin, indesign: VERSIONS.indesign, openDocuments: 2 };
    case "export":
      progress("opening");
      await new Promise((resolve) => setTimeout(resolve, 20));
      progress("exporting");
      return { idml: request.idml, pagemap: request.pagemap, ms: 20 };
    default:
      throw new Error(`unknown request: ${request.type}`);
  }
}

async function main() {
  const linkFile = process.argv[2];
  const config = loadConfig(linkFile);
  report({ event: "config", port: config.port, staging: config.staging });

  const link = new Link({
    loadConfig: () => loadConfig(linkFile),
    WebSocket,
    fetch,
    timers: { setTimeout, clearTimeout },
    now: () => Date.now(),
    versions: VERSIONS,
    handle,
    log,
  });
  link.start();
  while (link.state !== "connected") {
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  report({ event: "connected", transport: link.transport, mode: link.mode });

  const sent = await link.notify(protocol.snapshotRequest("/Books/a.indd"));
  report({ event: "notified", sent });

  process.stdin.resume();
  process.stdin.on("end", () => {
    link.stop();
    report({ event: "stopped" });
    // Ends a long poll still open, as quitting InDesign would.
    setTimeout(() => process.exit(0), 50);
  });
}

main().catch((error) => {
  log(error.stack || error.message);
  process.exit(1);
});
