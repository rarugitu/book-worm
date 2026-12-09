"use strict";

// The agent's side of the plugin link (PRD §12.5), in plain Node with no
// dependencies. The stub agent for spike S2 and the plugin's end-to-end
// tests use it; the real agent implements the same protocol.
//
// - WebSocket (RFC 6455) on /v1/link, sub-protocol bookworm.v1. The
//   plugin's first message is a hello carrying the secret.
// - HTTP fallback on the same port, secret in a header on every request:
//   POST /v1/hello, GET /v1/next (long poll), POST /v1/reply and
//   POST /v1/event.
// - One plugin (one InDesign) at a time: a new hello replaces the old
//   session.

const crypto = require("node:crypto");
const http = require("node:http");

const protocol = require("../src/protocol");

const AGENT_VERSION = "stub-0.1.0";
const WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_MESSAGE_BYTES = 1 << 20;
const HELLO_TIMEOUT_MS = 10000;
const OP = { continuation: 0x0, text: 0x1, binary: 0x2, close: 0x8, ping: 0x9, pong: 0xa };

// Splits a byte stream into WebSocket frames and calls onFrame for each
// complete one. Throws on a frame the agent must refuse.
function frameReader(onFrame, { requireMask = true } = {}) {
  let buffer = Buffer.alloc(0);
  return function feed(chunk) {
    buffer = buffer.length === 0 ? chunk : Buffer.concat([buffer, chunk]);
    for (;;) {
      if (buffer.length < 2) {
        return;
      }
      const first = buffer[0];
      const second = buffer[1];
      if ((first & 0x70) !== 0) {
        throw new Error("reserved bits set");
      }
      const masked = (second & 0x80) !== 0;
      if (requireMask && !masked) {
        throw new Error("client frames must be masked");
      }
      let length = second & 0x7f;
      let offset = 2;
      if (length === 126) {
        if (buffer.length < 4) {
          return;
        }
        length = buffer.readUInt16BE(2);
        offset = 4;
      } else if (length === 127) {
        if (buffer.length < 10) {
          return;
        }
        const long = buffer.readBigUInt64BE(2);
        if (long > BigInt(MAX_MESSAGE_BYTES)) {
          throw new Error("frame too large");
        }
        length = Number(long);
        offset = 10;
      }
      if (length > MAX_MESSAGE_BYTES) {
        throw new Error("frame too large");
      }
      const maskLength = masked ? 4 : 0;
      const end = offset + maskLength + length;
      if (buffer.length < end) {
        return;
      }
      const payload = Buffer.from(buffer.subarray(offset + maskLength, end));
      if (masked) {
        const mask = buffer.subarray(offset, offset + 4);
        for (let i = 0; i < payload.length; i += 1) {
          payload[i] ^= mask[i & 3];
        }
      }
      buffer = buffer.subarray(end);
      onFrame({ fin: (first & 0x80) !== 0, opcode: first & 0x0f, payload });
    }
  };
}

// One complete frame. Servers send unmasked frames; tests pass a mask to
// write frames as a client would.
function encodeFrame(opcode, payload, { fin = true, mask = null } = {}) {
  const length = payload.length;
  const maskBit = mask ? 0x80 : 0;
  let header;
  if (length < 126) {
    header = Buffer.from([(fin ? 0x80 : 0) | opcode, maskBit | length]);
  } else if (length < 65536) {
    header = Buffer.alloc(4);
    header[1] = maskBit | 126;
    header.writeUInt16BE(length, 2);
  } else {
    header = Buffer.alloc(10);
    header[1] = maskBit | 127;
    header.writeBigUInt64BE(BigInt(length), 2);
  }
  header[0] = (fin ? 0x80 : 0) | opcode;
  if (!mask) {
    return Buffer.concat([header, payload]);
  }
  const body = Buffer.from(payload);
  for (let i = 0; i < body.length; i += 1) {
    body[i] ^= mask[i & 3];
  }
  return Buffer.concat([header, Buffer.from(mask), body]);
}

// Joins frames into text messages; control frames go to onControl.
function messageAssembler(onMessage, onControl) {
  let parts = null;
  let size = 0;
  return function onFrame(frame) {
    if (frame.opcode >= 0x8) {
      if (!frame.fin || frame.payload.length > 125) {
        throw new Error("bad control frame");
      }
      onControl(frame);
      return;
    }
    if (frame.opcode === OP.continuation) {
      if (parts === null) {
        throw new Error("continuation without a message");
      }
    } else {
      if (parts !== null) {
        throw new Error("new message before the last one ended");
      }
      if (frame.opcode !== OP.text) {
        throw new Error("only text messages are accepted");
      }
      parts = [];
      size = 0;
    }
    parts.push(frame.payload);
    size += frame.payload.length;
    if (size > MAX_MESSAGE_BYTES) {
      throw new Error("message too large");
    }
    if (frame.fin) {
      const text = Buffer.concat(parts).toString("utf-8");
      parts = null;
      onMessage(text);
    }
  };
}

