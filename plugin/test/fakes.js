"use strict";

// Stand-ins for UXP and InDesign objects in tests.

// A WebSocket the test drives: open(), receive(), close().
class FakeSocketFactory {
  constructor() {
    this.sockets = [];
    this.refuse = new Set(); // URLs whose sockets close before opening
    const factory = this;
    this.WebSocket = class {
      constructor(url, protocols) {
        this.url = url;
        this.protocols = protocols;
        this.sent = [];
        this.closed = false;
        factory.sockets.push(this);
      }
      send(text) {
        this.sent.push(JSON.parse(text));
      }
      close() {
        this.closed = true;
      }
      open() {
        this.onopen && this.onopen();
      }
      receive(message) {
        this.onmessage && this.onmessage({ data: JSON.stringify(message) });
      }
      drop() {
        this.closed = true;
        this.onclose && this.onclose({});
      }
    };
  }

  last() {
    return this.sockets[this.sockets.length - 1];
  }
}

// Timers the test runs by hand.
class FakeTimers {
  constructor() {
    this.pending = new Map();
    this.next = 1;
    this.delays = [];
  }
  setTimeout(callback, delay) {
    const id = this.next++;
    this.pending.set(id, callback);
    this.delays.push(delay);
    return id;
  }
  clearTimeout(id) {
    this.pending.delete(id);
  }
  runAll() {
    const callbacks = [...this.pending.values()];
    this.pending.clear();
    callbacks.forEach((callback) => callback());
  }
}

// fetch answered by a handler: (url, options) => {status, body} or throws.
function fakeFetch(handler) {
  const calls = [];
  const fetch = async (url, options = {}) => {
    calls.push({ url, options });
    const answer = await handler(url, options);
    const body = typeof answer.body === "string" ? answer.body : JSON.stringify(answer.body ?? "");
    return {
      status: answer.status,
      ok: answer.status >= 200 && answer.status < 300,
      text: async () => body,
    };
  };
  return { fetch, calls };
}

// Waits until pending promise callbacks have run.
function settle() {
  return new Promise((resolve) => setImmediate(resolve));
}

// An InDesign-like collection over an array.
function collection(list, { everyItem = true } = {}) {
  const c = {
    length: list.length,
    item: (i) => list[i],
    firstItem: () => list[0],
    lastItem: () => list[list.length - 1],
  };
  if (everyItem) {
    c.everyItem = () => new Proxy({}, { get: (_, key) => list.map((x) => x[key]) });
  }
  return c;
}

module.exports = { FakeSocketFactory, FakeTimers, fakeFetch, settle, collection };
