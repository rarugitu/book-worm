//! The history store through its public API: snapshots, chunks, text,
//! summaries, restore, labels, text revisions and pushes. Every test
//! makes its own data and repositories in temporary folders.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bookworm_core::{ExtractorKind, TextModel};
use bookworm_store::{
    ChangeKind, ChunkConfig, FileId, FileInput, FileKind, Label, ProjectInfo, ProjectRepo, SnapshotId, SnapshotOptions,
    StoreError, TEXT_PENDING, TextComparison, TextStatus, Trigger, sha256_hex,
};
use git2::{ObjectType, Oid, Repository};
use serde_json::json;
use tempfile::TempDir;

/// Deterministic pseudo-random bytes (SplitMix64).
fn noise(len: usize, mut seed: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        out.extend_from_slice(&(z ^ (z >> 31)).to_le_bytes());
    }
    out.truncate(len);
    out
}

/// Small chunks, so that test files of a few hundred KiB make many.
fn small_chunks() -> ChunkConfig {
    ChunkConfig::new(1024, 4096, 16_384).expect("valid sizes")
}

fn new_repo(dir: &TempDir) -> ProjectRepo {
    ProjectRepo::create(dir.path().join("history"), small_chunks()).expect("a new history")
}

/// 08:00 UTC on 2026-12-01 plus `day` days.
fn day(day: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_796_112_000 + day * 86_400)
}

fn options(at: u64) -> SnapshotOptions {
    SnapshotOptions::new(
        ProjectInfo::new("Test book", "/Books/Test"),
        Trigger::Daily,
        "0.1.0-test",
    )
    .at(day(at))
}

/// A text model built through serde, as the store itself does, so that
/// the test does not depend on the core structs' fields.
fn model(kind: &str, stories: &[(&str, &[&str])]) -> TextModel {
    let stories: Vec<serde_json::Value> = stories
        .iter()
        .map(|(id, paragraphs)| {
            let paragraphs: Vec<serde_json::Value> = paragraphs
                .iter()
                .enumerate()
                .map(|(i, text)| json!({ "text": text, "source_index": i }))
                .collect();
            json!({ "id": id, "paragraphs": paragraphs })
        })
        .collect();
    serde_json::from_value(json!({ "extractor": { "kind": kind, "version": "1.0" }, "stories": stories }))
        .expect("a text model")
}

fn id(name: &str) -> FileId {
    FileId::new(name).expect("a file ID")
}

fn input<'a>(name: &str, bytes: &'a [u8]) -> FileInput<'a> {
    FileInput::new(id(name), format!("{name}.indd"), FileKind::Document, bytes)
}

fn restore_bytes(repo: &ProjectRepo, snapshot: &SnapshotId, file: &FileId, dir: &Path) -> Vec<u8> {
    let target = dir.join(format!("{snapshot}-{file}.indd"));
    let restored = repo.restore_file(snapshot, file, &target).expect("a restore");
    let bytes = std::fs::read(&target).expect("restored bytes");
    assert_eq!(restored.sha256, sha256_hex(&bytes));
    std::fs::remove_file(&target).expect("cleanup");
    bytes
}

#[test]
fn every_version_restores_byte_identical() {
    let dir = TempDir::new().expect("temp dir");
    let repo = new_repo(&dir);
    let mut versions = vec![noise(200_000, 1)];
    for n in 1..4u64 {
        let mut next = versions.last().expect("a version").clone();
        let at = (n as usize * 37_000) % next.len();
        next.splice(at..at, noise(500, 100 + n));
        next.extend_from_slice(&noise(3000, 200 + n));
        versions.push(next);
    }
    let template = noise(50_000, 9);
    let mut ids = Vec::new();
    for (n, bytes) in versions.iter().enumerate() {
        let mut snapshot = repo.begin_snapshot(options(n as u64)).expect("a writer");
        snapshot.add_file(input("chapter", bytes)).expect("chapter added");
        snapshot
            .add_file(FileInput::new(
                id("series"),
                "series.indt",
                FileKind::Template,
                &template,
            ))
            .expect("template added");
        ids.push(snapshot.commit().expect("a snapshot").info.id);
    }
    let restore = TempDir::new().expect("temp dir");
    for (n, snapshot) in ids.iter().enumerate() {
        assert_eq!(
            restore_bytes(&repo, snapshot, &id("chapter"), restore.path()),
            versions[n]
        );
        assert_eq!(restore_bytes(&repo, snapshot, &id("series"), restore.path()), template);
    }
    let report = repo.verify(true).expect("a check");
    assert!(report.is_ok(), "{:?}", report.problems);
    assert_eq!(report.snapshots, 4);
    assert!(report.unused_chunk_refs.is_empty());
}