function sameSecret(given, secret) {
  if (typeof given !== "string") {
    return false;
  }
  const a = Buffer.from(given);
  const b = Buffer.from(secret);
  return a.length === b.length && crypto.timingSafeEqual(a, b);
}

function isWebOrigin(origin) {
  return typeof origin === "string" && /^https?:\/\//i.test(origin);
}

function address(socket) {
  return {
    remote: `${socket.remoteAddress}:${socket.remotePort}`,
    local: `${socket.localAddress}:${socket.localPort}`,
  };
}

function sendJson(response, status, body) {
  const text = JSON.stringify(body);
  response.writeHead(status, { "Content-Type": "application/json", "Content-Length": Buffer.byteLength(text) });
  response.end(text);
}

function sendEmpty(response, status) {
  response.writeHead(status, { "Content-Length": 0 });
  response.end();
}

function readBody(request) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let size = 0;
    request.on("data", (chunk) => {
      size += chunk.length;
      if (size > MAX_MESSAGE_BYTES) {
        reject(new Error("body too large"));
        request.destroy();
        return;
      }
      chunks.push(chunk);
    });
    request.on("end", () => resolve(Buffer.concat(chunks).toString("utf-8")));
    request.on("error", reject);
  });
}

class AgentServer {
  /**
   * @param {object} options
   * @param {string} options.secret
   * @param {boolean} [options.websocket] false refuses WebSocket upgrades,
   *   to try the HTTP fallback
   * @param {boolean} [options.refuseWebOrigins] refuse requests carrying a
   *   web page's Origin, as the real agent does (PRD §12.5); otherwise
   *   they are only logged
   * @param {number} [options.maxWaitSeconds] longest long poll
   * @param {(line: string) => void} [options.log]
   * @param {(session: object) => void} [options.onConnected]
   * @param {(message: object, session: object) => void} [options.onEvent]
   *   messages the plugin starts, such as snapshot requests
   */
  constructor(options) {
    this.secret = options.secret;
    this.websocket = options.websocket !== false;
    this.refuseWebOrigins = options.refuseWebOrigins === true;
    this.maxWaitSeconds = options.maxWaitSeconds ?? protocol.LONG_POLL_SECONDS;
    this.log = options.log || (() => {});
    this.onConnected = options.onConnected || (() => {});
    this.onEvent = options.onEvent || (() => {});
    this.servers = [];
    this.sockets = new Set();
    this.port = null;
    this.session = null;
    this.outbox = [];
    this.waiting = null;
    this.pending = new Map();
  }

  // Listens on every host on the first port free on all of them. Hosts
  // after the first are skipped if the system lacks them (no IPv6).
  async listen({ hosts, ports }) {
    for (const port of ports) {
      const opened = [];
      let chosen = port;
      try {
        for (const host of hosts) {
          const server = this.createServer();
          try {
            await new Promise((resolve, reject) => {
              server.once("error", reject);
              server.listen(chosen, host, () => {
                server.off("error", reject);
                resolve();
              });
            });
          } catch (error) {
            if (host !== hosts[0] && ["EADDRNOTAVAIL", "EAFNOSUPPORT"].includes(error.code)) {
              this.log(`not listening on ${host}: ${error.code}`);
              continue;
            }
            throw error;
          }
          chosen = server.address().port;
          opened.push(server);
        }
        this.servers = opened;
        this.port = chosen;
        return chosen;
      } catch (error) {
        await Promise.all(opened.map((server) => new Promise((resolve) => server.close(() => resolve()))));
        if (error.code !== "EADDRINUSE") {
          throw error;
        }
        this.log(`port ${port} is taken`);
      }
    }
    throw new Error(`none of the ports ${ports.join(", ")} is free`);
  }

  createServer() {
    const server = http.createServer((request, response) => {
      this.handleHttp(request, response).catch((error) => {
        this.log(`HTTP ${request.method} ${request.url} failed: ${error.message}`);
        if (!response.headersSent) {
          sendEmpty(response, 400);
        }
      });
    });
    server.on("upgrade", (request, socket, head) => this.handleUpgrade(request, socket, head));
    server.on("connection", (socket) => {
      this.sockets.add(socket);
      socket.on("close", () => this.sockets.delete(socket));
    });
    return server;
  }

  async close() {
    if (this.waiting) {
      clearTimeout(this.waiting.timer);
      this.waiting = null;
    }
    for (const socket of this.sockets) {
      socket.destroy();
    }
    await Promise.all(this.servers.map((server) => new Promise((resolve) => server.close(() => resolve()))));
    this.servers = [];
  }

