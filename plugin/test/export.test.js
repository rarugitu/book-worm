"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");

const { exportStaged, checkStagedPath } = require("../src/export");
const { buildPageMap, idmlId, FORMAT } = require("../src/pagemap");
const { createHandler } = require("../src/jobs");
const { collection } = require("./fakes");

const STAGING = "/Users/ola/Library/Application Support/BookWorm/staging";
const REQUEST = {
  type: "export",
  id: "j1",
  staged: `${STAGING}/f1/Rozdzial 1.indd`,
  idml: `${STAGING}/f1/out/text.idml`,
  pagemap: `${STAGING}/f1/out/pagemap.json`,
};
const CONSTANTS = {
  ExportFormat: { INDESIGN_MARKUP: "INDESIGN_MARKUP" },
  SaveOptions: { NO: "NO" },
  UserInteractionLevels: { NEVER_INTERACT: "NEVER_INTERACT", INTERACT_WITH_ALL: "INTERACT_WITH_ALL" },
};

// A document with one story in two frames on pages 1 and 2, and a frame
// on the pasteboard holding an empty story.
function fakeDocument(log) {
  const pages = [{ name: "1" }, { name: "2" }];
  const frame = (id, page, start, end) => ({
    id,
    parentPage: page,
    characters: start === null ? collection([]) : collection([{ index: start }, { index: end }]),
  });
  const story = {
    id: 0x1a2,
    paragraphs: collection([{ index: 0 }, { index: 40 }, { index: 95 }]),
    textContainers: collection([frame(0x1c2, pages[0], 0, 60), frame(0x1c5, pages[1], 61, 120)]),
  };
  const empty = {
    id: 0x2b0,
    paragraphs: collection([]),
    textContainers: collection([frame(0x2b1, null, null, null)]),
  };
  return {
    name: "Rozdzial 1.indd",
    pages: collection(pages),
    stories: collection([story, empty]),
    exportFile: (format, path, showingOptions) => log.push(["export", format, path, showingOptions]),
    close: (saving) => log.push(["close", saving]),
  };
}

function fakeHost(log, { failExport = false } = {}) {
  const written = {};
  const app = {
    scriptPreferences: { userInteractionLevel: CONSTANTS.UserInteractionLevels.INTERACT_WITH_ALL },
    documents: { length: 2 },
    open: (path, showingWindow) => {
      log.push(["open", path, showingWindow, app.scriptPreferences.userInteractionLevel]);
      const document = fakeDocument(log);
      if (failExport) {
        document.exportFile = () => {
          throw new Error("disk full");
        };
      }
      return document;
    },
  };
  let clock = 1000;
  return {
    app,
    written,
    host: {
      app,
      constants: CONSTANTS,
      writeText: (path, text) => (written[path] = JSON.parse(text)),
      now: () => (clock += 250),
      staging: STAGING,
    },
  };
}

test("exports IDML and the page map from a staged copy without a window or dialogs", async () => {
  const log = [];
  const { app, host, written } = fakeHost(log);
  const stages = [];
  const result = await exportStaged(REQUEST, host, (stage) => stages.push(stage));
  assert.deepEqual(log[0], ["open", REQUEST.staged, false, "NEVER_INTERACT"]);
  assert.deepEqual(log[1], ["export", "INDESIGN_MARKUP", REQUEST.idml, false]);
  assert.deepEqual(log[2], ["close", "NO"]);
  assert.equal(app.scriptPreferences.userInteractionLevel, "INTERACT_WITH_ALL", "dialog level restored");
  assert.deepEqual(stages, ["opening", "exporting", "mapping pages"]);
  assert.equal(result.stories, 2);
  assert.equal(result.pages, 2);
  assert.equal(result.ms, 250);
  assert.equal(written[REQUEST.pagemap].format, FORMAT);
});

test("closes the copy and restores dialogs when the export fails", async () => {
  const log = [];
  const { app, host } = fakeHost(log, { failExport: true });
  await assert.rejects(exportStaged(REQUEST, host), /disk full/);
  assert.deepEqual(log.at(-1), ["close", "NO"]);
  assert.equal(app.scriptPreferences.userInteractionLevel, "INTERACT_WITH_ALL");
});

test("refuses paths outside the staging folder", async () => {
  const log = [];
  const { host } = fakeHost(log);
  for (const staged of [
    "/Users/ola/Books/Rozdzial 1.indd",
    "relative/file.indd",
    `${STAGING}/../Books/Rozdzial 1.indd`,
    `${STAGING}-evil/file.indd`,
  ]) {
    await assert.rejects(exportStaged({ ...REQUEST, staged }, host), /staged path/);
  }
  assert.equal(log.length, 0, "nothing was opened");
  assert.doesNotThrow(() => checkStagedPath("idml", `${STAGING}/x/y.idml`, `${STAGING}/`));
});

test("the page map lists paragraph starts and frames with their pages", () => {
  const map = buildPageMap(fakeDocument([]));
  assert.equal(map.document, "Rozdzial 1.indd");
  assert.deepEqual(Object.keys(map.stories), ["u1a2", "u2b0"]);
  assert.deepEqual(map.stories.u1a2, {
    paragraphStarts: [0, 40, 95],
    frames: [
      { frame: "u1c2", page: "1", start: 0, end: 60 },
      { frame: "u1c5", page: "2", start: 61, end: 120 },
    ],
  });
  assert.deepEqual(map.stories.u2b0.frames, [{ frame: "u2b1", page: null, start: null, end: null }]);
});

test("paragraph starts are read one by one where everyItem is missing", () => {
  const document = fakeDocument([]);
  const story = document.stories.item(0);
  story.paragraphs = collection([{ index: 0 }, { index: 12 }], { everyItem: false });
  assert.deepEqual(buildPageMap(document).stories.u1a2.paragraphStarts, [0, 12]);
});

test("IDML ids are u and the id in hexadecimal", () => {
  assert.equal(idmlId(418), "u1a2");
});

test("the request handler answers ping, status and export", async () => {
  const log = [];
  const { app, host } = fakeHost(log);
  const handle = createHandler({
    ...host,
    app,
    versions: { plugin: "0.1.0", indesign: "21.0" },
    loadConfig: () => ({ staging: STAGING }),
  });
  assert.deepEqual(await handle({ type: "ping", id: "1" }, () => {}), {});
  assert.deepEqual(await handle({ type: "status", id: "2" }, () => {}), {
    plugin: "0.1.0",
    indesign: "21.0",
    openDocuments: 2,
  });
  const result = await handle(REQUEST, () => {});
  assert.equal(result.idml, REQUEST.idml);
  await assert.rejects(handle({ type: "erase", id: "3" }, () => {}), /unknown request/);
});