#[test]
fn an_insertion_reuses_most_chunks() {
    let dir = TempDir::new().expect("temp dir");
    let repo = new_repo(&dir);
    let old = noise(300_000, 2);
    let mut new = old.clone();
    new.splice(150_000..150_000, noise(1000, 3));

    let mut first = repo.begin_snapshot(options(0)).expect("a writer");
    first.add_file(input("chapter", &old)).expect("added");
    let first = first.commit().expect("a snapshot");
    assert_eq!(first.stats.chunks_reused, 0);
    assert!(first.stats.chunks_new > 20, "{:?}", first.stats);

    let mut second = repo.begin_snapshot(options(1)).expect("a writer");
    second.add_file(input("chapter", &new)).expect("added");
    let second = second.commit().expect("a snapshot");
    assert_eq!(second.stats.files_changed, 1);
    assert!(second.stats.chunks_new <= 3, "{:?}", second.stats);
    assert!(
        second.stats.chunks_reused + 3 >= first.stats.chunks_new,
        "{:?}",
        second.stats
    );
    assert!(second.stats.bytes_new < 50_000, "{:?}", second.stats);
}

#[test]
fn an_unchanged_file_reuses_its_entry() {
    let dir = TempDir::new().expect("temp dir");
    let repo = new_repo(&dir);
    let chapter = noise(100_000, 4);
    let other = noise(80_000, 5);
    let text = model("plugin", &[("u1", &["Ala ma kota."])]);

    let mut first = repo.begin_snapshot(options(0)).expect("a writer");
    first
        .add_file(input("chapter", &chapter).with_text(&text))
        .expect("added");
    let mut with_xmp = input("other", &other);
    with_xmp.xmp_document_id = Some("xmp.did:1234".to_string());
    first.add_file(with_xmp).expect("added");
    let first = first.commit().expect("a snapshot");

    // Same bytes and no text: chunks and text are reused, not rebuilt.
    let mut second = repo.begin_snapshot(options(1)).expect("a writer");
    second.add_file(input("chapter", &chapter)).expect("added");
    second.keep_file(&id("other")).expect("kept");
    assert!(!second.has_changes().expect("a check"));
    let second = second.commit().expect("a snapshot");
    assert_eq!(second.stats.chunks_new, 0);
    assert_eq!(second.stats.files_unchanged, 2);

    let a = repo.files(&first.info.id).expect("files");
    let b = repo.files(&second.info.id).expect("files");
    assert_eq!(a, b, "same records");
    assert_eq!(b[1].1.xmp_document_id.as_deref(), Some("xmp.did:1234"));
    assert_eq!(
        repo.text(&second.info.id, &id("chapter")).expect("text"),
        Some(text.clone())
    );
    assert_eq!(
        repo.chunk_list(&first.info.id, &id("chapter")).expect("chunks"),
        repo.chunk_list(&second.info.id, &id("chapter")).expect("chunks")
    );
    let summary = repo.summary(&second.info.id).expect("a summary");
    assert_eq!(summary.files_unchanged, 2);
    assert!(summary.files.iter().all(|f| f.change == ChangeKind::Unchanged));

    // Keeping a file the previous snapshot does not have is an error.
    let mut third = repo.begin_snapshot(options(2)).expect("a writer");
    assert!(matches!(
        third.keep_file(&id("missing")),
        Err(StoreError::NotInPrevious(_))
    ));
}