  // Sends a request to the plugin and resolves with its result. Requests
  // made while no plugin is connected wait for one.
  request(type, body = {}, { onProgress } = {}) {
    const message = { ...body, type, id: protocol.newId("a") };
    return new Promise((resolve, reject) => {
      this.pending.set(message.id, { resolve, reject, onProgress: onProgress || (() => {}) });
      this.deliver(message);
    });
  }

  deliver(message) {
    if (this.session && this.session.transport === "websocket") {
      this.session.send(message);
    } else if (this.session && this.waiting) {
      const { response, timer } = this.waiting;
      this.waiting = null;
      clearTimeout(timer);
      sendJson(response, 200, message);
    } else {
      this.outbox.push(message);
    }
  }

  // Checks a hello; returns the welcome to send, or null.
  welcome(hello) {
    if (!hello || hello.type !== "hello" || !sameSecret(hello.secret, this.secret)) {
      this.log("hello refused: wrong or missing secret");
      return null;
    }
    if (hello.protocol !== protocol.PROTOCOL_VERSION) {
      this.log(`hello refused: protocol ${hello.protocol}, agent speaks ${protocol.PROTOCOL_VERSION}`);
      return null;
    }
    return {
      type: "welcome",
      id: protocol.newId("a"),
      replyTo: hello.id,
      protocol: protocol.PROTOCOL_VERSION,
      agent: AGENT_VERSION,
    };
  }

  connected(session) {
    this.session = session;
    this.log(
      `plugin connected over ${session.transport}: ${session.remote} → ${session.local}, ` +
        `Origin ${session.origin === undefined ? "absent" : JSON.stringify(session.origin)}, ` +
        `plugin ${session.hello.plugin}, InDesign ${session.hello.indesign}`,
    );
    if (session.transport === "websocket") {
      const queued = this.outbox.splice(0);
      queued.forEach((message) => session.send(message));
    }
    this.onConnected(session);
  }

  handleMessage(message, session) {
    const waiting = message.replyTo !== undefined ? this.pending.get(message.replyTo) : undefined;
    if (waiting) {
      if (message.type === "progress") {
        waiting.onProgress(message.stage);
      } else if (message.type === "result") {
        this.pending.delete(message.replyTo);
        waiting.resolve(message);
      } else if (message.type === "error") {
        this.pending.delete(message.replyTo);
        waiting.reject(new Error(message.error));
      }
      return;
    }
    if (message.replyTo === undefined) {
      this.onEvent(message, session);
      return;
    }
    this.log(`reply to an unknown request: ${message.replyTo}`);
  }

  // A web page's Origin is refused (or logged); the plugin's is recorded
  // by spike S2.
  checkOrigin(origin, what) {
    if (!isWebOrigin(origin)) {
      return true;
    }
    if (this.refuseWebOrigins) {
      this.log(`${what} refused: web origin ${origin}`);
      return false;
    }
    this.log(`${what} carries web origin ${origin}; the real agent would refuse it`);
    return true;
  }

  handleUpgrade(request, socket, head) {
    const where = address(request.socket);
    const origin = request.headers.origin;
    const refuse = (status, why) => {
      this.log(`WebSocket from ${where.remote} refused: ${why}`);
      socket.end(`HTTP/1.1 ${status}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n`);
    };
    if (!this.websocket) {
      refuse("503 Service Unavailable", "WebSocket switched off");
      return;
    }
    if (!this.checkOrigin(origin, "WebSocket")) {
      refuse("403 Forbidden", "web origin");
      return;
    }
    const path = new URL(request.url, "http://agent").pathname;
    const key = request.headers["sec-websocket-key"];
    const offered = String(request.headers["sec-websocket-protocol"] || "")
      .split(",")
      .map((name) => name.trim());
    if (path !== protocol.PATHS.link) {
      refuse("404 Not Found", `path ${path}`);
      return;
    }
    if (
      !key ||
      request.headers["sec-websocket-version"] !== "13" ||
      String(request.headers.upgrade).toLowerCase() !== "websocket"
    ) {
      refuse("400 Bad Request", "not a WebSocket handshake");
      return;
    }
    if (!offered.includes(protocol.SUBPROTOCOL)) {
      refuse("400 Bad Request", `sub-protocol ${protocol.SUBPROTOCOL} not offered`);
      return;
    }
    const accept = crypto
      .createHash("sha1")
      .update(key + WS_GUID)
      .digest("base64");
    socket.write(
      [
        "HTTP/1.1 101 Switching Protocols",
        "Upgrade: websocket",
        "Connection: Upgrade",
        `Sec-WebSocket-Accept: ${accept}`,
        `Sec-WebSocket-Protocol: ${protocol.SUBPROTOCOL}`,
        "",
        "",
      ].join("\r\n"),
    );
    this.attachSocket(socket, head, { ...where, origin });
  }

