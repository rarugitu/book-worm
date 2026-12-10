"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");

const { Link, BACKOFF_MS, SHORT_LIVED_MS, MAX_SHORT_DROPS, CONNECT_TIMEOUT_MS } = require("../src/link");
const protocol = require("../src/protocol");
const { FakeSocketFactory, FakeTimers, fakeFetch, settle } = require("./fakes");

const SECRET = "s".repeat(40);
const CONFIG = { port: 47811, secret: SECRET, staging: "/tmp/staging" };

function setup({ fetchHandler = () => ({ status: 503 }), handle } = {}) {
  const sockets = new FakeSocketFactory();
  const timers = new FakeTimers();
  const { fetch, calls } = fakeFetch(fetchHandler);
  let clock = 0;
  const logs = [];
  const link = new Link({
    loadConfig: () => CONFIG,
    WebSocket: sockets.WebSocket,
    fetch,
    timers,
    now: () => clock,
    versions: { plugin: "0.1.0", indesign: "21.0" },
    handle: handle || (async (request) => ({ echoed: request.type })),
    log: (line) => logs.push(line),
  });
  return { link, sockets, timers, calls, logs, advance: (ms) => (clock += ms) };
}

// The retry delays the link asked for, without its connect timeouts.
function retryDelays(timers) {
  return timers.delays.filter((delay) => delay !== CONNECT_TIMEOUT_MS);
}

function welcome(socket) {
  socket.open();
  socket.receive({ type: "welcome", id: "a1", replyTo: socket.sent[0].id, agent: "0.1.0", protocol: 1 });
}

test("connects over the WebSocket to 127.0.0.1 and says hello with the secret", () => {
  const { link, sockets } = setup();
  link.start();
  const socket = sockets.last();
  assert.equal(socket.url, "ws://127.0.0.1:47811/v1/link");
  assert.equal(socket.protocols, protocol.SUBPROTOCOL);
  socket.open();
  assert.equal(socket.sent[0].type, "hello");
  assert.equal(socket.sent[0].secret, SECRET);
  assert.equal(socket.sent[0].protocol, protocol.PROTOCOL_VERSION);
  socket.receive({ type: "welcome", id: "a1" });
  assert.equal(link.state, "connected");
  assert.equal(link.transport, "websocket");
});

test("answers requests with results and errors", async () => {
  const { link, sockets } = setup({
    handle: async (request) => {
      if (request.type === "export") {
        throw new Error("no such file");
      }
      return { pong: true };
    },
  });
  link.start();
  const socket = sockets.last();
  welcome(socket);
  socket.receive({ type: "ping", id: "a2" });
  socket.receive({ type: "export", id: "a3" });
  socket.receive({ type: "format-disk", id: "a4" });
  await settle();
  const replies = socket.sent.slice(1);
  assert.deepEqual(replies.map((m) => `${m.replyTo}:${m.type}`).sort(), ["a2:result", "a3:error", "a4:error"]);
  assert.equal(replies.find((m) => m.replyTo === "a2").pong, true);
  assert.equal(replies.find((m) => m.replyTo === "a3").error, "no such file");
  assert.match(replies.find((m) => m.replyTo === "a4").error, /unknown request/);
});

test("ignores requests before the welcome", async () => {
  const { link, sockets } = setup();
  link.start();
  const socket = sockets.last();
  socket.open();
  socket.receive({ type: "ping", id: "early" });
  await settle();
  assert.equal(socket.sent.length, 1, "only the hello");
});

test("tries localhost when 127.0.0.1 does not open", () => {
  const { link, sockets } = setup();
  link.start();
  sockets.last().drop();
  assert.equal(sockets.last().url, "ws://localhost:47811/v1/link");
});

test("when nothing answers, retries later with growing delays", async () => {
  const { link, sockets, timers } = setup();
  link.start();
  sockets.last().drop();
  sockets.last().drop();
  await settle();
  assert.equal(link.state, "connecting");
  assert.equal(link.mode, "websocket", "the agent is down, not the WebSocket");
  assert.deepEqual(retryDelays(timers), [BACKOFF_MS[0]]);
  timers.runAll();
  sockets.last().drop();
  sockets.last().drop();
  await settle();
  assert.deepEqual(retryDelays(timers), [BACKOFF_MS[0], BACKOFF_MS[1]]);
});