#[test]
fn records_keep_modification_times() {
    let dir = TempDir::new().expect("temp dir");
    let repo = new_repo(&dir);
    let chapter = noise(40_000, 7);
    let other = noise(40_000, 8);
    let text = model("converter", &[("u1", &["Ala ma kota."])]);

    let mut first = repo.begin_snapshot(options(0)).expect("a writer");
    first
        .add_file(input("chapter", &chapter).with_text(&text).with_modified_ns(1_000))
        .expect("added");
    first.add_file(input("other", &other)).expect("added");
    let first = first.commit().expect("a snapshot").info;
    assert_eq!(
        repo.file(&first.id, &id("chapter")).expect("meta").modified_ns,
        Some(1_000)
    );
    assert_eq!(repo.file(&first.id, &id("other")).expect("meta").modified_ns, None);

    // A touched file keeps its bytes and text and takes the new time; a
    // kept file keeps its record as it was.
    let mut second = repo.begin_snapshot(options(1)).expect("a writer");
    second.keep_touched_file(&id("chapter"), 2_000).expect("kept");
    second.keep_file(&id("other")).expect("kept");
    assert!(!second.has_changes().expect("a check"));
    let second = second.commit().expect("a snapshot");
    assert_eq!(second.stats.chunks_new, 0);
    assert_eq!(second.stats.files_unchanged, 2);
    let meta = repo.file(&second.info.id, &id("chapter")).expect("meta");
    assert_eq!(meta.modified_ns, Some(2_000));
    assert_eq!(meta.sha256, sha256_hex(&chapter));
    assert_eq!(repo.text(&second.info.id, &id("chapter")).expect("text"), Some(text));
    assert_eq!(
        repo.chunk_list(&first.id, &id("chapter")).expect("chunks"),
        repo.chunk_list(&second.info.id, &id("chapter")).expect("chunks")
    );
    assert_eq!(
        repo.file(&second.info.id, &id("other")).expect("meta").modified_ns,
        None
    );

    // The same time again reuses the record untouched.
    let mut third = repo.begin_snapshot(options(2)).expect("a writer");
    third.keep_touched_file(&id("chapter"), 2_000).expect("kept");
    third.keep_file(&id("other")).expect("kept");
    let third = third.commit().expect("a snapshot").info;
    assert_eq!(
        repo.files(&second.info.id).expect("files"),
        repo.files(&third.id).expect("files")
    );
}

#[test]
fn no_file_is_stored_as_one_whole_blob() {
    let dir = TempDir::new().expect("temp dir");
    let repo = new_repo(&dir);
    let big = noise(120_000, 6);
    let small = noise(700, 7);
    let mut snapshot = repo.begin_snapshot(options(0)).expect("a writer");
    snapshot.add_file(input("big", &big)).expect("added");
    snapshot
        .add_file(FileInput::new(id("book"), "book.indb", FileKind::Book, &small))
        .expect("added");
    let snapshot = snapshot.commit().expect("a snapshot").info.id;

    let git = Repository::open_bare(repo.path()).expect("the repository");
    for (file, bytes) in [("big", &big), ("book", &small)] {
        let list = repo.chunk_list(&snapshot, &id(file)).expect("chunks");
        assert!(list.chunks.len() >= 2, "{file}: {} chunks", list.chunks.len());
        assert_eq!(list.size, bytes.len() as u64);
        let whole = Oid::hash_object(ObjectType::Blob, bytes).expect("an ID");
        assert!(git.find_blob(whole).is_err(), "{file} is stored whole");
        for chunk in &list.chunks {
            assert!(chunk.size <= u64::from(small_chunks().max));
        }
    }
}

