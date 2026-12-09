# BookWorm — implementation plan

**Started:** 2026-12-09 · **Branch:** `dev` · **Requirements:** [PRD.md](PRD.md), Draft 0.9

This plan covers:

- how the code is laid out;
- what works so far;
- the decisions taken while coding;
- the decisions still open;
- the milestones, mapped to the PRD's requirement IDs.

Spike results are in [spikes/](spikes/).

## Where things stand

| Part | State | PRD |
|---|---|---|
| Text model and canonical text (`bookworm-core`) | Done and tested | FU-4, FU-6 |
| IDML reader (`bookworm-idml`) | Done. Covers stories in reading order, footnotes, table cells and tracked changes. Parent-page text is left out for now | FU-4, §12.4 |
| Diff engine | Done. Covers story matching, paragraphs, words, exact moves, splits and joins, and an option to ignore punctuation | DF-2, DF-4, DF-6, DF-9, DF-11, DF-12, RP-4 |
| Reports | Done: Markdown, and JSON in format `bookworm.diff/1` | RP-2, RP-3, DF-8 |
| Page maps | Done. Format `bookworm.pagemap/1`, written by the plugin and applied to paragraphs | §12.4 |
| Converter | Done for `.indd` and `.indt`, using `indd-utils` at `368a72e`. Not yet for `.indb` | CV-1, CV-3, CV-6 |
| `bookworm` command | Commands `text`, `diff`, `convert`, `check-converter` and `check-diff` | CV-4, CV-9 |
| InDesign plugin | Done: the link (WebSocket, with HTTP fallback), export, page map and the snapshot command. Tested with a fake InDesign and a stub agent; not run in InDesign yet | PL-2, PL-3, PL-6, PL-7, PL-8, PL-11 |
| Agent | A skeleton: a menu-bar app with placeholder actions | AG-1 |
| CI | Linux runs format, lint, tests, the S4 suite and the plugin tests. macOS runs the Rust tests and the agent's build and tests | — |

| Spike | State |
|---|---|
| S0 · Corpus | Waiting for the corpus: real books with IDML exported by InDesign, and successive versions |
| S1 · Converter | The tool works. Five public samples convert and read. Fidelity waits for the corpus. See [s1-converter.md](spikes/s1-converter.md) |
| S2 · Plugin export | Ready to run on a Mac with InDesign. See the run sheet in [s2-plugin-export.md](spikes/s2-plugin-export.md) |
| S3 · Storage | Not started; needs version sequences from S0 |
| S4 · Diff quality | The tool works. The synthetic suite passes at 100% (17 pairs). Real annotated pairs are needed. See [s4-diff-quality.md](spikes/s4-diff-quality.md) |
| S5 · IAM | Before v2 |
| S6 · Self-signed agent | Not started; needs a Mac. `agent/Packaging/Info.plist` is ready for it |

## Repository layout

```
crates/
  bookworm-core/      text model, canonical text, diff, reports, page maps, S4 scoring
  bookworm-idml/      IDML reader; builds synthetic IDML for tests
  bookworm-convert/   INDD and INDT to IDML, with indd-utils
  bookworm-cli/       the bookworm command
plugin/
  index.js            the only file that touches UXP and InDesign
  src/                link, protocol, link file, export, page map, request handling
  test/               node --test suites, with InDesign and UXP faked
  tools/              stub agent for S2, and the agent's side of the link in Node
agent/                SwiftPM package: AgentKit (model and menu) and the app
prd/                  PRD, research, this plan, spike results
```

Rust targets edition 2024 and Rust 1.85 or later. Unsafe code is forbidden in the workspace. Clippy runs with warnings as errors in CI.

## Decisions taken while coding

Please confirm these, or change them.

