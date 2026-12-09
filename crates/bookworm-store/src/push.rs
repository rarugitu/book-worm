//! Pushing the history to its remote (ST-6).
//!
//! libgit2 is built here without SSH or HTTPS, so pushes go through the
//! `git` command line, which also brings the owner's SSH setup. One
//! atomic push carries every ref: the remote never holds a snapshot
//! without its chunks. The refspecs do not force, so the remote refuses
//! anything that is not a fast-forward, and history stays append-only
//! there too (ST-9).

use std::process::Command;

use crate::error::{Result, StoreError};
use crate::repo::ProjectRepo;

/// The refs a push carries.
const REFSPECS: [&str; 2] = ["refs/heads/main:refs/heads/main", "refs/bookworm/*:refs/bookworm/*"];

impl ProjectRepo {
    /// Pushes every ref to `remote`, a git URL or path, in one atomic push.
    /// An empty history has nothing to push.
    pub fn push(&self, remote: &str) -> Result<()> {
        let failed = |message: String| StoreError::Push {
            remote: remote.to_string(),
            message,
        };
        if remote.is_empty() || remote.starts_with('-') {
            return Err(failed("not a remote address".to_string()));
        }
        if self.main_tip()?.is_none() {
            return Ok(());
        }
        let output = Command::new("git")
            .arg("--git-dir")
            .arg(self.path())
            .args(["push", "--atomic", "--porcelain"])
            .arg(remote)
            .args(REFSPECS)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .map_err(|e| failed(format!("cannot run git: {e}")))?;
        if output.status.success() {
            return Ok(());
        }
        let mut message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let rejected: Vec<&str> = stdout.lines().filter(|l| l.starts_with('!')).collect();
        if !rejected.is_empty() {
            message = format!("{message}\n{}", rejected.join("\n")).trim().to_string();
        }
        Err(failed(message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo::MAIN;

    #[test]
    fn main_is_pushed_by_name() {
        assert!(REFSPECS[0].starts_with(MAIN));
        assert!(REFSPECS.iter().all(|spec| !spec.starts_with('+')), "never force");
    }
}
