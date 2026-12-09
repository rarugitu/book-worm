//! What changed since the previous snapshot (PRD SN-1, §12.2).

use std::collections::BTreeMap;
use std::fs::File;

use serde::{Deserialize, Serialize};

use crate::hash::{NotReadable, Sha256Hash, file_to_read, sha256_reader};
use crate::scan::{FoundFile, Scan, ScanWarning, WarningKind};

/// A file as the previous snapshot recorded it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    /// Path relative to the project folder, as [`FoundFile::path`].
    pub path: String,
    /// Size in bytes.
    pub size: u64,
    /// Modification time, as [`FoundFile::modified_ns`].
    pub modified_ns: i64,
    pub sha256: Sha256Hash,
}

/// How a file differs from the previous snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    /// Not in the previous snapshot.
    New,
    /// Its content differs from the previous snapshot.
    Changed,
    /// Same size and modification time as recorded, so it was not read.
    Unchanged,
    /// A new modification time but the recorded content, as when a document
    /// is saved without edits. It counts as unchanged.
    Touched,
    /// In the previous snapshot, and gone now.
    Removed,
    /// Probably still there, but not readable now: online-only, unreadable,
    /// or under a folder the scan skipped. Its previous version stands, so
    /// a file that only went online-only is never recorded as removed.
    Unavailable,
}

impl Change {
    /// True when the next snapshot must record this file (SN-1).
    pub fn needs_snapshot(self) -> bool {
        matches!(self, Change::New | Change::Changed | Change::Removed)
    }
}

/// One file's state against the previous snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    /// Path relative to the project folder.
    pub path: String,
    pub change: Change,
    /// The file as the scan found it; None when it is removed or the scan
    /// skipped it.
    pub current: Option<FoundFile>,
    /// Its record in the previous snapshot; None for a new file.
    pub previous: Option<FileRecord>,
    /// The content's SHA-256 now, when known without staging: carried over
    /// for an unchanged file, and computed for one whose time changed but
    /// whose size did not. Staging computes the rest.
    pub sha256: Option<Sha256Hash>,
}

impl FileChange {
    /// The record of the file as it is now, when its hash is known. Keeping
    /// it spares hashing a touched file again at the next check.
    pub fn record(&self) -> Option<FileRecord> {
        let current = self.current.as_ref()?;
        Some(FileRecord {
            path: current.path.clone(),
            size: current.size,
            modified_ns: current.modified_ns,
            sha256: self.sha256?,
        })
    }
}

/// Every tracked file's state against the previous snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changes {
    /// Files found now or recorded before, sorted by path.
    pub files: Vec<FileChange>,
    /// Files that could not be read for hashing. Each is also listed as
    /// unavailable.
    pub warnings: Vec<ScanWarning>,
}

impl Changes {
    /// True when a file is new, changed or removed, so that a snapshot
    /// would record something. Otherwise none is taken (SN-1).
    pub fn snapshot_needed(&self) -> bool {
        self.files.iter().any(|file| file.change.needs_snapshot())
    }

    /// The files a snapshot stages: the new and the changed ones.
    pub fn to_stage(&self) -> impl Iterator<Item = &FileChange> {
        self.files
            .iter()
            .filter(|file| matches!(file.change, Change::New | Change::Changed))
    }
}