  attachSocket(socket, head, where) {
    let session = null;
    const write = (opcode, payload) => {
      if (!socket.destroyed) {
        socket.write(encodeFrame(opcode, payload));
      }
    };
    const closeWith = (code, reason) => {
      const payload = Buffer.alloc(2 + Buffer.byteLength(reason));
      payload.writeUInt16BE(code, 0);
      payload.write(reason, 2);
      write(OP.close, payload);
      socket.end();
    };
    const helloTimer = setTimeout(() => {
      this.log(`WebSocket from ${where.remote}: no hello`);
      closeWith(1008, "no hello");
    }, HELLO_TIMEOUT_MS);

    const onMessage = (text) => {
      let message;
      try {
        message = protocol.parse(text);
      } catch (error) {
        this.log(`bad message from the plugin: ${error.message}`);
        return;
      }
      if (session === null) {
        clearTimeout(helloTimer);
        const welcome = this.welcome(message);
        if (welcome === null) {
          closeWith(1008, "hello refused");
          return;
        }
        write(OP.text, Buffer.from(JSON.stringify(welcome)));
        session = {
          transport: "websocket",
          hello: message,
          ...where,
          send: (reply) => write(OP.text, Buffer.from(JSON.stringify(reply))),
        };
        this.connected(session);
        return;
      }
      this.handleMessage(message, session);
    };
    const onControl = (frame) => {
      if (frame.opcode === OP.ping) {
        write(OP.pong, frame.payload);
      } else if (frame.opcode === OP.close) {
        write(OP.close, frame.payload.subarray(0, 2));
        socket.end();
      }
    };
    const feed = frameReader(messageAssembler(onMessage, onControl));
    const onData = (chunk) => {
      try {
        feed(chunk);
      } catch (error) {
        this.log(`WebSocket from ${where.remote}: ${error.message}`);
        closeWith(1002, "protocol error");
      }
    };
    socket.on("data", onData);
    socket.on("error", () => {});
    socket.on("close", () => {
      clearTimeout(helloTimer);
      if (session !== null && this.session === session) {
        this.session = null;
        this.log("plugin disconnected (WebSocket closed)");
      }
    });
    if (head && head.length > 0) {
      onData(head);
    }
  }

  async handleHttp(request, response) {
    const url = new URL(request.url, "http://agent");
    const where = address(request.socket);
    const origin = request.headers.origin;
    if (!this.checkOrigin(origin, `HTTP ${url.pathname}`)) {
      sendEmpty(response, 403);
      return;
    }
    if (!sameSecret(request.headers[protocol.SECRET_HEADER.toLowerCase()], this.secret)) {
      this.log(`HTTP ${url.pathname} from ${where.remote} refused: wrong or missing secret`);
      sendEmpty(response, 403);
      return;
    }
    const route = `${request.method} ${url.pathname}`;
    if (route === `POST ${protocol.PATHS.hello}`) {
      const hello = protocol.parse(await readBody(request));
      const welcome = this.welcome(hello);
      if (welcome === null) {
        sendEmpty(response, 403);
        return;
      }
      sendJson(response, 200, welcome);
      this.connected({ transport: "http", hello, ...where, origin });
      return;
    }
    if (route === `GET ${protocol.PATHS.next}`) {
      if (!this.session || this.session.transport !== "http") {
        sendEmpty(response, 409);
        return;
      }
      if (this.outbox.length > 0) {
        sendJson(response, 200, this.outbox.shift());
        return;
      }
      if (this.waiting) {
        clearTimeout(this.waiting.timer);
        sendEmpty(this.waiting.response, 204);
      }
      const wait = Math.min(Number(url.searchParams.get("wait")) || 0, this.maxWaitSeconds);
      const held = {
        response,
        timer: setTimeout(() => {
          if (this.waiting === held) {
            this.waiting = null;
          }
          sendEmpty(response, 204);
        }, wait * 1000),
      };
      this.waiting = held;
      response.on("close", () => {
        if (this.waiting === held) {
          clearTimeout(held.timer);
          this.waiting = null;
        }
      });
      return;
    }
    if (route === `POST ${protocol.PATHS.reply}` || route === `POST ${protocol.PATHS.event}`) {
      const message = protocol.parse(await readBody(request));
      sendEmpty(response, 204);
      this.handleMessage(message, this.session);
      return;
    }
    sendEmpty(response, 404);
  }
}

module.exports = { AgentServer, AGENT_VERSION, OP, frameReader, encodeFrame, messageAssembler };
