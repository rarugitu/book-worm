//! A crash in the middle of a snapshot leaves the history consistent
//! (NFR-5). The crash is simulated at each step of the commit; what is on
//! disk afterwards is what a real crash at that point would leave, since
//! the writer keeps nothing outside the repository.

use std::time::{Duration, UNIX_EPOCH};

use tempfile::TempDir;

use crate::snapshot::{CRASH_AFTER, Step};
use crate::{ChunkConfig, FileId, FileInput, FileKind, ProjectInfo, ProjectRepo, SnapshotOptions, Trigger};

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

fn options(day: u64) -> SnapshotOptions {
    SnapshotOptions::new(ProjectInfo::new("Crash test", "/Books/Crash"), Trigger::Daily, "test")
        .at(UNIX_EPOCH + Duration::from_secs(1_796_112_000 + day * 86_400))
}

fn chapter() -> FileId {
    FileId::new("chapter").expect("an ID")
}

fn take(repo: &ProjectRepo, day: u64, bytes: &[u8]) -> crate::error::Result<crate::CommittedSnapshot> {
    let mut snapshot = repo.begin_snapshot(options(day))?;
    snapshot.add_file(FileInput::new(chapter(), "chapter.indd", FileKind::Document, bytes))?;
    snapshot.commit()
}

fn restores(repo: &ProjectRepo, id: &crate::SnapshotId, expected: &[u8]) -> bool {
    let mut out = Vec::new();
    repo.write_file(id, &chapter(), &mut out).is_ok() && out == expected
}

/// Runs one snapshot that crashes after `step`, then checks the history.
fn crash_after(step: Step) {
    let dir = TempDir::new().expect("temp dir");
    let repo = ProjectRepo::create(
        dir.path().join("h"),
        ChunkConfig::new(1024, 4096, 16_384).expect("sizes"),
    )
    .expect("a history");
    let v1 = noise(100_000, 1);
    let mut v2 = v1.clone();
    v2.splice(50_000..50_000, noise(3_000, 2));
    let first = take(&repo, 0, &v1).expect("the first snapshot").info;

    CRASH_AFTER.with(|c| c.set(Some(step)));
    let crashed = take(&repo, 1, &v2);
    CRASH_AFTER.with(|c| c.set(None));
    assert!(crashed.is_err(), "the crash point was reached");

    // The history is exactly what it was, and still sound.
    let history = repo.snapshots().expect("history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0], first);
    let report = repo.verify(true).expect("a check");
    assert!(report.is_ok(), "{step:?}: {:?}", report.problems);
    assert!(restores(&repo, &first.id, &v1));
    let leftover = report.unused_chunk_refs.len();
    assert_eq!(leftover, usize::from(step == Step::ChunkRefWritten), "{step:?}");

    // The next snapshot works and builds on the last good one.
    let second = take(&repo, 1, &v2).expect("the next snapshot").info;
    let history = repo.snapshots().expect("history");
    assert_eq!(
        history.iter().map(|s| &s.id).collect::<Vec<_>>(),
        [&first.id, &second.id]
    );
    let report = repo.verify(true).expect("a check");
    assert!(report.is_ok(), "{step:?}: {:?}", report.problems);
    assert_eq!(report.unused_chunk_refs.len(), leftover);
    assert!(restores(&repo, &first.id, &v1));
    assert!(restores(&repo, &second.id, &v2));
}

#[test]
fn a_crash_after_the_objects_leaves_the_history_as_it_was() {
    crash_after(Step::ObjectsWritten);
}

#[test]
fn a_crash_after_the_chunk_ref_leaves_the_history_as_it_was() {
    crash_after(Step::ChunkRefWritten);
}

#[test]
fn a_writer_dropped_after_writing_chunks_records_nothing() {
    let dir = TempDir::new().expect("temp dir");
    let repo = ProjectRepo::create(dir.path().join("h"), ChunkConfig::default()).expect("a history");
    let first = take(&repo, 0, &noise(300_000, 3)).expect("the first snapshot").info;
    {
        let mut snapshot = repo.begin_snapshot(options(1)).expect("a writer");
        let bytes = noise(300_000, 4);
        snapshot
            .add_file(FileInput::new(chapter(), "chapter.indd", FileKind::Document, &bytes))
            .expect("chunks written");
        assert!(snapshot.stats().chunks_new > 0);
    }
    assert_eq!(repo.snapshots().expect("history"), vec![first]);
    let report = repo.verify(true).expect("a check");
    assert!(report.is_ok(), "{:?}", report.problems);
    assert!(report.unused_chunk_refs.is_empty());
}

#[test]
fn a_crash_in_the_first_snapshot_leaves_an_empty_history() {
    let dir = TempDir::new().expect("temp dir");
    let repo = ProjectRepo::create(dir.path().join("h"), ChunkConfig::default()).expect("a history");
    for step in [Step::ObjectsWritten, Step::ChunkRefWritten] {
        CRASH_AFTER.with(|c| c.set(Some(step)));
        let crashed = take(&repo, 0, &noise(50_000, 5));
        CRASH_AFTER.with(|c| c.set(None));
        assert!(crashed.is_err());
        assert!(repo.latest().expect("history").is_none(), "{step:?}");
    }
    let first = take(&repo, 0, &noise(50_000, 5)).expect("a snapshot").info;
    assert_eq!(repo.snapshots().expect("history"), vec![first]);
    assert!(repo.verify(true).expect("a check").is_ok());
}
