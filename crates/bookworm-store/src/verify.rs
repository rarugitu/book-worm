//! Checking a history (NFR-5; the local half of ST-8's weekly check).
//!
//! Every snapshot on main must have its chunk ref, every chunk its file
//! lists must be in that ref and in the object store with the listed
//! size, and the stored text must rebuild. With `rebuild`, every distinct
//! file version is also rebuilt and checked against its SHA-256.

use std::collections::HashSet;
use std::io;

use git2::{Oid, Tree};
use serde::Serialize;

use crate::error::Result;
use crate::ids::{FileId, SnapshotId};
use crate::records::{ChunkList, FileMeta, ProjectRecord};
use crate::repo::{CHUNKS_PREFIX, ProjectRepo, read_json, ref_target, subtree};
use crate::snapshot::SnapshotInfo;
use crate::text::read_text_tree;

/// What a check found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct VerifyReport {
    pub snapshots: usize,
    /// File versions checked, counting each snapshot's files.
    pub files: usize,
    /// Chunk uses checked.
    pub chunks: usize,
    /// Bytes rebuilt and hashed.
    pub bytes_rebuilt: u64,
    /// Everything that is wrong. Empty for a sound history.
    pub problems: Vec<String>,
    /// Chunk refs of snapshots that are not in the history, left by a
    /// crash between the chunk ref and main. Harmless: nothing reads them.
    pub unused_chunk_refs: Vec<String>,
}

impl VerifyReport {
    pub fn is_ok(&self) -> bool {
        self.problems.is_empty()
    }
}

impl ProjectRepo {
    /// Checks the whole history. Problems are reported, not returned as
    /// errors, so one damaged snapshot does not hide the others.
    pub fn verify(&self, rebuild: bool) -> Result<VerifyReport> {
        let mut report = VerifyReport::default();
        let mut seen: HashSet<SnapshotId> = HashSet::new();
        let mut rebuilt: HashSet<Oid> = HashSet::new();
        let mut texts: HashSet<Oid> = HashSet::new();
        let odb = self.repo.odb()?;

        let mut next = self.main_tip()?;
        while let Some(oid) = next {
            let commit = self.repo.find_commit(oid)?;
            next = commit.parent_ids().next();
            report.snapshots += 1;
            if commit.parent_count() > 1 {
                report.problems.push(format!("commit {oid} on main is a merge"));
            }
            let info = match SnapshotInfo::from_commit(&commit) {
                Ok(info) => info,
                Err(e) => {
                    report.problems.push(format!("commit {oid}: {e}"));
                    continue;
                }
            };
            let id = info.id;
            if !seen.insert(id.clone()) {
                report.problems.push(format!("snapshot ID {id} is used twice"));
            }
            let chunk_tree = match ref_target(&self.repo, &format!("{CHUNKS_PREFIX}{id}"))? {
                Some(chunks) => Some(self.repo.find_commit(chunks)?.tree()?),
                None => {
                    report.problems.push(format!("snapshot {id} has no chunk ref"));
                    None
                }
            };
            let tree = commit.tree()?;
            let project: ProjectRecord = match read_json(&self.repo, &tree, "project.json") {
                Ok(project) => project,
                Err(e) => {
                    report.problems.push(format!("snapshot {id}: {e}"));
                    continue;
                }
            };
            for file in &project.files {
                report.files += 1;
                let problems = self.check_file(&id, &file.id, &tree, chunk_tree.as_ref(), &odb, &mut report);
                if let Err(e) = problems {
                    report.problems.push(format!("snapshot {id}, file {}: {e}", file.id));
                    continue;
                }
                let Some(file_tree) = subtree(&self.repo, &tree, &format!("files/{}", file.id))? else {
                    continue;
                };
                if let Some(text) = file_tree.get_name("text") {
                    if texts.insert(text.id()) {
                        if let Err(e) = read_text_tree(&self.repo, &self.repo.find_tree(text.id())?) {
                            report.problems.push(format!("snapshot {id}, file {}: {e}", file.id));
                        }
                    }
                }
                if rebuild && rebuilt.insert(file_tree.id()) {
                    match self.write_file(&id, &file.id, &mut io::sink()) {
                        Ok((size, _)) => report.bytes_rebuilt += size,
                        Err(e) => report.problems.push(format!("snapshot {id}, file {}: {e}", file.id)),
                    }
                }
            }
        }

        for reference in self.repo.references_glob(&format!("{CHUNKS_PREFIX}*"))?.names() {
            let name = reference?;
            let id = name.strip_prefix(CHUNKS_PREFIX).unwrap_or(name);
            if SnapshotId::new(id).map_or(true, |id| !seen.contains(&id)) {
                report.unused_chunk_refs.push(id.to_string());
            }
        }
        report.unused_chunk_refs.sort();
        Ok(report)
    }

    /// Checks one file version's records and chunks; problems go into the
    /// report, unreadable records come back as an error.
    fn check_file(
        &self,
        id: &SnapshotId,
        file: &FileId,
        tree: &Tree<'_>,
        chunk_tree: Option<&Tree<'_>>,
        odb: &git2::Odb<'_>,
        report: &mut VerifyReport,
    ) -> Result<()> {
        let meta: FileMeta = read_json(&self.repo, tree, &format!("files/{file}/meta.json"))?;
        let list: ChunkList = read_json(&self.repo, tree, &format!("files/{file}/chunks.json"))?;
        let total: u64 = list.chunks.iter().map(|c| c.size).sum();
        if list.size != meta.size || total != meta.size {
            report.problems.push(format!(
                "snapshot {id}, file {file}: size {} but chunks add up to {total}",
                meta.size
            ));
        }
        for entry in &list.chunks {
            report.chunks += 1;
            let problem = |what: &str| format!("snapshot {id}, file {file}: chunk {} {what}", entry.id);
            let Ok(oid) = Oid::from_str(&entry.id) else {
                report.problems.push(problem("has a bad ID"));
                continue;
            };
            match odb.read_header(oid) {
                Ok((size, _)) if size as u64 == entry.size => {}
                Ok((size, _)) => report
                    .problems
                    .push(problem(&format!("has {size} bytes, not {}", entry.size))),
                Err(_) => report.problems.push(problem("is missing")),
            }
            if let Some(chunk_tree) = chunk_tree {
                let path = format!("{}/{}", entry.id.get(..2).unwrap_or(""), entry.id);
                let anchored = chunk_tree
                    .get_path(std::path::Path::new(&path))
                    .is_ok_and(|e| e.id() == oid);
                if !anchored {
                    report.problems.push(problem("is not in the snapshot's chunk ref"));
                }
            }
        }
        Ok(())
    }
}
