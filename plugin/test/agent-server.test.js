"use strict";

// End-to-end: the plugin's Link against the agent server of
// tools/agent-server.js, over real sockets on 127.0.0.1.

const test = require("node:test");
const assert = require("node:assert/strict");
const http = require("node:http");

const { Link } = require("../src/link");
const protocol = require("../src/protocol");
const { AgentServer, OP, frameReader, encodeFrame, messageAssembler } = require("../tools/agent-server");

const SECRET = "k".repeat(43);

async function waitFor(predicate, timeoutMs = 5000) {
  const deadline = Date.now() + timeoutMs;
  while (!predicate()) {
    if (Date.now() > deadline) {
      throw new Error("timed out");
    }
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
}

function makeLink(port, handle) {
  return new Link({
    loadConfig: () => ({ port, secret: SECRET, staging: "/tmp/staging" }),
    WebSocket,
    fetch,
    timers: { setTimeout, clearTimeout },
    now: () => Date.now(),
    versions: { plugin: "0.1.0", indesign: "21.0" },
    handle:
      handle ||
      (async (request, progress) => {
        if (request.type === "export") {
          progress("exporting");
          return { idml: request.idml };
        }
        return { pong: true };
      }),
  });
}

async function startServer(t, options = {}) {
  const seen = { sessions: [], events: [] };
  const server = new AgentServer({
    secret: SECRET,
    refuseWebOrigins: true,
    maxWaitSeconds: 1,
    onConnected: (session) => seen.sessions.push(session),
    onEvent: (message) => seen.events.push(message),
    ...options,
  });
  await server.listen({ hosts: ["127.0.0.1"], ports: [0] });
  t.after(() => server.close());
  return { server, seen };
}

function rawRequest(port, { method = "GET", path, headers = {} }) {
  return new Promise((resolve, reject) => {
    const request = http.request({ host: "127.0.0.1", port, method, path, headers }, (response) => {
      response.resume();
      response.on("end", () => resolve(response.statusCode));
    });
    request.on("error", reject);
    request.end();
  });
}

test("plugin and agent talk over the WebSocket", async (t) => {
  const { server, seen } = await startServer(t);
  const link = makeLink(server.port);
  t.after(() => link.stop());
  link.start();
  await waitFor(() => seen.sessions.length === 1 && link.state === "connected");
  assert.equal(seen.sessions[0].transport, "websocket");
  assert.equal(seen.sessions[0].hello.indesign, "21.0");
  assert.equal(link.transport, "websocket");

  assert.equal((await server.request("ping")).pong, true);
  const steps = [];
  const exported = await server.request("export", { idml: "/s/x.idml" }, { onProgress: (step) => steps.push(step) });
  assert.equal(exported.idml, "/s/x.idml");
  assert.deepEqual(steps, ["exporting"]);
  await assert.rejects(server.request("format-disk"), /unknown request/);

  assert.equal(await link.notify(protocol.snapshotRequest("/Books/a.indd")), true);
  await waitFor(() => seen.events.length === 1);
  assert.equal(seen.events[0].document, "/Books/a.indd");
});

test("with the WebSocket refused, they fall back to HTTP long polling", async (t) => {
  const { server, seen } = await startServer(t, { websocket: false });
  const link = makeLink(server.port);
  t.after(() => link.stop());
  link.start();
  // The agent records the session before the plugin reads the welcome.
  await waitFor(() => seen.sessions.length === 1 && link.state === "connected");
  assert.equal(seen.sessions[0].transport, "http");
  assert.equal(link.mode, "http");

  assert.equal((await server.request("ping")).pong, true);
  const steps = [];
  await server.request("export", { idml: "/s/y.idml" }, { onProgress: (step) => steps.push(step) });
  assert.deepEqual(steps, ["exporting"]);

  assert.equal(await link.notify(protocol.snapshotRequest("/Books/b.indd")), true);
  await waitFor(() => seen.events.length === 1);
  assert.equal(seen.events[0].document, "/Books/b.indd");
});

test("requests made before the plugin connects wait for it", async (t) => {
  const { server } = await startServer(t);
  const answer = server.request("ping");
  const link = makeLink(server.port);
  t.after(() => link.stop());
  link.start();
  assert.equal((await answer).pong, true);
});

test("the agent refuses a missing secret and web pages' requests", async (t) => {
  const { server } = await startServer(t);
  const port = server.port;
  assert.equal(await rawRequest(port, { path: protocol.PATHS.next }), 403);
  const withSecret = { [protocol.SECRET_HEADER]: SECRET };
  assert.equal(await rawRequest(port, { path: protocol.PATHS.next, headers: withSecret }), 409, "hello first");
  assert.equal(
    await rawRequest(port, {
      path: protocol.PATHS.next,
      headers: { ...withSecret, Origin: "https://example.com" },
    }),
    403,
  );
  assert.equal(await rawRequest(port, { path: "/elsewhere", headers: withSecret }), 404);
});

test("a WebSocket hello with the wrong secret is closed", async (t) => {
  const { server, seen } = await startServer(t);
  const socket = new WebSocket(`ws://127.0.0.1:${server.port}${protocol.PATHS.link}`, protocol.SUBPROTOCOL);
  const closed = new Promise((resolve) => {
    socket.onclose = (event) => resolve(event.code);
  });
  socket.onopen = () =>
    socket.send(JSON.stringify(protocol.hello({ secret: "x".repeat(43), pluginVersion: "0", indesignVersion: "0" })));
  assert.equal(await closed, 1008);
  assert.equal(seen.sessions.length, 0);
});

test("a WebSocket without the bookworm.v1 sub-protocol is refused", async (t) => {
  const { server } = await startServer(t);
  const socket = new WebSocket(`ws://127.0.0.1:${server.port}${protocol.PATHS.link}`);
  const outcome = await new Promise((resolve) => {
    socket.onopen = () => resolve("open");
    socket.onclose = () => resolve("closed");
  });
  assert.equal(outcome, "closed");
});

test("frames of every length survive any chunking", () => {
  const sizes = [0, 1, 125, 126, 65535, 65536, 70000];
  const mask = [7, 1, 250, 9];
  const stream = Buffer.concat(sizes.map((n) => encodeFrame(OP.text, Buffer.alloc(n, 0x61), { mask })));
  const frames = [];
  const feed = frameReader((frame) => frames.push(frame));
  for (let i = 0; i < stream.length; i += 997) {
    feed(stream.subarray(i, i + 997));
  }
  assert.deepEqual(
    frames.map((frame) => frame.payload.length),
    sizes,
  );
  assert.ok(frames.every((frame) => frame.payload.every((byte) => byte === 0x61)));
});

test("fragments join into one message; control frames pass between them", () => {
  const messages = [];
  const controls = [];
  const feed = frameReader(
    messageAssembler(
      (text) => messages.push(text),
      (frame) => controls.push(frame.opcode),
    ),
  );
  const mask = [1, 2, 3, 4];
  feed(encodeFrame(OP.text, Buffer.from("zażółć "), { fin: false, mask }));
  feed(encodeFrame(OP.ping, Buffer.from("?"), { mask }));
  feed(encodeFrame(OP.continuation, Buffer.from("gęślą"), { mask }));
  assert.deepEqual(messages, ["zażółć gęślą"]);
  assert.deepEqual(controls, [OP.ping]);
});

test("unmasked client frames, reserved bits and binary messages are refused", () => {
  const ignore = () => {};
  assert.throws(() => frameReader(ignore)(encodeFrame(OP.text, Buffer.from("x"))), /masked/);
  const reserved = encodeFrame(OP.text, Buffer.from("x"), { mask: [1, 1, 1, 1] });
  reserved[0] |= 0x40;
  assert.throws(() => frameReader(ignore)(reserved), /reserved/);
  const feed = frameReader(messageAssembler(ignore, ignore));
  assert.throws(() => feed(encodeFrame(OP.binary, Buffer.from("x"), { mask: [1, 1, 1, 1] })), /text/);
});
