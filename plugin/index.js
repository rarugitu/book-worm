"use strict";

// BookWorm's InDesign plugin (PRD §8.5): connects to the BookWorm agent
// when InDesign starts and exports staged copies on the agent's request.
//
// This file is the only one that touches UXP and InDesign directly; the
// modules in src/ take everything they need as arguments, so they run
// under plain Node in tests.
//
// Assumptions spike S2 checks on real InDesign 2026 and 2027:
// - plugin.create runs at InDesign start with no panel open (PL-6);
// - require("os").homedir() gives the home folder, and require("fs")
//   reads absolute paths with the manifest's fullAccess permission;
// - app.open(path, false) opens a document without a window.

const { entrypoints } = require("uxp");
const indesign = require("indesign");
const fs = require("fs");
const os = require("os");

const { Link } = require("./src/link");
const { readLinkConfig } = require("./src/config");
const { createHandler } = require("./src/jobs");
const protocol = require("./src/protocol");
const { PLUGIN_VERSION } = require("./src/version");

const { app } = indesign;

function homeFolder() {
  if (typeof os.homedir === "function") {
    return os.homedir();
  }
  throw new Error("cannot find the home folder");
}

function readText(path) {
  return fs.readFileSync(path, { encoding: "utf-8" });
}

function writeText(path, text) {
  fs.writeFileSync(path, text, { encoding: "utf-8" });
}

function loadConfig() {
  return readLinkConfig({ home: homeFolder(), readText });
}

const versions = { plugin: PLUGIN_VERSION, indesign: app.version };

const link = new Link({
  loadConfig,
  WebSocket,
  fetch,
  timers: { setTimeout, clearTimeout },
  now: () => Date.now(),
  versions,
  handle: createHandler({
    app,
    constants: indesign,
    writeText,
    now: () => Date.now(),
    versions,
    loadConfig,
  }),
  log: (line) => console.log(`BookWorm: ${line}`),
});

entrypoints.setup({
  plugin: {
    create() {
      link.start();
    },
    destroy() {
      link.stop();
    },
  },
  commands: {
    snapshotNow: {
      async run() {
        const document = app.documents.length > 0 ? app.activeDocument : null;
        const path = document && document.saved ? document.fullName : null;
        const sent = path !== null && (await link.notify(protocol.snapshotRequest(String(path))));
        if (!sent) {
          // A command without a panel has no window to show this in; the
          // agent's menu shows the plugin's state instead.
          console.log("BookWorm: open a saved document while the BookWorm app runs, then try again.");
        }
      },
    },
  },
});