/// Compares a scan with the previous snapshot's records (SN-1, §12.2).
///
/// Reading files is the slow part, so only files whose size stayed but
/// whose time moved are hashed. A file with the recorded size and time is
/// unchanged, and one with another size has changed, both without being
/// read. A hashed file that still matches its record was only touched.
///
/// A recorded file that the scan skipped with a warning is unavailable, not
/// removed: an online-only file is still the owner's file.
pub fn detect_changes(scan: &Scan, previous: &[FileRecord]) -> Changes {
    let mut records: BTreeMap<&str, &FileRecord> = previous.iter().map(|r| (r.path.as_str(), r)).collect();
    let mut files = Vec::with_capacity(scan.files.len() + records.len());
    let mut warnings = Vec::new();
    for found in &scan.files {
        let record = records.remove(found.path.as_str());
        files.push(compare(scan, found, record, &mut warnings));
    }
    for record in records.into_values() {
        let change = if skipped(scan, &record.path) {
            Change::Unavailable
        } else {
            Change::Removed
        };
        files.push(FileChange {
            path: record.path.clone(),
            change,
            current: None,
            previous: Some(record.clone()),
            sha256: None,
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Changes { files, warnings }
}

/// True when the scan skipped this path, or a folder holding it, with a
/// warning: the file may still be there.
fn skipped(scan: &Scan, path: &str) -> bool {
    scan.warnings.iter().any(|warning| {
        path.strip_prefix(warning.path.as_str())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

fn compare(scan: &Scan, found: &FoundFile, record: Option<&FileRecord>, warnings: &mut Vec<ScanWarning>) -> FileChange {
    let mut file = FileChange {
        path: found.path.clone(),
        change: Change::New,
        current: Some(found.clone()),
        previous: record.cloned(),
        sha256: None,
    };
    let Some(record) = record else {
        return file;
    };
    if record.size != found.size {
        file.change = Change::Changed;
    } else if record.modified_ns == found.modified_ns {
        file.change = Change::Unchanged;
        file.sha256 = Some(record.sha256);
    } else {
        match hash_found(scan, found) {
            Ok(hash) => {
                file.change = if hash == record.sha256 {
                    Change::Touched
                } else {
                    Change::Changed
                };
                file.sha256 = Some(hash);
            }
            Err(warning) => {
                file.change = Change::Unavailable;
                warnings.push(warning);
            }
        }
    }
    file
}

/// Hashes a file the scan found, after checking that it is still a plain
/// file and not online-only: reading one would download it.
fn hash_found(scan: &Scan, found: &FoundFile) -> Result<Sha256Hash, ScanWarning> {
    let warning = |kind, detail: Option<String>| ScanWarning {
        path: found.path.clone(),
        kind,
        detail,
    };
    let path = scan.root.join(&found.path);
    if let Err(problem) = file_to_read(&path) {
        return Err(match problem {
            NotReadable::OnlineOnly => warning(WarningKind::OnlineOnly, None),
            NotReadable::NotAFile => warning(WarningKind::Unreadable, Some("no longer a plain file".into())),
            NotReadable::Io(error) => warning(WarningKind::Unreadable, Some(error.to_string())),
        });
    }
    File::open(&path)
        .and_then(sha256_reader)
        .map(|(hash, _)| hash)
        .map_err(|error| warning(WarningKind::Unreadable, Some(error.to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::scan;
    use crate::test_util::{set_mtime, settings, write_file};
    use std::fs;
    use std::path::Path;

    fn hash_of(bytes: &[u8]) -> Sha256Hash {
        use sha2::{Digest, Sha256};
        Sha256Hash::from_bytes(Sha256::digest(bytes).into())
    }

    fn record(path: &str, size: u64, modified_s: i64, content: &[u8]) -> FileRecord {
        FileRecord {
            path: path.into(),
            size,
            modified_ns: modified_s * 1_000_000_000,
            sha256: hash_of(content),
        }
    }

    fn scan_of(root: &Path) -> Scan {
        scan(root, &settings(root, &[])).expect("scan")
    }

    fn summary(changes: &Changes) -> Vec<(&str, Change)> {
        changes.files.iter().map(|f| (f.path.as_str(), f.change)).collect()
    }

    #[test]
    fn classifies_every_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        let files = [
            ("Same.indd", &b"same"[..], 1000),
            ("Touched.indd", b"touched", 2000),
            ("Edited.indd", b"edited!", 3000),
            ("Grown.indd", b"grown longer", 4000),
            ("New.indd", b"new", 5000),
        ];
        for (path, bytes, seconds) in files {
            let full = write_file(root, path, bytes);
            set_mtime(&full, seconds);
        }
        let previous = [
            // A wrong hash: an unchanged file must not be read.
            record("Same.indd", 4, 1000, b"not the content"),
            record("Touched.indd", 7, 1999, b"touched"),
            record("Edited.indd", 7, 2999, b"edited?"),
            record("Grown.indd", 5, 3999, b"grown"),
            record("Gone.indd", 4, 100, b"gone"),
        ];
        let changes = detect_changes(&scan_of(root), &previous);
        assert_eq!(
            summary(&changes),
            [
                ("Edited.indd", Change::Changed),
                ("Gone.indd", Change::Removed),
                ("Grown.indd", Change::Changed),
                ("New.indd", Change::New),
                ("Same.indd", Change::Unchanged),
                ("Touched.indd", Change::Touched),
            ]
        );
        assert!(changes.warnings.is_empty());
        assert!(changes.snapshot_needed());

        let by_path = |path: &str| changes.files.iter().find(|f| f.path == path).expect(path);
        assert_eq!(by_path("Same.indd").sha256, Some(hash_of(b"not the content")));
        assert_eq!(by_path("Touched.indd").sha256, Some(hash_of(b"touched")));
        assert_eq!(by_path("Edited.indd").sha256, Some(hash_of(b"edited!")));
        // A new size proves a change without reading the file.
        assert_eq!(by_path("Grown.indd").sha256, None);
        assert_eq!(by_path("New.indd").sha256, None);
        assert!(by_path("Gone.indd").current.is_none());
        assert!(by_path("New.indd").previous.is_none());

        let staged: Vec<&str> = changes.to_stage().map(|f| f.path.as_str()).collect();
        assert_eq!(staged, ["Edited.indd", "Grown.indd", "New.indd"]);

        let touched = by_path("Touched.indd").record().expect("known hash");
        assert_eq!(touched.modified_ns, 2000 * 1_000_000_000);
        assert_eq!(touched.sha256, hash_of(b"touched"));
        assert_eq!(by_path("Grown.indd").record(), None);
        assert_eq!(by_path("Gone.indd").record(), None);
    }

    #[test]
    fn no_snapshot_when_nothing_changed() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        set_mtime(&write_file(root, "A.indd", b"aaa"), 10);
        set_mtime(&write_file(root, "B.indd", b"bbb"), 20);
        let previous = [record("A.indd", 3, 10, b"aaa"), record("B.indd", 3, 19, b"bbb")];
        let changes = detect_changes(&scan_of(root), &previous);
        assert_eq!(
            summary(&changes),
            [("A.indd", Change::Unchanged), ("B.indd", Change::Touched)]
        );
        assert!(!changes.snapshot_needed());
        assert_eq!(changes.to_stage().count(), 0);

        let empty = tempfile::tempdir().expect("temp dir");
        assert!(!detect_changes(&scan_of(empty.path()), &[]).snapshot_needed());
    }

    #[test]
    fn skipped_files_are_unavailable_not_removed() {
        let scan = Scan {
            root: "/nowhere".into(),
            files: Vec::new(),
            warnings: vec![
                ScanWarning {
                    path: "Cloud".into(),
                    kind: WarningKind::OnlineOnly,
                    detail: None,
                },
                ScanWarning {
                    path: "Chapters/03.indd".into(),
                    kind: WarningKind::OnlineOnly,
                    detail: Some("iCloud placeholder .03.indd.icloud".into()),
                },
            ],
        };
        let previous = [
            record("Cloud/Book.indb", 1, 1, b"x"),
            record("Chapters/03.indd", 1, 1, b"x"),
            record("Cloudy/Gone.indd", 1, 1, b"x"),
        ];
        let changes = detect_changes(&scan, &previous);
        assert_eq!(
            summary(&changes),
            [
                ("Chapters/03.indd", Change::Unavailable),
                ("Cloud/Book.indb", Change::Unavailable),
                ("Cloudy/Gone.indd", Change::Removed),
            ]
        );
        assert!(changes.files[0].previous.is_some());
        assert!(!skipped(&scan, "Chapters/03.indd.bak"));
        assert!(skipped(&scan, "Cloud"));
    }

    #[test]
    fn a_file_that_cannot_be_hashed_is_unavailable() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        let file = write_file(root, "Vanishing.indd", b"abc");
        set_mtime(&file, 50);
        let scan = scan_of(root);
        fs::remove_file(&file).expect("remove");
        let changes = detect_changes(&scan, &[record("Vanishing.indd", 3, 40, b"abc")]);
        assert_eq!(summary(&changes), [("Vanishing.indd", Change::Unavailable)]);
        assert_eq!(changes.warnings.len(), 1);
        assert_eq!(changes.warnings[0].kind, WarningKind::Unreadable);
        assert!(!changes.snapshot_needed());
    }

    #[test]
    fn json_shape() {
        let json = serde_json::to_value(record("A.indd", 3, 2, b"abc")).expect("json");
        assert_eq!(
            json,
            serde_json::json!({
                "path": "A.indd",
                "size": 3,
                "modified_ns": 2_000_000_000,
                "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            })
        );
        assert_eq!(serde_json::to_value(Change::Unavailable).expect("json"), "unavailable");
    }
}
