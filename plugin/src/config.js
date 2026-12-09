"use strict";

// The link file: the agent writes the port and the per-install secret at
// setup, readable only by the owner (PRD §12.5, NFR-7):
//   ~/Library/Application Support/BookWorm/link.json
//   { "port": 47811, "secret": "…", "staging": "/Users/…/BookWorm/staging" }
// The plugin only opens and writes files inside `staging`.

const { PORTS } = require("./protocol");

const LINK_FILE = "Library/Application Support/BookWorm/link.json";

function linkFilePath(home) {
  return `${home.replace(/\/+$/, "")}/${LINK_FILE}`;
}

// Reads and checks the link file. `readText(path)` returns the file's text.
function readLinkConfig({ home, readText }) {
  const path = linkFilePath(home);
  let parsed;
  try {
    parsed = JSON.parse(readText(path));
  } catch (error) {
    throw new Error(`cannot read the BookWorm link file ${path}: ${error.message}`);
  }
  const { port, secret, staging } = parsed || {};
  if (!PORTS.includes(port)) {
    throw new Error(`the link file names port ${port}, which the plugin may not use`);
  }
  if (typeof secret !== "string" || secret.length < 32) {
    throw new Error("the link file has no usable secret");
  }
  if (typeof staging !== "string" || !staging.startsWith("/") || staging.split("/").includes("..")) {
    throw new Error("the link file has no usable staging folder");
  }
  return { port, secret, staging };
}

module.exports = { LINK_FILE, linkFilePath, readLinkConfig };
