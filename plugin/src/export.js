"use strict";

// Exporting a staged copy (PRD PL-2, PL-3, §12.5): open it without a
// window and with every dialog suppressed, write IDML and the page map
// where the agent asked, and close the copy without saving. BookWorm never
// opens the original file: every path must lie in the staging folder.

const { buildPageMap } = require("./pagemap");

// Checks that a path is absolute, free of "." and ".." parts, and inside
// the staging folder.
function checkStagedPath(name, path, staging) {
  if (typeof path !== "string" || !path.startsWith("/")) {
    throw new Error(`the export request needs an absolute ${name} path`);
  }
  if (path.split("/").some((part) => part === "." || part === "..")) {
    throw new Error(`the ${name} path may not contain . or ..`);
  }
  const root = staging.replace(/\/+$/, "");
  if (!path.startsWith(`${root}/`)) {
    throw new Error(`the ${name} path lies outside BookWorm's staging folder`);
  }
}

/**
 * @param {{staged: string, idml: string, pagemap: string}} request
 * @param {object} host
 * @param {object} host.app InDesign's application object
 * @param {object} host.constants ExportFormat, SaveOptions and
 *   UserInteractionLevels from the "indesign" module
 * @param {(path: string, text: string) => void} host.writeText
 * @param {() => number} host.now
 * @param {string} host.staging the staging folder from the link file
 * @param {(stage: string) => void} [progress]
 */
async function exportStaged(request, host, progress = () => {}) {
  const { app, constants, writeText, now, staging } = host;
  for (const name of ["staged", "idml", "pagemap"]) {
    checkStagedPath(name, request[name], staging);
  }
  const started = now();
  const preferences = app.scriptPreferences;
  const previousLevel = preferences.userInteractionLevel;
  preferences.userInteractionLevel = constants.UserInteractionLevels.NEVER_INTERACT;
  let document = null;
  try {
    progress("opening");
    document = await app.open(request.staged, false);
    progress("exporting");
    await document.exportFile(constants.ExportFormat.INDESIGN_MARKUP, request.idml, false);
    progress("mapping pages");
    const map = buildPageMap(document);
    writeText(request.pagemap, JSON.stringify(map));
    return {
      idml: request.idml,
      pagemap: request.pagemap,
      stories: Object.keys(map.stories).length,
      pages: map.pages,
      ms: now() - started,
    };
  } finally {
    if (document !== null) {
      try {
        await document.close(constants.SaveOptions.NO);
      } catch (error) {
        // Closing must not hide the export's own error.
      }
    }
    preferences.userInteractionLevel = previousLevel;
  }
}

module.exports = { exportStaged, checkStagedPath };
