//! The data folder: where it is, its layout, its lock, and writing files
//! in it safely (engine protocol, "Data folder"; NFR-7).
//!
//! ```text
//! <data>/
//!   engine.lock
//!   link.json                       written by the plugin link, not here
//!   projects.json
//!   projects/<project-id>/history/
//!   staging/
//!   reports/<project-id>/
//! ```

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::EngineError;

/// The environment variable that names the data folder.
pub const DATA_DIR_ENV: &str = "BOOKWORM_DATA_DIR";

/// Where the data folder is: `explicit` (the `--data-dir` option), else
/// `BOOKWORM_DATA_DIR`, else the system's default. None only when no home
/// folder is known.
pub fn resolve_data_dir(explicit: Option<&Path>) -> Option<PathBuf> {
    data_dir_from(
        explicit,
        std::env::var_os(DATA_DIR_ENV),
        std::env::var_os("HOME").map(PathBuf::from),
        std::env::var_os("XDG_DATA_HOME"),
        cfg!(target_os = "macos"),
    )
}

/// [`resolve_data_dir`] with its inputs given, for tests.
///
/// - On macOS: `~/Library/Application Support/BookWorm`.
/// - Elsewhere, for development and CI: `$XDG_DATA_HOME/bookworm`, or
///   `~/.local/share/bookworm`. As the XDG rules say, a relative
///   `XDG_DATA_HOME` is ignored.
///
/// Empty values count as unset. A relative path is taken from the current
/// folder.
pub fn data_dir_from(
    explicit: Option<&Path>,
    env: Option<OsString>,
    home: Option<PathBuf>,
    xdg_data_home: Option<OsString>,
    macos: bool,
) -> Option<PathBuf> {
    let chosen = explicit
        .filter(|path| !path.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| env.filter(|value| !value.is_empty()).map(PathBuf::from));
    if let Some(path) = chosen {
        return Some(std::path::absolute(&path).unwrap_or(path));
    }
    let home = home.filter(|home| !home.as_os_str().is_empty());
    if macos {
        return home.map(|home| home.join("Library/Application Support/BookWorm"));
    }
    if let Some(xdg) = xdg_data_home.map(PathBuf::from).filter(|path| path.is_absolute()) {
        return Some(xdg.join("bookworm"));
    }
    home.map(|home| home.join(".local/share/bookworm"))
}

/// The data folder, created and readable by the owner only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDir {
    root: PathBuf,
}

impl DataDir {
    /// Opens the data folder at `root`, creating it if needed, and makes it
    /// readable by the owner only.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, EngineError> {
        let root = root.into();
        let root = std::path::absolute(&root).unwrap_or(root);
        create_private_dir(&root)?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn lock_file(&self) -> PathBuf {
        self.root.join("engine.lock")
    }

    pub fn projects_file(&self) -> PathBuf {
        self.root.join("projects.json")
    }

    /// The folder of one project's data: its history, and nothing else yet.
    pub fn project_dir(&self, id: &str) -> PathBuf {
        self.root.join("projects").join(id)
    }

    /// The project's history repository.
    pub fn history(&self, id: &str) -> PathBuf {
        self.project_dir(id).join("history")
    }

    /// Staged copies during a snapshot; emptied afterwards.
    pub fn staging(&self) -> PathBuf {
        self.root.join("staging")
    }

    /// The project's comparison reports.
    pub fn reports(&self, id: &str) -> PathBuf {
        self.root.join("reports").join(id)
    }

    /// Takes the exclusive lock on `engine.lock`, so that one engine runs
    /// per data folder. The lock lasts as long as the returned value; the
    /// system also drops it when the process ends.
    pub fn lock(&self) -> Result<EngineLock, LockError> {
        let path = self.lock_file();
        let file = private_options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| LockError::Io {
                path: path.clone(),
                error,
            })?;
        match file.try_lock() {
            Ok(()) => Ok(EngineLock { _file: file, path }),
            Err(TryLockError::WouldBlock) => Err(LockError::Held(self.root.clone())),
            Err(TryLockError::Error(error)) => Err(LockError::Io { path, error }),
        }
    }
}

/// The exclusive lock on the data folder. Dropping it releases the lock.
#[derive(Debug)]
pub struct EngineLock {
    _file: File,
    path: PathBuf,
}

impl EngineLock {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Why the data folder could not be locked. On [`LockError::Held`] the host
/// sends a `fatal` event and exits with code 3.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("Another BookWorm engine is already using the data folder {}", .0.display())]
    Held(PathBuf),
    #[error("Cannot lock {}: {error}", .path.display())]
    Io { path: PathBuf, error: std::io::Error },
}

/// Creates a folder and its missing parents; the folder itself is made, or
/// set, readable by the owner only.
pub(crate) fn create_private_dir(path: &Path) -> Result<(), EngineError> {
    fs::create_dir_all(path).map_err(|e| EngineError::io("create the folder", path, &e))?;
    set_private(path, 0o700).map_err(|e| EngineError::io("protect the folder", path, &e))
}