test("a WebSocket that neither opens nor closes is given up, then the next host, then HTTP", async () => {
  const { link, sockets, timers, calls, logs } = setup({
    fetchHandler: async (url) => {
      if (url.endsWith(protocol.PATHS.hello)) {
        return { status: 200, body: { type: "welcome", id: "w1" } };
      }
      link.stop();
      return { status: 204 };
    },
  });
  link.start();
  const stalled = sockets.last();
  assert.equal(stalled.url, "ws://127.0.0.1:47811/v1/link");
  assert.deepEqual(timers.delays, [CONNECT_TIMEOUT_MS]);
  timers.runAll();
  assert.ok(stalled.closed, "the stalled socket was closed");
  assert.equal(sockets.last().url, "ws://localhost:47811/v1/link");
  stalled.drop(); // its late close event changes nothing
  assert.equal(sockets.sockets.length, 2);
  timers.runAll();
  for (let i = 0; i < 5; i += 1) {
    await settle();
  }
  assert.equal(link.mode, "http");
  assert.ok(calls.some((c) => c.url === "http://127.0.0.1:47811/v1/hello"));
  assert.ok(logs.some((line) => line.includes("did not open")));
});

test("an opened WebSocket cancels its connect timeout", () => {
  const { link, sockets, timers } = setup();
  link.start();
  welcome(sockets.last());
  assert.equal(timers.pending.size, 0);
  assert.equal(link.state, "connected");
});

test("falls back to HTTP long polling when only HTTP answers", async () => {
  const requests = [{ type: "ping", id: "h1" }];
  const { link, sockets, calls } = setup({
    fetchHandler: async (url, options) => {
      if (url.endsWith(protocol.PATHS.hello)) {
        return { status: 200, body: { type: "welcome", id: "w1" } };
      }
      if (url.includes(protocol.PATHS.next)) {
        const next = requests.shift();
        if (next) {
          return { status: 200, body: next };
        }
        link.stop();
        return { status: 204 };
      }
      return { status: 204 };
    },
  });
  link.start();
  sockets.last().drop();
  sockets.last().drop();
  for (let i = 0; i < 5; i += 1) {
    await settle();
  }
  assert.equal(link.mode, "http");
  const hello = calls.find((c) => c.url.endsWith(protocol.PATHS.hello));
  assert.equal(hello.url, "http://127.0.0.1:47811/v1/hello");
  assert.equal(hello.options.headers[protocol.SECRET_HEADER], SECRET);
  const next = calls.find((c) => c.url.includes(protocol.PATHS.next));
  assert.equal(next.options.headers[protocol.SECRET_HEADER], SECRET);
  const reply = calls.find((c) => c.url.endsWith(protocol.PATHS.reply));
  assert.ok(reply, "the reply was posted");
  assert.equal(JSON.parse(reply.options.body).replyTo, "h1");
  assert.equal(reply.options.headers[protocol.SECRET_HEADER], SECRET);
});

test("a WebSocket that keeps dropping soon after connecting sends the plugin to HTTP", async () => {
  const { link, sockets, timers, advance } = setup();
  link.start();
  for (let i = 0; i < MAX_SHORT_DROPS; i += 1) {
    const socket = sockets.last();
    welcome(socket);
    advance(SHORT_LIVED_MS / 10);
    socket.drop();
    timers.runAll();
    await settle();
  }
  assert.equal(link.mode, "http");
});

test("reconnects over the WebSocket after the agent restarts", () => {
  const { link, sockets, timers, advance } = setup();
  link.start();
  welcome(sockets.last());
  advance(SHORT_LIVED_MS * 10);
  sockets.last().drop();
  assert.equal(link.state, "connecting");
  timers.runAll();
  welcome(sockets.last());
  assert.equal(link.state, "connected");
  assert.equal(link.mode, "websocket");
  assert.equal(link.attempt, 0, "the delay starts over after a connection");
});

test("stop closes the socket and cancels retries", () => {
  const { link, sockets, timers } = setup();
  link.start();
  welcome(sockets.last());
  const socket = sockets.last();
  link.stop();
  assert.ok(socket.closed);
  assert.equal(link.state, "stopped");
  assert.equal(timers.pending.size, 0);
});

test("a missing link file is retried later", () => {
  const sockets = new FakeSocketFactory();
  const timers = new FakeTimers();
  const logs = [];
  const link = new Link({
    loadConfig: () => {
      throw new Error("no link file");
    },
    WebSocket: sockets.WebSocket,
    fetch: async () => ({ status: 503, ok: false, text: async () => "" }),
    timers,
    now: () => 0,
    versions: { plugin: "0.1.0", indesign: "21.0" },
    handle: async () => ({}),
    log: (line) => logs.push(line),
  });
  link.start();
  assert.equal(sockets.sockets.length, 0);
  assert.equal(timers.pending.size, 1);
  assert.deepEqual(logs, ["no link file"]);
});

test("notify sends plugin messages over the open WebSocket", async () => {
  const { link, sockets } = setup();
  assert.equal(await link.notify(protocol.snapshotRequest("/Books/a.indd")), false, "not connected yet");
  link.start();
  welcome(sockets.last());
  assert.equal(await link.notify(protocol.snapshotRequest("/Books/a.indd")), true);
  const sent = sockets.last().sent.at(-1);
  assert.equal(sent.type, "snapshot");
  assert.equal(sent.document, "/Books/a.indd");
});
