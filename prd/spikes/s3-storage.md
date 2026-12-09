# Spike S3 — storage

**Question** ([PRD §16](../PRD.md#16-milestones-and-feasibility-spikes)): how fast does history grow?

**Exit criterion:**

- the NFR-4 budget is set from the version sequences. The provisional target is that 30 daily snapshots of a book add at most twice the book's size;
- atomic push works on the chosen git server;
- every version restores byte-identical.

**Status:** the tool is done. On synthetic sequences, 30 daily snapshots add 0.41–0.65× a book's size, every atomic push succeeds, and every version restores byte-identical. Real version sequences (S0) and a push to the chosen git server are still needed.

## How history is stored

The `bookworm-store` crate keeps each project's history in one bare git repository (ST-1, ST-2):

- Each snapshot is one commit on `main`, in a linear history.
- A file's bytes are cut into chunks with FastCDC, 2020 version. By default a chunk is at least 16 KiB, 64 KiB on average and at most 256 KiB. The sizes are fixed for a repository when it is created. Each chunk is a git blob, so a chunk that recurs in another version or another file is stored once (ST-3).
- No `.indd`, `.indt` or `.indb` file is ever one whole blob (ST-4). A file small enough to be one chunk is cut in two.
- The snapshot's tree holds `project.json`, `summary.json` and, for each file, `meta.json`, `chunks.json` (its chunks in order, with their sizes) and its text (`text/<story>.txt` and `text/order.json`).
- A file whose SHA-256 has not changed keeps its previous entry. It is not cut into chunks again.
- The chunks a snapshot needs hang off `refs/bookworm/chunks/<snapshot-id>`. Objects are written first and refs last, that ref before `main`, so a crash mid-snapshot leaves the history as it was (NFR-5). Tests simulate a crash between the steps.

## How to run it

1. Put each book's saved versions in a folder of its own, one sub-folder per version. Versions are replayed in name order, so name them by date or number:

   ```
   versions/
     Book One/
       2026-11-02/
         Book One.indb
         Chapters/ch01.indd
         Chapters/ch02.indd
       2026-11-03/
         …
     Book Two/
       …
   ```

   Only `.indd`, `.indt`, `.indb` and `.idml` files count; an `.idml` file stands in for a document. Hidden files are skipped. A file is known by its path inside the version folder, so keep paths the same from one version to the next.

2. Run:

   ```sh
   bookworm check-storage versions/ --json s3.json > s3.md
   bookworm check-storage --synthetic --json s3.json > s3.md   # built-in sequences
   bookworm check-storage versions/ --chunks 8,32,128          # other chunk sizes, in KiB
   bookworm check-storage versions/ --keep s3-repos/           # keep the repositories
   ```

Each book gets a repository of its own, as each project will (PR-9). For each version, the tool:

- reads the text of documents, templates and IDML files with the same loader as `bookworm text`. A file it cannot read, and every `.indb`, is stored as "text pending" (FU-8);
- takes a snapshot, dated one day after the previous one;
- pushes it with `git push --atomic` to a bare repository beside the history (ST-6). Nothing leaves the machine;
- runs `git gc --quiet`, then measures the repository.

At the end, it restores every version of every file twice, from the history and from the pushed copy, and compares each with the SHA-256 of the input. It exits with 1 if a push or a restore fails, or if a book cannot be replayed. The storage target is reported, not enforced.

The tool needs `git` (on a Mac, the Xcode Command Line Tools). Without it, nothing is packed or pushed, and sizes are those of loose objects. It reads one version at a time into memory, whole.

The report's columns:

- **Written:** what the snapshot added on disk, as zlib-compressed loose objects. This is what the agent writes each day.
- **Pushed:** what the remote grew by. Git unpacks a push of fewer than 100 objects into loose objects and keeps a larger one as a pack.
- **Repository:** the history after `git gc`, which packs everything and stores similar objects as deltas. This is about how a git server keeps it.
- **Growth:** the change in Repository since the previous version.
- **30 snapshots ÷ book:** the average growth per snapshot after the first, times 30, over the size of the last version. This is NFR-4's measure.

## Run 1 — 2026-12-10, synthetic sequences

- **Setup:** `bookworm` from `wp-store` (commit `2b1dcd6`), release build, on Linux arm64 (10 cores, overlay file system) with git 2.47.3.
- **Sequences:** three books of 31 versions each: a first snapshot, then 30 daily ones. The bytes are pseudo-random from fixed seeds, so every run sees the same sequences. Random bytes do not compress.
  - `edits-in-place`: a 20 MiB `chapter-01.indd` in which 1–6 random 4 KiB pages are overwritten each day; a 4 MiB `series-template.indt` that never changes; and `notes.idml`, a small IDML file that gains a paragraph a day and changes a word every other day.
  - `insertions`: a 20 MiB `chapter-01.indd`. Each day, 1–3 runs of 1–33 KiB are inserted at random places, and on about half the days a run of 1–17 KiB is deleted. Everything after an edit shifts.
  - `appends`: a `chapter-01.indd` that starts at 10 MiB and grows by 1–5% a day at its end, to 27 MiB, and the same template as `edits-in-place`.
  - Each edit also rewrites a document's first 512 bytes, as a save rewrites its header.

**Result at the default chunk sizes:** 30 daily snapshots add 0.41–0.65× the book's size, against a target of 2×. All 93 pushes succeed. All 372 restores are byte-identical: 186 file versions, each restored from the history and from the remote.

| Book | Book size | After the first snapshot | After the last | 30 snapshots ÷ book | Pushes | Restores |
|---|---:|---:|---:|---:|---|---|
| edits-in-place | 24.0 MiB | 24.1 MiB | 35.3 MiB | 0.47× | 31 of 31 | 186 of 186 identical |
| insertions | 20.8 MiB | 20.1 MiB | 28.6 MiB | 0.41× | 31 of 31 | 62 of 62 identical |
| appends | 31.2 MiB | 14.1 MiB | 34.5 MiB | 0.65× | 31 of 31 | 124 of 124 identical |

A day after the first, on average (times are medians):

| Book | New chunks | New chunk bytes | Written | Pushed | Repository growth | Snapshot | Push | `git gc` |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| edits-in-place | 6.5 of 308 | 436 KiB | 453 KiB | 453 KiB | 382 KiB | 96 ms | 28 ms | 96 ms |
| insertions | 4.4 of 259 | 351 KiB | 366 KiB | 365 KiB | 290 KiB | 86 ms | 19 ms | 77 ms |
| appends | 9.6 of 279 | 736 KiB | 750 KiB | 750 KiB | 697 KiB | 83 ms | 36 ms | 81 ms |

The first snapshot of each book took 356–683 ms, and its push 307–539 ms.

Part of the report for `insertions`:

| Version | Chunks new | Chunks reused | New chunk bytes | Written | Pushed | Repository | Growth | Cumulative ÷ book | Snapshot | Push | `git gc` |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| v01 | 255 | 0 | 20.0 MiB | 20.0 MiB | 20.1 MiB | 20.1 MiB | 20.1 MiB | 0.000× | 649 ms | 468 ms | 462 ms |
| v02 | 4 | 251 | 347 KiB | 361 KiB | 361 KiB | 20.3 MiB | 272 KiB | 0.013× | 84 ms | 18 ms | 66 ms |
| v03 | 3 | 252 | 329 KiB | 343 KiB | 343 KiB | 20.7 MiB | 332 KiB | 0.029× | 85 ms | 18 ms | 65 ms |
| v04 | 4 | 251 | 321 KiB | 335 KiB | 335 KiB | 21.0 MiB | 324 KiB | 0.045× | 84 ms | 18 ms | 66 ms |
| … | | | | | | | | | | | |
| v31 | 9 | 258 | 777 KiB | 793 KiB | 793 KiB | 28.6 MiB | 659 KiB | 0.409× | 96 ms | 45 ms | 121 ms |

**Chunk sizes.** The same sequences, replayed with `--chunks`:

| Chunks, KiB | edits-in-place | insertions | appends | Chunk blobs, all books | Metadata a day | First snapshot | Daily snapshot |
|---|---:|---:|---:|---:|---:|---:|---:|
| 4 / 16 / 64 | 0.12× | 0.19× | 0.58× | 4,377 | 43–47 KiB | 650–1,246 ms | 92 ms |
| 8 / 32 / 128 | 0.24× | 0.31× | 0.60× | 2,393 | 25–27 KiB | 553–845 ms | 90 ms |
| 16 / 64 / 256, the default | 0.47× | 0.41× | 0.65× | 1,357 | 14–16 KiB | 356–683 ms | 90 ms |
| 32 / 128 / 512 | 0.79× | 0.61× | 0.68× | 857 | 8–11 KiB | 497–780 ms | 96 ms |

The book columns are 30 snapshots ÷ book. Metadata is what a daily snapshot writes besides its chunks: chunk lists, trees and records. Daily snapshot times are medians. Every run pushed 93 of 93 snapshots, and all 372 restores were byte-identical.

**What it shows:**

- Chunks dedupe as designed. A day's edits cost only the chunks they touch, 67–80 KiB each on average, whatever the size of the file: 2 to 17 new chunks a day, out of 190 to 410.
- Insertions that shift everything after them cost only the chunks around each edit: 4.4 new chunks a day, for 1–3 insertions and a deletion every other day.
- An unchanged file costs nothing. The shared template keeps its entry from the first snapshot.
- Each push sends only the new objects: Pushed equals Written.
- `git gc` stores 7–21% less than was written, as it keeps some objects, such as each day's chunk list, as deltas of earlier ones.
- Smaller chunks store less per edit but make more objects. Halving the sizes about halves the growth from edits in place (0.47× to 0.24× to 0.12×), and nearly doubles the chunk blobs and the metadata each snapshot writes. Appends cost the bytes appended at any size. Daily snapshot times hardly change.
- On this machine, a daily snapshot of a 20–30 MiB book takes under 140 ms and its push under 70 ms. A daily `git gc` takes 80–100 ms (median).

**What it does not show:**

- **How InDesign saves.** The synthetic edits are guesses, and they decide the result. If InDesign rewrites much of a file at each save, for instance by moving blocks, updating the preview or compacting on Save As, real growth is larger. S0's version sequences answer this: at least 3 books with at least 20 successive saved versions.
- **Compression.** Random bytes do not compress, so these sizes are close to raw. Real files compress somewhat.
- **The chosen git server.** The pushes went to a bare repository on the same disk. To try the server (ST-6 pushes over SSH), keep the repositories and push one by hand:

  ```sh
  bookworm check-storage versions/ --keep s3-repos/
  git --git-dir s3-repos/01-…/history push --atomic <server-url> \
    'refs/heads/main:refs/heads/main' 'refs/bookworm/*:refs/bookworm/*'
  ```

- **A Mac.** These times come from Linux. The agent runs on macOS, where syncing files to disk costs more.
- **Normalized IDML parts.** ST-2 puts them in each snapshot, but the store does not write them yet, so their growth is not measured.
- **Text extraction.** The synthetic documents are random bytes, so only `notes.idml` has text, and the Text column stays near zero. Real documents go through the converter, and the report times it.
- **Housekeeping.** The tool runs `git gc` after every snapshot, but the store does not pack on its own yet. Unpacked, a history is the sum of Written: here 4–8% larger than packed.

## Next

- Run on S0's version sequences, then set the NFR-4 budget and the chunk sizes.
- Push to the chosen git server from a kept repository.
- Time snapshots and pushes on a Mac.
- Decide when the agent packs its repository.
