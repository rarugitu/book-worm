# BookWorm — Product Requirements Document

Version history and text diffs for Adobe InDesign books.

**Status:** Draft 0.10 · **Date:** 2026-12-10 · **Covers:** v1, v2, v3 · **Evidence:** [research.md](research.md)

## Contents

1. [Summary](#1-summary)
2. [Problem](#2-problem)
3. [Goals and non-goals](#3-goals-and-non-goals)
4. [Users](#4-users)
5. [Core concepts](#5-core-concepts)
6. [Release plan](#6-release-plan)
7. [Key user journeys](#7-key-user-journeys)
8. [v1 functional requirements](#8-v1-functional-requirements)
9. [v2 functional requirements](#9-v2-functional-requirements)
10. [v3 outlook](#10-v3-outlook)
11. [Non-functional requirements](#11-non-functional-requirements)
12. [Architecture and technical approach](#12-architecture-and-technical-approach)
13. [Success metrics](#13-success-metrics)
14. [Risks and mitigations](#14-risks-and-mitigations)
15. [Assumptions, dependencies and open questions](#15-assumptions-dependencies-and-open-questions)
16. [Milestones and feasibility spikes](#16-milestones-and-feasibility-spikes)
- [Appendix A — InDesign file formats](#appendix-a--indesign-file-formats)

---

## 1. Summary

BookWorm gives a solo book designer a text-level history of their InDesign work. It takes difference snapshots of documents, templates and books daily and on request, and shows which words and sentences changed between any two of them.

- **v1 — macOS.** A menu-bar agent, an InDesign plugin and a standalone converter. Each book's history lives in an app-managed git repository mirrored to a server. The owner gets diff reports and can restore any version.
- **v2 — desktop browsers.** One server instance with a web app. Reviewers sign in through the IAM, read diffs and comment on selected text. Comments take stacked replies and can become tasks that are marked done.
- **v3 — smartphones.** The v2 web app on phones.

### Key decisions

From the brief and the requirements Q&A of 2026-12-09 ([decision record](research.md#decision-record)).

| Topic | Decision |
|---|---|
| Audience | One designer or author with many books (projects); v2 adds invited reviewers |
| Many books | Each book is a separate project with its own version history. Snapshots, labels, comparisons, restores and the server copy are per book; in v2, so are sharing and comments |
| Platform | macOS only for the agent and plugin. The converter also runs on Linux, for CI and the server |
| Capture | Daily (default 08:00, as work starts; configurable) and on request; nothing is captured on each save |
| Text extraction | The InDesign plugin exports IDML at snapshot time. A standalone converter (no InDesign) is the fallback, serves users without a licence and prepares test fixtures. The converter builds on the open-source `indd-utils` and is open source itself (MIT or Apache-2.0) |
| Plugin link | The plugin keeps one WebSocket open to the agent on `127.0.0.1`, with plain HTTP on the same port as a fallback. Messages are small JSON; exported files go through the staging folder, never the link |
| Signing | No Apple developer account, so nothing is notarized. The agent is signed with BookWorm's own self-signed certificate, so macOS treats each update as the same app and keeps the permissions the owner granted. The plugin needs no signature |
| Converter target | Diff-grade IDML: text, styles, pages and links. InDesign need not reopen it |
| Storage | One app-managed git repository per book, local and remote, holding normalized text and deduplicated binary chunks. Never plain git or Git LFS of `.indd` files |
| Server | One instance now; tenant-aware data model for a multi-tenant service later |
| Diff output (v1) | Local Markdown and JSON reports, for the owner only |
| Diff scope | Text in reading order. A new page with text counts as text inserted between existing passages. Empty pages, formatting, images and frame geometry are ignored |
| Sign-in (v2) | The IAM at `iam.pieszy.dev`: OpenID Connect authorization code with PKCE, for the web app and the agent. The operator creates reviewer accounts, an IAM role marks the administrator, and v2 sends no email |
| Web UI | Desktop browsers in v2, smartphones in v3 |

## 2. Problem

InDesign has no usable version history. Designers keep `final_v7.indd` copies and compare PDF proofs by eye, so nobody can quickly say which sentences changed between two proofs.

- `.indd`, `.indt` and `.indb` are closed binary formats. Time Machine, Dropbox or Git LFS keep copies but cannot show a text change.
- Comparing exported PDFs is slow and noisy, because reflow moves text across pages.
- Adobe's Share for Review collects browser comments on the latest version only. It has no version-to-version text diff, and Save As clears its comments.
- Editorial systems such as WoodWing Studio and vjoon K4 version layouts, but they target newsroom teams with their own servers and workflows.

Details: [research.md § Competitive landscape](research.md#competitive-landscape).

## 3. Goals and non-goals

### Goals

- **v1:** take a difference snapshot of every changed project daily and on request; show text diffs between any two snapshots; restore any captured version; back history up to a server; compare files without InDesign.
- **v2:** let reviewers read diffs, comment on text and close tasks in a desktop browser, with comments tracked alongside the file history.
- **v3:** the same on a smartphone.

### Non-goals

- Capturing every save, or real-time tracking.
- Branching, merging or concurrent editing of InDesign files.
- Diffs of formatting, styles, images, frame geometry or pages without text.
- IDML that InDesign can reopen with full layout (round-trip conversion).
- Storing linked images and fonts.
- Editing document text in the browser.
- Windows in v1.

## 4. Users

Only the owner installs the agent. Reviewers need just a browser (v2), and a licence-less checker installs only the converter CLI.

| Persona | Who | Needs | From |
|---|---|---|---|
| Owner | Book designer, typesetter or author-designer working alone on one or two Macs, with many books | Zero-effort daily history, "what changed since…", restore, sharing diffs with reviewers | v1 |
| Reviewer | Editor, proofreader, author or translator, usually without InDesign | Read changes between proofs, comment on exact text, see requests through to done | v2 |
| Licence-less checker | Someone holding `.indd` files without an InDesign licence, or a developer preparing test fixtures | Convert files and compare two versions from the command line | v1 |
| Operator | Whoever runs the server instance and the IAM | Simple Docker deployment, backups, monitoring, user access | v1 (remote), v2 |

## 5. Core concepts

### Product terms

| Term | Meaning |
|---|---|
| Project | One book or job, usually a folder with an `.indb` book file, chapter `.indd` files and links. Each project is versioned separately, in its own history repository. |
| Chapter | One `.indd` document listed in an `.indb` book file. |
| Tracked file | An `.indd` document, `.indt` template or `.indb` book inside a project. Its identity survives renames and moves. |
| Successor | A new file, such as a Save As copy, linked to an existing tracked file so that its history continues. |
| Snapshot | An immutable capture of all changed tracked files of one project at one moment, with a change summary. Triggered daily, on request or as a catch-up. |
| Change summary | What changed since the previous snapshot: files, and words and sentences added, deleted and modified per chapter. |
| Version | The state of one tracked file inside a snapshot: its original bytes plus its text model. |
| Diff | The text changes between two versions or snapshots: inserted, deleted, modified and moved passages, with page numbers. |
| Anchor (v2) | Where a comment sits: version, text revision, story, character range, and the quoted text with its context. |
| Thread (v2) | A root comment and the replies stacked under it. |
| Task (v2) | A root comment flagged as a task, with status Open or Done. |
| Remote | The server copy of a project's history: any SSH git server in v1, BookWorm Server in v2. |
| Tenant | The top level of the server's data model, owning users and projects. v2 runs a single tenant. |

### Technical terms

| Term | Meaning |
|---|---|
| IDML | InDesign Markup Language: Adobe's documented ZIP package of XML files describing a document. BookWorm's text source. |
| Diff-grade IDML | IDML carrying everything BookWorm compares (stories, style names, pages, text frames, links); InDesign need not reopen it. |
| Story | One continuous text flow in InDesign, possibly threaded through many frames and pages. The unit of text comparison. |
| Text model | A version's canonical text, reading order and page map. |
| Canonical text | Normalized plain text of one story, one paragraph per line. Diffs and comment anchors work on it. |
| Reading order | Stories ordered by first page, then by position on the page; chapters ordered as in the book file. |
| Page map | For each text frame: its story, the character range it shows and its page number. IDML does not record this, so the plugin exports it. |
| Extractor | What produced a text model: the plugin (with the InDesign version) or the converter (with its version). |
| Text revision | One extractor's text model of a version. A version can have one per extractor; each is immutable. |
| Staged copy | A copy of a tracked file, with its Document Fonts folder, in BookWorm's staging area. Extraction works only on staged copies. |
| Chunk | A piece of a file's bytes cut at content-defined boundaries (FastCDC). Identical chunks are stored once. |
| UXP | Adobe's current extension platform for InDesign plugins, replacing CEP. |
| `.ccx` | The package format of UXP plugins. Creative Cloud installs it; it needs no signature. |
| Self-signed certificate | A code-signing certificate BookWorm makes itself instead of getting one from Apple. macOS recognizes every update signed with it as the same app, but still asks the owner to approve the first launch, because Apple has not checked (notarized) the app. |
| XMP | Adobe's metadata format, embedded in every `.indd`: document ID, instance ID, save history, linked files. |
| PKCE | Proof Key for Code Exchange: stops an intercepted OAuth authorization code from being redeemed by someone else. |
| Backend-for-frontend (BFF) | The server performs the sign-in and keeps the tokens; the browser holds only a session cookie. |
| Device token | A revocable BookWorm credential that lets one Mac's agent push to BookWorm Server (v2). |

## 6. Release plan

v1 delivers capture, history and diffs on the Mac. v2 puts them in a browser with comments. v3 brings the browser experience to phones.

| Capability | v1 | v2 | v3 |
|---|---|---|---|
| Menu-bar agent and InDesign plugin (macOS) | ✓ | ✓ | ✓ |
| Daily and on-request snapshots of `.indd`, `.indt`, `.indb` | ✓ | ✓ | ✓ |
| Standalone converter and diff CLI, no InDesign needed | ✓ (if spike S1 passes) | also on the server | ✓ |
| History in app-managed git, local and remote | any SSH git server | BookWorm Server | ✓ |
| Text diff between any two snapshots | local Markdown + JSON report, owner only | web app | web app on phones |
| Restore a version as a copy | ✓ | ✓ | ✓ |
| Comments on text, threads, tasks | — | ✓ | ✓ on phones |
| Sign-in through the IAM | — | ✓ | ✓ |
| Sharing projects with reviewers | — | invite links per project | ✓ |
| Tenancy | tenant-aware repository paths | tenant-aware data model, one tenant | multi-tenant service is a candidate |

## 7. Key user journeys

### J1 — Start tracking a book (v1)

1. Install BookWorm from its disk image and approve it once in System Settings → Privacy & Security, since it is not notarized. BookWorm adds a menu-bar icon and hands its InDesign plugin to Creative Cloud, which asks the owner to confirm the install.
2. Choose **Add project** and pick a folder or an `.indb` book file. A folder holding several books becomes one project per book, each with its own history.
3. Review the discovered documents, templates and books; exclude any you don't want.
4. BookWorm takes a baseline snapshot.
5. Now or later, enter the server's git address. BookWorm creates an SSH key, shows the public key to add on the server, then pushes the history.

### J2 — Daily snapshot (v1)

1. At the daily time (default 08:00, as the working day starts) the agent scans every active project for changed files, capturing the previous day's edits.
2. It stages each changed file and checks that the copy is stable.
3. If InDesign is idle, the plugin extracts the text. If InDesign is busy, the agent waits for idle for up to 2 hours, then uses the converter. If InDesign is not running, the converter extracts at once ([§12.2](#122-snapshot-pipeline)).
4. The agent writes the change summary, commits the snapshot and pushes it. The owner hears only about problems.

### J3 — Snapshot on request (v1)

1. Choose **Snapshot now**, pick one or more projects and add a label such as "2nd proof sent to editor".
2. If a tracked document has unsaved changes in InDesign, BookWorm asks the owner to save it, or to continue with the last saved state.
3. If the plugin export may keep InDesign busy for more than 30 seconds, BookWorm shows an estimate and offers the converter instead.
4. A notification confirms the snapshot and opens its change summary.

### J4 — See what changed (v1)

1. Choose **Compare**, pick a project, then a "from" and a "to" snapshot or date.
2. A Markdown report opens in the owner's default app for `.md` files: a summary, then each chapter's inserted, deleted and modified sentences in reading order, with page numbers. Reports are for the owner only; reviewers arrive with v2.
3. A JSON file with the same diff is saved next to it.

### J5 — Restore an earlier version (v1)

1. Choose **Restore**, pick a snapshot, then one file, the whole book or the whole project.
2. BookWorm writes the copies into a new folder. Originals are never touched.

### J6 — Check files without InDesign (v1)

1. Install the converter CLI and run `bookworm diff old.indd new.indd --html report.html`.
2. The converter reads both files, and the same report as in J4 is produced.

### J7 — Review in the browser (v2)

1. The operator creates the reviewer's IAM account. The owner shares a project and sends the reviewer an invite link.
2. The reviewer signs in through the IAM and opens "2nd proof → 3rd proof".
3. The reviewer selects a sentence, comments "Name misspelt" and marks the comment as a task.
4. The owner fixes the text in InDesign. The next snapshot re-anchors the thread and flags its text as changed.
5. The owner replies "Fixed" and marks the task Done. The timeline shows the text change and the closed task together.

## 8. v1 functional requirements

Priority: **Must** = needed to ship v1 · **Should** = expected, may slip to v1.x · **Could** = only if cheap.

### 8.1 Agent

| ID | Requirement | Priority |
|---|---|---|
| AG-1 | Runs as a macOS menu-bar app without a Dock icon, starts at login and works in the background. | Must |
| AG-2 | The menu lists every project with its last snapshot time, status (OK, warning, error) and remote sync state. | Must |
| AG-3 | Menu actions: Snapshot now, Compare, Restore, Pause/resume tracking, Preferences. | Must |
| AG-4 | Never writes to, renames, moves, locks or deletes the user's InDesign files; it only reads them. | Must |
| AG-5 | After sleep, shutdown or a crash, runs one catch-up snapshot per project instead of the missed daily ones. | Must |
| AG-6 | Ships as a disk image signed with BookWorm's own self-signed certificate, the same for every release, without Apple notarization (there is no Apple developer account). The owner approves the first launch once in System Settings; updates keep the folder access already granted. In-app updates are installed only when signed with the same certificate. | Must |
| AG-7 | A `bookworm` command-line tool exposes snapshot, compare, restore and status for scripting. | Should |

### 8.2 Projects

| ID | Requirement | Priority |
|---|---|---|
| PR-1 | A project is created from a folder or from an `.indb` book file; a book project includes every chapter, even outside the folder. | Must |
| PR-2 | Discovers `.indd`, `.indt` and `.indb` files recursively; ignores `.idlk` lock files and user-defined exclude patterns. | Must |
| PR-3 | Each project is versioned separately, in its own history repository: its own snapshots, labels, comparisons, restores and remote. Pausing, archiving, deleting or restoring one project never touches another. At least 200 projects per owner. | Must |
| PR-4 | Projects can be paused, archived (tracking stops, history stays) or deleted (local and remote history, after confirmation). | Must |
| PR-5 | A tracked file keeps its history after a rename or move, matched by its XMP document ID, path history and a content fingerprint; ambiguous matches ask the owner. | Should |
| PR-6 | Files in cloud-sync folders that are not downloaded (online-only) are skipped with a warning instead of being downloaded. | Should |
| PR-7 | Per-project settings: snapshot time, exclude patterns, remote address. | Should |
| PR-8 | A new file, such as a Save As copy named `final_v7.indd`, can be linked as the successor of a tracked file so its history continues. BookWorm suggests links from embedded IDs and text similarity; the owner confirms. | Should |
| PR-9 | Several books can be added at once as separate projects: a folder holding several `.indb` books, or several folders picked together, becomes one project per book. A file used by two projects, such as a template shared by a series, is versioned in each; BookWorm warns when a new project's folder lies inside another project's folder. | Should |

### 8.3 File understanding

| ID | Requirement | Priority |
|---|---|---|
| FU-1 | For `.indd` documents, stores the original bytes and a text model: canonical text per story, reading order and page map. | Must |
| FU-2 | `.indt` templates are tracked exactly like documents and labelled as templates. | Must |
| FU-3 | For `.indb` books, records chapter order, chapter file references, chapter status and page-numbering settings. | Must |
| FU-4 | The text model covers body stories, independent frames such as captions and sidebars, tables cell by cell, footnotes and overset text. | Must |
| FU-5 | Text on parent (master) pages, such as running heads, is kept in a separate section of the model. | Should |
| FU-6 | Non-content characters are normalized so they create no noise: discretionary hyphens, zero-width characters, page-number and other text variables. | Must |
| FU-7 | Reads the XMP metadata embedded in each `.indd` without InDesign: document and instance IDs, modify date, InDesign version, linked-file list. | Should |
| FU-8 | A file no extractor can read is still stored as bytes and marked "text pending"; extraction is retried later. | Must |

### 8.4 Snapshots

| ID | Requirement | Priority |
|---|---|---|
| SN-1 | Takes a daily snapshot of each active project at a configurable time (default 08:00, when work usually starts, so it captures the previous day's edits), only when a tracked file changed. | Must |
| SN-2 | Takes snapshots on request for one, several or all projects, with an optional label and note; each project gets its own snapshot. | Must |
| SN-3 | Records the last saved state on disk. Each changed file is staged with its Document Fonts folder, and the copy is verified as stable before it is stored. | Must |
| SN-4 | When a tracked document has unsaved changes in InDesign, an on-request snapshot asks the owner to save it in InDesign or to continue with the last saved state. BookWorm never saves it. | Should |
| SN-5 | Each snapshot records time, trigger (daily, on request, catch-up), agent version and each file's extractor. | Must |
| SN-6 | Snapshot contents are immutable once committed. | Must |
| SN-7 | Each snapshot stores its change summary against the previous snapshot. | Must |
| SN-8 | Labels and notes can be edited after the snapshot. | Could |

### 8.5 Extraction plugin

| ID | Requirement | Priority |
|---|---|---|
| PL-1 | A UXP plugin for InDesign 2026 (21.x) and 2027 (22.x) on macOS, shipped inside the agent as an unsigned `.ccx` package. The agent hands it to Creative Cloud at setup and after plugin updates; the owner confirms each install. | Must |
| PL-2 | On the agent's request, opens a staged copy without a window, writes IDML and a page map into the staging folder the agent names, and closes the copy without saving. BookWorm never opens the original file. | Must |
| PL-3 | Suppresses every dialog during export, such as missing fonts, missing links and file conversion. | Must |
| PL-4 | Scheduled exports start only after InDesign has been idle for a set time (default 3 minutes), one document at a time; user activity pauses the queue. If InDesign stays busy for 2 hours after the scheduled time, the converter takes over. | Must |
| PL-5 | On-request exports start at once. When an export may keep InDesign busy for more than 30 seconds, the owner sees an estimate and can choose the converter instead. | Should |
| PL-6 | Connects to the agent when InDesign starts, with no plugin panel open, and reconnects whenever the agent restarts. | Must |
| PL-7 | Talks to the agent only on the Mac itself: over a WebSocket, or over plain HTTP on the same port when the WebSocket fails. Both carry the same small JSON messages and a per-install secret; files never cross the link, and requests from web pages are refused. | Must |
| PL-8 | Reports InDesign and plugin versions; the agent warns when the plugin is missing, disabled or out of date. | Must |
| PL-9 | Reads book chapter lists, chapter status and page numbering through InDesign for `.indb` files. | Should |
| PL-10 | Re-extracts converter-only versions when InDesign is next idle, adding a plugin text revision. | Should |
| PL-11 | Adds a "Snapshot this project now" command inside InDesign. | Could |

### 8.6 Standalone converter

CV-1 to CV-8 are Must only if spike S1 passes; otherwise the fallback in [§16](#16-milestones-and-feasibility-spikes) applies.

| ID | Requirement | Priority |
|---|---|---|
| CV-1 | A command-line converter reads `.indd` and `.indt` without InDesign and writes diff-grade IDML. Its story IDs match the ones InDesign writes. | Must |
| CV-2 | For `.indb` it writes a book manifest (chapter order, paths, page numbering) plus one IDML per chapter. | Must |
| CV-3 | Runs on macOS (Apple silicon and Intel) and on Linux (x86-64 and ARM64), for CI and the v2 server. | Must |
| CV-4 | `bookworm diff` compares any two `.indd`, `.indt`, `.indb` or `.idml` inputs and writes the same Markdown and JSON report as the agent. | Must |
| CV-5 | Reads files saved by InDesign 2024–2027 (19.x–22.x); older files are best-effort. | Must |
| CV-6 | Reports per file what it read and what it skipped, and exits non-zero on failure. | Must |
| CV-7 | Page numbers come from the composition stored in the `.indd` where the converter can read it. Otherwise they are approximate (the page where the frame starts), and reports mark them with ≈. | Must |
| CV-8 | The agent falls back to the converter when the plugin cannot run (J2), and records the converter as those versions' extractor. | Must |
| CV-9 | Fixture mode converts a corpus and scores it against InDesign's own exports. | Should |
| CV-10 | Ships separately from the agent as open source (MIT or Apache-2.0, like `indd-utils`): source code, a macOS binary (not notarized), a Linux binary and a Homebrew formula. | Should |

### 8.7 Storage and sync

| ID | Requirement | Priority |
|---|---|---|
| ST-1 | Each project has one app-managed git repository in the owner's Library folder, never in the project folder. The owner never sees or runs git. | Must |
| ST-2 | Each snapshot is one commit on a linear history. Its tree holds the text models produced at capture, normalized IDML parts, file metadata and chunk lists ([§12.3](#123-storage-layout)). | Must |
| ST-3 | Original file bytes are stored as content-defined chunks, deduplicated across versions and files, and restorable byte for byte (SHA-256 checked). | Must |
| ST-4 | `.indd`, `.indt` and `.indb` files are never committed as whole git blobs or through Git LFS. | Must |
| ST-5 | Text revisions produced after a snapshot (late extraction, re-extraction) are stored beside it, so each snapshot stays one commit. | Must |
| ST-6 | After each snapshot the agent pushes all its refs to the remote over SSH in one atomic push. Failures retry with backoff and show in the menu after 24 hours. | Must |
| ST-7 | Remote paths are namespaced `tenant/owner/project` from v1, so the v2 server adopts them unchanged. | Should |
| ST-8 | A weekly check verifies the local repositories, confirms the remote holds every chunk each snapshot needs, and test-restores random versions. | Should |
| ST-9 | History is append-only and every captured version is kept, binaries included; deleting a whole project is the only removal in v1. | Must |
| ST-10 | Preferences show local and remote size per project. | Should |
| ST-11 | A second Mac can download a project's history to browse, compare and restore; only one Mac captures a project. | Could |

### 8.8 Diff engine

| ID | Requirement | Priority |
|---|---|---|
| DF-1 | Compares any two snapshots of a project, chosen by snapshot or by date (the last snapshot at or before that date). | Must |
| DF-2 | Matches stories between versions by InDesign's internal IDs, falling back to text similarity when IDs differ. | Must |
| DF-3 | Lists changes in reading order with old and new page numbers: inserted, deleted and modified sentences, with word-level detail inside modified ones. | Must |
| DF-4 | New pages carrying text appear as text inserted between existing passages. Empty pages, moved frames and reflow alone produce no changes. | Must |
| DF-5 | Book diffs show chapters added, removed or reordered as text inserted, deleted or moved, plus per-chapter change counts. | Must |
| DF-6 | Word and sentence boundaries follow Unicode rules and are tested on Polish and English, including diacritics, „” quotes, dashes and non-breaking spaces. | Must |
| DF-7 | Each diff carries totals: words added and deleted; sentences added, deleted and modified; per chapter and overall. | Must |
| DF-8 | Diffs use one versioned JSON format, shared by the v1 report, the CLI and the v2 API. | Must |
| DF-9 | Formatting-only changes, such as italics or a different paragraph style, are not reported. | Must |
| DF-10 | Both sides of a diff use text revisions from the same extractor: the plugin's when both sides have one, otherwise the converter's, produced on demand from the stored bytes. | Must |
| DF-11 | Paragraph splits and merges are shown as such, not as whole paragraphs deleted and re-added. | Should |
| DF-12 | Passages moved within or between chapters are reported as moves. | Should |
| DF-13 | Changes are classed as wording, punctuation or whitespace; whitespace-only changes are hidden by default. | Should |

### 8.9 Diff report

| ID | Requirement | Priority |
|---|---|---|
| RP-1 | Compare writes one Markdown file, for the owner only, and opens it in the default app for `.md` files. Nothing is sent or shared. | Must |
| RP-2 | The report shows a summary, then each chapter in reading order: insertions in bold, deletions struck through (`~~…~~`), page numbers and context. | Must |
| RP-3 | A JSON file with the full diff is written next to the Markdown file. | Must |
| RP-4 | Compare can ignore punctuation changes and limit the report to chosen chapters; the report opens with a list of changes linking to each. | Should |
| RP-5 | Recent reports are listed in the menu. | Could |

### 8.10 Restore

| ID | Requirement | Priority |
|---|---|---|
| RS-1 | Restores any version of a file, a whole book or a whole project into a new folder; originals are never overwritten. | Must |
| RS-2 | Restored documents and templates are byte-identical to the captured versions, checked by SHA-256. | Must |
| RS-3 | A restored book opens the restored chapters: the plugin relinks them in the restored `.indb`, never in the original. Without the plugin, BookWorm warns that the book may open the current chapters. | Should |

Linked images are not in history (A3), so restored documents link to the current image files.

### 8.11 Settings and notifications

| ID | Requirement | Priority |
|---|---|---|
| OP-1 | Notifications appear only for problems and for finished on-request work, never for routine daily snapshots. | Must |
| OP-2 | Preferences: default snapshot time, idle threshold, wait-for-idle limit, converter fallback, remote, storage location. | Must |
| OP-3 | Logs never contain document text; they can be exported for support. | Should |

## 9. v2 functional requirements

### 9.1 Server and sync

| ID | Requirement | Priority |
|---|---|---|
| SV-1 | BookWorm Server runs as one Docker Compose deployment (app, Postgres, repository storage) and becomes every project's remote; the agent migrates repositories in one step. | Must |
| SV-2 | The data model is tenant-aware (tenant → owner → project), although v2 runs a single tenant. | Must |
| SV-3 | An indexer processes each pushed snapshot; it appears in the web app within 2 minutes of the push. | Must |
| SV-4 | The server never runs InDesign. For "text pending" versions it can run the converter. | Must |
| SV-5 | The agent pushes over HTTPS with a device token from one IAM sign-in in the system browser ([§12.8](#128-iam-integration)). Device tokens are revocable and expire after 90 days without use. | Must |
| SV-6 | Repository refs are written only by the agent; the server never rewrites them. | Must |
| SV-7 | Nightly backups of the database and repositories, kept for 30 days, with a documented and tested restore. | Must |

### 9.2 Sign-in and sharing

| ID | Requirement | Priority |
|---|---|---|
| AU-1 | Web sign-in uses the IAM's OpenID Connect authorization-code flow with PKCE (S256). The BookWorm server runs it as a public client, because the IAM offers no client authentication. | Must |
| AU-2 | The server checks the authorization response's `iss` (RFC 9207), and the ID token's signature (JWKS), `iss`, `aud`, `exp` and `nonce`. | Must |
| AU-3 | Sign-out ends the BookWorm session and redirects the browser to the IAM's end-session endpoint. | Must |
| AU-4 | BookWorm sessions have their own lifetime (default 12 hours idle, 7 days at most); when one ends, the user signs in again through the IAM. | Must |
| AU-5 | Users are identified by the pair (`iss`, `sub`) and shown by `preferred_username`. | Must |
| AU-6 | Project roles are managed in BookWorm: Owner (everything), Reviewer (read, comment, manage tasks), Viewer (read only). | Must |
| AU-7 | The owner invites reviewers with single-use links that expire after 14 days; accepting requires IAM sign-in and binds the invite to that user. | Must |
| AU-8 | The owner can revoke access at any time; revocation applies to the reviewer's next request. | Must |
| AU-9 | Reviewers see only projects shared with them; every API call is authorized per project. | Must |
| AU-10 | The `bookworm-admin` role in the IAM's `roles` claim marks the instance administrator; BookWorm ignores other IAM roles. | Should |
| AU-11 | Reviewers' IAM accounts are created by the operator. BookWorm offers no sign-up: an invite is accepted by signing in with an existing IAM account. | Must |

### 9.3 Web diff and reading

| ID | Requirement | Priority |
|---|---|---|
| WD-1 | Project list, then a project timeline of snapshots with labels, dates and change summaries. | Must |
| WD-2 | Compare any two snapshots or dates, defaulting to the latest against the previous; the URL captures the comparison for sharing. | Must |
| WD-3 | Inline diff in reading order: new, deleted and modified sentences, word-level highlights inside modified ones, page numbers in the margin. | Must |
| WD-4 | Chapter outline with change counts, next/previous change, keyboard shortcuts. | Must |
| WD-5 | Reading view of any single version, with page markers, for commenting outside a diff. | Must |
| WD-6 | Side-by-side view of old and new text. | Should |
| WD-7 | Filters for wording, punctuation and whitespace changes, and by chapter. | Should |
| WD-8 | Search within a version's text. | Should |
| WD-9 | Works in the latest two versions of Chrome, Edge, Firefox and Safari from 1024 px wide; layouts stay responsive for v3. | Must |
| WD-10 | Meets WCAG 2.2 AA; insertions and deletions are never shown by colour alone. | Must |

### 9.4 Comments and tasks

| ID | Requirement | Priority |
|---|---|---|
| CM-1 | Owners and reviewers select text in the reading view or in a diff and add a comment. | Must |
| CM-2 | Each comment stores its anchor: version, text revision, story, character range, and the quoted text with about 32 characters of context on each side. | Must |
| CM-3 | After each new snapshot every thread is re-anchored; threads on unchanged text move with it. | Must |
| CM-4 | Threads on edited text get a "text changed" badge showing old and new wording. | Must |
| CM-5 | Threads on deleted text move to an "orphaned" list linked to the original version. | Must |
| CM-6 | Replies stack under the root comment in time order, each with author and time. | Must |
| CM-7 | The root comment's author or the owner can mark it as a task. Owners and reviewers set it Done or reopen it; each change is recorded with who and when. | Must |
| CM-8 | Threads filter by open tasks, done tasks or all; done tasks collapse but stay visible. | Must |
| CM-9 | Comments on deleted text anchor to the older version of the diff. | Should |
| CM-10 | Authors can edit or delete their own comments; a deletion removes the text and leaves a placeholder in the thread. | Should |
| CM-11 | @-mentions of project members. | Could |

### 9.5 Timeline and notifications

| ID | Requirement | Priority |
|---|---|---|
| TL-1 | The project timeline merges snapshots and comment events (new thread, reply, task done) in one feed. | Must |
| TL-2 | For any snapshot the app shows which threads existed and their state at that moment. | Must |
| TL-3 | A comparison of two snapshots also lists the comments and tasks opened or closed in that period. | Should |
| NT-1 | In-app notifications for new comments and replies on my threads, and for tasks marked Done. v2 sends no email. | Should |

## 10. v3 outlook

v3 makes the v2 web app work on smartphones, then picks from candidates once v2 is in use.

- **Committed — mobile:** reading view, stacked diff, comments and tasks on phone screens, as a responsive web app or installable PWA with push notifications.
- **Candidates:**
  - Email notifications for comments and tasks; v2 sends none.
  - Thinning out old binary versions if storage grows fast; v1 keeps every version.
  - Formatting and style diffs.
  - Visual page comparison from rendered pages.
  - A multi-tenant hosted service with sign-up and quotas.
  - A Windows agent and plugin.
  - Several Macs capturing the same project.
- **After v3:** comments shown inside InDesign through the plugin, with jump-to-text.

## 11. Non-functional requirements

Targets marked *(spike)* are first estimates, confirmed or revised in the feasibility spikes ([§16](#16-milestones-and-feasibility-spikes)).

| ID | Area | Requirement |
|---|---|---|
| NFR-1 | Capture time | Snapshot of a 300-page chapter ≤ 3 min with the plugin and ≤ 1 min with the converter *(spike S1, S2)*. |
| NFR-2 | Diff time | Diff of two versions of a 500-page book ≤ 10 s on an Apple-silicon Mac; the report opens ≤ 15 s after Compare; v2 shows the first chapter ≤ 2 s. |
| NFR-3 | Footprint | The idle agent averages ≤ 0.5% of one CPU core over an hour and ≤ 150 MB memory; snapshot work runs at background priority. |
| NFR-4 | Storage | Spike S3 sets the budget from real version sequences. Provisional target: 30 daily snapshots of a book add at most twice the book's size *(spike S3)*. |
| NFR-5 | Data safety | Zero writes to user files; every stored version restores byte-identical; a crash mid-snapshot leaves history consistent. |
| NFR-6 | Reliability | ≥ 99% of project-days with changes have a snapshot by the next morning, catch-ups included. |
| NFR-7 | Local security | Repositories readable only by the user; SSH key and device token in the macOS Keychain, or in files only the user can read if the Keychain asks again after every update (S6); the plugin's connection secret in a file only the user can read. |
| NFR-8 | Server security | TLS 1.2+ or SSH only; repositories and database on encrypted volumes; no document text in logs; no third-party trackers. |
| NFR-9 | Privacy | User files go only to the owner's own remote, never to third-party processing. Personal data is limited to the IAM identity, username and comments. Deleted comments leave the database at once and the backups within 30 days (GDPR). |
| NFR-10 | Compatibility | macOS 14 or later on Apple silicon and Intel; InDesign 2026 and 2027; browsers as in WD-9. |
| NFR-11 | Usability | First project tracked locally within 5 minutes of install, with no git knowledge; remote setup can follow later. |
| NFR-12 | Scale (v2) | One server instance handles ≥ 200 projects for one owner and ≥ 50 reviewers. |
| NFR-13 | Localization | English UI at launch, with every string translatable. |
| NFR-14 | Operability | Local logs rotate at 50 MB; the server exposes health and ingest-latency metrics. |

## 12. Architecture and technical approach

BookWorm has five parts: a macOS agent, an InDesign UXP plugin, a shared Rust core (which is also the converter), one app-managed git repository per project, and in v2 a server with a web app behind the IAM. All capture and extraction run on the Mac; the server only stores, indexes and serves history.

### 12.1 Components

```mermaid
flowchart TB
    subgraph MAC["Owner's Mac"]
        folders["Project folders<br/>.indd · .indt · .indb<br/>read-only to BookWorm"]
        agent["BookWorm agent<br/>menu-bar app + Rust engine"]
        indesign["InDesign 2026 / 2027<br/>+ BookWorm UXP plugin"]
        converter["Converter CLI, built on indd-utils<br/>INDD · INDT · INDB → IDML<br/>no InDesign needed"]
        repos[("Project repositories<br/>app-managed git, one per book")]
        reports["Diff reports (v1)<br/>Markdown + JSON"]
    end
    subgraph SRV["Server side"]
        remote["Remote<br/>v1: any SSH git server<br/>v2: BookWorm Server with<br/>indexer, API, Postgres"]
        web["Web app (v2)<br/>diffs, reading view,<br/>comments, tasks"]
    end
    iam["IAM<br/>iam.pieszy.dev<br/>OpenID Connect"]
    people["Owner and reviewers<br/>desktop browser, phone in v3"]

    folders -->|"stage a copy, read-only"| agent
    indesign <-->|"WebSocket on 127.0.0.1,<br/>HTTP fallback"| agent
    agent -->|"fallback, or no licence"| converter
    agent -->|"commit snapshot"| repos
    agent -->|"compare"| reports
    repos -->|"atomic git push: SSH in v1, HTTPS in v2"| remote
    remote --- web
    web -->|"sign-in via the server"| iam
    agent -.->|"v2: one browser sign-in"| iam
    people --> web
```

### 12.2 Snapshot pipeline

```mermaid
flowchart TD
    T["Daily timer, catch-up or Snapshot now"] --> C{"Any tracked file changed?"}
    C -->|no| N["Nothing recorded"]
    C -->|yes| S["Stage each changed file with its Document Fonts,<br/>verify the copy is stable,<br/>store its bytes as chunks"]
    S --> R{"InDesign state?"}
    R -->|"idle, or snapshot requested"| P["Plugin opens the staged copy without a window,<br/>exports IDML and page map"]
    R -->|"busy"| W["Wait for idle,<br/>up to 2 hours"]
    W -->|"idle"| P
    W -->|"still busy"| V{"Converter reads<br/>this file?"}
    R -->|"not running"| V
    V -->|yes| CV["Converter writes IDML,<br/>pages approximate if needed"]
    V -->|no| TP["Mark the version 'text pending',<br/>retry later"]
    P --> M["Build the text model"]
    CV --> M
    M --> K["Write change summary, commit the snapshot"]
    TP --> K
    K --> U["Atomic push to the remote"]
```

- Change detection compares size, modification time and SHA-256 with the last snapshot. The XMP instance ID embedded in an `.indd` is a cheap first check.
- The agent re-checks size and time after copying, so a file InDesign is writing is never captured half-written.
- The Document Fonts folder is staged with the file, so the staged copy composes like the original and the page map stays true.
- The plugin opens only the staged copy. Documents open in InDesign are untouched, and their unsaved edits are not captured.
- A text revision produced later (a "text pending" retry, or PL-10's re-extraction) is stored beside its snapshot (ST-5).

### 12.3 Storage layout

One bare repository per project under `~/Library/Application Support/BookWorm/projects/<project-id>/`:

```text
main — one commit per snapshot
  project.json                         project name, root folder, tracked files
  files/<file-id>/meta.json            path, type, size, SHA-256, XMP IDs, InDesign version
  files/<file-id>/chunks.json          ordered chunk IDs that rebuild the original bytes
  files/<file-id>/idml/…               normalized IDML parts (canonical XML, volatile fields removed)
  files/<file-id>/text/<story-id>.txt  canonical text, one paragraph per line
  files/<file-id>/text/order.json      reading order and page map
  books/<file-id>/book.json            chapter order, file references, page numbering (.indb)
  summary.json                         change summary against the previous snapshot

refs/bookworm/chunks/<snapshot-id>     commit whose tree holds every chunk the snapshot needs
refs/bookworm/text/<snapshot-id>       text revisions added after the snapshot
refs/bookworm/labels                   editable labels and notes, keyed by snapshot
```

Commit trailers carry trigger, extractor and agent version. Every ref is written only by the agent and pushed with `git push --atomic`, so the remote never holds a snapshot without its chunks.

Why this is not "plain git":

- No working tree: the owner never sees or runs git.
- Files are decomposed into canonical text, normalized IDML and chunk lists. No `.indd` is stored as a whole blob.
- Binary chunks dedupe across versions and files and hang off their own refs. Binary retention can change later, such as dropping old daily binaries, without rewriting the text history.
- Any SSH git server can be the v1 remote; BookWorm Server takes over in v2.

Libraries: libgit2 (git2-rs) for the repositories, and the git CLI, bundled with the agent, for transport: libgit2 cannot push atomically, and gitoxide had no push support as of 2025. FastCDC for chunking. Histories use git's SHA-1 object IDs; restored bytes are checked by SHA-256 (RS-2).

### 12.4 Text model and diff

1. **Parse IDML.** `designmap.xml` lists stories; `Spreads/*.xml` give text frames with their page, position and parent story; `Stories/*.xml` give paragraphs and characters. IDML does not record which characters land in which frame, because InDesign recomposes text when it opens a file.
2. **Page map.** The plugin reads the composition inside InDesign and exports, for each text frame, the story and character range it shows and its page. The converter reads stored composition where it can; otherwise its page numbers are approximate (CV-7).
3. **Reading order.** Each story is placed at its first frame: page, then top-to-bottom, left-to-right. Threaded text follows its frames, tables read row by row, footnotes follow their reference paragraph.
4. **Canonical text.** Each story is stored as plain text, one paragraph per line. Variables and invisible characters are normalized (FU-6).
5. **Match stories** by IDML `Self` ID, then by text similarity for stories left unmatched.
6. **Same extractor.** Both sides of a diff use text revisions from one extractor (DF-10), so extractor differences never show up as edits.
7. **Diff** paragraphs with a histogram diff, then sentences and words inside changed paragraphs (Myers), using Unicode segmentation (ICU4X).
8. **Detect moves.** Leftover deleted and inserted blocks that are near-identical become moves.
9. **Ignore reflow.** The diff runs on text, not pages, so reflow only changes the page numbers attached to a change (DF-4).

### 12.5 Plugin and agent link

- UXP plugins exist since InDesign 18.5, and Adobe is retiring CEP panels, so the plugin uses UXP.
- The agent is always present, so the link is local. A UXP plugin can open connections but cannot accept them, so the agent listens and the plugin connects.
- **WebSocket first.** The open connection carries requests both ways without polling, and when it drops, the agent knows at once that InDesign has quit. Adobe documents the WebSocket client for InDesign, and it works on macOS; the only reported failure was InDesign 20 on Windows, fixed in InDesign 2026.
- **HTTP fallback on the same port.** A WebSocket starts as an HTTP request, so one agent server answers both. If the WebSocket cannot connect or keeps dropping, the plugin switches to plain HTTP for the rest of the InDesign session: it keeps one request open that the agent answers when a job arrives (long polling) and posts replies and progress. A few seconds without that request tells the agent InDesign has gone. The plugin tries the WebSocket again at the next InDesign start.
- **Addresses.** The agent listens only on the loopback addresses (`127.0.0.1` and `::1`). The plugin tries `127.0.0.1` first and `localhost` second, because forum reports conflict: one says macOS 26.5 blocks `http://localhost` in UXP, another blames `localhost` resolving to IPv6. The port comes from a short list in the plugin's manifest, which must name every address the plugin may reach, in both `ws://` and `http://` form.
- **No TLS.** The link is plain `ws://` and `http://`: the traffic never leaves the Mac, and UXP on macOS refuses self-signed certificates for secure WebSockets, so TLS would mean installing a trusted certificate on every Mac.
- **Messages.** Small JSON requests and replies with IDs, identical on both transports; both sides state their versions when they connect. UXP closes a WebSocket whose send buffer fills and offers no compression, so the plugin writes IDML and page maps straight into the staging folder the agent names, and no file crosses the link.
- **Security.** At setup the agent writes the port and a per-install secret into a file only the owner can read. The plugin reads it, using the manifest's full file-system permission, and sends the secret first on a WebSocket, or in a header on every HTTP request. The agent refuses requests that carry a web page's origin, so websites open in a browser cannot reach it.
- Export: open the staged copy without a window, set user interaction to "never interact", call `exportFile(ExportFormat.INDESIGN_MARKUP, …)`, write the page map, then close without saving.
- The plugin must connect at InDesign start with no panel open (PL-6). Manifests offer only command and panel entry points, so spike S2 confirms that the plugin's start-up hook runs; research rates this low-confidence.
- The design needs no save-event listeners, which avoids reported UXP listener hangs. If UXP proves unreliable, an ExtendScript startup script is the fallback; current InDesign still runs those.
- No vendor signature is involved: the `.ccx` package is unsigned, and the link uses no Apple Events, so macOS never asks for permission to control InDesign. Spike S2 checks that the macOS firewall does not prompt for a listener on the loopback addresses.

### 12.6 Comment anchoring (v2)

- Anchors follow the W3C Web Annotation model: a text-position selector (offsets in canonical text) plus a text-quote selector (exact text with prefix and suffix).
- An anchor is pinned to one text revision. On each new snapshot, offsets are mapped through the diff; if that fails, the quote is fuzzy-matched within the story; if both fail, the thread is orphaned.
- Comments live in Postgres, not in git. Each comment event records the snapshot current at that moment, which gives TL-2 its history, and deletions can be honoured (NFR-9).

### 12.7 Converter

- One Rust binary with `convert` and `diff` commands, sharing the text model with the agent.
- Diff-grade scope: stories with paragraph and character style ranges, spreads with pages and text frames, style names and links. Layout fidelity is not a goal.
- Build on [`storytold/indd-utils`](https://github.com/storytold/indd-utils), checked on 2026-12-09 ([research.md § indd-utils](research.md#storytoldindd-utils)):
  - A Rust library and CLI that converts INDD and INDT to IDML without InDesign. Licensed MIT or Apache-2.0, with no third-party dependencies; commits until 2026-11-24.
  - Its own measurement: no failed conversions among 5,971 test files, and story text identical to InDesign's export in 37,153 of 37,156 stories.
  - IDML `Self` IDs are InDesign's internal object IDs, so story IDs match the plugin's exports (CV-1).
  - Samples cover InDesign 3.0–21.6 (2026); files from InDesign 2027 (22.x) are untested.
  - Developed clean-room from public sample files, without InDesign, as its CLEANROOM.md describes. Its tests feed it damaged files, which produce an error, never a crash or a hang.
- What BookWorm adds: reading `.indb` books (CV-2), page numbers (CV-7), InDesign 2027 support and the diff-grade text model. Fixes go upstream where the maintainers accept them.
- Gaps to watch: conditional text is not converted yet, and neither are tables in files saved by InDesign 9.2.
- Page numbers without InDesign: `indd-utils` does not read InDesign's stored composition. Its sister project DesignCraft, an open-source Rust layout engine, could lay out the converter's IDML to estimate pages. Its composer is not InDesign's, so those pages stay approximate (≈).
- Other leads: Markzware IDMarkz (commercial; embedding licence unknown) and Adobe's InDesign APIs in Firefly Services (cloud; only for test fixtures made from non-confidential files, never for user manuscripts, NFR-9).
- Legal review before distribution, covering `indd-utils`' clean-room record and BookWorm's own additions.
- If spike S1 is a no-go, the fallback in [§16](#16-milestones-and-feasibility-spikes) applies.

### 12.8 IAM integration

The IAM's discovery document ([research.md § IAM discovery document](research.md#iam-discovery-document)) shapes the design:

| IAM fact | Consequence for BookWorm |
|---|---|
| Only `authorization_code`, PKCE S256, no client authentication | The server signs users in as a public client with PKCE and keeps the tokens; browsers get only a session cookie (BFF) |
| No `refresh_token` grant | BookWorm sessions have their own lifetime (AU-4); agents use device tokens (SV-5) |
| No device-authorization grant | The agent signs in through the system browser with a loopback redirect on any port (RFC 8252 §7.3); the operator sets the IAM up to accept it |
| Scopes `openid`, `profile`; claims `sub`, `preferred_username`, `roles`; no `email` | Users keyed by (`iss`, `sub`); invites by link; no email in v2; the `bookworm-admin` role marks the admin; the operator creates reviewer accounts |
| `iss` in the authorization response; RS256 ID tokens; `end_session_endpoint` | Mix-up protection (RFC 9207); signature checks against the JWKS; RP-initiated logout |

Agent enrollment (v2):

```mermaid
sequenceDiagram
    autonumber
    participant A as Agent on the Mac
    participant B as System browser
    participant I as IAM
    participant S as BookWorm Server
    A->>A: Listen on 127.0.0.1, create PKCE verifier, state and nonce
    A->>B: Open /authorize with code_challenge, state, nonce and loopback redirect_uri
    B->>I: Owner signs in
    I-->>B: Redirect to 127.0.0.1 with code, state and iss
    B-->>A: Code, state and iss
    A->>A: Check state and iss
    A->>S: Enroll with code, code_verifier, redirect_uri and nonce
    S->>I: POST /token with code and code_verifier
    I-->>S: ID token
    S->>S: Check signature, iss, aud, exp and nonce, then bind the device to iss and sub
    S-->>A: Device token, revocable, expires after 90 days unused
    A->>S: git push over HTTPS with the device token
```

The agent never holds IAM tokens, and an authorization code works only once, so a captured enrollment cannot be replayed.

### 12.9 Proposed stack (non-binding)

| Part | Proposal |
|---|---|
| Agent UI | Swift and SwiftUI menu-bar app; the Rust core runs beside it as a helper process, the `bookworm` engine, over JSON lines on standard input and output |
| Core, converter, CLI | Rust: indd-utils, libgit2 (git2-rs), FastCDC, ICU4X, quick-xml |
| Push transport | git, bundled with the agent and signed with it |
| Plugin | JavaScript UXP plugin, packaged as an unsigned `.ccx` |
| Agent signing | `codesign` with BookWorm's self-signed code-signing certificate; no notarization |
| Identifiers | `dev.pieszy.bookworm`: the agent's bundle ID, the plugin's ID and the Keychain service; `dev.pieszy.bookworm.agent` labels the launch agent |
| v2 server | Rust (axum) reusing the core; Postgres; Docker Compose |
| v2 web app | TypeScript single-page app |

### 12.10 Alternatives considered

| Option | Verdict |
|---|---|
| Plain git or Git LFS holding `.indd` files | Rejected by requirement: no text diffs, heavy repositories |
| Storage through a server API, without git | Not chosen: needs the server and sign-in already in v1. Revisit if repository sizes become a problem |
| Backup engines (restic, Kopia) | Good deduplication, but no text history model and no git-compatible remote |
| InDesign Server for extraction | Rejected: enterprise licence, about US$13,500 a year per server at one reseller |
| Plain HTTP alone between plugin and agent | Not chosen as the main link: the plugin would have to hold requests open for jobs, and the agent would notice InDesign quitting only after missed requests. Kept as the fallback on the same port |
| HTTPS or secure WebSocket on the loopback | Rejected: UXP on macOS refuses self-signed certificates for secure WebSockets, so every Mac would need a trusted certificate installed, and the traffic never leaves the Mac anyway |
| Agent driving InDesign through Apple Events instead of the plugin | Not chosen: the plugin stays. Apple Events would also need macOS's permission to control InDesign |
| Developer ID signing and Apple notarization | Not available: needs a paid Apple developer account. Notarization would only remove the one-time approval in System Settings |
| Agent with only the automatic ad-hoc signature | Not chosen: macOS would treat every update as a new app and ask for folder access again |
| Agentless mode: the plugin talks straight to BookWorm Server, with no Mac app | Dropped: the agent stays on the Mac |
| Comment events stored in the git repository | Rejected: append-only history cannot honour deletion requests, and the server would become a second writer |

## 13. Success metrics

| Metric | Target | Release |
|---|---|---|
| Project-days with changes that got a snapshot | ≥ 99% | v1 |
| Byte-identical restores in weekly checks | 100% | v1 |
| Text changes found on the annotated corpus | ≥ 98% recall and precision; zero changes from reflow alone | v1 |
| Plugin-versus-converter diff of the same file | Empty for ≥ 99% of stories | v1 |
| Compare to open report, 500-page book | ≤ 15 s | v1 |
| Manual steps on a normal day | 0 | v1 |
| Threads still anchored after a round of edits | ≥ 95%, excluding deleted text | v2 |
| Reviewer's first comment after opening an invite | ≤ 3 minutes, no training | v2 |

## 14. Risks and mitigations

| Risk | Impact | Mitigation |
|---|---|---|
| The converter misses diff-grade fidelity: the format is undocumented and changes between versions | High | Build on `indd-utils` (37,153 of 37,156 stories exact in its tests); S1 go/no-go on the owner's books, InDesign 2027 files included; plugin-only fallback (§16) |
| `indd-utils` is young (version 0.1, two active contributors) and could stall | Medium | Its licence allows a fork; pin reviewed versions; contribute BookWorm's fixes upstream |
| IDML export is slow or freezes InDesign: 2–4 min for 878 pages in one report, slower exports reported in InDesign 2026 | High | Scheduled exports wait for idle; on-request exports show an estimate and offer the converter; measured in S2 |
| Plugin and converter disagree, so mixed diffs show edits that never happened | High | Same-extractor rule (DF-10); S1 requires matching output and story IDs |
| IDML has no text-to-page mapping, and staged copies may compose differently | Medium | Plugin page map; Document Fonts staged with the file; converter pages marked approximate |
| UXP limits: listener hangs at plugin start; always-on mode without a panel unconfirmed | Medium | No save listeners needed; PL-6 verified in S2; ExtendScript fallback |
| The WebSocket misbehaves in some InDesign or macOS version, as it once did in InDesign 20 on Windows | Low | HTTP fallback on the same port with the same messages; S2 tests both |
| Installs without notarization add friction: the owner approves the agent once in System Settings and confirms the plugin in Creative Cloud. Keychain items may still ask again after updates, because a self-signed app has no Apple team ID | Medium | Setup guide; the self-signed certificate keeps folder access across updates; secrets move to files only the owner can read if S6 shows Keychain prompts |
| The agent's signing key is lost or its certificate expires, so updates no longer match and owners grant permissions again | Medium | Key backed up offline; certificate valid for 20 years; a release signed with the old certificate announces the new one |
| Story IDs change between exports | Medium | Similarity matching; ID stability checked in S2 |
| Chunks dedupe poorly, so repositories and pushes grow fast | Medium | Measured in S3; chunk-size tuning; binary retention through chunk refs |
| Legal: reverse-engineering `.indd`; Adobe forbids desktop InDesign as a server | Medium | Clean-room converter and legal review; the server never runs InDesign |
| Cloud-sync folders deliver half-synced or online-only files | Medium | Stable-copy check; online-only files skipped with a warning |
| IAM gaps: no refresh tokens or email; loopback redirects on any port still to be set up | Medium (v2) | Own session lifetime; device tokens; invite links; in-app notifications only; spike S5 |
| New InDesign versions break the plugin or converter | Medium | Support the current and previous major versions; corpus in CI; pre-release testing |
| Heavy edits orphan comment anchors | Low | Fuzzy re-anchoring; orphaned list with the original context |

## 15. Assumptions, dependencies and open questions

### Assumptions

- **A1** · Books live on the Mac's disk or in a synced folder, and one Mac captures each project.
- **A2** · Any earlier version can be restored as a copy.
- **A3** · Linked images and fonts are not stored; history records their paths only. Document Fonts are staged only for extraction.
- **A4** · v1 shows diffs as local Markdown and JSON reports, for the owner only.
- **A5** · v2 comments live only in the web app.
- **A6** · Each project's history is a single line: no branches, no merges.
- **A7** · Books are in Polish and English, as confirmed in the Q&A; other Latin-script languages should work but are not tested.
- **A8** · The operator runs both the server and the IAM.
- **A9** · "BookWorm" is a working name, taken from the project folder.

### Dependencies

- **D1** · From the IAM operator: client registrations for the web app and the agent, with the agent's redirect accepted on any loopback port (RFC 8252 §7.3); a `bookworm-admin` role; and IAM accounts for reviewers.
- **D2** · No Apple developer account is used, so nothing is notarized. The agent is signed with BookWorm's own self-signed code-signing certificate, created once (for example in Keychain Access) and kept with a backup of its private key.
- **D3** · Creative Cloud Desktop on the owner's Mac, which installs the plugin's `.ccx` package after an "install only from trusted sources" warning. No Adobe review or Marketplace listing is needed.
- **D4** · A corpus of real books from the owner: InDesign-exported IDML as ground truth, plus sequences of successive saved versions.
- **D5** · A server reachable over SSH for the v1 remote.
- **D6** · `indd-utils` (MIT or Apache-2.0) as the converter's base, pinned to a reviewed version.

### Open questions

None open. Answered in the Q&A of 2026-12-09 ([decision record](research.md#decision-record)): snapshot time, binary retention, v1 reports, converter licence, plugin–agent link, agent sign-in, email, reviewer accounts, administrator role, comments inside InDesign and book languages. IAM refresh tokens are not needed: BookWorm keeps its own sessions (AU-4) and gives each Mac a device token (SV-5).

## 16. Milestones and feasibility spikes

Spikes come first. The converter go/no-go decides the converter's scope, not whether v1 ships. S1–S4 run in parallel once S0 has the corpus, S6 runs any time before the v1 alpha, and S5 runs before v2.

```mermaid
flowchart TD
    S["Spikes S0–S4 and S6<br/>corpus, converter, plugin export,<br/>storage growth, diff quality, signing"] --> G1{{"G1 · feasibility<br/>converter go or no-go,<br/>export time, storage budget"}}
    G1 --> A["v1 alpha<br/>agent, plugin, git storage,<br/>push, restore, Markdown report"]
    A --> G2{{"G2 · dogfooding<br/>real books tracked daily,<br/>restores verified"}}
    G2 --> V1["v1<br/>converter and CLI if G1 passed,<br/>catch-up, polish"]
    V1 --> G3{{"G3 · v1 targets met,<br/>IAM spike S5 passed"}}
    G3 --> V2["v2<br/>server, IAM sign-in,<br/>web diffs, comments, tasks"]
    V2 --> G4{{"G4 · reviewers active<br/>on real proofs"}}
    G4 --> V3["v3<br/>mobile web"]
```

| Spike | Question | Exit criterion |
|---|---|---|
| S0 · Corpus and sources | Do we have realistic test material and verified facts? | ≥ 10 real books with InDesign-exported IDML; ≥ 3 books with ≥ 20 successive saved versions; research leads checked; how `.indb` stores chapter paths |
| S1 · Converter | Can `.indd` 2024–2027 be read well enough for diffs? | Starting from `indd-utils`: same story IDs as InDesign; plugin-versus-converter diff empty for ≥ 99% of stories, InDesign 2027 files included; chapter order read from `.indb`; converter time within NFR-1. Otherwise a documented no-go |
| S2 · Plugin export | Can the plugin export a staged copy silently and fast? | Installs from the unsigned `.ccx` and connects at InDesign start with no panel open, over the WebSocket and over the HTTP fallback, on InDesign 2026 and 2027 and macOS 14, 15 and 26, with no firewall prompt; which of `127.0.0.1` and `localhost` works is recorded; no dialogs; plugin time within NFR-1; page map matches InDesign's pages; story IDs stable across exports |
| S3 · Storage | How fast does history grow? | NFR-4 budget set from the version sequences; atomic push works on the chosen git server; byte-identical restores |
| S4 · Diff quality | Does the diff match what a proofreader sees? | ≥ 98% precision and recall on annotated pairs; zero changes from reflow alone |
| S5 · IAM (before v2) | Can the web app and the agent sign in against `iam.pieszy.dev`? | Web sign-in and sign-out; agent enrollment with any loopback port; the `bookworm-admin` role arrives in the `roles` claim; IAM gaps listed |
| S6 · Self-signed agent | Does the self-signed agent install and update without repeated questions? | The disk image, downloaded in a browser, opens after one Open Anyway on macOS 14, 15 and 26; an update signed with the same certificate keeps folder access and needs no new approval; Keychain prompts after an update observed, which decides where secrets live (NFR-7) |

**If S1 is a no-go:** v1 ships with the plugin as the only extractor. Versions captured while InDesign is closed stay "text pending" until the plugin extracts them at the next idle period. `bookworm diff` then accepts only `.idml` inputs, and the converter continues as a separate track.

---

## Appendix A — InDesign file formats

| Extension | What it is | Format | How BookWorm reads it |
|---|---|---|---|
| `.indd` | Document | Proprietary binary, undocumented; embeds an XMP metadata packet | Stored as chunks; text from the plugin's IDML and page map, or the converter; XMP read directly |
| `.indt` | Template; opens as an untitled copy | Same as `.indd` | Same as `.indd` |
| `.indb` | Book: ordered chapters, page numbering, style source | Proprietary binary | The plugin reads the book through InDesign; the converter writes a book manifest |
| `.idml` | InDesign Markup Language: ZIP of XML (designmap, Stories, Spreads, Resources), without composition | Documented by Adobe | Source of the text model |
| `.idlk` | Lock file while a document is open | — | Ignored as a file; signals "open in InDesign" |
