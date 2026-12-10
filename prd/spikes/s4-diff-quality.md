# Spike S4 — diff quality

**Question** ([PRD §16](../PRD.md#16-milestones-and-feasibility-spikes)): does the diff match what a proofreader sees?

**Exit criterion:** at least 98% precision and recall on annotated pairs, and no changes from reflow alone.

**Status:** the tool is done, and the synthetic suite passes at 100%. Real annotated pairs are still needed.

## How it is measured

A pair is a folder holding:

- `old.idml` (or `.indd`, `.indt`);
- `new.idml` (or `.indd`, `.indt`);
- `expected.json`, which lists the words a careful proofreader would mark.

```json
{
  "inserted": ["stację", "kręta"],
  "deleted": ["stacje", "niemal"],
  "moved": 0,
  "split": 0,
  "joined": 0,
  "note": "typo fixed, word inserted, word deleted"
}
```

The tool compares the words the diff reports inserted and deleted with that list, counting repeats (multisets):

- **Precision** is the share of reported words that the annotation expects.
- **Recall** is the share of expected words that the diff reports.

Moves, splits and joins carry no word changes when the text is unchanged, so they are checked as counts.

```sh
bookworm check-diff pairs/ --json s4.json > s4.md
bookworm check-diff --synthetic --write /tmp/s4-pairs   # also writes each pair and its report
```

CI runs the synthetic suite on every push. It fails if any pair falls below the target.

## Run 1 — 2026-12-09, synthetic suite

The suite has 17 scenarios on a generated chapter:

- a Polish body story of six paragraphs, with a footnote in paragraph 4;
- an English sidebar;
- a caption;
- a running head on the parent page.

Each scenario edits one copy and annotates the edit.

**Result:** 17 of 17 pairs pass. Precision and recall are both 100.0%: 71 word changes were expected, 71 reported and 71 matched.

| Pair | Edit | Expected | Reported | Result |
|---|---|---:|---:|---|
| 01-typo | misspelt word corrected | 2 | 2 | pass |
| 02-word-inserted | word inserted | 1 | 1 | pass |
| 03-word-deleted | word deleted | 1 | 1 | pass |
| 04-sentence-added | sentence added | 3 | 3 | pass |
| 05-sentence-rewritten | half a sentence rewritten | 8 | 8 | pass |
| 06-paragraph-moved | paragraph moved | 0 | 0 | pass (1 move) |
| 07-paragraph-split | paragraph split in two | 0 | 0 | pass (1 split) |
| 08-paragraphs-joined | two paragraphs joined | 0 | 0 | pass (1 join) |
| 09-footnote-edited | word changed in a footnote | 2 | 2 | pass |
| 10-sidebar-added | English sidebar added | 17 | 17 | pass |
| 11-caption-removed | caption removed | 9 | 9 | pass |
| 12-english-revision | English sentence revised | 6 | 6 | pass |
| 13-punctuation-only | comma to semicolon, comma to dash | 0 | 0 | pass: shown, and hidden with `--ignore-punctuation` |
| 14-tracked-change | word replaced with Track Changes on | 2 | 2 | pass |
| 15-story-recreated | text moved to a new frame (new story ID) and edited | 5 | 5 | pass |
| 16-reflow-only | frames, threads, soft hyphens, no-break spaces, style ranges, parent page | 0 | 0 | pass: no changes reported |
| 17-many-edits | edits 01, 02, 03, 04, 09 and 12 together | 15 | 15 | pass |

Part of the report for pair 17:

> ## “Rozdział pierwszy” (story u\_body, starts on page 1)
>
> _Paragraph 2 · changed_
>
> Pociąg przyjechał na ~~stacje~~ **stację** w Zakopanem tuż po zmroku, a peron był ~~niemal~~ pusty.
>
> _Paragraph 4 · changed_
>
> Nikt na nią nie czekał. Wiatr niósł zapach żywicy i dymu z pobliskich domów. **Zrobiło się zimno.**
>
> _Footnote in paragraph 4 · changed_
>
> Schronisko ~~istnieje~~ **działa** do dziś, choć pod inną nazwą.

And for pair 07, a split:

> _Paragraph 4 · split into 2 paragraphs_
>
> Nikt na nią nie czekał. **¶** Wiatr niósł zapach żywicy i dymu z pobliskich domów.

## What this proves, and what it doesn't

- The synthetic chapter was written along with the diff engine. Passing it shows that the engine does what it was designed to do, and it guards against regressions. It does not show agreement with proofreaders on real books. The exit criterion needs real pairs.
- Real pairs come from successive versions of real chapters (S0), annotated by hand. A cheaper source to try: a document edited with InDesign's Track Changes. Exporting it with all changes accepted, then with all changes rejected, gives both sides of a pair, and InDesign's own list of changes is the annotation.
- Known limits of the current engine, to watch on real pairs:
  - Moves are found only for identical paragraphs of at least 3 words; a moved and edited paragraph shows as deleted and inserted.
  - A paragraph split into more than about four parts may show as changed, not split.
  - Changes are classed as wording or punctuation (DF-13), but not as whitespace: canonical text collapses whitespace, so whitespace-only changes are always hidden.
  - Sentence counts (DF-7) use Unicode sentence boundaries, with fixes for a few abbreviations, ellipses and dialogue dashes. Some cases still split in the wrong place, such as "W 1990 r. Polska" and "godz. 12.30".

## Run 2 — 2026-12-09, synthetic suite with sentences and classes

The engine now counts sentences (DF-7) and classes changes as wording or punctuation (DF-13), and the suite checks both. The word results are unchanged: 17 of 17 pairs pass, and precision and recall are both 100.0% on 71 word changes. Pair 13 now reads:

> _Paragraph 2 · punctuation changed_
>
> Pociąg przyjechał na stację w Zakopanem tuż po ~~zmroku,~~ **zmroku;** a peron był niemal pusty.

Pair 17's summary gains a line: "Sentences: 1 inserted, 0 deleted, 4 changed".
