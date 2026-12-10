//! The link file, `link.json`: the port, the per-install secret and the
//! staging folder, readable by the owner only (PRD §12.5, NFR-7).
//!
//! The plugin reads it with `plugin/src/config.js`, which wants:
//!
//! - `port`, one of the ports in the plugin's manifest;
//! - `secret`, a string of at least 32 characters;
//! - `staging`, an absolute path without `..`.

use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path};

use serde::Serialize;
use serde_json::Value;

use crate::LinkError;

/// The shortest secret the plugin accepts.
pub(crate) const MIN_SECRET_CHARS: usize = 32;
/// Who wrote the file. The stub agent replaces a link file only if it wrote
/// it, so this keeps it from overwriting the real agent's file.
const WRITER: &str = "bookworm agent";

#[derive(Serialize)]
struct Contents<'a> {
    port: u16,
    secret: &'a str,
    staging: &'a str,
    writer: &'a str,
}

/// Whether a secret is one the plugin accepts and that fits in an HTTP
/// header: 32 or more visible ASCII characters.
pub(crate) fn usable_secret(secret: &str) -> bool {
    secret.len() >= MIN_SECRET_CHARS && secret.bytes().all(|byte| byte.is_ascii_graphic())
}

/// The secret in an existing link file, if the file holds a usable one.
pub(crate) fn existing_secret(path: &Path) -> Option<String> {
    let text = fs::read(path).ok()?;
    let value: Value = serde_json::from_slice(&text).ok()?;
    let secret = value.get("secret")?.as_str()?;
    usable_secret(secret).then(|| secret.to_string())
}

/// A new secret: 32 bytes from the operating system, as 64 hexadecimal
/// digits.
pub(crate) fn new_secret() -> Result<String, LinkError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| LinkError::Random(error.to_string()))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Checks the staging folder as the plugin will: an absolute path in
/// UTF-8, without `..`. Returns it as a string.
pub(crate) fn staging_text(staging: &Path) -> Result<&str, LinkError> {
    let text = staging
        .to_str()
        .ok_or_else(|| LinkError::Config(format!("the staging folder {} is not UTF-8", staging.display())))?;
    if !text.starts_with('/') || staging.components().any(|part| part == Component::ParentDir) {
        return Err(LinkError::Config(format!(
            "the staging folder {text} must be an absolute path without '..'"
        )));
    }
    Ok(text)
}

/// Writes the link file: its folder is created readable by the owner only,
/// and the file is written to a temporary file with mode 0600 and renamed
/// into place, so the plugin never reads half a file.
pub(crate) fn write(path: &Path, port: u16, secret: &str, staging: &str) -> Result<(), LinkError> {
    let failed = |source: io::Error| LinkError::LinkFile {
        path: path.to_path_buf(),
        source,
    };
    let contents = Contents {
        port,
        secret,
        staging,
        writer: WRITER,
    };
    let mut text = serde_json::to_string_pretty(&contents).map_err(|error| failed(io::Error::other(error)))?;
    text.push('\n');

    let parent = path.parent().filter(|parent| !parent.as_os_str().is_empty());
    if let Some(parent) = parent {
        create_private_dir(parent).map_err(failed)?;
    }
    let name = path
        .file_name()
        .ok_or_else(|| failed(io::Error::new(io::ErrorKind::InvalidInput, "the link file has no name")))?;
    let mut temporary_name = name.to_os_string();
    temporary_name.push(format!(".{}.tmp", std::process::id()));
    let temporary = path.with_file_name(temporary_name);

    let result = write_private(&temporary, text.as_bytes()).and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.map_err(failed)
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    // The mode above applies only to a new file.
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_secrets_are_long_and_differ() {
        let a = new_secret().unwrap();
        let b = new_secret().unwrap();
        assert_eq!(a.len(), 64);
        assert!(usable_secret(&a));
        assert_ne!(a, b);
    }

    #[test]
    fn usable_secrets() {
        assert!(usable_secret(&"k".repeat(32)));
        assert!(!usable_secret(&"k".repeat(31)));
        assert!(!usable_secret(&format!("{} ", "k".repeat(32))));
        assert!(!usable_secret(&"ż".repeat(20)));
    }

    #[test]
    fn staging_rules() {
        assert_eq!(staging_text(Path::new("/data/staging")).unwrap(), "/data/staging");
        assert!(staging_text(Path::new("data/staging")).is_err());
        assert!(staging_text(Path::new("/data/../staging")).is_err());
    }
}
