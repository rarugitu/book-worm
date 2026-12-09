//! Restoring a file's version (RS-1, RS-2).
//!
//! The file is rebuilt from its chunks into a new path, never over an
//! existing file, and checked against the size and SHA-256 recorded when
//! it was captured. A copy that fails the check is removed.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use git2::Oid;
use sha2::{Digest, Sha256};

use crate::error::{Result, StoreError};
use crate::ids::{FileId, SnapshotId};
use crate::repo::ProjectRepo;

/// A restored file, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredFile {
    pub path: PathBuf,
    pub size: u64,
    pub sha256: String,
}

impl ProjectRepo {
    /// Rebuilds a file's version at `target`. Fails if `target` exists:
    /// originals are never overwritten (RS-1). Missing parent folders are
    /// created.
    pub fn restore_file(&self, id: &SnapshotId, file: &FileId, target: &Path) -> Result<RestoredFile> {
        if let Some(parent) = target.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| StoreError::io(parent, e))?;
            }
        }
        // create_new checks and creates in one step, so nothing written in
        // between can be overwritten.
        let mut out = match OpenOptions::new().write(true).create_new(true).open(target) {
            Ok(out) => out,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                return Err(StoreError::TargetExists(target.to_path_buf()));
            }
            Err(e) => return Err(StoreError::io(target, e)),
        };
        let result = self.write_file(id, file, &mut out).and_then(|checked| {
            out.sync_all().map_err(|e| StoreError::io(target, e))?;
            Ok(checked)
        });
        drop(out);
        match result {
            Ok((size, sha256)) => Ok(RestoredFile {
                path: target.to_path_buf(),
                size,
                sha256,
            }),
            Err(error) => {
                // The partial copy is ours: create_new made it.
                let _ = fs::remove_file(target);
                Err(error)
            }
        }
    }

    /// Rebuilds a file's version into any writer and checks it. Returns the
    /// size and the SHA-256. The weekly check (ST-8) uses this with a sink.
    pub fn write_file(&self, id: &SnapshotId, file: &FileId, out: &mut dyn Write) -> Result<(u64, String)> {
        let meta = self.file(id, file)?;
        let list = self.chunk_list(id, file)?;
        let mut hasher = Sha256::new();
        let mut size = 0u64;
        for entry in &list.chunks {
            let oid =
                Oid::from_str(&entry.id).map_err(|_| StoreError::corrupt(format!("bad chunk ID {}", entry.id)))?;
            let blob = self
                .repo
                .find_blob(oid)
                .map_err(|e| StoreError::Mismatch(format!("chunk {} of {file} is missing: {e}", entry.id)))?;
            let data = blob.content();
            if data.len() as u64 != entry.size {
                return Err(StoreError::Mismatch(format!(
                    "chunk {} has {} bytes, the list says {}",
                    entry.id,
                    data.len(),
                    entry.size
                )));
            }
            hasher.update(data);
            out.write_all(data).map_err(|e| StoreError::io("restored file", e))?;
            size += entry.size;
        }
        let sha256 = format!("{:x}", hasher.finalize());
        if size != meta.size {
            return Err(StoreError::Mismatch(format!(
                "{file} rebuilt to {size} bytes, captured with {}",
                meta.size
            )));
        }
        if sha256 != meta.sha256 {
            return Err(StoreError::Mismatch(format!(
                "{file} rebuilt with SHA-256 {sha256}, captured with {}",
                meta.sha256
            )));
        }
        Ok((size, sha256))
    }
}
