//! Text revisions added after a snapshot (ST-5).
//!
//! Text that arrives later, such as a "text pending" retry or the plugin's
//! re-extraction (PL-10), goes to `refs/bookworm/text/<snapshot-id>`, so
//! the snapshot commit never changes (SN-6). The ref is a chain of commits,
//! one per revision. Its tree holds `files/<file-id>/<extractor-kind>/`,
//! laid out like a snapshot's `text/` folder. Each version has at most one
//! text per kind of extractor, and none is ever replaced.

use bookworm_core::{Extractor, ExtractorKind, TextModel};
use git2::{Oid, Tree};

use crate::error::{Result, StoreError};
use crate::ids::{FileId, SnapshotId, unix_seconds};
use crate::records::TextOrder;
use crate::repo::read_json;
use crate::repo::{ProjectRepo, TEXT_PREFIX, insert_tree_at, ref_target, signature, subtree};
use crate::text::{ORDER_FILE, kind_name, read_text_tree, tree_extractor_kind, write_text_tree};

/// Which revision to read first when several exist: InDesign's own export
/// is the most faithful (DF-10).
const PREFERENCE: [&str; 3] = ["plugin", "converter", "idml"];

impl ProjectRepo {
    /// Stores text extracted after the snapshot. Fails if the version
    /// already has text from the same kind of extractor.
    pub fn add_text_revision(&self, id: &SnapshotId, file: &FileId, model: &TextModel) -> Result<()> {
        let file_tree = self.file_tree(id, file)?;
        let kind = kind_name(model.extractor.kind);
        let exists = || StoreError::RevisionExists {
            snapshot: id.to_string(),
            file: file.to_string(),
            extractor: kind.clone(),
        };
        if let Some(entry) = file_tree.get_name("text") {
            if tree_extractor_kind(&self.repo, &self.repo.find_tree(entry.id())?)? == model.extractor.kind {
                return Err(exists());
            }
        }
        let refname = format!("{TEXT_PREFIX}{id}");
        let current = ref_target(&self.repo, &refname)?;
        let current_tree = match current {
            Some(commit) => Some(self.repo.find_commit(commit)?.tree()?),
            None => None,
        };
        let path = format!("files/{file}/{kind}");
        if let Some(tree) = &current_tree {
            if subtree(&self.repo, tree, &path)?.is_some() {
                return Err(exists());
            }
        }

        let text = write_text_tree(&self.repo, model)?;
        let tree = insert_tree_at(
            &self.repo,
            current_tree.as_ref(),
            &["files", file.as_str(), &kind],
            text,
        )?;
        let tree = self.repo.find_tree(tree)?;
        let author = signature(unix_seconds(std::time::SystemTime::now())?)?;
        let parent = match current {
            Some(oid) => Some(self.repo.find_commit(oid)?),
            None => None,
        };
        let parents: Vec<&git2::Commit<'_>> = parent.iter().collect();
        let message = format!(
            "Text of {file} in snapshot {id} from the {}\n\nSnapshot-Id: {id}\nFile: {file}\nExtractor: {kind}\n",
            model.extractor
        );
        let commit = self.repo.commit(None, &author, &author, &message, &tree, &parents)?;
        let log = format!("bookworm: text revision for {id}");
        match current {
            Some(old) => self.repo.reference_matching(&refname, commit, true, old, &log),
            None => self.repo.reference(&refname, commit, false, &log),
        }
        .map_err(|e| match e.code() {
            git2::ErrorCode::Exists | git2::ErrorCode::Modified | git2::ErrorCode::Locked => StoreError::Conflict,
            _ => StoreError::Git(e),
        })?;
        Ok(())
    }

    /// Every text a version has: the captured one first, then the later
    /// revisions, the most faithful first.
    pub fn text_revisions(&self, id: &SnapshotId, file: &FileId) -> Result<Vec<Extractor>> {
        let mut extractors = Vec::new();
        if let Some(extractor) = self.file(id, file)?.extractor {
            extractors.push(extractor);
        }
        for tree in self.later_text_revisions(id, file)? {
            let order: TextOrder = read_json(&self.repo, &self.repo.find_tree(tree)?, ORDER_FILE)?;
            extractors.push(order.extractor);
        }
        Ok(extractors)
    }

    /// A version's text from one kind of extractor, captured or added
    /// later. Diffs compare texts of the same kind (DF-10).
    pub fn text_from(&self, id: &SnapshotId, file: &FileId, kind: ExtractorKind) -> Result<Option<TextModel>> {
        let file_tree = self.file_tree(id, file)?;
        if let Some(entry) = file_tree.get_name("text") {
            let tree = self.repo.find_tree(entry.id())?;
            if tree_extractor_kind(&self.repo, &tree)? == kind {
                return Ok(Some(read_text_tree(&self.repo, &tree)?));
            }
        }
        let Some(folder) = self.revision_folder(id, file)? else {
            return Ok(None);
        };
        match folder.get_name(&kind_name(kind)) {
            Some(entry) => Ok(Some(read_text_tree(&self.repo, &self.repo.find_tree(entry.id())?)?)),
            None => Ok(None),
        }
    }

    /// The text trees added after the snapshot for one file, the most
    /// faithful first.
    pub(crate) fn later_text_revisions(&self, id: &SnapshotId, file: &FileId) -> Result<Vec<Oid>> {
        let Some(folder) = self.revision_folder(id, file)? else {
            return Ok(Vec::new());
        };
        let mut found: Vec<(usize, String, Oid)> = folder
            .iter()
            .filter_map(|entry| {
                let name = entry.name().ok()?.to_string();
                let rank = PREFERENCE.iter().position(|p| *p == name).unwrap_or(PREFERENCE.len());
                Some((rank, name, entry.id()))
            })
            .collect();
        found.sort();
        Ok(found.into_iter().map(|(_, _, oid)| oid).collect())
    }

    /// `files/<file-id>` in the snapshot's text ref, if anything is there.
    fn revision_folder(&self, id: &SnapshotId, file: &FileId) -> Result<Option<Tree<'_>>> {
        let Some(commit) = ref_target(&self.repo, &format!("{TEXT_PREFIX}{id}"))? else {
            return Ok(None);
        };
        let tree = self.repo.find_commit(commit)?.tree()?;
        subtree(&self.repo, &tree, &format!("files/{file}"))
    }
}