#[test]
fn text_round_trips_with_pages_and_odd_story_ids() {
    let dir = TempDir::new().expect("temp dir");
    let repo = new_repo(&dir);
    let text: TextModel = serde_json::from_value(json!({
        "extractor": { "kind": "plugin", "version": "21.2" },
        "stories": [
            { "id": "u1a2", "first_page": "3", "paragraphs": [
                { "text": "Rozdział pierwszy", "source_index": 0, "page": "3" },
                { "text": "Pociąg przyjechał „na czas”.", "source_index": 1, "page": "3" },
                { "text": "Przypis.", "source_index": 1, "page": "4", "kind": "footnote" },
                { "text": "Komórka", "source_index": 2, "kind": "table_cell" }
            ]},
            { "id": "../weird id", "paragraphs": [ { "text": "Odd.", "source_index": 0 } ] },
            { "id": "u1a2", "paragraphs": [ { "text": "Same ID again.", "source_index": 0 } ] },
            { "id": "empty", "paragraphs": [] }
        ]
    }))
    .expect("a text model");
    let bytes = noise(10_000, 8);
    let mut snapshot = repo.begin_snapshot(options(0)).expect("a writer");
    snapshot
        .add_file(input("chapter", &bytes).with_text(&text))
        .expect("added");
    let snapshot = snapshot.commit().expect("a snapshot").info;

    assert_eq!(repo.text(&snapshot.id, &id("chapter")).expect("text"), Some(text));
    let meta = repo.file(&snapshot.id, &id("chapter")).expect("meta");
    assert_eq!(meta.text, TextStatus::Extracted);
    assert_eq!(meta.extractor.map(|e| e.kind), Some(ExtractorKind::Plugin));

    // The text is stored as readable files, one paragraph per line.
    let git = Repository::open_bare(repo.path()).expect("the repository");
    let tree = git
        .find_commit(Oid::from_str(&snapshot.commit).expect("an ID"))
        .and_then(|c| c.tree())
        .expect("a tree");
    let story = tree
        .get_path(Path::new("files/chapter/text/u1a2.txt"))
        .expect("a story file");
    let content = git.find_blob(story.id()).expect("a blob");
    assert_eq!(
        std::str::from_utf8(content.content()).expect("UTF-8"),
        "Rozdział pierwszy\nPociąg przyjechał „na czas”.\nPrzypis.\nKomórka\n"
    );
    assert!(tree.get_path(Path::new("files/chapter/text/order.json")).is_ok());
}

#[test]
fn a_file_without_text_is_marked_text_pending() {
    let dir = TempDir::new().expect("temp dir");
    let repo = new_repo(&dir);
    let bytes = noise(20_000, 10);
    let text = model("converter", &[("u1", &["Jeden."])]);
    let mut snapshot = repo.begin_snapshot(options(0)).expect("a writer");
    snapshot.add_file(input("pending", &bytes)).expect("added");
    snapshot
        .add_file(input("read", &bytes[..10_000]).with_text(&text))
        .expect("added");
    let snapshot = snapshot.commit().expect("a snapshot").info;

    let meta = repo.file(&snapshot.id, &id("pending")).expect("meta");
    assert_eq!(meta.text, TextStatus::Pending);
    assert_eq!(meta.extractor, None);
    assert_eq!(repo.text(&snapshot.id, &id("pending")).expect("text"), None);
    assert_eq!(
        snapshot.extractors,
        vec![
            (id("pending"), TEXT_PENDING.to_string()),
            (id("read"), "converter 1.0".to_string())
        ]
    );
    let summary = repo.summary(&snapshot.id).expect("a summary");
    assert_eq!(summary.files[0].text, Some(TextComparison::Pending));
    assert_eq!(summary.files[1].text, Some(TextComparison::Compared));
    // A new file's words all count as inserted.
    assert_eq!(
        summary.files[1].summary.as_ref().expect("a summary")["words_inserted"],
        1
    );
}

#[test]
fn the_summary_counts_changes_since_the_previous_snapshot() {
    let dir = TempDir::new().expect("temp dir");
    let repo = new_repo(&dir);
    let v1 = model("plugin", &[("u1", &["Ala ma kota.", "Pies śpi."])]);
    let v2 = model("plugin", &[("u1", &["Ala ma czarnego kota.", "Pies śpi."])]);
    let gone = model("plugin", &[("u9", &["Trzy krótkie słowa."])]);
    let converter = model("converter", &[("u5", &["Inny tekst."])]);
    let (a1, a2, b, c) = (
        noise(30_000, 11),
        noise(30_000, 12),
        noise(30_000, 13),
        noise(30_000, 14),
    );

    let mut first = repo.begin_snapshot(options(0)).expect("a writer");
    first.add_file(input("chapter", &a1).with_text(&v1)).expect("added");
    first.add_file(input("gone", &b).with_text(&gone)).expect("added");
    first.add_file(input("mixed", &c).with_text(&v1)).expect("added");
    let first = first.commit().expect("a snapshot").info;

    let mut second = repo.begin_snapshot(options(1)).expect("a writer");
    second.add_file(input("chapter", &a2).with_text(&v2)).expect("added");
    let c2 = noise(30_000, 15);
    second
        .add_file(input("mixed", &c2).with_text(&converter))
        .expect("added");
    assert!(second.has_changes().expect("a check"));
    let second = second.commit().expect("a snapshot");
    assert_eq!(second.stats.files_removed, 1);

    let summary = repo.summary(&second.info.id).expect("a summary");
    assert_eq!(summary.previous.as_ref(), Some(&first.id));
    assert_eq!(
        (
            summary.files_added,
            summary.files_changed,
            summary.files_unchanged,
            summary.files_removed
        ),
        (0, 2, 0, 1)
    );
    let chapter = &summary.files[0];
    assert_eq!(chapter.change, ChangeKind::Changed);
    assert_eq!(chapter.text, Some(TextComparison::Compared));
    let counts = chapter.summary.as_ref().expect("a text summary");
    assert_eq!(counts["paragraphs_modified"], 1);
    assert_eq!(counts["words_inserted"], 1);
    assert_eq!(summary.files[1].text, Some(TextComparison::DifferentExtractors));
    assert_eq!(summary.files[1].summary, None);
    let removed = &summary.files[2];
    assert_eq!(
        (removed.change, removed.path.as_str()),
        (ChangeKind::Removed, "gone.indd")
    );
    assert_eq!(removed.summary.as_ref().expect("a text summary")["words_deleted"], 3);
    assert_eq!(summary.text["words_inserted"], 1);
    assert_eq!(summary.text["words_deleted"], 3);

    let project = repo.project(&second.info.id).expect("project.json");
    assert_eq!(project.name, "Test book");
    let paths: Vec<&str> = project.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["chapter.indd", "mixed.indd"]);
}

