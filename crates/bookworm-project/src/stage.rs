//! Staging: copying a file, with its Document fonts folder, out of the
//! project before it is stored or opened (PRD SN-3, §12.2).
//!
//! Storage and extraction work on the staged copy, never on the owner's
//! file (AG-4). If InDesign saves the file while it is copied, the copy is
//! made again, so a half-written file is never stored.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use crate::changes::FileRecord;
use crate::cloud::is_online_only;
use crate::hash::{NotReadable, Sha256Hash, file_to_read, sha256_reader};
use crate::nesting::resolve;
use crate::scan::{ScanWarning, WarningKind, unix_nanos};

/// The folder InDesign's Package command fills with a document's fonts, and
/// where InDesign looks for them when it opens the document.
const FONTS_FOLDER: &str = "Document fonts";

/// How hard staging tries to get a stable copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StageOptions {
    /// Copies to make of a file that keeps changing before giving up. At
    /// least one copy is always made.
    pub attempts: u32,
    /// The wait between copies, for InDesign to finish saving.
    pub pause: Duration,
}

impl Default for StageOptions {
    /// Four copies, two seconds apart: time for InDesign to finish saving a
    /// large document.
    fn default() -> Self {
        Self {
            attempts: 4,
            pause: Duration::from_secs(2),
        }
    }
}

/// A stable copy of a file in the staging folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    /// The copy of the file.
    pub file: PathBuf,
    /// The copy of the Document fonts folder beside the file, if it had one.
    pub fonts: Option<PathBuf>,
    /// The source's size when it was copied, which the copy has.
    pub size: u64,
    /// The source's modification time when it was copied: see
    /// [`unix_nanos`].
    pub modified_ns: i64,
    /// SHA-256 of the copy.
    pub sha256: Sha256Hash,
    /// Copies made: more than one when the file changed while it was copied.
    pub attempts: u32,
    /// Fonts left out of the copy, with paths relative to the file's folder.
    /// The copy still opens, but may compose differently.
    pub warnings: Vec<ScanWarning>,
}

impl Staged {
    /// The snapshot's record of the staged version.
    pub fn record(&self, path: impl Into<String>) -> FileRecord {
        FileRecord {
            path: path.into(),
            size: self.size,
            modified_ns: self.modified_ns,
            sha256: self.sha256,
        }
    }
}

/// Why a file could not be staged.
#[derive(Debug, thiserror::Error)]
pub enum StageError {
    #[error("{} is online-only; reading it would download it", .0.display())]
    OnlineOnly(PathBuf),
    #[error("{} is not a plain file", .0.display())]
    NotAFile(PathBuf),
    #[error("cannot read {}: {error}", .path.display())]
    Read { path: PathBuf, error: io::Error },
    #[error("cannot write {}: {error}", .path.display())]
    Write { path: PathBuf, error: io::Error },
    #[error("cannot copy {} to {}: {error}", .from.display(), .to.display())]
    Copy {
        from: PathBuf,
        to: PathBuf,
        error: io::Error,
    },
    #[error(
        "the staging folder {} lies in the folder of {}, and BookWorm never writes there",
        .staging.display(),
        .file.display()
    )]
    InsideSourceFolder { staging: PathBuf, file: PathBuf },
    #[error("the staging folder {} is not empty", .0.display())]
    NotEmpty(PathBuf),
    #[error(
        "{} kept changing while it was copied ({attempts} attempts); it can be staged next time",
        .path.display()
    )]
    Unstable { path: PathBuf, attempts: u32 },
}

/// Copies `file` into the folder `staging`, with the Document fonts folder
/// beside it, if any, and checks that the copy is stable (SN-3).
///
/// The source is only ever read (AG-4). So that nothing is written over the
/// owner's files, `staging` must not lie in the source's folder, and must be
/// empty or not exist yet; it is made if needed. Give each file its own
/// staging folder.
///
/// A copy is stable when the source's size and modification time held
/// still while it was made. Otherwise it is made again, as `options` allow.
/// Each copy is made with `std::fs::copy`, which clones the file on APFS,
/// and the copy is then hashed: the hash is of exactly the bytes staged.
///
/// Fonts that cannot be copied, such as online-only ones, become warnings.
/// After an error the staging folder may hold part of a copy; the caller
/// removes it.
pub fn stage(file: &Path, staging: &Path, options: &StageOptions) -> Result<Staged, StageError> {
    stage_with(file, staging, options, &mut |_| {})
}

