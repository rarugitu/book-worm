//! Finding a project's InDesign files (PRD PR-2, PR-6, FU-2).

use std::fmt;
use std::fs::{self, DirEntry};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::cloud::{icloud_placeholder_target, is_online_only};
use crate::settings::{Excludes, Settings, SettingsError};

/// What a tracked file is. Judged by its extension, in any case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    /// An InDesign document, `.indd`.
    Document,
    /// An InDesign template, `.indt`. Tracked exactly like a document, and
    /// labelled as a template (FU-2).
    Template,
    /// An InDesign book, `.indb`.
    Book,
}

impl FileKind {
    /// The kind of a file with this name; None when BookWorm does not track
    /// it, as for InDesign's `.idlk` lock files.
    pub fn from_name(name: &str) -> Option<FileKind> {
        let extension = Path::new(name).extension()?.to_str()?;
        [
            ("indd", FileKind::Document),
            ("indt", FileKind::Template),
            ("indb", FileKind::Book),
        ]
        .into_iter()
        .find(|(known, _)| extension.eq_ignore_ascii_case(known))
        .map(|(_, kind)| kind)
    }

    /// The kind in one word, as JSON writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            FileKind::Document => "document",
            FileKind::Template => "template",
            FileKind::Book => "book",
        }
    }
}

impl fmt::Display for FileKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

/// A tracked file as the scan found it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundFile {
    /// Path relative to the project folder, with `/` between folders, so
    /// that records read the same on every system.
    pub path: String,
    pub kind: FileKind,
    /// Size in bytes.
    pub size: u64,
    /// Last modification time: see [`unix_nanos`]. Nanoseconds, because
    /// APFS keeps them and a save within the same second must still count.
    pub modified_ns: i64,
}

/// An entry the scan skipped, and why. A file may well be there; BookWorm
/// just could not, or would not, read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanWarning {
    /// The entry's path relative to the project folder. For a legacy iCloud
    /// placeholder, the path of the file it stands for.
    pub path: String,
    pub kind: WarningKind,
    /// More about the problem, such as the system's error message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Why the scan skipped an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WarningKind {
    /// A symbolic link. Links are never followed, so a project never
    /// reaches outside its folder or loops.
    SymbolicLink,
    /// A file or folder a cloud service keeps online only. Reading it would
    /// download it (PR-6).
    OnlineOnly,
    /// An entry that could not be read, such as a folder without permission.
    Unreadable,
    /// A name that is not valid Unicode, which records cannot hold.
    InvalidName,
}

impl fmt::Display for ScanWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let why = match self.kind {
            WarningKind::SymbolicLink => "a symbolic link, which BookWorm does not follow",
            WarningKind::OnlineOnly => "online-only, not downloaded to this Mac",
            WarningKind::Unreadable => "cannot be read",
            WarningKind::InvalidName => "its name is not valid Unicode",
        };
        write!(f, "{}: skipped: {why}", self.path)?;
        match &self.detail {
            Some(detail) => write!(f, " ({detail})"),
            None => Ok(()),
        }
    }
}

/// The tracked files under a project folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scan {
    /// The folder scanned.
    pub root: PathBuf,
    /// Documents, templates and books, sorted by path.
    pub files: Vec<FoundFile>,
    /// Entries skipped because of a problem, sorted by path.
    pub warnings: Vec<ScanWarning>,
}

