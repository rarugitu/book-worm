"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const protocol = require("../src/protocol");
const { readLinkConfig, linkFilePath } = require("../src/config");
const { PLUGIN_VERSION } = require("../src/version");

const pluginRoot = path.join(__dirname, "..");
const manifest = JSON.parse(fs.readFileSync(path.join(pluginRoot, "manifest.json"), "utf-8"));

test("parse accepts messages and refuses anything else", () => {
  assert.deepEqual(protocol.parse('{"type":"ping","id":"a1"}'), { type: "ping", id: "a1" });
  for (const text of ["[]", "null", '"ping"', '{"type":"ping"}', '{"id":"a1"}', "{"]) {
    assert.throws(() => protocol.parse(text), undefined, text);
  }
});

test("replies name their request", () => {
  const request = { type: "ping", id: "a1" };
  assert.equal(protocol.result(request, { x: 1 }).replyTo, "a1");
  assert.equal(protocol.result(request, { x: 1 }).x, 1);
  const failure = protocol.failure(request, new Error("boom"));
  assert.deepEqual([failure.type, failure.ok, failure.error], ["error", false, "boom"]);
  assert.equal(protocol.progress(request, "exporting").stage, "exporting");
});

test("ids are unique", () => {
  const ids = new Set(Array.from({ length: 1000 }, () => protocol.newId()));
  assert.equal(ids.size, 1000);
});

test("127.0.0.1 is tried before localhost", () => {
  assert.deepEqual(protocol.urls("ws", 47811, "/v1/link"), [
    "ws://127.0.0.1:47811/v1/link",
    "ws://localhost:47811/v1/link",
  ]);
});

test("the manifest lists every address the plugin may reach", () => {
  const domains = new Set(manifest.requiredPermissions.network.domains);
  for (const host of protocol.HOSTS) {
    for (const port of protocol.PORTS) {
      for (const scheme of ["ws", "http"]) {
        assert.ok(domains.has(`${scheme}://${host}:${port}`), `${scheme}://${host}:${port}`);
      }
    }
  }
  assert.equal(domains.size, protocol.HOSTS.length * protocol.PORTS.length * 2, "and nothing else");
});

test("the manifest names BookWorm, InDesign 2026 and the plugin version", () => {
  assert.equal(manifest.id, "dev.pieszy.bookworm");
  assert.equal(manifest.manifestVersion, 5);
  assert.deepEqual(manifest.host, { app: "ID", minVersion: "21.0.0" });
  assert.equal(manifest.version, PLUGIN_VERSION);
  assert.equal(manifest.requiredPermissions.localFileSystem, "fullAccess");
  assert.equal(manifest.requiredPermissions.allowCodeGenerationFromStrings, false);
  const index = fs.readFileSync(path.join(pluginRoot, manifest.main), "utf-8");
  for (const entry of manifest.entrypoints) {
    assert.match(index, new RegExp(`\\b${entry.id}\\b`), `index.js handles ${entry.id}`);
  }
});

test("the link file gives port, secret and staging folder", () => {
  const home = "/Users/ola";
  const files = {
    [linkFilePath(home)]: JSON.stringify({
      port: 47812,
      secret: "x".repeat(43),
      staging: "/Users/ola/Library/Application Support/BookWorm/staging",
    }),
  };
  const config = readLinkConfig({ home, readText: (p) => files[p] });
  assert.equal(config.port, 47812);
  assert.equal(linkFilePath("/Users/ola/"), "/Users/ola/Library/Application Support/BookWorm/link.json");
});

test("a bad link file is refused", () => {
  const home = "/Users/ola";
  const good = { port: 47811, secret: "x".repeat(43), staging: "/s" };
  for (const bad of [
    { ...good, port: 80 },
    { ...good, secret: "short" },
    { ...good, staging: "relative" },
    { ...good, staging: "/a/../b" },
  ]) {
    assert.throws(() => readLinkConfig({ home, readText: () => JSON.stringify(bad) }));
  }
  assert.throws(
    () =>
      readLinkConfig({
        home,
        readText: () => {
          throw new Error("ENOENT");
        },
      }),
    /link file/,
  );
});