/// [`stage`], calling `after_copy` with the attempt's number after each
/// copy. Tests change the source there, as InDesign saving it would.
fn stage_with(
    file: &Path,
    staging: &Path,
    options: &StageOptions,
    after_copy: &mut dyn FnMut(u32),
) -> Result<Staged, StageError> {
    let source = std::path::absolute(file).map_err(|error| StageError::Read {
        path: file.to_path_buf(),
        error,
    })?;
    let (Some(folder), Some(name)) = (source.parent(), source.file_name()) else {
        return Err(StageError::NotAFile(source));
    };
    prepare(folder, &source, staging)?;
    let target = staging.join(name);
    let attempts = options.attempts.max(1);
    for attempt in 1..=attempts {
        let before = size_and_time(&source)?;
        let copied = fs::copy(&source, &target).map_err(|error| StageError::Copy {
            from: source.clone(),
            to: target.clone(),
            error,
        })?;
        after_copy(attempt);
        let after = size_and_time(&source)?;
        if before == after && copied == after.0 {
            let (sha256, read) = File::open(&target)
                .and_then(sha256_reader)
                .map_err(|error| StageError::Read {
                    path: target.clone(),
                    error,
                })?;
            if read == copied {
                let mut warnings = Vec::new();
                let fonts = copy_fonts(folder, staging, &mut warnings)?;
                return Ok(Staged {
                    file: target,
                    fonts,
                    size: after.0,
                    modified_ns: after.1,
                    sha256,
                    attempts: attempt,
                    warnings,
                });
            }
        }
        fs::remove_file(&target).map_err(|error| StageError::Write {
            path: target.clone(),
            error,
        })?;
        if attempt < attempts {
            thread::sleep(options.pause);
        }
    }
    Err(StageError::Unstable { path: source, attempts })
}

/// Makes sure that staging cannot write over anything of the owner's. The
/// staging folder is checked before it is made, so that not even an empty
/// folder appears among the owner's files, and it must be empty, so that no
/// copy lands on an existing file.
fn prepare(folder: &Path, source: &Path, staging: &Path) -> Result<(), StageError> {
    let folder = fs::canonicalize(folder).map_err(|error| StageError::Read {
        path: folder.to_path_buf(),
        error,
    })?;
    if resolve(staging).starts_with(&folder) {
        return Err(StageError::InsideSourceFolder {
            staging: staging.to_path_buf(),
            file: source.to_path_buf(),
        });
    }
    let cannot_write = |error| StageError::Write {
        path: staging.to_path_buf(),
        error,
    };
    fs::create_dir_all(staging).map_err(cannot_write)?;
    if fs::read_dir(staging).map_err(cannot_write)?.next().is_some() {
        return Err(StageError::NotEmpty(staging.to_path_buf()));
    }
    Ok(())
}

/// The source's size and modification time, checked as before any read: it
/// must still be a plain file, and not online-only.
fn size_and_time(source: &Path) -> Result<(u64, i64), StageError> {
    let metadata = file_to_read(source).map_err(|problem| match problem {
        NotReadable::OnlineOnly => StageError::OnlineOnly(source.to_path_buf()),
        NotReadable::NotAFile => StageError::NotAFile(source.to_path_buf()),
        NotReadable::Io(error) => StageError::Read {
            path: source.to_path_buf(),
            error,
        },
    })?;
    let modified = metadata.modified().map_err(|error| StageError::Read {
        path: source.to_path_buf(),
        error,
    })?;
    Ok((metadata.len(), unix_nanos(modified)))
}

/// Copies the Document fonts folder beside the file, if there is one, so
/// that the staged copy composes as the original does and its page map
/// stays true (§12.2).
fn copy_fonts(folder: &Path, staging: &Path, warnings: &mut Vec<ScanWarning>) -> Result<Option<PathBuf>, StageError> {
    let Some((fonts, name)) = find_fonts(folder, warnings) else {
        return Ok(None);
    };
    let target = staging.join(&name);
    copy_tree(&fonts, &target, &name, warnings)?;
    Ok(Some(target))
}