/// Why a project folder could not be scanned. Problems inside the folder
/// are warnings instead.
#[derive(Debug, thiserror::Error)]
pub enum ScanError {
    #[error("cannot read the project folder {}: {error}", .path.display())]
    Unreadable { path: PathBuf, error: io::Error },
    #[error("the project folder {} is not a folder", .0.display())]
    NotAFolder(PathBuf),
    #[error("the project folder {} is online-only; download it in Finder first", .0.display())]
    OnlineOnly(PathBuf),
    #[error(transparent)]
    Settings(#[from] SettingsError),
}

/// Lists the documents, templates and books under `root`, at any depth
/// (PR-2). Only the settings' exclude patterns are used, so a copy of a
/// project, such as a restored one, can be scanned with the same exclusions.
///
/// Left out silently: InDesign's `.idlk` lock files and other kinds of file,
/// hidden files and folders (`.DS_Store` among them), and whatever the
/// exclude patterns match. Skipped with a warning: symbolic links, which
/// are never followed; online-only files and folders, which are never
/// opened (PR-6); and entries that cannot be read. `root` itself may be a
/// link.
///
/// The scan fails only when `root` cannot be read. A missing or unmounted
/// folder must never look like a project whose files were all removed.
pub fn scan(root: &Path, settings: &Settings) -> Result<Scan, ScanError> {
    let excludes = Excludes::new(&settings.exclude)?;
    let unreadable = |error| ScanError::Unreadable {
        path: root.to_path_buf(),
        error,
    };
    let metadata = fs::metadata(root).map_err(unreadable)?;
    if !metadata.is_dir() {
        return Err(ScanError::NotAFolder(root.to_path_buf()));
    }
    if is_online_only(&metadata) {
        return Err(ScanError::OnlineOnly(root.to_path_buf()));
    }
    let mut walk = Walk {
        excludes,
        files: Vec::new(),
        warnings: Vec::new(),
        folders: Vec::new(),
    };
    for entry in fs::read_dir(root).map_err(unreadable)? {
        walk.visit(&entry.map_err(unreadable)?, "");
    }
    while let Some((folder, prefix)) = walk.folders.pop() {
        walk.read_folder(&folder, &prefix);
    }
    walk.files.sort_by(|a, b| a.path.cmp(&b.path));
    walk.warnings.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(Scan {
        root: root.to_path_buf(),
        files: walk.files,
        warnings: walk.warnings,
    })
}

struct Walk {
    excludes: Excludes,
    files: Vec<FoundFile>,
    warnings: Vec<ScanWarning>,
    /// Folders still to read: their path on disk and relative to the root.
    folders: Vec<(PathBuf, String)>,
}

impl Walk {
    fn read_folder(&mut self, folder: &Path, prefix: &str) {
        let entries = match fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(error) => {
                self.warn(prefix, WarningKind::Unreadable, Some(error.to_string()));
                return;
            }
        };
        for entry in entries {
            match entry {
                Ok(entry) => self.visit(&entry, prefix),
                Err(error) => {
                    self.warn(prefix, WarningKind::Unreadable, Some(error.to_string()));
                    return;
                }
            }
        }
    }

    fn visit(&mut self, entry: &DirEntry, prefix: &str) {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            let path = join(prefix, &file_name.to_string_lossy());
            self.warn(path, WarningKind::InvalidName, None);
            return;
        };
        if let Some(real) = icloud_placeholder_target(name) {
            let path = join(prefix, real);
            if !real.starts_with('.') && FileKind::from_name(real).is_some() && !self.excludes.matches(&path) {
                self.warn(
                    path,
                    WarningKind::OnlineOnly,
                    Some(format!("iCloud placeholder {name}")),
                );
            }
            return;
        }
        // Hidden: .DS_Store, .git, and the `._` files macOS writes on other
        // file systems, which would otherwise pass for documents.
        if name.starts_with('.') {
            return;
        }
        let path = join(prefix, name);
        if self.excludes.matches(&path) {
            return;
        }
        // The entry's own type, never a link target's.
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                self.warn(path, WarningKind::Unreadable, Some(error.to_string()));
                return;
            }
        };
        if file_type.is_symlink() {
            self.warn(path, WarningKind::SymbolicLink, None);
            return;
        }
        // Folders are read. Of the rest, only tracked kinds of plain file
        // count: lock files, pipes and the like are left out.
        let kind = if file_type.is_dir() {
            None
        } else {
            match FileKind::from_name(name) {
                Some(kind) if file_type.is_file() => Some(kind),
                _ => return,
            }
        };
        // Metadata never starts a download, unlike opening the entry.
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(error) => {
                self.warn(path, WarningKind::Unreadable, Some(error.to_string()));
                return;
            }
        };
        if is_online_only(&metadata) {
            self.warn(path, WarningKind::OnlineOnly, None);
            return;
        }
        let Some(kind) = kind else {
            self.folders.push((entry.path(), path));
            return;
        };
        match metadata.modified() {
            Ok(modified) => self.files.push(FoundFile {
                path,
                kind,
                size: metadata.len(),
                modified_ns: unix_nanos(modified),
            }),
            Err(error) => self.warn(path, WarningKind::Unreadable, Some(error.to_string())),
        }
    }

    fn warn(&mut self, path: impl Into<String>, kind: WarningKind, detail: Option<String>) {
        self.warnings.push(ScanWarning {
            path: path.into(),
            kind,
            detail,
        });
    }
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}/{name}")
    }
}

