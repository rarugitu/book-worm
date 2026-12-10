# BookWorm — implementation plan

**Started:** 2026-12-09 · **Branch:** `dev` · **Requirements:** [PRD.md](PRD.md), Draft 0.10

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
| Diff engine | Done. Covers story matching, paragraphs and words, exact moves, splits and joins. Totals count words and sentences. Each change is classed as wording or punctuation, and punctuation changes can be hidden | DF-2, DF-4, DF-6, DF-7, DF-9, DF-11, DF-12, DF-13, RP-4 |
| Reports | Done: Markdown, and JSON in format `bookworm.diff/1` | RP-2, RP-3, DF-8 |
| Page maps | Done. Format `bookworm.pagemap/1`, written by the plugin and applied to paragraphs | §12.4 |
| Converter | Done for `.indd` and `.indt`, using `indd-utils` at `368a72e`. Not yet for `.indb` | CV-1, CV-3, CV-6 |
| XMP metadata (`bookworm-xmp`) | Done. Covers the document's IDs, the derived-from IDs, dates, the creator tool and InDesign version, the page count and linked files. Reads `.indd`, `.indt` and IDML | FU-7 |
| Project files (`bookworm-project`) | Done as a library. Covers finding files with exclusions, labelling templates, skipping online-only files, settings, warnings about nested projects, change detection, and stable staged copies with their fonts | PR-2, PR-6, PR-7, FU-2, SN-3, AG-4 |
| History storage (`bookworm-store`) | Done as a library. Covers snapshot commits laid out as §12.3, FastCDC chunks, crash-safe ref updates, restore checked by SHA-256, late text revisions, labels and notes, and atomic push through `git`. Normalized IDML parts are not stored yet | ST-2 to ST-5, ST-9, SN-5 to SN-8, RS-1 (single files), RS-2, FU-8 |
| Link server (`bookworm-link`) | Done. The agent's side of the plugin link in Rust: WebSocket with HTTP fallback, secret, origin check, `link.json`. Tested end to end with the plugin's real client in Node | PL-6, PL-7, §12.5 |
| Engine library (`bookworm-engine`) | Done. Covers the data folder and its lock, the project list, the snapshot pipeline with a chain of text sources, the daily schedule with catch-up, compare, restore and labels, with the shapes of [engine-protocol.md](engine-protocol.md) | PR-1, PR-4, SN-1, SN-2, AG-5, DF-1, DF-10, RP-1 to RP-3, RS-1 |
| `bookworm engine` | Done. The helper process the app runs: JSON lines, one snapshot queue, the schedule, the plugin as first text source with the converter behind it. Tested through the real binary, with and without the plugin client | AG-2, AG-3, AG-5, CV-8, PL-4, PL-11 |
| `bookworm` command | Also `text`, `diff`, `convert`, `info`, `scan`, `check-converter`, `check-diff` and `check-storage` | CV-4, CV-9 |
| InDesign plugin | Done: the link (WebSocket, with HTTP fallback), export, page map and the snapshot command. Tested with a fake InDesign, the stub agent and the Rust link; not run in InDesign yet | PL-2, PL-3, PL-6, PL-7, PL-8, PL-11 |
| Agent | The menu-bar app runs the engine as a supervised helper process and shows its books, progress and the plugin. Menu: Snapshot Now (all books or one), Add Book Folder…, Compare Last Two, Quit. It builds and passes its tests on macOS in CI; not run by hand yet | AG-1, AG-2, AG-3 |
| CI | Linux runs format, lint, tests, the S4 suite and the plugin tests, and checks the code with the oldest supported Rust. macOS runs the Rust tests and the agent's build and tests, on Apple silicon and Intel. GitHub gave no Apple silicon runner all night on 2026-12-09; from 2026-12-10 both legs pass. When the Apple silicon job waits 15 minutes for a runner and is cancelled, the run shows as failed | — |

Nothing yet connects these parts into a running agent. That is the engine, the first item of M2.

