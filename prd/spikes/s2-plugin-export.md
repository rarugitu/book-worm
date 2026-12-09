# Spike S2 — plugin export

**Question** ([PRD §16](../PRD.md#16-milestones-and-feasibility-spikes)): can the plugin export a staged copy silently and fast?

**Exit criterion:**

- The plugin installs from the unsigned `.ccx`.
- It connects at InDesign start with no panel open, over the WebSocket and over the HTTP fallback.
- This works on InDesign 2026 and 2027, on macOS 14, 15 and 26, with no firewall prompt.
- The run records which of `127.0.0.1` and `localhost` works.
- No dialogs appear.
- Plugin time stays within NFR-1.
- The page map matches InDesign's pages.
- Story IDs stay the same across exports.

**Status:** ready to run on a Mac. Not run yet.

## What is ready

- **The plugin**, in [`plugin/`](../../plugin/):
  - the link to the agent: WebSocket first, then HTTP long polling;
  - the export of a staged copy;
  - the page map;
  - the "BookWorm: Snapshot This Project Now" command.

  Its tests fake InDesign, so nothing has run in InDesign yet.
- **A stub agent**, [`plugin/tools/stub-agent.js`](../../plugin/tools/stub-agent.js). It stands in for the agent until the real one exists, and needs only Node 22 or later. It:
  - listens on `127.0.0.1` and `::1`;
  - writes the link file;
  - waits for the plugin and prints what this spike records;
  - with `--export`, has the plugin export a staged copy and times it.

## You need

- A Mac with InDesign 2026 (21.x). Later, InDesign 2027 (22.x).
- Node.js 22 or later.
- Adobe's UXP Developer Tool, installed from the Creative Cloud desktop app.
- A real chapter (`.indd`) from the corpus, with its Document Fonts folder if it has one.
- The `bookworm` command. In the repository, run `cargo install --path crates/bookworm-cli`.

## Steps

1. **Start the stub agent:**

   ```sh
   node plugin/tools/stub-agent.js --export ~/path/to/chapter.indd --times 3
   ```

   It prints the port and the path of the link file: `~/Library/Application Support/BookWorm/link.json`, readable only by you. Exports go to the `staging` folder beside it. The stub never opens your original file; it copies it first.
2. **Load the plugin.** Start InDesign. In the UXP Developer Tool, choose Add Plugin, pick `plugin/manifest.json`, then Load.
   - The stub should print `plugin connected over websocket: … → 127.0.0.1:47811, Origin …`.
   - Record the transport, the local address and the Origin header. The real agent refuses requests that carry a web page's origin, so it must know what the plugin sends.
3. **Watch the three exports.**
   - Record any dialog, the time of each export, and whether the story IDs stay the same. The stub prints that last line itself.
   - For timing, use a chapter of realistic size. NFR-1 gives the target.
4. **Check the page map.** Run the `bookworm text … --pagemap …` command the stub prints. Then check five paragraphs against InDesign: the first paragraph on a page, a paragraph that runs across a page break, a footnote, a caption and a table cell.
5. **Try the HTTP fallback.** Stop the stub with Ctrl+C, then start it with `--http-only` and reload the plugin. The stub should print `plugin connected over http`. The plugin uses HTTP for the rest of that InDesign session.
6. **Reconnection.** While the plugin is connected, stop the stub and start it again. The plugin should reconnect within about 30 seconds.
7. **Connect at start-up (PL-6).**
   - Package the plugin: in the UXP Developer Tool use Package, or run `cd plugin && zip -r -X ../bookworm-0.1.0.ccx manifest.json index.js src`.
   - Double-click the `.ccx` to install it through Creative Cloud. Record any warning about the unsigned package.
   - Quit InDesign, start the stub, then start InDesign and open no panel. Does the stub log a connection?
8. **Snapshot command (PL-11).** Open a saved document. Find the "BookWorm: Snapshot This Project Now" command and run it; record which menu holds it. The stub should print `InDesign asked for a snapshot of …`.
9. **Firewall.** Turn the macOS firewall on (System Settings → Network → Firewall) and repeat step 1. Record any prompt. Here Node is the listener. The real agent repeats this check.
10. Repeat on InDesign 2027, and on macOS 14, 15 and 26 where available.

If something fails, the plugin's messages, which start with `BookWorm:`, appear in the UXP Developer Tool's log for the plugin.

## Assumptions in the plugin code that this run checks

| Assumption | Where | If it fails |
|---|---|---|
| `plugin.create` runs at InDesign start, with no panel open | `index.js` | ExtendScript startup script (PRD §12.5) |
| `require("os").homedir()` exists | `index.js` | The code already falls back to the plugin's data folder path |
| `fs.readFileSync` and `writeFileSync` take absolute paths under `fullAccess` | `index.js` | Use `localFileSystem.getEntryWithUrl("file:" + path)` |
| `app.open(path, false)` takes a path string | `src/export.js` | Pass a UXP file entry |
| `exportFile(ExportFormat.INDESIGN_MARKUP, path, false)` takes a path string | `src/export.js` | Pass a UXP file entry |
| A text object's `index` is the position of its first character in the story | `src/pagemap.js` | Count characters per paragraph |
| `paragraphs.everyItem().index` returns an array | `src/pagemap.js` | The code already falls back to one call per paragraph |
| `textContainers` lists a story's frames in thread order, and `parentPage` is empty on the pasteboard | `src/pagemap.js` | Sort the frames by their thread links |
| WebSocket and `fetch` reach `127.0.0.1` with the manifest's `ws://` and `http://` entries | `src/link.js` | Record which address works |

## Results

| Date | InDesign | macOS | Transport and address | Origin | Export times | Dialogs | Story IDs stable | Pages right | Start-up connect | Notes |
|---|---|---|---|---|---|---|---|---|---|---|
| | | | | | | | | | | |
