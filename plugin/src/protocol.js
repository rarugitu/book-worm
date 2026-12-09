"use strict";

// The plugin–agent link protocol, version 1 (PRD §12.5, PL-7).
//
// One small JSON message per WebSocket frame or HTTP body. Every message
// has a `type` and an `id`; replies name the request in `replyTo`.
//
// WebSocket: ws://<host>:<port>/v1/link with sub-protocol "bookworm.v1".
// The plugin's first message is `hello`, carrying the secret.
//
// HTTP fallback, same port, secret in the X-BookWorm-Secret header:
//   POST /v1/hello   body: hello          → welcome
//   GET  /v1/next    long poll            → 200 request, or 204 when none
//   POST /v1/reply   body: reply message  → 204
//   POST /v1/event   body: plugin message → 204 (WebSocket: sent as is)

const PROTOCOL_VERSION = 1;
const SUBPROTOCOL = "bookworm.v1";
// Ports the agent may listen on, first free one wins. The manifest must
// list every host and port below in both ws:// and http:// form.
const PORTS = [47811, 47812, 47813];
// 127.0.0.1 first: reports conflict on whether localhost works (§12.5).
const HOSTS = ["127.0.0.1", "localhost"];
const SECRET_HEADER = "X-BookWorm-Secret";
const PATHS = {
  link: "/v1/link",
  hello: "/v1/hello",
  next: "/v1/next",
  reply: "/v1/reply",
  event: "/v1/event",
};
// Longest time the agent holds a /v1/next request open, in seconds.
const LONG_POLL_SECONDS = 25;

// Requests the agent sends and the plugin answers.
const REQUESTS = ["export", "status", "ping"];

let counter = 0;

function newId(prefix = "p") {
  counter += 1;
  return `${prefix}${Date.now().toString(36)}${counter.toString(36)}`;
}

function hello({ secret, pluginVersion, indesignVersion }) {
  return {
    type: "hello",
    id: newId(),
    protocol: PROTOCOL_VERSION,
    secret,
    plugin: pluginVersion,
    indesign: indesignVersion,
  };
}

// The owner asked for a snapshot from inside InDesign (PL-11).
function snapshotRequest(documentPath) {
  return { type: "snapshot", id: newId(), document: documentPath };
}

function result(request, body) {
  return { type: "result", id: newId(), replyTo: request.id, ok: true, ...body };
}

function failure(request, error) {
  const message = error instanceof Error ? error.message : String(error);
  return { type: "error", id: newId(), replyTo: request.id, ok: false, error: message };
}

function progress(request, stage) {
  return { type: "progress", id: newId(), replyTo: request.id, stage };
}

// Parses and checks a message from the agent. Throws on anything that is
// not an object with a string `type` and `id`.
function parse(text) {
  const message = JSON.parse(text);
  if (message === null || typeof message !== "object" || Array.isArray(message)) {
    throw new Error("message is not an object");
  }
  if (typeof message.type !== "string" || typeof message.id !== "string") {
    throw new Error("message lacks a type or an id");
  }
  return message;
}

// Every address the plugin may try, in order, for one transport.
function urls(scheme, port, path) {
  return HOSTS.map((host) => `${scheme}://${host}:${port}${path}`);
}

module.exports = {
  PROTOCOL_VERSION,
  SUBPROTOCOL,
  PORTS,
  HOSTS,
  SECRET_HEADER,
  PATHS,
  LONG_POLL_SECONDS,
  REQUESTS,
  newId,
  hello,
  snapshotRequest,
  result,
  failure,
  progress,
  parse,
  urls,
};