| Spike | State |
|---|---|
| S0 · Corpus | Waiting for the corpus: real books with IDML exported by InDesign, and successive versions |
| S1 · Converter | The tool works. Five public samples convert and read. Fidelity waits for the corpus. See [s1-converter.md](spikes/s1-converter.md) |
| S2 · Plugin export | Ready to run on a Mac with InDesign. See the run sheet in [s2-plugin-export.md](spikes/s2-plugin-export.md) |
| S3 · Storage | The tool works. On synthetic sequences, 30 daily snapshots add 0.41–0.65× a book's size, under the 2× target. Every push succeeds and every restore is byte-identical. Real version sequences are needed. See [s3-storage.md](spikes/s3-storage.md) |
| S4 · Diff quality | The tool works. The synthetic suite passes at 100% (17 pairs), now with sentence counts and change classes. Real annotated pairs are needed. See [s4-diff-quality.md](spikes/s4-diff-quality.md) |
| S5 · IAM | Before v2 |
| S6 · Self-signed agent | Not started; needs a Mac. `agent/Packaging/Info.plist` is ready for it |

## Repository layout

```
crates/
  bookworm-core/      text model, canonical text, diff, reports, page maps, S4 scoring
  bookworm-idml/      IDML reader; builds synthetic IDML for tests
  bookworm-convert/   INDD and INDT to IDML, with indd-utils
  bookworm-xmp/       XMP metadata of InDesign files
  bookworm-project/   finding a project's files, settings, change detection, staging
  bookworm-store/     each project's history repository
  bookworm-link/      the agent's side of the plugin link
  bookworm-engine/    projects, snapshots, schedule, compare, restore
  bookworm-cli/       the bookworm command: the engine host, and the S1, S3 and S4 tools
plugin/
  index.js            the only file that touches UXP and InDesign
  src/                link, protocol, link file, export, page map, request handling
  test/               node --test suites, with InDesign and UXP faked
  tools/              stub agent for S2, and the agent's side of the link in Node
agent/                SwiftPM package: AgentKit (engine client, supervisor, model) and the app (menu)
prd/                  PRD, research, this plan, the engine protocol, spike results
```

Rust targets edition 2024 and Rust 1.95 or later. `indd-utils` sets that minimum: it uses let-chains and `if let` guards. CI checks the code with 1.95. Unsafe code is forbidden in the workspace. Clippy runs with warnings as errors in CI. `indd-utils` and `sha2` are pinned once, as workspace dependencies.

## Decisions taken while coding

Please confirm these, or change them.

### Text and diff

