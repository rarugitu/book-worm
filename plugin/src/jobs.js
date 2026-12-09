"use strict";

// Answers the agent's requests.

const { exportStaged } = require("./export");

/**
 * @param {object} host
 * @param {object} host.app InDesign's application object
 * @param {object} host.constants enumerations from the "indesign" module
 * @param {(path: string, text: string) => void} host.writeText
 * @param {() => number} host.now
 * @param {{plugin: string, indesign: string}} host.versions
 * @param {() => {staging: string}} host.loadConfig reads the link file
 */
function createHandler(host) {
  return async function handle(request, progress) {
    switch (request.type) {
      case "ping":
        return {};
      case "status":
        return {
          plugin: host.versions.plugin,
          indesign: host.versions.indesign,
          openDocuments: host.app.documents.length,
        };
      case "export":
        return exportStaged(request, { ...host, staging: host.loadConfig().staging }, progress);
      default:
        throw new Error(`unknown request: ${request.type}`);
    }
  };
}

module.exports = { createHandler };
