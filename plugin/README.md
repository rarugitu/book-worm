# BookWorm InDesign plugin

A UXP plugin for InDesign 2026 (21.x) and later. It connects to the BookWorm agent when InDesign starts. When the agent asks, it exports a staged copy of a document as IDML, together with a page map. It never opens the original file. See [PRD §8.5 and §12.5](../prd/PRD.md).

| File | What it does |
|---|---|
| `manifest.json` | Plugin ID `dev.pieszy.bookworm`; the file-system and network permissions; the "Snapshot This Project Now" command |
| `index.js` | Connects the modules below to UXP and InDesign. It is the only file that uses them |
| `src/link.js` | The link to the agent: WebSocket first, then HTTP long polling, reconnecting with growing delays |
| `src/protocol.js` | Messages, ports, hosts and paths, shared with the agent |
| `src/config.js` | Reads the agent's link file: port, secret and staging folder |
| `src/export.js` | Opens a staged copy without a window or dialogs, exports IDML, writes the page map, and closes without saving |
| `src/pagemap.js` | Lists each story's paragraph starts and each frame's character range and page |
| `src/jobs.js` | Answers the agent's `export`, `status` and `ping` requests |
| `tools/agent-server.js` | The agent's side of the link, written in Node for tests and the stub agent |
| `tools/stub-agent.js` | Stands in for the agent so the plugin can be tried in InDesign (spike S2) |

## Tests

```sh
node --test "plugin/test/*.test.js"
```

The tests need Node 22 or later and nothing else.

- The unit tests fake InDesign and UXP.
- The end-to-end tests connect the plugin's link to `tools/agent-server.js` over real sockets: first by WebSocket, then by the HTTP fallback.

## Trying it in InDesign

Follow the S2 run sheet in [prd/spikes/s2-plugin-export.md](../prd/spikes/s2-plugin-export.md):

1. Start the stub agent.
2. Load `manifest.json` with Adobe's UXP Developer Tool.
3. Watch the stub's output.

To package the plugin as a `.ccx` file:

```sh
cd plugin && zip -r -X ../bookworm-0.1.0.ccx manifest.json index.js src
```