/// The Document fonts folder in `folder`, matched in any case, and its name.
/// The exact name wins, as it does for InDesign on a case-sensitive disk.
fn find_fonts(folder: &Path, warnings: &mut Vec<ScanWarning>) -> Option<(PathBuf, String)> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) => {
            warnings.push(warning(FONTS_FOLDER, WarningKind::Unreadable, Some(error.to_string())));
            return None;
        }
    };
    let mut found = None;
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                warnings.push(warning(FONTS_FOLDER, WarningKind::Unreadable, Some(error.to_string())));
                break;
            }
        };
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str().filter(|n| n.eq_ignore_ascii_case(FONTS_FOLDER)) else {
            continue;
        };
        match entry.file_type() {
            Ok(file_type) if file_type.is_symlink() => {
                warnings.push(warning(name, WarningKind::SymbolicLink, None));
                continue;
            }
            Ok(file_type) if file_type.is_dir() => {}
            Ok(_) => continue,
            Err(error) => {
                warnings.push(warning(name, WarningKind::Unreadable, Some(error.to_string())));
                continue;
            }
        }
        match entry.metadata() {
            Ok(metadata) if is_online_only(&metadata) => {
                warnings.push(warning(name, WarningKind::OnlineOnly, None));
            }
            Ok(_) if name == FONTS_FOLDER => return Some((entry.path(), name.to_string())),
            Ok(_) => {
                found.get_or_insert_with(|| (entry.path(), name.to_string()));
            }
            Err(error) => warnings.push(warning(name, WarningKind::Unreadable, Some(error.to_string()))),
        }
    }
    found
}

/// Copies a folder of fonts. Links, hidden files and online-only fonts are
/// left out, with warnings for the links and online-only fonts.
fn copy_tree(from: &Path, to: &Path, relative: &str, warnings: &mut Vec<ScanWarning>) -> Result<(), StageError> {
    fs::create_dir(to).map_err(|error| StageError::Write {
        path: to.to_path_buf(),
        error,
    })?;
    let entries = match fs::read_dir(from) {
        Ok(entries) => entries,
        Err(error) => {
            warnings.push(warning(relative, WarningKind::Unreadable, Some(error.to_string())));
            return Ok(());
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                warnings.push(warning(relative, WarningKind::Unreadable, Some(error.to_string())));
                break;
            }
        };
        let file_name = entry.file_name();
        let shown = file_name.to_string_lossy();
        if shown.starts_with('.') {
            continue;
        }
        let path = format!("{relative}/{shown}");
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(error) => {
                warnings.push(warning(&path, WarningKind::Unreadable, Some(error.to_string())));
                continue;
            }
        };
        let file_type = metadata.file_type();
        let target = to.join(&file_name);
        if file_type.is_symlink() {
            warnings.push(warning(&path, WarningKind::SymbolicLink, None));
        } else if is_online_only(&metadata) {
            warnings.push(warning(&path, WarningKind::OnlineOnly, None));
        } else if file_type.is_dir() {
            copy_tree(&entry.path(), &target, &path, warnings)?;
        } else if file_type.is_file() {
            if let Err(error) = fs::copy(entry.path(), &target) {
                warnings.push(warning(&path, WarningKind::Unreadable, Some(error.to_string())));
            }
        }
    }
    Ok(())
}

