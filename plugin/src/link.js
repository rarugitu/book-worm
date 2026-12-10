"use strict";

// The plugin's side of the link to the agent (PRD §12.5, PL-6, PL-7).
//
// - The WebSocket comes first: 127.0.0.1, then localhost.
// - If the WebSocket fails on both hosts, an HTTP hello tells whether the
//   agent is running at all. If HTTP answers, the plugin stays on HTTP
//   long polling for the rest of the InDesign session; if not, the agent
//   is down and the plugin tries the WebSocket again later.
// - A WebSocket that keeps dropping soon after connecting also sends the
//   plugin to HTTP for the session.
// - After a drop the plugin reconnects with growing delays, so it finds
//   the agent again after the agent restarts.
//
// Every platform object comes in through `deps`, so tests run in Node.

const protocol = require("./protocol");

const BACKOFF_MS = [1000, 2000, 5000, 10000, 30000];
// A WebSocket that drops within this time after the welcome counts as
// unstable; this many unstable drops send the plugin to HTTP.
const SHORT_LIVED_MS = 60000;
const MAX_SHORT_DROPS = 3;
// A WebSocket that neither opens nor closes within this time is given up,
// and the next host is tried. Without it, one stalled attempt would keep
// the plugin from ever reaching the HTTP fallback.
const CONNECT_TIMEOUT_MS = 5000;

class Link {
  /**
   * @param {object} deps
   * @param {() => {port: number, secret: string}} deps.loadConfig reads the
   *   link file; called before each connection, as the agent may have
   *   restarted on another port
   * @param {Function} deps.WebSocket the WebSocket class
   * @param {Function} deps.fetch the fetch function
   * @param {{setTimeout: Function, clearTimeout: Function}} deps.timers
   * @param {() => number} deps.now milliseconds, for drop timing
   * @param {{plugin: string, indesign: string}} deps.versions
   * @param {(request: object, progress: (stage: string) => void) => Promise<object>} deps.handle
   *   answers a request from the agent
   * @param {(line: string) => void} [deps.log]
   */
  constructor(deps) {
    this.deps = deps;
    this.log = deps.log || (() => {});
    this.state = "stopped"; // stopped | connecting | connected
    this.mode = "websocket"; // websocket | http, for the rest of the session
    this.transport = null; // the transport in use while connected
    this.attempt = 0;
    this.shortDrops = 0;
    this.socket = null;
    this.timer = null;
  }

  start() {
    if (this.state !== "stopped") {
      return;
    }
    this.state = "connecting";
    this.connect();
  }

  stop() {
    this.state = "stopped";
    this.transport = null;
    if (this.timer !== null) {
      this.deps.timers.clearTimeout(this.timer);
      this.timer = null;
    }
    this.clearConnectTimer();
    if (this.socket) {
      const socket = this.socket;
      this.socket = null;
      socket.close();
    }
  }

  connect() {
    if (this.state === "stopped") {
      return;
    }
    let config;
    try {
      config = this.deps.loadConfig();
    } catch (error) {
      this.log(error.message);
      this.retryLater();
      return;
    }
    if (this.mode === "websocket") {
      this.connectSocket(config, 0);
    } else {
      this.pollLoop(config);
    }
  }

  connectSocket(config, hostIndex) {
    const urls = protocol.urls("ws", config.port, protocol.PATHS.link);
    if (hostIndex >= urls.length) {
      this.probeHttp(config);
      return;
    }
    let socket;
    try {
      socket = new this.deps.WebSocket(urls[hostIndex], protocol.SUBPROTOCOL);
    } catch (error) {
      this.log(`WebSocket to ${urls[hostIndex]} failed: ${error.message}`);
      this.connectSocket(config, hostIndex + 1);
      return;
    }
    this.socket = socket;
    let opened = false;
    let welcomedAt = null;
    const send = (message) => socket.send(JSON.stringify(message));
    this.clearConnectTimer();
    this.connectTimer = this.deps.timers.setTimeout(() => {
      this.connectTimer = null;
      if (opened || this.socket !== socket || this.state === "stopped") {
        return;
      }
      this.log(`WebSocket to ${urls[hostIndex]} did not open within ${CONNECT_TIMEOUT_MS / 1000} s`);
      // Forget this socket first, so its late close event is ignored.
      this.socket = null;
      try {
        socket.close();
      } catch (error) {
        this.log(`closing the stalled WebSocket failed: ${error.message}`);
      }
      this.connectSocket(config, hostIndex + 1);
    }, CONNECT_TIMEOUT_MS);

    socket.onopen = () => {
      opened = true;
      this.clearConnectTimer();
      send(
        protocol.hello({
          secret: config.secret,
          pluginVersion: this.deps.versions.plugin,
          indesignVersion: this.deps.versions.indesign,
        }),
      );
    };
    socket.onmessage = (event) => {
      let message;
      try {
        message = protocol.parse(event.data);
      } catch (error) {
        this.log(`bad message from the agent: ${error.message}`);
        return;
      }
      if (message.type === "welcome") {
        welcomedAt = this.deps.now();
        this.connected("websocket", urls[hostIndex]);
        return;
      }
      if (welcomedAt !== null) {
        this.dispatch(message, send);
      }
    };
    socket.onerror = () => {
      // A close event follows.
    };
    socket.onclose = () => {
      if (this.socket !== socket) {
        return;
      }
      this.clearConnectTimer();
      this.socket = null;
      if (this.state === "stopped") {
        return;
      }
      this.state = "connecting";
      this.transport = null;
      if (!opened) {
        this.connectSocket(config, hostIndex + 1);
        return;
      }
      if (welcomedAt !== null && this.deps.now() - welcomedAt < SHORT_LIVED_MS) {
        this.shortDrops += 1;
        if (this.shortDrops >= MAX_SHORT_DROPS) {
          this.log("the WebSocket keeps dropping; using HTTP for this session");
          this.mode = "http";
        }
      }
      this.retryLater();
    };
  }