1. **Paragraph diff: patience, not histogram.** PRD §12.4 names a histogram diff. The diff library used here (`similar`) offers Myers, patience and LCS. Patience anchors on unique lines, as histogram does, and the result passes S4. This can be revisited if real pairs align badly.
2. **Word boundaries: `unicode-segmentation`, not ICU4X.** Both follow the same Unicode word rules (UAX #29). ICU4X adds dictionary segmentation for languages such as Thai and Japanese, which v1's Polish and English don't need. It is also a much larger dependency.
3. **Canonical text.**
   - Text is normalized to NFC.
   - Soft hyphens, zero-width characters, byte-order marks, U+FFFC and control characters are removed.
   - Every run of whitespace becomes one space: no-break and fixed-width spaces, tabs and forced line breaks included.
   - Empty paragraphs are dropped.

   As a result, whitespace-only changes are never reported. DF-13 asks for them hidden by default but available on request.
4. **Reading order without InDesign.**
   - A story's place is its first frame: spread, then top, then left.
   - Anchored stories follow their host.
   - Stories that appear only on parent pages are left out.
   - Stories in no frame come last.
5. **The link file names the staging folder.** `link.json` holds the port, the secret and the staging folder. The plugin refuses to open or write any path outside that folder, so a leaked secret cannot make it touch other files.
6. **One more HTTP route.** `POST /v1/event` carries messages the plugin starts over the HTTP fallback, such as the snapshot command (PL-11). On the WebSocket they travel like any other message.
7. **Formats are versioned.** The diff format is `bookworm.diff/1` and the page map format is `bookworm.pagemap/1`. A breaking change gets a new number.
8. **Identifiers.** `dev.pieszy.bookworm` names the agent's bundle, the plugin and the Keychain service, and `dev.pieszy.bookworm.agent` names the launch agent (research decision 27).

## Open decisions

The recommended option comes first.

1. **How the Swift agent uses the Rust core.**
   - **A. A helper process (recommended).** The app bundles the `bookworm` binary and starts it as a long-running engine. The engine runs the link server, the schedule, storage and snapshots. It talks to the SwiftUI menu over JSON lines on standard input and output.
     - A converter crash cannot take the menu down: catching Rust panics does not catch an abort or a stack overflow.
     - The app and the command line (AG-7) share one engine.
     - Swift stays a thin interface.
     - Building needs no foreign-function step.
   - **B. UniFFI bindings.** The Rust core becomes a library inside the app. Calls stay in-process and types are shared, but a crash takes the app down, and every build needs a universal framework.
2. **Where the link server lives.** This follows from decision 1. With A it is in Rust, on `tokio` with `axum` or `tungstenite`. With B it is in Swift, on Network.framework. The protocol is already fixed by the plugin, and the stub agent tests it.
3. **Parent-page text (FU-5).** The reader leaves it out today. FU-5 wants it kept in a separate section of the model.
   - Recommended: keep it as its own section in the text model.
   - In the report, show its changes in a final section, "Parent pages".

## Milestones

These follow PRD §16. Each line names the requirements it covers.

### M0 — Foundation (done on `dev`, 2026-12-09)

Everything in "Where things stand".

### M1 — Spikes and gate G1

- **S0:** the owner puts the corpus in `corpus/`, which git ignores.
- **S1:** run 2 on the corpus. Look into each story where the texts disagree. Read chapter order from `.indb`.
- **S2:** run the run sheet on a Mac. Fix the plugin's UXP assumptions.
- **S3:** a `check-storage` tool. It replays version sequences into a git repository, with FastCDC chunks for the binaries, and measures growth and atomic pushes.
- **S4:** real annotated pairs, or pairs made with Track Changes.
- **S6:**
  - make the self-signed certificate;
  - sign and package the app;
  - check that it needs only one Open Anyway, and that an update keeps folder access and Keychain items.

### M2 — v1 alpha and gate G2

1. **The engine** (per decision 1), with:
   - the link server: port choice, link file, secret and origin check;
   - the plugin's status and version warnings (PL-6 to PL-8).
2. **Projects:**
   - created from a folder or from an `.indb` book, several at once (PR-1, PR-3, PR-9);
   - file discovery and exclusions (PR-2);
   - skipping cloud files that are online-only (PR-6);
   - per-project settings (PR-7).
3. **Storage.** Each project gets its own repository in the owner's Library folder (ST-1). In it:
   - each snapshot is a commit (ST-2);
   - binaries are stored as chunks, never as whole blobs (ST-3, ST-4);
   - late text revisions sit beside their snapshot (ST-5);
   - pushes are atomic, over SSH (ST-6);
   - remote paths are namespaced (ST-7);
   - nothing is ever rewritten (ST-9).
4. **Snapshots:**
   - daily at 08:00, on request, and as a catch-up after missed days (SN-1, SN-2, AG-5);
   - each file staged with its Document Fonts folder (SN-3);
   - unsaved changes handled (SN-4);
   - snapshot records and change summaries (SN-5 to SN-8);
   - plugin exports when InDesign is idle (PL-4, PL-5);
   - the converter as a fallback (CV-8);
   - versions marked "text pending" until text is extracted (FU-8).
5. **Compare.** Choose versions by snapshot or by date (DF-1). Both sides come from the same extractor (DF-10). The output is Markdown and JSON, and recent reports appear in the menu (RP-1 to RP-5).
6. **Restore** into a new folder, byte for byte (RS-1, RS-2).
7. **Menu and preferences:**
   - the menu with its actions (AG-2, AG-3);
   - local and remote sizes (ST-10);
   - start at login (AG-1).
8. **Never write to the owner's files** (AG-4). Tests check this.

### M3 — v1 and gate G3

- **Books:**
  - books in the converter and the diff (CV-2, DF-5);
  - book chapters through InDesign (PL-9);
  - book restore (RS-3).
- **Document identity:**
  - XMP metadata (FU-7);
  - rename and move tracking (PR-5);
  - successor files (PR-8);
  - templates labelled as such (FU-2).
- **Storage upkeep:**
  - the weekly check (ST-8);
  - a second Mac (ST-11);
  - re-extraction with the plugin (PL-10).
- **Diff refinements, from what S4 finds:**
  - sentences (DF-3);
  - sentence counts (DF-7);
  - change classes (DF-13);
  - moves of edited passages (DF-12);
  - limiting a report to chosen chapters (RP-4).
- **The `bookworm` command:** snapshot, compare, restore and status (AG-7).
- **Packaging:**
  - the signed disk image (AG-6);
  - the plugin bundled as a `.ccx` (PL-1);
  - converter releases for macOS and Linux (CV-10).

## Known gaps

Check each of these against the corpus.

- **Parent-page text** is left out (FU-5; open decision 3).
- **Hidden layers.** Text on hidden layers is read like any other text.
- **Conditional text.** `indd-utils` does not convert it yet, so the converter's text can differ from the plugin's where a condition is hidden. The IDML reader skips `HiddenText` elements, where IDML keeps the text of hidden conditions. This is untested on real files.
- **Generated text** of cross-references and other automatic text is untested.
- **Frames on the pasteboard** count as placed. Their stories are read in place.
- **Splits.** A paragraph split into more than about four parts may show as changed, not split.
- **Moves** are found only for identical paragraphs of three or more words.
- **Page numbers** come only from the plugin's page map. Without one, a story has only the page of its first frame (CV-7).
- **UXP behaviour** that the plugin relies on is listed in the S2 run sheet. None of it has been checked in InDesign.

## Working rules

- **Branches.** `main` changes only by the owner's review: a pull request with the `ci` check. Work in progress goes to `dev`, which the owner squash-merges into `main`.
- **CI.** The `ci` job, on Linux, is the required check. The `macos` job builds the agent.
- **Private files.** The corpus and spike outputs stay out of git (`corpus/` and `spike-output/`). Reports in `prd/spikes/` quote only public sample files.
- **Licence.** Apache-2.0 or MIT, at your option, matching `indd-utils`.