#[test]
fn restore_never_overwrites_and_checks_the_bytes() {
    let dir = TempDir::new().expect("temp dir");
    let repo = new_repo(&dir);
    let bytes = noise(40_000, 16);
    let mut snapshot = repo.begin_snapshot(options(0)).expect("a writer");
    snapshot.add_file(input("chapter", &bytes)).expect("added");
    let snapshot = snapshot.commit().expect("a snapshot").info.id;

    let out = TempDir::new().expect("temp dir");
    let existing = out.path().join("chapter.indd");
    std::fs::write(&existing, b"the owner's file").expect("a file");
    assert!(matches!(
        repo.restore_file(&snapshot, &id("chapter"), &existing),
        Err(StoreError::TargetExists(_))
    ));
    assert_eq!(std::fs::read(&existing).expect("bytes"), b"the owner's file");

    let nested = out.path().join("restored/2026-12-01/chapter.indd");
    let restored = repo
        .restore_file(&snapshot, &id("chapter"), &nested)
        .expect("a restore");
    assert_eq!(restored.size, bytes.len() as u64);
    assert_eq!(std::fs::read(&nested).expect("bytes"), bytes);

    assert!(matches!(
        repo.restore_file(&snapshot, &id("nothing"), &out.path().join("x")),
        Err(StoreError::NoFile { .. })
    ));
    let unknown = SnapshotId::new("19990101T000000Z-000000").expect("an ID");
    assert!(matches!(
        repo.restore_file(&unknown, &id("chapter"), &out.path().join("y")),
        Err(StoreError::NoSnapshot(_))
    ));
}

#[test]
fn a_damaged_chunk_fails_the_restore_and_leaves_no_file() {
    let dir = TempDir::new().expect("temp dir");
    let repo = new_repo(&dir);
    let bytes = noise(40_000, 17);
    let mut snapshot = repo.begin_snapshot(options(0)).expect("a writer");
    snapshot.add_file(input("chapter", &bytes)).expect("added");
    let snapshot = snapshot.commit().expect("a snapshot").info.id;

    let chunk = &repo.chunk_list(&snapshot, &id("chapter")).expect("chunks").chunks[1].id;
    let object = repo.path().join("objects").join(&chunk[..2]).join(&chunk[2..]);
    let mut permissions = std::fs::metadata(&object).expect("a loose object").permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&object, permissions).expect("writable");
    std::fs::write(&object, b"not a git object").expect("damaged");

    let target = dir.path().join("restored.indd");
    assert!(repo.restore_file(&snapshot, &id("chapter"), &target).is_err());
    assert!(!target.exists(), "the partial copy is removed");
    let report = repo.verify(true).expect("a check");
    assert!(!report.is_ok());
}

