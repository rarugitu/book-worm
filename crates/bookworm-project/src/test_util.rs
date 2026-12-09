//! Helpers shared by the tests.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use crate::Settings;

/// Writes a file under `root`, making its folders.
pub(crate) fn write_file(root: &Path, path: &str, bytes: &[u8]) -> PathBuf {
    let full = root.join(path);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).expect("create folders");
    }
    fs::write(&full, bytes).expect("write file");
    full
}

/// Sets a file's modification time, in seconds since the Unix epoch.
pub(crate) fn set_mtime(path: &Path, seconds: u64) {
    File::options()
        .write(true)
        .open(path)
        .expect("open for times")
        .set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
        .expect("set modification time");
}

/// Settings for a test project with these exclude patterns.
pub(crate) fn settings(root: &Path, exclude: &[&str]) -> Settings {
    Settings {
        exclude: exclude.iter().map(|p| p.to_string()).collect(),
        ..Settings::new("Test", root)
    }
}