/// A time as BookWorm records it: nanoseconds since 1970-01-01 00:00:00
/// UTC, negative before. One integer compares exactly and needs no time
/// zone. Times outside the years 1677 to 2262 are clamped; only bogus dates
/// reach them.
pub fn unix_nanos(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_nanos()).unwrap_or(i64::MAX),
        Err(before) => i64::try_from(before.duration().as_nanos()).map_or(i64::MIN, |nanos| -nanos),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{set_mtime, settings, write_file};

    fn paths(scan: &Scan) -> Vec<&str> {
        scan.files.iter().map(|f| f.path.as_str()).collect()
    }

    fn warnings(scan: &Scan) -> Vec<(&str, WarningKind)> {
        scan.warnings.iter().map(|w| (w.path.as_str(), w.kind)).collect()
    }

    #[test]
    fn file_kinds_ignore_case() {
        assert_eq!(FileKind::from_name("Chapter 1.indd"), Some(FileKind::Document));
        assert_eq!(FileKind::from_name("A.INDD"), Some(FileKind::Document));
        assert_eq!(FileKind::from_name("Series.Indt"), Some(FileKind::Template));
        assert_eq!(FileKind::from_name("Book.indb"), Some(FileKind::Book));
        for other in [
            "~chapter~1a2b3c.idlk",
            "chapter.idml",
            "chapter.indd.bak",
            "indd",
            ".indd",
            "a.",
        ] {
            assert_eq!(FileKind::from_name(other), None, "{other}");
        }
        assert_eq!(format!("[{:<9}]", FileKind::Book), "[book     ]");
        assert_eq!(
            serde_json::to_string(&FileKind::Template).expect("json"),
            "\"template\""
        );
    }

    #[test]
    fn finds_documents_templates_and_books() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        write_file(root, "Book.indb", b"book");
        let chapter = write_file(root, "Chapters/01 Opening.INDD", b"chapter one");
        write_file(root, "Chapters/02.indd", b"chapter two");
        write_file(root, "Templates/Series.Indt", b"template");
        // Left out silently.
        write_file(root, "Chapters/~01 opening~1a2b3c.idlk", b"lock");
        write_file(root, "Chapters/._02.indd", b"AppleDouble");
        write_file(root, ".DS_Store", b"finder");
        write_file(root, ".git/old.indd", b"hidden folder");
        write_file(root, "Links/photo.tif", b"image");
        write_file(root, "Chapters/02.idml", b"export");
        fs::create_dir_all(root.join("Empty/Deeper")).expect("folders");
        set_mtime(&chapter, 1_700_000_000);

        let scan = scan(root, &settings(root, &[])).expect("scan");
        assert_eq!(
            paths(&scan),
            [
                "Book.indb",
                "Chapters/01 Opening.INDD",
                "Chapters/02.indd",
                "Templates/Series.Indt"
            ]
        );
        let kinds: Vec<FileKind> = scan.files.iter().map(|f| f.kind).collect();
        assert_eq!(
            kinds,
            [
                FileKind::Book,
                FileKind::Document,
                FileKind::Document,
                FileKind::Template
            ]
        );
        assert_eq!(scan.files[1].size, 11);
        assert_eq!(scan.files[1].modified_ns, 1_700_000_000_000_000_000);
        assert!(scan.warnings.is_empty(), "{:?}", scan.warnings);
        assert_eq!(scan.root, root);
    }

    #[test]
    fn leaves_out_excluded_files_and_folders() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        for path in [
            "Keep.indd",
            "Old/a.indd",
            "Parts/old/b.indd",
            "Series.indt",
            "Parts/Other.INDT",
            "Draft.indd",
            "Parts/Draft.indd",
            "Proofs/p.indd",
            "Proofs/Deep/q.indd",
        ] {
            write_file(root, path, b"x");
        }
        let settings = settings(root, &["Old", "*.indt", "/Draft.indd", "Proofs/*.indd"]);
        let scan = scan(root, &settings).expect("scan");
        assert_eq!(paths(&scan), ["Keep.indd", "Parts/Draft.indd", "Proofs/Deep/q.indd"]);
    }

    #[test]
    fn bad_exclude_patterns_stop_the_scan() {
        let dir = tempfile::tempdir().expect("temp dir");
        let error = scan(dir.path(), &settings(dir.path(), &["[abc"])).expect_err("bad pattern");
        assert!(
            matches!(error, ScanError::Settings(SettingsError::Pattern { .. })),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn skips_symbolic_links_with_a_warning() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().expect("temp dir");
        let outside = write_file(dir.path(), "outside/Elsewhere.indd", b"x");
        let root = dir.path().join("project");
        write_file(&root, "Real.indd", b"x");
        symlink(&outside, root.join("Linked.indd")).expect("file link");
        symlink(dir.path().join("outside"), root.join("Linked folder")).expect("folder link");
        symlink(root.join("missing.indd"), root.join("Dangling.indd")).expect("dangling link");
        symlink(&outside, root.join(".hidden.indd")).expect("hidden link");

        let scan = scan(&root, &settings(&root, &[])).expect("scan");
        assert_eq!(paths(&scan), ["Real.indd"]);
        assert_eq!(
            warnings(&scan),
            [
                ("Dangling.indd", WarningKind::SymbolicLink),
                ("Linked folder", WarningKind::SymbolicLink),
                ("Linked.indd", WarningKind::SymbolicLink),
            ]
        );
        assert_eq!(
            scan.warnings[0].to_string(),
            "Dangling.indd: skipped: a symbolic link, which BookWorm does not follow"
        );
    }

    #[cfg(unix)]
    #[test]
    fn follows_a_root_that_is_a_link() {
        let dir = tempfile::tempdir().expect("temp dir");
        write_file(dir.path(), "real/Book.indb", b"x");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(dir.path().join("real"), &link).expect("link");
        let scan = scan(&link, &settings(&link, &[])).expect("scan");
        assert_eq!(paths(&scan), ["Book.indb"]);
    }

    #[test]
    fn reports_legacy_icloud_placeholders() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        write_file(root, "Chapters/.03 Ending.indd.icloud", b"plist");
        write_file(root, ".Book.indb.icloud", b"plist");
        write_file(root, "Chapters/.notes.txt.icloud", b"plist");
        write_file(root, "Chapters/..hidden.indd.icloud", b"plist");
        write_file(root, ".Old.indt.icloud", b"plist");

        let scan = scan(root, &settings(root, &["*.indt"])).expect("scan");
        assert!(scan.files.is_empty());
        assert_eq!(
            warnings(&scan),
            [
                ("Book.indb", WarningKind::OnlineOnly),
                ("Chapters/03 Ending.indd", WarningKind::OnlineOnly),
            ]
        );
        assert_eq!(
            scan.warnings[1].to_string(),
            "Chapters/03 Ending.indd: skipped: online-only, not downloaded to this Mac \
             (iCloud placeholder .03 Ending.indd.icloud)"
        );
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_folders_become_warnings() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        write_file(root, "Open.indd", b"x");
        write_file(root, "Locked/Inside.indd", b"x");
        let locked = root.join("Locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("lock");
        let readable_anyway = fs::read_dir(&locked).is_ok();
        let result = scan(root, &settings(root, &[]));
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("unlock");
        if readable_anyway {
            // Running as root: permissions do not apply.
            return;
        }
        let scan = result.expect("scan");
        assert_eq!(paths(&scan), ["Open.indd"]);
        assert_eq!(warnings(&scan), [("Locked", WarningKind::Unreadable)]);
        assert!(scan.warnings[0].detail.is_some());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn names_that_are_not_unicode_become_warnings() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        fs::write(root.join(OsStr::from_bytes(b"Bad\xff.indd")), b"x").expect("write");
        let scan = scan(root, &settings(root, &[])).expect("scan");
        assert!(scan.files.is_empty());
        assert_eq!(warnings(&scan), [("Bad\u{fffd}.indd", WarningKind::InvalidName)]);
    }

    #[test]
    fn fails_when_the_root_cannot_be_scanned() {
        let dir = tempfile::tempdir().expect("temp dir");
        let missing = dir.path().join("missing");
        let error = scan(&missing, &settings(&missing, &[])).expect_err("missing folder");
        assert!(matches!(error, ScanError::Unreadable { .. }), "{error}");
        assert!(
            error.to_string().starts_with("cannot read the project folder"),
            "{error}"
        );

        let file = write_file(dir.path(), "Book.indb", b"x");
        let error = scan(&file, &settings(&file, &[])).expect_err("a file");
        assert!(matches!(error, ScanError::NotAFolder(_)), "{error}");
    }

    #[test]
    fn json_shape() {
        let scan = Scan {
            root: PathBuf::from("/Books/Novel"),
            files: vec![FoundFile {
                path: "Chapters/01.indd".into(),
                kind: FileKind::Document,
                size: 42,
                modified_ns: -5,
            }],
            warnings: vec![ScanWarning {
                path: "Cloud".into(),
                kind: WarningKind::OnlineOnly,
                detail: None,
            }],
        };
        let json = serde_json::to_value(&scan).expect("json");
        assert_eq!(
            json,
            serde_json::json!({
                "root": "/Books/Novel",
                "files": [{"path": "Chapters/01.indd", "kind": "document", "size": 42, "modified_ns": -5}],
                "warnings": [{"path": "Cloud", "kind": "online_only"}],
            })
        );
    }

    #[test]
    fn times_as_nanoseconds() {
        use std::time::Duration;
        assert_eq!(unix_nanos(UNIX_EPOCH), 0);
        assert_eq!(unix_nanos(UNIX_EPOCH + Duration::new(1, 500)), 1_000_000_500);
        assert_eq!(unix_nanos(UNIX_EPOCH - Duration::from_secs(2)), -2_000_000_000);
        assert_eq!(unix_nanos(UNIX_EPOCH + Duration::from_secs(1 << 40)), i64::MAX);
    }
}