  // Both WebSocket hosts failed: is the agent there over HTTP?
  async probeHttp(config) {
    const base = await this.httpHello(config);
    if (this.state === "stopped") {
      return;
    }
    if (base === null) {
      this.retryLater();
      return;
    }
    this.log("the WebSocket failed but HTTP works; using HTTP for this session");
    this.mode = "http";
    this.pollLoop(config, base);
  }

  // Sends hello over HTTP to each host in turn. Returns the base URL that
  // answered with a welcome, or null.
  async httpHello(config) {
    for (const url of protocol.urls("http", config.port, "")) {
      try {
        const response = await this.deps.fetch(url + protocol.PATHS.hello, {
          method: "POST",
          headers: this.headers(config),
          body: JSON.stringify(
            protocol.hello({
              secret: config.secret,
              pluginVersion: this.deps.versions.plugin,
              indesignVersion: this.deps.versions.indesign,
            }),
          ),
        });
        if (response.ok && protocol.parse(await response.text()).type === "welcome") {
          return url;
        }
      } catch (error) {
        this.log(`HTTP hello to ${url} failed: ${error.message}`);
      }
    }
    return null;
  }

  async pollLoop(config, knownBase) {
    const base = knownBase || (await this.httpHello(config));
    if (this.state === "stopped") {
      return;
    }
    if (base === null) {
      this.retryLater();
      return;
    }
    this.connected("http", base);
    this.httpBase = base;
    this.httpConfig = config;
    const send = (message) => this.postReply(base, config, message);
    while (this.state === "connected" && this.transport === "http") {
      let response;
      try {
        response = await this.deps.fetch(`${base}${protocol.PATHS.next}?wait=${protocol.LONG_POLL_SECONDS}`, {
          headers: this.headers(config),
        });
      } catch (error) {
        this.log(`long poll failed: ${error.message}`);
        break;
      }
      if (response.status === 204) {
        continue;
      }
      if (!response.ok) {
        this.log(`long poll answered ${response.status}`);
        break;
      }
      let message;
      try {
        message = protocol.parse(await response.text());
      } catch (error) {
        this.log(`bad message from the agent: ${error.message}`);
        continue;
      }
      // Not awaited: the next long poll goes out while the job runs.
      this.dispatch(message, send);
    }
    if (this.state !== "stopped") {
      this.state = "connecting";
      this.transport = null;
      this.retryLater();
    }
  }

  async postReply(base, config, message) {
    try {
      await this.deps.fetch(base + protocol.PATHS.reply, {
        method: "POST",
        headers: this.headers(config),
        body: JSON.stringify(message),
      });
    } catch (error) {
      this.log(`reply failed: ${error.message}`);
    }
  }

  headers(config) {
    return { "Content-Type": "application/json", [protocol.SECRET_HEADER]: config.secret };
  }

  connected(transport, url) {
    this.state = "connected";
    this.transport = transport;
    this.attempt = 0;
    this.log(`connected to the agent over ${transport} at ${url}`);
  }

  // Sends a message the plugin starts, such as a snapshot request.
  // Returns false when the agent is not connected.
  async notify(message) {
    if (this.state !== "connected") {
      return false;
    }
    if (this.transport === "websocket" && this.socket) {
      this.socket.send(JSON.stringify(message));
      return true;
    }
    if (this.transport === "http" && this.httpBase) {
      try {
        const response = await this.deps.fetch(this.httpBase + protocol.PATHS.event, {
          method: "POST",
          headers: this.headers(this.httpConfig),
          body: JSON.stringify(message),
        });
        return response.ok;
      } catch (error) {
        this.log(`event failed: ${error.message}`);
      }
    }
    return false;
  }

  async dispatch(request, send) {
    if (!protocol.REQUESTS.includes(request.type)) {
      send(protocol.failure(request, `unknown request: ${request.type}`));
      return;
    }
    try {
      const body = await this.deps.handle(request, (stage) => send(protocol.progress(request, stage)));
      send(protocol.result(request, body));
    } catch (error) {
      send(protocol.failure(request, error));
    }
  }

  clearConnectTimer() {
    if (this.connectTimer) {
      this.deps.timers.clearTimeout(this.connectTimer);
      this.connectTimer = null;
    }
  }

  retryLater() {
    if (this.state === "stopped") {
      return;
    }
    const delay = BACKOFF_MS[Math.min(this.attempt, BACKOFF_MS.length - 1)];
    this.attempt += 1;
    this.timer = this.deps.timers.setTimeout(() => {
      this.timer = null;
      this.connect();
    }, delay);
  }
}

module.exports = { Link, BACKOFF_MS, SHORT_LIVED_MS, MAX_SHORT_DROPS, CONNECT_TIMEOUT_MS };