#[cfg(unix)]
fn set_private(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let current = fs::metadata(path)?.permissions().mode() & 0o777;
    if current != mode {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn set_private(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

/// Options that create files readable by the owner only.
fn private_options() -> OpenOptions {
    #[allow(unused_mut)]
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

/// Writes a file whole or not at all: the bytes go to a new file beside it,
/// which is synced and then renamed over the old one. A crash leaves either
/// the old file or the new one. The file is readable by the owner only.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), EngineError> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let fail = |what: &str, at: &Path, error: std::io::Error| EngineError::io(what, at, &error);
    let folder = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    let temporary = folder.join(format!(
        ".{name}.{}-{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| {
        let mut file = private_options()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|e| fail("write", &temporary, e))?;
        file.write_all(bytes).map_err(|e| fail("write", &temporary, e))?;
        file.sync_all().map_err(|e| fail("write", &temporary, e))?;
        drop(file);
        fs::rename(&temporary, path).map_err(|e| fail("replace", path, e))
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written?;
    // The rename itself reaches the disk when the folder is synced.
    #[cfg(unix)]
    if let Ok(folder) = File::open(folder) {
        let _ = folder.sync_all();
    }
    Ok(())
}

/// Empties a folder, keeping the folder itself.
pub(crate) fn empty_dir(path: &Path) -> Result<(), EngineError> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(EngineError::io("read", path, &error)),
    };
    for entry in entries {
        let entry = entry.map_err(|e| EngineError::io("read", path, &e))?;
        let child = entry.path();
        let removed = match entry.file_type() {
            Ok(kind) if kind.is_dir() => fs::remove_dir_all(&child),
            _ => fs::remove_file(&child),
        };
        removed.map_err(|e| EngineError::io("remove", &child, &e))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(text: &str) -> Option<OsString> {
        Some(OsString::from(text))
    }

    #[test]
    fn data_folder_resolution() {
        let home = Some(PathBuf::from("/Users/ola"));
        // The option wins, then the variable.
        assert_eq!(
            data_dir_from(Some(Path::new("/data")), os("/env"), home.clone(), None, true),
            Some(PathBuf::from("/data"))
        );
        assert_eq!(
            data_dir_from(None, os("/env"), home.clone(), os("/xdg"), false),
            Some(PathBuf::from("/env"))
        );
        assert_eq!(
            data_dir_from(Some(Path::new("")), os(""), home.clone(), None, true),
            Some(PathBuf::from("/Users/ola/Library/Application Support/BookWorm"))
        );
        // macOS ignores XDG.
        assert_eq!(
            data_dir_from(None, None, home.clone(), os("/xdg"), true),
            Some(PathBuf::from("/Users/ola/Library/Application Support/BookWorm"))
        );
        assert_eq!(
            data_dir_from(None, None, home.clone(), os("/xdg"), false),
            Some(PathBuf::from("/xdg/bookworm"))
        );
        // A relative XDG_DATA_HOME is ignored.
        assert_eq!(
            data_dir_from(None, None, home.clone(), os("relative"), false),
            Some(PathBuf::from("/Users/ola/.local/share/bookworm"))
        );
        assert_eq!(data_dir_from(None, None, None, None, true), None);
        assert_eq!(data_dir_from(None, None, None, None, false), None);
        // A relative path is made absolute.
        let relative = data_dir_from(Some(Path::new("data")), None, None, None, false).expect("a path");
        assert!(relative.is_absolute());
        assert!(relative.ends_with("data"));
    }

    #[cfg(unix)]
    #[test]
    fn the_data_folder_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("deep/data");
        let data = DataDir::open(&root).expect("data folder");
        let mode = |path: &Path| fs::metadata(path).expect("metadata").permissions().mode() & 0o777;
        assert_eq!(mode(data.root()), 0o700);
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).expect("loosen");
        DataDir::open(&root).expect("again");
        assert_eq!(mode(&root), 0o700);

        let file = root.join("projects.json");
        write_atomic(&file, b"one").expect("write");
        assert_eq!(mode(&file), 0o600);
        assert_eq!(data.lock().map(|lock| mode(lock.path())).expect("lock"), 0o600);
    }

    #[test]
    fn one_lock_per_data_folder() {
        let dir = tempfile::tempdir().expect("temp dir");
        let data = DataDir::open(dir.path()).expect("data folder");
        let lock = data.lock().expect("first lock");
        let again = DataDir::open(dir.path()).expect("data folder");
        match again.lock() {
            Err(LockError::Held(path)) => assert_eq!(path, data.root()),
            other => panic!("expected the lock to be held, got {other:?}"),
        }
        drop(lock);
        again.lock().expect("free after the first is dropped");
    }

    #[test]
    fn atomic_writes_replace_whole_files_and_leave_nothing_behind() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("projects.json");
        write_atomic(&file, b"first").expect("write");
        write_atomic(&file, b"second").expect("write");
        assert_eq!(fs::read(&file).expect("read"), b"second");
        let names: Vec<_> = fs::read_dir(dir.path())
            .expect("list")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(names, [OsString::from("projects.json")]);

        // A write that cannot rename leaves the old file and no temporary.
        let folder_in_the_way = dir.path().join("folder");
        fs::create_dir_all(folder_in_the_way.join("inside")).expect("folder");
        assert!(write_atomic(&folder_in_the_way, b"x").is_err());
        let names = fs::read_dir(dir.path()).expect("list").count();
        assert_eq!(names, 2);
    }

    #[test]
    fn emptying_a_folder_keeps_it() {
        let dir = tempfile::tempdir().expect("temp dir");
        let staging = dir.path().join("staging");
        fs::create_dir_all(staging.join("1/Document fonts")).expect("folders");
        fs::write(staging.join("1/a.indd"), b"x").expect("file");
        fs::write(staging.join("loose"), b"x").expect("file");
        empty_dir(&staging).expect("empty");
        assert!(staging.is_dir());
        assert_eq!(fs::read_dir(&staging).expect("list").count(), 0);
        empty_dir(&dir.path().join("missing")).expect("nothing to empty");
    }
}