1. **Paragraph diff: patience, not histogram.** PRD §12.4 names a histogram diff. The diff library used here (`similar`) offers Myers, patience and LCS. Patience anchors on unique lines, as histogram does, and the result passes S4. This can be revisited if real pairs align badly.
2. **Word and sentence boundaries: `unicode-segmentation`, not ICU4X.** Both follow the same Unicode rules (UAX #29). ICU4X adds dictionary segmentation for languages such as Thai and Japanese, which v1's Polish and English don't need. It is also a much larger dependency. Sentences get small fixes on top: a short list of abbreviations (dr, mr, mrs, ms, prof, e.g, i.e, np, tzw, ks, św), ellipses and dialogue dashes.
3. **Canonical text.**
   - Text is normalized to NFC.
   - Soft hyphens, zero-width characters, byte-order marks, U+FFFC and control characters are removed.
   - Every run of whitespace becomes one space: no-break and fixed-width spaces, tabs and forced line breaks included.
   - Empty paragraphs are dropped.

   As a result, whitespace-only changes are never reported. DF-13 asks for them hidden by default but available on request.
4. **Change classes and ignoring punctuation.**
   - A change that inserts and deletes no word, touching only punctuation marks, symbols and the spaces beside them, is a punctuation change. Anything else is a wording change, moved paragraphs included.
   - Markdown labels name only punctuation changes, as in "Paragraph 3 · punctuation changed".
   - `--ignore-punctuation` treats a mark as a word break, so a dash written with or without spaces ("tak—nie" against "tak — nie") is hidden. A changed hyphenation, such as "e-mail" against "email", is shown, because the words differ.
5. **Sentence counts.** Inside a changed paragraph, sentences are diffed like words. Changed sentences pair up in order as modified; the rest count as inserted or deleted. Inserted and deleted paragraphs count all their sentences. Moves, splits and joins count none.
6. **Reading order without InDesign.**
   - A story's place is its first frame: spread, then top, then left.
   - Anchored stories follow their host.
   - Stories that appear only on parent pages are left out.
   - Stories in no frame come last.

### Plugin link

7. **The link file names the staging folder.** `link.json` holds the port, the secret and the staging folder. The plugin refuses to open or write any path outside that folder, so a leaked secret cannot make it touch other files.
8. **One more HTTP route.** `POST /v1/event` carries messages the plugin starts over the HTTP fallback, such as the snapshot command (PL-11). On the WebSocket they travel like any other message.
9. **Formats are versioned.** The diff format is `bookworm.diff/1` and the page map format is `bookworm.pagemap/1`. A breaking change gets a new number. New fields may be added within a version.
10. **Identifiers.** `dev.pieszy.bookworm` names the agent's bundle, the plugin and the Keychain service, and `dev.pieszy.bookworm.agent` names the launch agent (research decision 27).

### Projects and files

11. **Scanning and change detection.**
    - Exclude patterns work like `.gitignore` patterns and ignore case and accents.
    - Symbolic links are never followed, and each one gets a warning.
    - A scan stops with an error when the project folder can't be read, so an unplugged drive never looks as if every file were deleted.
    - A tracked file that is now online-only or unreadable counts as unavailable, not removed.
    - A file is read only when its size is the same but its modification time moved. The same size and time count as unchanged, and a new size as changed. A file saved without edits counts as unchanged.
12. **Staging.**
    - The staging folder must be empty and must not lie inside the source file's folder, so BookWorm never creates anything among the owner's files.
    - As a result, a document saved directly in the home folder cannot be staged under `~/Library`.
    - A file that changes while it is copied is copied again: 4 attempts, 2 seconds apart. After that it waits for the next snapshot.
    - Fonts that can't be copied become warnings, not errors.
13. **Remote addresses** in a project's settings must be SSH addresses, as `git@host:path` or `ssh://`. An address or host that starts with `-` is refused, so it can never reach `git` or `ssh` as an option.
14. **Which XMP packet counts.**
    - In `.indd` and `.indt` files: the XMP that `indd-utils` finds in the file.
    - In IDML: `META-INF/metadata.xml`.
    - When `indd-utils` finds none, the file is searched for packets whose `dc:format` is InDesign's, and the one with the latest `xmp:MetadataDate` wins.

### History storage

15. **IDs and objects.**
    - Snapshot IDs look like `20261209T080000Z-a1b2c3`: the time, plus six hexadecimal digits that tell apart snapshots taken in the same second.
    - File IDs are chosen by the caller. The S3 tool makes them from paths: a slug of the path plus 8 hexadecimal characters of the path's SHA-256.
    - Project histories use git's SHA-1 objects, which is libgit2's default. libgit2's SHA-256 support is still marked unstable. Restores are checked by SHA-256 either way (RS-2), so git's object hash does not weaken them. The owner confirmed SHA-1 on 2026-12-10.
    - Commits are made by `BookWorm <bookworm@localhost>`.
16. **Chunks.**
    - FastCDC chunks of 16, 64 and 256 KiB (minimum, average and maximum), fixed for a repository when it is created.
    - A file small enough to be a single chunk is cut in two, so no InDesign file is ever one whole blob (ST-4).
17. **Change summaries.** A file's text summary is skipped when the previous snapshot's text came from a different extractor (DF-10).
18. **Labels** are a separate ref. Editing a label is not atomic with taking a snapshot.
19. **git's own maintenance is off** in every history (`maintenance.auto`, `gc.auto` and `receive.autoGc`). git starts it in the background after a push, where it can remove files while BookWorm reads the repository. On macOS, S3's tests failed on files that vanished right after a push, most likely for this reason.

### Engine and app (2026-12-10)

20. **No plugin, no waiting.** A request to the plugin fails at once when none is connected, so the converter takes over. The Node stub queued such requests.
21. **An HTTP plugin is gone after 5 seconds without an open long poll.** Each reply and event it posts also counts. If InDesign blocks for longer during an export, the request fails and the converter takes over. S2 should check this.
22. **A second plugin replaces the first.** The old connection stays open and its replies still count, but it gets no new requests.
23. **The link file is kept on shutdown,** so the secret survives restarts. It carries `writer: "bookworm agent"`, so the stub agent won't overwrite it without `--force`.
24. **A WebSocket gets 5 seconds to open.** After that the plugin tries the next address, then HTTP. On Intel macOS CI, Node's WebSocket never reported a refused handshake, so the plugin waited forever. UXP might do the same.
25. **Dates and time zones use `jiff`.** It reads the system's zone and handles daylight saving: a snapshot time that is skipped moves forward, and one that happens twice is taken the first time.
26. **Catch-up rules.**
    - More than 5 minutes between two checks of the schedule counts as a gap, such as a sleep.
    - A project added after a due time does not catch up on it.
    - A failed scheduled snapshot does not count as done.
27. **Push state.** `lastPush` is the last attempt and `lastPushOk` its outcome; `lastPushSucceeded` drives the 24-hour warning. An unchanged snapshot still retries a failed push.
28. **Compare reports.**
    - The JSON is a new format, `bookworm.compare/1`: totals plus one `bookworm.diff/1` object per changed file.
    - Converter text made for a comparison (DF-10) is saved as a text revision, so `compare` writes to the history.
    - Running the same comparison again overwrites its reports.
29. **Restore** also refuses a target inside the data folder, or one that is a file. If any file fails, everything it wrote is removed.
30. **Snapshots asked for from InDesign** cover every project whose folder holds the document, paused ones included.
31. **The plugin's export progress** goes to the log, not to `snapshot.progress`; its stages don't fit that event's list.
32. **At shutdown**, queued snapshots are dropped and their requests get a `failed` reply. The running snapshot finishes, unless the engine got SIGTERM; the store is crash-safe, so a cut-off snapshot leaves no trace.
33. **The app.**
    - The engine owns the plugin link, so the app keeps no link settings.
    - A wrong `BOOKWORM_ENGINE` shows "engine not found" rather than falling back to the bundled binary, so a developer sees the mistake.
    - Snapshot Now is greyed out while a snapshot runs.
    - Quit waits 5 seconds for the engine, then stops it.
    - Exit code 3 (another engine holds the folder) is retried like any crash, every 30 seconds at most.

## Settled with the owner, 2026-12-10

These were the open decisions. Each took the recommended option, and the research notes record them as decisions 28 to 31.

1. **The engine is a helper process.** The app bundles the `bookworm` binary and starts it as a long-running engine. It talks to the SwiftUI menu over JSON lines on standard input and output.
   - The engine runs the link server, the schedule, storage and snapshots.
   - A converter crash cannot take the menu down. The app and the command line (AG-7) share one engine. Building needs no foreign-function step.
   - So the link server is written in Rust, on `tokio` with `hyper` and `tokio-tungstenite`. The plugin fixes its protocol. The contract between app and engine is [engine-protocol.md](engine-protocol.md).
2. **Parent-page text becomes its own section** of the text model (FU-5). Reports list its changes last, under "Parent pages".
3. **Pushes use git bundled with the app**, signed with it. Pushes stay atomic and use macOS's `ssh` with the owner's `~/.ssh/config`, and no Xcode Command Line Tools are needed. git is GPL-2.0, so it ships as a separate program with its source offered.
4. **Project histories keep SHA-1 object IDs.** libgit2's SHA-256 support is still marked unstable, and every git server accepts SHA-1. Restores are checked by SHA-256 either way.

No decisions are open.

## Milestones

These follow PRD §16. Each line names the requirements it covers.

### M0 — Foundation (done on `dev`, 2026-12-09)

Everything in "Where things stand". On the night of 2026-12-09, four packages were built in parallel and merged:

- project files;
- XMP;
- history storage, with the S3 tool;
- sentence counts and change classes.

### M1 — Spikes and gate G1

- **S0:** the owner puts the corpus in `corpus/`, which git ignores.
- **S1:** run 2 on the corpus. Look into each story where the texts disagree. Read chapter order from `.indb`.
- **S2:** run the run sheet on a Mac. Fix the plugin's UXP assumptions.
- **S3:** replay real version sequences, settle the chunk sizes and the NFR-4 budget, and push to the chosen git server.
- **S4:** real annotated pairs, or pairs made with Track Changes.
- **S6:**
  - make the self-signed certificate;
  - sign and package the app;
  - check that it needs only one Open Anyway, and that an update keeps folder access and Keychain items.

### M2 — v1 alpha and gate G2

Items marked "done" work in the engine; items marked "library done" have their building blocks but aren't wired in yet.

1. **The engine**, a helper process, with:
   - the link server, in Rust: port choice, link file, secret and origin check: done;
   - the plugin's status (PL-6, PL-7): done; version warnings (PL-8) still to do.
2. **Projects:**
   - created from a folder (PR-1): done; from an `.indb` book (PR-3) still to do; overlaps warned of (PR-9): done;
   - file discovery and exclusions (PR-2): done;
   - skipping cloud files that are online-only (PR-6): done;
   - per-project settings (PR-7): done in the engine; no preferences window yet.
3. **Storage.** Each project gets its own repository in the owner's Library folder (ST-1). In it:
   - each snapshot is a commit (ST-2): done, except normalized IDML parts;
   - binaries are stored as chunks, never as whole blobs (ST-3, ST-4): done;
   - late text revisions sit beside their snapshot (ST-5): done;
   - pushes are atomic, over SSH (ST-6): done; bundling git is still to do;
   - remote paths are namespaced (ST-7);
   - nothing is ever rewritten (ST-9): library done.
4. **Snapshots:**
   - daily at 08:00, on request, and as a catch-up after missed days (SN-1, SN-2, AG-5): done, with change detection;
   - each file staged with its Document Fonts folder (SN-3): done;
   - unsaved changes handled (SN-4);
   - snapshot records and change summaries (SN-5 to SN-8): done;
   - plugin exports (PL-4): done; waiting for an idle InDesign (PL-5) still to do;
   - the converter as a fallback (CV-8): done;
   - versions marked "text pending" until text is extracted (FU-8): done; retrying them later still to do.
5. **Compare.** Choose versions by snapshot (done) or by date (DF-1). Both sides come from the same extractor (DF-10): done. The output is Markdown and JSON (done), and recent reports appear in the menu (RP-1 to RP-5).
6. **Restore** into a new folder, byte for byte (RS-1, RS-2): done for whole snapshots and chosen files; no menu item yet.
7. **Menu and preferences:**
   - the menu with its actions (AG-2, AG-3): Snapshot Now, Add Book Folder…, Compare Last Two and Quit are done; Pause, Restore, recent reports and Preferences are still to do;
   - local and remote sizes (ST-10);
   - start at login (AG-1).
8. **Never write to the owner's files** (AG-4). Tests check this.

### M3 — v1 and gate G3

- **Books:**
  - books in the converter and the diff (CV-2, DF-5);
  - per-chapter totals (DF-7);
  - book chapters through InDesign (PL-9);
  - book manifests in storage (FU-3);
  - book restore (RS-3).
- **Document identity:**
  - rename and move tracking (PR-5), using the XMP document IDs;
  - successor files (PR-8).
- **Storage upkeep:**
  - the weekly check (ST-8); `verify` exists in the store library;
  - a second Mac (ST-11);
  - re-extraction with the plugin (PL-10).
- **Diff refinements, from what S4 finds:**
  - sentences in the report (DF-3);
  - moves of edited passages (DF-12);
  - limiting a report to chosen chapters (RP-4);
  - parent-page text as its own section, listed last in reports (FU-5).
- **The `bookworm` command:** snapshot, compare, restore and status (AG-7).
- **Packaging:**
  - the signed disk image (AG-6);
  - the plugin bundled as a `.ccx` (PL-1);
  - git, bundled and signed with the app (ST-6);
  - converter releases for macOS and Linux (CV-10).

## Known gaps

Check each of these against the corpus.

**Text and diff**

- **Parent-page text** is left out for now. It is to become its own section (FU-5).
- **Hidden layers.** Text on hidden layers is read like any other text.
- **Conditional text.** `indd-utils` does not convert it yet, so the converter's text can differ from the plugin's where a condition is hidden. The IDML reader skips `HiddenText` elements, where IDML keeps the text of hidden conditions. This is untested on real files.
- **Generated text** of cross-references and other automatic text is untested.
- **Frames on the pasteboard** count as placed. Their stories are read in place.
- **Splits.** A paragraph split into more than about four parts may show as changed, not split.
- **Moves** are found only for identical paragraphs of three or more words.
- **Sentence boundaries** still split wrongly in a few places, such as "W 1990 r. Polska" and "godz. 12.30".
- **Page numbers** come only from the plugin's page map. Without one, a story has only the page of its first frame (CV-7).

**Plugin**

- **UXP behaviour** that the plugin relies on is listed in the S2 run sheet. None of it has been checked in InDesign.

**Files and XMP**

- Files hidden with Finder's hidden flag rather than a leading dot are still scanned.
- In exclude patterns, `?` doesn't match a letter with a diacritic, such as "ą".
- The nesting check compares paths case-sensitively.
- On HFS+ disks, a save of the same size within one second goes unnoticed.
- XMP packets in UTF-16 or UTF-32 are not read, nor is `xmpMM:History`.
- The XMP reader loads the whole file into memory.

**Storage**

- Normalized IDML parts (ST-2) and `.indb` manifests are not stored yet.
- Files are held in memory whole while they are stored.
- The store never packs its repository, and git's own maintenance is off (decision 19 in “Decisions taken while coding”). Packing has to be scheduled, for example with the weekly check (ST-8).

**Engine and app**

- None of it has run on a Mac by hand, nor with InDesign. The app's menu code is only compiled and unit-tested in CI.
- InDesign busy for up to 2 hours (the plugin's wait) is not handled; an export times out after 10 minutes and the converter takes over.
- The protocol can't cancel a plugin request, so InDesign keeps working on one that timed out.
- XMP document IDs aren't recorded, so a renamed file is a new file (PR-5).
- The app has no time limit for `ready`, and keeps the engine's log in memory only (its last 200 lines).
- Plugin messages other than snapshot requests are only logged.

**Toolchain**

- The dependencies were chosen for Rust 1.85, before the real minimum of 1.95 was known. Newer releases, such as fastcdc 5 rather than 3, can now be considered.

## Working rules

- **Branches.** `main` changes only by the owner's review: a pull request with the `ci` check. Work in progress goes to `dev`, which the owner squash-merges into `main`.
- **CI.** The `ci` job, on Linux, is the required check. The `msrv` job checks the code with the oldest supported Rust, and the `macos` job builds the agent, on Apple silicon and on Intel.
- **Private files.** The corpus and spike outputs stay out of git (`corpus/` and `spike-output/`). Reports in `prd/spikes/` quote only public sample files.
- **Licence.** Apache-2.0 or MIT, at your option, matching `indd-utils`.