#[test]
fn snapshots_form_a_linear_history_with_trailers() {
    let dir = TempDir::new().expect("temp dir");
    let repo = new_repo(&dir);
    assert!(repo.latest().expect("history").is_none());
    let triggers = [Trigger::Daily, Trigger::Request, Trigger::CatchUp];
    let mut ids = Vec::new();
    for (n, trigger) in triggers.iter().enumerate() {
        let bytes = noise(5_000, 20 + n as u64);
        let mut options = options(n as u64);
        options.trigger = *trigger;
        let mut snapshot = repo.begin_snapshot(options).expect("a writer");
        assert_eq!(snapshot.previous(), ids.last());
        snapshot.add_file(input("chapter", &bytes)).expect("added");
        ids.push(snapshot.commit().expect("a snapshot").info.id);
    }
    let history = repo.snapshots().expect("history");
    assert_eq!(history.iter().map(|s| s.id.clone()).collect::<Vec<_>>(), ids);
    assert_eq!(history.iter().map(|s| s.trigger).collect::<Vec<_>>(), triggers);
    assert!(history.iter().all(|s| s.agent_version == "0.1.0-test"));
    assert_eq!(history[1].time - history[0].time, 86_400);
    assert!(ids[0].as_str().starts_with("20261201T080000Z-"), "{}", ids[0]);
    assert_eq!(repo.latest().expect("history").map(|s| s.id), ids.last().cloned());
    assert_eq!(repo.snapshot(&ids[1]).expect("a snapshot").trigger, Trigger::Request);

    let git = Repository::open_bare(repo.path()).expect("the repository");
    let mut commit = git.head().and_then(|h| h.peel_to_commit()).expect("HEAD");
    let mut count = 1;
    while let Ok(parent) = commit.parent(0) {
        assert_eq!(commit.parent_count(), 1);
        commit = parent;
        count += 1;
    }
    assert_eq!(count, 3);
    let message = git
        .find_commit(Oid::from_str(&history[2].commit).expect("an ID"))
        .expect("a commit")
        .message()
        .expect("UTF-8")
        .to_string();
    assert!(message.contains("\nTrigger: catch-up\n"), "{message}");
    assert!(message.contains("\nExtractor: chapter text-pending\n"), "{message}");
    assert!(message.contains("\nAgent-Version: 0.1.0-test\n"), "{message}");
    for id in &ids {
        let chunks = git
            .refname_to_id(&format!("refs/bookworm/chunks/{id}"))
            .expect("a chunk ref");
        assert_eq!(git.find_commit(chunks).expect("a commit").parent_count(), 0);
    }
}