fn warning(path: &str, kind: WarningKind, detail: Option<String>) -> ScanWarning {
    ScanWarning {
        path: path.to_string(),
        kind,
        detail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{set_mtime, write_file};
    use std::time::SystemTime;

    const QUICK: StageOptions = StageOptions {
        attempts: 3,
        pause: Duration::from_millis(1),
    };

    /// A file's bytes and modification time, to show it was not written.
    fn fingerprint(path: &Path) -> (Vec<u8>, SystemTime) {
        let bytes = fs::read(path).expect("read");
        let modified = fs::metadata(path).and_then(|m| m.modified()).expect("time");
        (bytes, modified)
    }

    fn hash_of(bytes: &[u8]) -> Sha256Hash {
        use sha2::{Digest, Sha256};
        Sha256Hash::from_bytes(Sha256::digest(bytes).into())
    }

    fn names_in(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder)
            .expect("list")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn stages_the_file_and_its_fonts_without_touching_them() {
        let dir = tempfile::tempdir().expect("temp dir");
        let book = dir.path().join("Book");
        let content = b"InDesign document bytes".repeat(1000);
        let source = write_file(&book, "Chapter 1.indd", &content);
        let font = write_file(&book, "document FONTS/Minion Pro.otf", b"font");
        let nested = write_file(&book, "document FONTS/More/Garamond.ttf", b"font 2");
        write_file(&book, "document FONTS/.DS_Store", b"finder");
        write_file(&book, "Chapter 2.indd", b"another chapter");
        set_mtime(&source, 1_600_000_000);
        set_mtime(&font, 1_500_000_000);
        let before = [fingerprint(&source), fingerprint(&font), fingerprint(&nested)];

        let staging = dir.path().join("staging/1");
        let staged = stage(&source, &staging, &QUICK).expect("staged");

        assert_eq!(staged.file, staging.join("Chapter 1.indd"));
        assert_eq!(fs::read(&staged.file).expect("copy"), content);
        assert_eq!(staged.size, content.len() as u64);
        assert_eq!(staged.modified_ns, 1_600_000_000_000_000_000);
        assert_eq!(staged.sha256, hash_of(&content));
        assert_eq!(staged.attempts, 1);
        assert!(staged.warnings.is_empty(), "{:?}", staged.warnings);
        let fonts = staged.fonts.clone().expect("fonts folder");
        assert_eq!(fonts, staging.join("document FONTS"));
        assert_eq!(names_in(&fonts), ["Minion Pro.otf", "More"]);
        assert_eq!(fs::read(fonts.join("More/Garamond.ttf")).expect("copy"), b"font 2");
        assert_eq!(names_in(&staging), ["Chapter 1.indd", "document FONTS"]);

        let after = [fingerprint(&source), fingerprint(&font), fingerprint(&nested)];
        assert_eq!(before, after, "the source files must not change");

        let record = staged.record("Book/Chapter 1.indd");
        assert_eq!(record.path, "Book/Chapter 1.indd");
        assert_eq!(record.sha256, staged.sha256);
    }

    #[test]
    fn stages_a_file_without_fonts() {
        let dir = tempfile::tempdir().expect("temp dir");
        let source = write_file(dir.path(), "Book/Series.indt", b"template");
        write_file(dir.path(), "Book/Fonts/x.otf", b"not the fonts folder");
        let staged = stage(&source, &dir.path().join("staging"), &QUICK).expect("staged");
        assert_eq!(staged.fonts, None);
        assert_eq!(fs::read(staged.file).expect("copy"), b"template");
    }

    #[test]
    fn never_stages_into_the_source_folder() {
        let dir = tempfile::tempdir().expect("temp dir");
        let book = dir.path().join("Book");
        let source = write_file(&book, "Chapter.indd", b"precious");
        write_file(&book, "Document fonts/a.otf", b"font");
        set_mtime(&source, 1_000);
        let before = fingerprint(&source);

        for staging in [book.clone(), book.join("staging"), book.join("Document fonts/x")] {
            let error = stage(&source, &staging, &QUICK).expect_err("inside the source folder");
            assert!(matches!(error, StageError::InsideSourceFolder { .. }), "{error}");
        }
        assert!(!book.join("staging").exists(), "no folder may be made there");
        assert!(!book.join("Document fonts/x").exists(), "no folder may be made there");
        // A relative spelling of the source folder is caught as well.
        let sneaky = book.join("Other/..");
        let error = stage(&source, &sneaky, &QUICK).expect_err("inside the source folder");
        assert!(matches!(error, StageError::InsideSourceFolder { .. }), "{error}");
        assert_eq!(fingerprint(&source), before);
    }

    #[test]
    fn needs_an_empty_staging_folder() {
        let dir = tempfile::tempdir().expect("temp dir");
        let source = write_file(dir.path(), "Book/Chapter.indd", b"text");
        let staging = dir.path().join("staging");
        write_file(&staging, "Chapter.indd", b"left over");
        let error = stage(&source, &staging, &QUICK).expect_err("not empty");
        assert!(matches!(error, StageError::NotEmpty(_)), "{error}");
        assert_eq!(fs::read(staging.join("Chapter.indd")).expect("read"), b"left over");
    }

    #[test]
    fn copies_again_until_the_file_settles() {
        let dir = tempfile::tempdir().expect("temp dir");
        let source = write_file(dir.path(), "Book/Chapter.indd", b"saved");
        set_mtime(&source, 1_000);
        let staging = dir.path().join("staging");
        let staged = stage_with(&source, &staging, &QUICK, &mut |attempt| {
            if attempt == 1 {
                // InDesign saves while the first copy is made.
                fs::write(&source, b"saved again").expect("write");
                set_mtime(&source, 2_000);
            }
        })
        .expect("staged");
        assert_eq!(staged.attempts, 2);
        assert_eq!(staged.modified_ns, 2_000_000_000_000);
        assert_eq!(staged.size, 11);
        assert_eq!(staged.sha256, hash_of(b"saved again"));
        assert_eq!(fs::read(&staged.file).expect("copy"), b"saved again");
    }

    #[test]
    fn reports_a_file_that_never_settles() {
        let dir = tempfile::tempdir().expect("temp dir");
        let source = write_file(dir.path(), "Book/Chapter.indd", b"busy");
        write_file(dir.path(), "Book/Document fonts/a.otf", b"font");
        let staging = dir.path().join("staging");
        let mut copies = 0;
        let error = stage_with(&source, &staging, &QUICK, &mut |attempt| {
            copies += 1;
            set_mtime(&source, 1_000 + u64::from(attempt));
        })
        .expect_err("unstable");
        assert!(matches!(error, StageError::Unstable { attempts: 3, .. }), "{error}");
        assert!(error.to_string().contains("kept changing"), "{error}");
        assert_eq!(copies, 3);
        assert!(names_in(&staging).is_empty(), "no partial copy is left");
    }

    #[test]
    fn makes_at_least_one_copy() {
        let dir = tempfile::tempdir().expect("temp dir");
        let source = write_file(dir.path(), "Book/Chapter.indd", b"x");
        let options = StageOptions { attempts: 0, ..QUICK };
        let staged = stage(&source, &dir.path().join("staging"), &options).expect("staged");
        assert_eq!(staged.attempts, 1);
    }

    #[test]
    fn refuses_what_is_not_a_plain_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        fs::create_dir_all(dir.path().join("Book/Folder.indd")).expect("folder");
        let error = stage(&dir.path().join("Book/Folder.indd"), &dir.path().join("s1"), &QUICK).expect_err("folder");
        assert!(matches!(error, StageError::NotAFile(_)), "{error}");
        let error = stage(&dir.path().join("Book/Missing.indd"), &dir.path().join("s2"), &QUICK).expect_err("missing");
        assert!(matches!(error, StageError::Read { .. }), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn refuses_links_and_leaves_linked_fonts_out() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().expect("temp dir");
        let real = write_file(dir.path(), "Elsewhere/Real.indd", b"x");
        let font = write_file(dir.path(), "Elsewhere/Font.otf", b"font");
        let book = dir.path().join("Book");
        fs::create_dir_all(book.join("Document fonts")).expect("folders");
        symlink(&real, book.join("Link.indd")).expect("link");
        symlink(&font, book.join("Document fonts/Linked.otf")).expect("font link");
        let source = write_file(&book, "Chapter.indd", b"text");

        let error = stage(&book.join("Link.indd"), &dir.path().join("s1"), &QUICK).expect_err("link");
        assert!(matches!(error, StageError::NotAFile(_)), "{error}");

        let staged = stage(&source, &dir.path().join("s2"), &QUICK).expect("staged");
        assert_eq!(staged.warnings.len(), 1);
        assert_eq!(staged.warnings[0].path, "Document fonts/Linked.otf");
        assert_eq!(staged.warnings[0].kind, WarningKind::SymbolicLink);
        assert!(names_in(&dir.path().join("s2/Document fonts")).is_empty());
    }
}
