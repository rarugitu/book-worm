#!/usr/bin/env node
"use strict";

// Stub agent for spike S2 (PRD §16): stands in for the BookWorm agent so
// the plugin can be tried in InDesign before the real agent exists.
// Needs Node 22 or later and nothing else. See prd/spikes/s2-plugin-export.md.
//
//   node plugin/tools/stub-agent.js [--export FILE] [--times N]
//                                   [--http-only] [--refuse-web-origins]
//                                   [--force]
//
// It listens on 127.0.0.1 and ::1, writes the link file (port, secret,
// staging folder) and waits for the plugin. When the plugin connects it
// prints the transport, the addresses, the Origin header and the
// versions, asks for the plugin's status and, with --export, stages a
// copy of FILE and has the plugin export it N times: it times each
// export and checks that the story IDs stay the same. Ctrl+C stops it and
// removes the link file; exports stay in the staging folder.

const crypto = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { parseArgs } = require("node:util");

const protocol = require("../src/protocol");
const { linkFilePath } = require("../src/config");
const { AgentServer } = require("./agent-server");

const WRITER = "bookworm stub agent";
const HELP = `Usage: node plugin/tools/stub-agent.js [options]

  --export FILE          have the plugin export a staged copy of FILE (.indd or .indt)
  --times N              export it N times (default 1) to compare story IDs
  --http-only            refuse WebSocket connections, to try the HTTP fallback
  --refuse-web-origins   refuse requests carrying a web page's Origin, as the agent will
  --force                replace a link file this stub did not write
  -h, --help             show this help`;

function log(line) {
  const time = new Date().toISOString().slice(11, 23);
  console.log(`${time}  ${line}`);
}

function writeLinkFile(file, contents) {
  const temporary = `${file}.${process.pid}.tmp`;
  fs.writeFileSync(temporary, `${JSON.stringify(contents, null, 2)}\n`, { mode: 0o600 });
  fs.chmodSync(temporary, 0o600);
  fs.renameSync(temporary, file);
}

function ownLinkFile(file) {
  try {
    return JSON.parse(fs.readFileSync(file, "utf-8")).writer === WRITER;
  } catch {
    return false;
  }
}

// Copies the document and its Document Fonts folder into a new job folder.
function stage(source, staging, run) {
  const job = path.join(staging, `s2-${Date.now().toString(36)}-${run}`);
  fs.mkdirSync(path.join(job, "out"), { recursive: true, mode: 0o700 });
  const staged = path.join(job, path.basename(source));
  fs.copyFileSync(source, staged);
  for (const name of ["Document fonts", "Document Fonts"]) {
    const fonts = path.join(path.dirname(source), name);
    if (fs.existsSync(fonts)) {
      fs.cpSync(fonts, path.join(job, name), { recursive: true });
      break;
    }
  }
  return {
    staged,
    idml: path.join(job, "out", "text.idml"),
    pagemap: path.join(job, "out", "pagemap.json"),
  };
}

async function exportRuns(server, source, staging, times) {
  const storyLists = [];
  let last = null;
  for (let run = 1; run <= times; run += 1) {
    const paths = stage(source, staging, run);
    const started = Date.now();
    log(`export ${run} of ${times}: ${paths.staged}`);
    const result = await server.request("export", paths, {
      onProgress: (step) => log(`  ${step} after ${Date.now() - started} ms`),
    });
    const roundTrip = Date.now() - started;
    const map = JSON.parse(fs.readFileSync(paths.pagemap, "utf-8"));
    const idmlBytes = fs.statSync(paths.idml).size;
    const ids = Object.keys(map.stories).sort();
    storyLists.push(ids.join(" "));
    log(
      `  done in ${roundTrip} ms (plugin: ${result.ms} ms); IDML ${idmlBytes} bytes; ` +
        `page map ${map.format}, ${ids.length} stories, ${map.pages} pages`,
    );
    const placed = Object.values(map.stories).flatMap((story) => story.frames);
    const pasteboard = placed.filter((frame) => frame.page === null).length;
    log(`  ${placed.length} frames, ${pasteboard} without a page (pasteboard or overset)`);
    last = paths;
  }
  if (times > 1) {
    const same = storyLists.every((list) => list === storyLists[0]);
    log(same ? "story IDs identical across exports" : "story IDs CHANGED between exports");
  }
  log(`check the text: bookworm text "${last.idml}" --pagemap "${last.pagemap}"`);
}

async function main() {
  const { values } = parseArgs({
    options: {
      export: { type: "string" },
      times: { type: "string", default: "1" },
      "http-only": { type: "boolean", default: false },
      "refuse-web-origins": { type: "boolean", default: false },
      force: { type: "boolean", default: false },
      help: { type: "boolean", short: "h", default: false },
    },
  });
  if (values.help) {
    console.log(HELP);
    return;
  }
  const times = Number.parseInt(values.times, 10);
  if (!(times >= 1)) {
    throw new Error("--times needs a number of 1 or more");
  }
  const source = values.export ? path.resolve(values.export) : null;
  if (source && !fs.statSync(source).isFile()) {
    throw new Error(`${source} is not a file`);
  }

  const linkFile = linkFilePath(os.homedir());
  const staging = path.join(path.dirname(linkFile), "staging");
  fs.mkdirSync(staging, { recursive: true, mode: 0o700 });
  if (fs.existsSync(linkFile) && !ownLinkFile(linkFile) && !values.force) {
    throw new Error(`${linkFile} exists and this stub did not write it; pass --force to replace it`);
  }

  const secret = crypto.randomBytes(32).toString("base64url");
  let exportsStarted = false;
  const server = new AgentServer({
    secret,
    websocket: !values["http-only"],
    refuseWebOrigins: values["refuse-web-origins"],
    log,
    onConnected: async () => {
      try {
        const status = await server.request("status");
        log(`status: plugin ${status.plugin}, InDesign ${status.indesign}, ${status.openDocuments} documents open`);
        if (source && !exportsStarted) {
          exportsStarted = true;
          await exportRuns(server, source, staging, times);
        }
      } catch (error) {
        log(`failed: ${error.message}`);
      }
    },
    onEvent: (message) => {
      if (message.type === "snapshot") {
        log(`InDesign asked for a snapshot of ${message.document} (PL-11)`);
      } else {
        log(`event from the plugin: ${JSON.stringify(message)}`);
      }
    },
  });
  const port = await server.listen({ hosts: ["127.0.0.1", "::1"], ports: protocol.PORTS });
  writeLinkFile(linkFile, { port, secret, staging, writer: WRITER });
  log(`listening on port ${port}${values["http-only"] ? " (HTTP only)" : ""}; link file ${linkFile}`);
  log("waiting for the plugin: start InDesign, or load the plugin with the UXP Developer Tool");

  let stopping = false;
  const stop = async () => {
    if (stopping) {
      return;
    }
    stopping = true;
    if (ownLinkFile(linkFile)) {
      fs.rmSync(linkFile);
    }
    await server.close();
    log(`stopped; exports stay in ${staging}`);
    process.exit(0);
  };
  process.on("SIGINT", stop);
  process.on("SIGTERM", stop);
}

main().catch((error) => {
  console.error(`stub agent: ${error.message}`);
  process.exit(1);
});