#[test]
fn a_snapshot_racing_another_is_refused() {
    let dir = TempDir::new().expect("temp dir");
    let repo = new_repo(&dir);
    let other = ProjectRepo::open(repo.path()).expect("a second handle");
    let (a, b) = (noise(9_000, 30), noise(9_000, 31));
    let mut first = repo.begin_snapshot(options(0)).expect("a writer");
    let mut second = other.begin_snapshot(options(0)).expect("a writer");
    first.add_file(input("chapter", &a)).expect("added");
    second.add_file(input("chapter", &b)).expect("added");
    let committed = first.commit().expect("a snapshot");
    assert!(matches!(second.commit(), Err(StoreError::Conflict)));
    let history = repo.snapshots().expect("history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].id, committed.info.id);
    assert!(repo.verify(true).expect("a check").is_ok());
}

#[test]
fn labels_can_change_and_keep_their_history() {
    let dir = TempDir::new().expect("temp dir");
    let repo = new_repo(&dir);
    let bytes = noise(5_000, 40);
    let mut snapshot = repo.begin_snapshot(options(0)).expect("a writer");
    snapshot.add_file(input("chapter", &bytes)).expect("added");
    let snapshot = snapshot.commit().expect("a snapshot").info.id;

    assert_eq!(repo.label(&snapshot).expect("labels"), None);
    let proof = Label {
        label: Some("Proof 1".to_string()),
        note: Some("Sent to the editor.".to_string()),
    };
    repo.set_label(&snapshot, &proof).expect("labelled");
    assert_eq!(repo.label(&snapshot).expect("labels"), Some(proof.clone()));
    repo.set_label(&snapshot, &proof).expect("unchanged");
    let renamed = Label {
        label: Some(" Proof 2 ".to_string()),
        note: Some(String::new()),
    };
    repo.set_label(&snapshot, &renamed).expect("relabelled");
    let expected = Label {
        label: Some("Proof 2".to_string()),
        note: None,
    };
    assert_eq!(repo.labels().expect("labels"), vec![(snapshot.clone(), expected)]);
    repo.set_label(&snapshot, &Label::default()).expect("cleared");
    assert_eq!(repo.label(&snapshot).expect("labels"), None);

    // Three edits, three commits; the first label is still in the history.
    let git = Repository::open_bare(repo.path()).expect("the repository");
    let tip = git.find_reference("refs/bookworm/labels").expect("the labels ref");
    let mut commit = tip.peel_to_commit().expect("a commit");
    let mut edits = 1;
    while let Ok(parent) = commit.parent(0) {
        commit = parent;
        edits += 1;
    }
    assert_eq!(edits, 3);
    let first_tree = commit.tree().expect("a tree");
    assert!(first_tree.get_name(&format!("{snapshot}.json")).is_some());

    let unknown = SnapshotId::new("19990101T000000Z-000000").expect("an ID");
    assert!(matches!(
        repo.set_label(&unknown, &proof),
        Err(StoreError::NoSnapshot(_))
    ));
}

#[test]
fn text_added_later_sits_beside_the_snapshot() {
    let dir = TempDir::new().expect("temp dir");
    let repo = new_repo(&dir);
    let (v1, v2) = (noise(20_000, 50), noise(20_000, 51));
    let mut first = repo.begin_snapshot(options(0)).expect("a writer");
    first.add_file(input("chapter", &v1)).expect("added");
    let first = first.commit().expect("a snapshot").info;
    let commit_before = repo.snapshot(&first.id).expect("a snapshot").commit;

    let late = model("converter", &[("u1", &["Ala ma kota."])]);
    repo.add_text_revision(&first.id, &id("chapter"), &late)
        .expect("a revision");
    assert!(matches!(
        repo.add_text_revision(&first.id, &id("chapter"), &late),
        Err(StoreError::RevisionExists { .. })
    ));
    let plugin = model("plugin", &[("u1", &["Ala ma kota!"])]);
    repo.add_text_revision(&first.id, &id("chapter"), &plugin)
        .expect("a revision");

    assert_eq!(repo.snapshot(&first.id).expect("a snapshot").commit, commit_before);
    assert_eq!(repo.captured_text(&first.id, &id("chapter")).expect("text"), None);
    assert_eq!(
        repo.text(&first.id, &id("chapter")).expect("text"),
        Some(plugin.clone())
    );
    assert_eq!(
        repo.text_from(&first.id, &id("chapter"), ExtractorKind::Converter)
            .expect("text"),
        Some(late)
    );
    let kinds: Vec<ExtractorKind> = repo
        .text_revisions(&first.id, &id("chapter"))
        .expect("revisions")
        .into_iter()
        .map(|e| e.kind)
        .collect();
    assert_eq!(kinds, [ExtractorKind::Plugin, ExtractorKind::Converter]);

    // The next snapshot compares against the late plugin text.
    let new_text = model("plugin", &[("u1", &["Ala ma psa!"])]);
    let mut second = repo.begin_snapshot(options(1)).expect("a writer");
    second
        .add_file(input("chapter", &v2).with_text(&new_text))
        .expect("added");
    let second = second.commit().expect("a snapshot").info;
    let summary = repo.summary(&second.id).expect("a summary");
    assert_eq!(summary.files[0].text, Some(TextComparison::Compared));
    assert_eq!(summary.files[0].summary.as_ref().expect("counts")["words_inserted"], 1);

    // A captured text cannot be replaced by a revision of the same kind.
    assert!(matches!(
        repo.add_text_revision(&second.id, &id("chapter"), &new_text),
        Err(StoreError::RevisionExists { .. })
    ));
    assert!(repo.verify(false).expect("a check").is_ok());
}

/// The refs of a repository, by name.
fn refs(path: &Path) -> Vec<(String, Oid)> {
    let git = Repository::open_bare(path).expect("a repository");
    let mut refs: Vec<(String, Oid)> = git
        .references()
        .expect("refs")
        .filter_map(|r| {
            let r = r.ok()?;
            Some((r.name().ok()?.to_string(), r.target()?))
        })
        .collect();
    refs.sort();
    refs
}

#[test]
fn pushes_are_atomic_and_never_force() {
    let dir = TempDir::new().expect("temp dir");
    let repo = new_repo(&dir);
    let remote = dir.path().join("remote.git");
    Repository::init_bare(&remote).expect("a bare remote");
    let remote_url = remote.to_str().expect("a UTF-8 path");
    repo.push(remote_url).expect("nothing to push is fine");

    let bytes = noise(30_000, 60);
    let mut first = repo.begin_snapshot(options(0)).expect("a writer");
    first.add_file(input("chapter", &bytes)).expect("added");
    let first = first.commit().expect("a snapshot").info;
    repo.set_label(
        &first.id,
        &Label {
            label: Some("v1".to_string()),
            note: None,
        },
    )
    .expect("labelled");
    repo.push(remote_url).expect("a push");
    assert_eq!(refs(&remote), refs(repo.path()));

    let mut second = repo.begin_snapshot(options(1)).expect("a writer");
    second.add_file(input("chapter", &noise(30_000, 61))).expect("added");
    second.commit().expect("a snapshot");
    repo.push(remote_url).expect("a push");
    assert_eq!(refs(&remote), refs(repo.path()));
    let pushed = ProjectRepo::open(&remote);
    assert!(pushed.is_err(), "the remote is a plain repository, not a store");

    // Another history cannot replace this one, and nothing of it lands.
    let elsewhere = TempDir::new().expect("temp dir");
    let intruder = ProjectRepo::create(elsewhere.path().join("h"), small_chunks()).expect("a history");
    let mut other = intruder.begin_snapshot(options(2)).expect("a writer");
    other.add_file(input("chapter", &noise(30_000, 62))).expect("added");
    let other = other.commit().expect("a snapshot").info;
    let before = refs(&remote);
    let error = intruder.push(remote_url).expect_err("a rejected push");
    assert!(matches!(error, StoreError::Push { .. }), "{error}");
    assert_eq!(refs(&remote), before);
    assert!(!before.iter().any(|(name, _)| name.contains(other.id.as_str())));

    assert!(matches!(repo.push("--upload-pack=x"), Err(StoreError::Push { .. })));
}

#[test]
fn bad_input_is_an_error() {
    let dir = TempDir::new().expect("temp dir");
    let repo = new_repo(&dir);
    let bytes = noise(5_000, 70);
    let mut snapshot = repo.begin_snapshot(options(0)).expect("a writer");
    snapshot.add_file(input("chapter", &bytes)).expect("added");
    assert!(matches!(
        snapshot.add_file(input("chapter", &bytes)),
        Err(StoreError::DuplicateFile(_))
    ));
    assert!(matches!(
        snapshot.add_file(FileInput::new(id("copy"), "chapter.indd", FileKind::Document, &bytes)),
        Err(StoreError::DuplicatePath(_))
    ));
    assert!(matches!(
        snapshot.add_file(FileInput::new(id("bad"), "a\nb.indd", FileKind::Document, &bytes)),
        Err(StoreError::BadPath(_))
    ));
    snapshot.commit().expect("the good file is recorded");

    assert!(matches!(
        ProjectRepo::create(dir.path(), small_chunks()),
        Err(StoreError::NotEmpty(_))
    ));
    let plain = dir.path().join("plain.git");
    Repository::init_bare(&plain).expect("a plain repository");
    assert!(matches!(ProjectRepo::open(&plain), Err(StoreError::NotAStore(_))));
    assert!(matches!(
        ProjectRepo::open(dir.path().join("nowhere")),
        Err(StoreError::NotAStore(_))
    ));
    assert!(matches!(
        ProjectRepo::create(dir.path().join("odd"), ChunkConfig { min: 1, avg: 2, max: 3 }),
        Err(StoreError::BadChunkConfig(_))
    ));
    let early = SnapshotOptions::new(ProjectInfo::new("x", "/x"), Trigger::Request, "0")
        .at(UNIX_EPOCH - Duration::from_secs(5));
    assert!(matches!(repo.begin_snapshot(early), Err(StoreError::BadTime)));
}

#[test]
fn a_reopened_history_keeps_its_chunk_sizes() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("history");
    let created = ProjectRepo::create(&path, small_chunks()).expect("a history");
    drop(created);
    let opened = ProjectRepo::open(&path).expect("opened");
    assert_eq!(opened.chunking(), small_chunks());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).expect("metadata").permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "only the owner reads the history");
    }
}
