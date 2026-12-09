# Spike S1 — converter

**Question** ([PRD §16](../PRD.md#16-milestones-and-feasibility-spikes)): can `.indd` files from InDesign 2024–2027 be read well enough for diffs?

**Exit criterion.** Starting from `indd-utils`:

- story IDs match InDesign's;
- the diff between plugin and converter text is empty for at least 99% of stories, InDesign 2027 files included;
- chapter order is read from `.indb`;
- converter time is within NFR-1.

Otherwise, a documented no-go.

**Status:** started. The tool works. The fidelity measurement waits for the corpus (S0).

## How to run it

1. Put each `.indd` or `.indt` file next to the IDML that InDesign exported from it, with the same name: `chapter-1.indd` and `chapter-1.idml`. Sub-folders are fine.
2. Run:

   ```sh
   bookworm check-converter corpus/ --json s1.json > s1.md
   ```

For each file, the command:

- converts it with the converter;
- reads the text;
- where InDesign's IDML is present, compares the two texts with the BookWorm diff. The "Word agreement" column is 1 − (words inserted + deleted) / (words on both sides).

The report lists every error and warning. Keep `corpus/` out of git; `.gitignore` already excludes it.

## Run 1 — 2026-12-09, public sample files

- **Setup:** `bookworm` from `dev` (commit `a14162a`), with `indd-utils` at `368a72e`, as a release build on Linux arm64.
- **Files:** the five InDesign files listed in `indd-utils`' fixture manifest. They are open-licensed (CC0, MIT and BSD-3-Clause; sources and licences are in that manifest). Each was downloaded and checked against its SHA-256. None comes with an InDesign IDML export.

| File | Size | Saved by | Result | Convert | Warnings | Stories | Paragraphs | Words |
|---|---:|---|---|---:|---:|---:|---:|---:|
| bootstrap3-template/bootstrap3-indesign-template.indd | 2.8 MiB | 9.2 | read | 15 ms | 0 | 81 | 99 | 151 |
| lizdenys-minizine/indesign-minizine-template.indd | 1.4 MiB | 20.3 | read | 3 ms | 0 | 3 | 17 | 594 |
| opf-neddy-flyer/Neddy\_Flyer\_HeatherRyan.indd | 1.4 MiB | 3.0 | read | 9 ms | 8 | 28 | 28 | 88 |
| scml-template/scml.indt | 1.1 MiB | 7.5 | read | 5 ms | 0 | 0 | 0 | 0 |
| xmp-toolkit-bluesquare/BlueSquare.indd | 740 KiB | 4.0 | read | 1 ms | 5 | 0 | 0 | 0 |

**What it shows:**

- All five files convert without an error, in 1–15 ms each. Their files were saved by InDesign versions 3.0 to 20.3.
- The text reads in a sensible order. The minizine lays its panels out as eight text frames on one page. Its body story runs through the threaded frames and comes out as one story, in order, followed by the back cover and the front cover.
- The flyer's 28 stories are seven texts, four times each, in separate frames. To see whether the sheet really shows four copies, compare with the PDF that comes with the sample.
- Two files have no text. `scml.indt` is a template whose two text frames are empty. `BlueSquare.indd` has one page with one rectangle and no text frames.
- The warnings concern graphics layers, object styles and preferences. Diffs don't use those.

**What it does not show yet:**

- **Fidelity.** No sample has InDesign's own IDML next to it, so the "Word agreement" column stays empty. This needs the corpus: real books, with IDML exported by InDesign.
- **Recent versions.** Only one file comes from InDesign 2024–2027 (version 20.3). Files from InDesign 2027 (22.x) are untested; `indd-utils` has not seen them either.
- **Speed on real books.** These files are small; NFR-1 needs chapter-sized files.
- **Books.** `.indb` files (CV-2) are not read yet.

## Next

1. Fill `corpus/` (S0): at least 10 real books, each with IDML exported by InDesign; files saved by InDesign 2024–2027, including 2027; several successive versions of at least 3 books.
2. Run the command above and add the results here as run 2.
3. Look at every story where word agreement is below 100%: is it a converter gap (report it upstream), a reader gap in `bookworm-idml`, or a difference that doesn't matter?
4. Add `.indb` reading for chapter order.
