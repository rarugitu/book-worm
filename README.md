# BookWorm

Version history and text diffs for Adobe InDesign books.

BookWorm keeps every version of a book's InDesign files and shows what changed in the text between any two versions, the way a proofreader reads it: insertions in bold, deletions struck through, with page numbers. Reflowed pages, moved frames and formatting changes don't show up as edits.

**Status: early development.** Nothing here is ready to use yet. The requirements are in [prd/PRD.md](prd/PRD.md). The implementation plan and what works so far are in [prd/plan.md](prd/plan.md).

## How it will work

- **Agent.** A macOS menu-bar app. It takes a snapshot of each book every day (08:00 by default) and whenever you ask. It stores every version in a git history it manages, and pushes that history to a remote. It never changes your files.
- **InDesign plugin.** Exports the text (IDML) and a page map from a copy of each version. It runs in the background, with no dialogs.
- **Converter.** Reads `.indd` and `.indt` files without InDesign, on macOS and Linux. It is built on [`indd-utils`](https://github.com/storytold/indd-utils).
- **Compare.** Writes a Markdown report and a JSON file. The same comparison runs from the command line: `bookworm diff`.

A server with sign-in, web diffs and review comments is planned for v2.

## Repository layout

| Path | What it holds |
|---|---|
| `crates/bookworm-core` | The text model, canonical text, the diff engine, Markdown and JSON reports, page maps |
| `crates/bookworm-idml` | Reads IDML: stories in reading order, footnotes, tables, master pages |
| `crates/bookworm-convert` | Converts `.indd` and `.indt` to IDML with `indd-utils` |
| `crates/bookworm-xmp` | Reads the XMP metadata of InDesign files: IDs, dates, version, linked files |
| `crates/bookworm-project` | Finds a project's files, keeps its settings, detects changes and stages copies |
| `crates/bookworm-store` | Keeps each project's history: snapshots in git, files as deduplicated chunks, exact restore |
| `crates/bookworm-link` | The agent's side of the link to the InDesign plugin |
| `crates/bookworm-engine` | Projects, snapshots, the daily schedule, compare and restore |
| `crates/bookworm-cli` | The `bookworm` command, including `bookworm engine`, which the app runs |
| `plugin/` | The InDesign UXP plugin, in JavaScript |
| `agent/` | The macOS menu-bar app, in Swift. It runs `bookworm engine` and shows its state |
| `prd/` | Requirements, research, the plan and spike results |

## Building and testing

You need:

- Rust 1.95 or later.
- Node.js 22 or later, for the plugin's tests.
- For the agent: macOS 14 or later, with Xcode 15 or later.

```sh
cargo test --workspace                  # Rust: every crate
node --test "plugin/test/*.test.js"     # plugin, with InDesign and UXP faked
swift test --package-path agent         # agent (macOS only)
cargo install --path crates/bookworm-cli
```

CI runs all of these on every push to `main` and `dev` and on every pull request: Linux for Rust and the plugin, macOS for Rust and the agent.

## The `bookworm` command

```sh
bookworm text chapter.indd                    # the text, story by story, in reading order
bookworm diff old.indd new.indd > changes.md  # what changed, as Markdown
bookworm diff old.idml new.idml --markdown changes.md --json changes.json
bookworm diff old.idml new.idml --ignore-punctuation
bookworm convert chapter.indd -o chapter.idml # IDML without InDesign
bookworm info chapter.indd                    # InDesign version, XMP IDs and dates, linked files
bookworm scan ~/Books/Novel                   # the files a project in this folder would track
bookworm engine                               # the engine the app runs: JSON lines on stdin and stdout
```

`bookworm engine` keeps its data in `~/Library/Application Support/BookWorm` on macOS, or in `--data-dir` or `BOOKWORM_DATA_DIR`. Its protocol is in [prd/engine-protocol.md](prd/engine-protocol.md).

`text` and `diff` read `.idml`, `.indd` and `.indt` files. Book files (`.indb`) are not supported yet. Three more commands run feasibility spikes: `check-converter` (S1), `check-storage` (S3) and `check-diff` (S4). See [prd/spikes/](prd/spikes/).

## Licence

Licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution you intentionally submit for inclusion in the work, as defined in the Apache-2.0 license, is dual licensed as above, without any additional terms or conditions.

BookWorm is not affiliated with or endorsed by Adobe. Adobe and InDesign are either registered trademarks or trademarks of Adobe in the United States and/or other countries.
