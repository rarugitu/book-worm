"use strict";

// The real plugin client, plugin/src/link.js, run in Node against the
// engine's link by tests/plugin.rs. Based on bookworm-link's
// tests/plugin-client.js. Needs Node 22 or later, for the global WebSocket
// and fetch.
//
//   node plugin-client.js LINK_FILE IDML
//
// It reads the link file the engine wrote and checks it as the plugin
// does, connects, and answers export requests as the plugin's jobs do,
// with the plugin's own path checks: it copies IDML, a synthetic package,
// to where the engine asked and writes a page map beside it. Each export
// waits for a "go" line on standard input, so the test can look at the
// engine while the plugin works; "fail" answers the next export with an
// error instead. "snapshot PATH" asks for a snapshot of a document
// (PL-11). It reports on standard output, one JSON object per line, and
// stops when standard input closes.

const fs = require("node:fs");
const path = require("node:path");
const readline = require("node:readline");

const plugin = path.join(__dirname, "..", "..", "..", "plugin", "src");
const { Link } = require(path.join(plugin, "link.js"));
const protocol = require(path.join(plugin, "protocol.js"));
const { readLinkConfig } = require(path.join(plugin, "config.js"));
const { checkStagedPath } = require(path.join(plugin, "export.js"));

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

// Answers to the exports, in order, from standard input.
const answers = [];
const waiting = [];

function answer(kind) {
  const next = waiting.shift();
  if (next) {
    next(kind);
  } else {
    answers.push(kind);
  }
}

function nextAnswer() {
  if (answers.length > 0) {
    return Promise.resolve(answers.shift());
  }
  return new Promise((resolve) => waiting.push(resolve));
}

// A page map for the synthetic IDML's one story, u100: every paragraph on
// page "7".
function pageMap(document) {
  return {
    format: "bookworm.pagemap/1",
    document,
    pages: 1,
    stories: {
      u100: {
        paragraphStarts: [0, 1000, 2000, 3000],
        frames: [{ frame: "u200", page: "7", start: 0, end: 4000 }],
      },
    },
  };
}

function handler(linkFile, idml) {
  return async function handle(request, progress) {
    switch (request.type) {
      case "ping":
        return {};
      case "status":
        return { plugin: VERSIONS.plugin, indesign: VERSIONS.indesign, openDocuments: 0 };
      case "export": {
        const { staging } = loadConfig(linkFile);
        for (const name of ["staged", "idml", "pagemap"]) {
          checkStagedPath(name, request[name], staging);
        }
        if (!fs.existsSync(request.staged)) {
          throw new Error(`no staged copy at ${request.staged}`);
        }
        report({
          event: "request",
          type: "export",
          staged: request.staged,
          idml: request.idml,
          pagemap: request.pagemap,
          staging,
        });
        progress("opening");
        const kind = await nextAnswer();
        if (kind === "fail") {
          throw new Error("InDesign could not open the document");
        }
        progress("exporting");
        fs.copyFileSync(idml, request.idml);
        progress("mapping pages");
        fs.writeFileSync(request.pagemap, JSON.stringify(pageMap(path.basename(request.staged))));
        return { idml: request.idml, pagemap: request.pagemap, stories: 1, pages: 1, ms: 5 };
      }
      default:
        throw new Error(`unknown request: ${request.type}`);
    }
  };
}

async function main() {
  const [linkFile, idml] = process.argv.slice(2);
  const config = loadConfig(linkFile);
  report({ event: "config", port: config.port, staging: config.staging });

  const link = new Link({
    loadConfig: () => loadConfig(linkFile),
    WebSocket,
    fetch,
    timers: { setTimeout, clearTimeout },
    now: () => Date.now(),
    versions: VERSIONS,
    handle: handler(linkFile, idml),
    log,
  });
  link.start();
  while (link.state !== "connected") {
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  report({ event: "connected", transport: link.transport, mode: link.mode });

  const lines = readline.createInterface({ input: process.stdin });
  lines.on("line", async (line) => {
    const [command, ...rest] = line.split(" ");
    if (command === "go" || command === "fail") {
      answer(command);
    } else if (command === "snapshot") {
      const sent = await link.notify(protocol.snapshotRequest(rest.join(" ")));
      report({ event: "notified", sent });
    }
  });
  lines.on("close", () => {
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
