//! Restoring a snapshot, whole or in part, into a new folder (RS-1, RS-2,
//! AG-4).
//!
//! - The target must be an absolute path to a missing folder or an empty
//!   one, so nothing is ever overwritten.
//! - A target inside any project's folder, or inside the data folder, is
//!   refused: BookWorm never writes among the owner's tracked files.
//! - Files keep their paths relative to the project folder, and each is
//!   checked against its SHA-256 as it is written.
//! - If a file fails, what this restore wrote is removed again.

use std::fs;
use std::path::{Component, Path, PathBuf};

use bookworm_store::{FileId, SnapshotId};

use crate::api::{RestoreParams, RestoreResult, RestoredEntry};
use crate::engine::{Engine, no_snapshot, resolve};
use crate::error::EngineError;

impl Engine {
    /// `restore`.
    pub fn restore(&self, params: RestoreParams) -> Result<RestoreResult, EngineError> {
        let entry = self.project(&params.project)?;
        let target = &params.target;
        self.check_target(target)?;
        let repo = self
            .open_history(&entry.id)?
            .ok_or_else(|| no_snapshot(&params.snapshot))?;
        let snapshot = SnapshotId::new(&params.snapshot).map_err(|_| no_snapshot(&params.snapshot))?;
        let files = repo.files(&snapshot)?;
        let chosen: Vec<(FileId, String)> = match &params.files {
            None => files.into_iter().map(|(id, meta)| (id, meta.path)).collect(),
            Some(wanted) => {
                let mut chosen = Vec::with_capacity(wanted.len());
                for name in wanted {
                    let found = files
                        .iter()
                        .find(|(id, _)| id.as_str() == name)
                        .ok_or_else(|| EngineError::not_found(format!("Snapshot {snapshot} has no file {name}")))?;
                    if !chosen.iter().any(|(id, _): &(FileId, String)| id == &found.0) {
                        chosen.push((found.0.clone(), found.1.path.clone()));
                    }
                }
                chosen
            }
        };
        let mut paths = Vec::with_capacity(chosen.len());
        for (id, path) in &chosen {
            let relative = safe_relative(path).ok_or_else(|| {
                EngineError::failed(format!("File {id} has a path BookWorm will not write: {path:?}"))
            })?;
            paths.push((id, target.join(relative)));
        }

        let existed = target.exists();
        let mut restored = Vec::with_capacity(paths.len());
        for (id, path) in paths {
            match repo.restore_file(&snapshot, id, &path) {
                Ok(file) => restored.push(RestoredEntry {
                    file: id.to_string(),
                    path: file.path,
                    bytes: file.size,
                }),
                Err(error) => {
                    undo(target, existed, &restored);
                    return Err(EngineError::failed(format!(
                        "Restoring {} failed, so nothing was restored: {}",
                        path.display(),
                        crate::error::capitalize(&error.to_string())
                    )));
                }
            }
        }
        Ok(RestoreResult { restored })
    }

    /// Refuses targets that are relative, not empty, or inside a project's
    /// folder or the data folder.
    fn check_target(&self, target: &Path) -> Result<(), EngineError> {
        if !target.is_absolute() {
            return Err(EngineError::bad_request(format!(
                "The restore target must be an absolute path, not {}",
                target.display()
            )));
        }
        let resolved = resolve(target);
        for project in self.projects() {
            if resolved.starts_with(resolve(&project.folder)) {
                return Err(EngineError::refused(format!(
                    "{} is inside the folder of project {:?}; BookWorm never writes there, so choose a folder \
                     elsewhere",
                    target.display(),
                    project.name
                )));
            }
        }
        if resolved.starts_with(resolve(self.data.root())) {
            return Err(EngineError::refused(format!(
                "{} is inside BookWorm's data folder; choose a folder elsewhere",
                target.display()
            )));
        }
        match fs::symlink_metadata(target) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(EngineError::io("check", target, &error)),
            Ok(metadata) if !metadata.is_dir() => Err(EngineError::refused(format!(
                "{} exists and is not a folder; restore into a new or empty folder",
                target.display()
            ))),
            Ok(_) => {
                let mut entries = fs::read_dir(target).map_err(|e| EngineError::io("read", target, &e))?;
                if entries.next().is_some() {
                    return Err(EngineError::refused(format!(
                        "{} is not empty; restore into a new or empty folder, so nothing is overwritten",
                        target.display()
                    )));
                }
                Ok(())
            }
        }
    }
}

/// A stored path as a relative path of plain names, or None for one that
/// could reach outside the target, as `../x` or `/x`.
fn safe_relative(path: &str) -> Option<PathBuf> {
    let relative = Path::new(path);
    let plain = relative.components().all(|c| matches!(c, Component::Normal(_)));
    (plain && !path.is_empty() && !path.contains('\\')).then(|| relative.to_path_buf())
}

/// Removes what a failed restore wrote: the whole target if it made it,
/// else the files and the folders they needed.
fn undo(target: &Path, existed: bool, restored: &[RestoredEntry]) {
    if !existed {
        let _ = fs::remove_dir_all(target);
        return;
    }
    for file in restored {
        let _ = fs::remove_file(&file.path);
    }
    // Folders made for the files are empty now; remove_dir leaves any
    // folder that is not.
    let mut folders: Vec<PathBuf> = restored
        .iter()
        .flat_map(|file| file.path.ancestors().skip(1).map(Path::to_path_buf).collect::<Vec<_>>())
        .filter(|folder| folder.starts_with(target) && folder != target)
        .collect();
    folders.sort_by_key(|folder| std::cmp::Reverse(folder.components().count()));
    folders.dedup();
    for folder in folders {
        let _ = fs::remove_dir(folder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_relative_paths_are_written() {
        assert_eq!(
            safe_relative("Chapters/01.indd"),
            Some(PathBuf::from("Chapters/01.indd"))
        );
        assert_eq!(safe_relative("Book.indb"), Some(PathBuf::from("Book.indb")));
        for bad in [
            "",
            "/etc/passwd",
            "../outside.indd",
            "a/../../b.indd",
            "./a.indd",
            "a\\b.indd",
        ] {
            assert_eq!(safe_relative(bad), None, "{bad}");
        }
    }
}
