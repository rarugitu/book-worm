//! Editable labels and notes (SN-2, SN-8).
//!
//! Snapshots are immutable, so their labels live apart, under
//! `refs/bookworm/labels`: a chain of commits whose tree holds one
//! `<snapshot-id>.json` per labelled snapshot. Each edit is a new commit
//! on top, so earlier labels stay in the history (ST-9).

use crate::error::{Result, StoreError};
use crate::ids::{SnapshotId, unix_seconds};
use crate::records::{LABEL_FORMAT, Label, LabelRecord};
use crate::repo::{BLOB_MODE, LABELS, ProjectRepo, json_bytes, ref_target, signature};

impl ProjectRepo {
    /// Sets a snapshot's label and note. Empty texts count as none; with
    /// neither, the snapshot has no label from then on.
    pub fn set_label(&self, id: &SnapshotId, label: &Label) -> Result<()> {
        self.snapshot_commit(id)?;
        let clean = |text: &Option<String>| text.as_ref().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        let label = Label {
            label: clean(&label.label),
            note: clean(&label.note),
        };
        let current = ref_target(&self.repo, LABELS)?;
        let current_tree = match current {
            Some(commit) => Some(self.repo.find_commit(commit)?.tree()?),
            None => None,
        };
        let name = format!("{id}.json");
        let mut builder = self.repo.treebuilder(current_tree.as_ref())?;
        if label == Label::default() {
            if builder.get(&name)?.is_none() {
                return Ok(());
            }
            builder.remove(&name)?;
        } else {
            let record = LabelRecord {
                format: LABEL_FORMAT.to_string(),
                label,
            };
            builder.insert(&name, self.repo.blob(&json_bytes(&record)?)?, BLOB_MODE)?;
        }
        let tree = builder.write()?;
        if current_tree.as_ref().map(|t| t.id()) == Some(tree) {
            return Ok(());
        }
        let tree = self.repo.find_tree(tree)?;
        let author = signature(unix_seconds(std::time::SystemTime::now())?)?;
        let parent = match current {
            Some(oid) => Some(self.repo.find_commit(oid)?),
            None => None,
        };
        let parents: Vec<&git2::Commit<'_>> = parent.iter().collect();
        let message = format!("Label snapshot {id}\n\nSnapshot-Id: {id}\n");
        let commit = self.repo.commit(None, &author, &author, &message, &tree, &parents)?;
        let log = format!("bookworm: label {id}");
        match current {
            Some(old) => self.repo.reference_matching(LABELS, commit, true, old, &log),
            None => self.repo.reference(LABELS, commit, false, &log),
        }
        .map_err(|e| match e.code() {
            git2::ErrorCode::Exists | git2::ErrorCode::Modified | git2::ErrorCode::Locked => StoreError::Conflict,
            _ => StoreError::Git(e),
        })?;
        Ok(())
    }

    /// A snapshot's label and note, if it has any.
    pub fn label(&self, id: &SnapshotId) -> Result<Option<Label>> {
        Ok(self
            .labels()?
            .into_iter()
            .find(|(s, _)| s == id)
            .map(|(_, label)| label))
    }

    /// Every labelled snapshot, by snapshot ID.
    pub fn labels(&self) -> Result<Vec<(SnapshotId, Label)>> {
        let Some(commit) = ref_target(&self.repo, LABELS)? else {
            return Ok(Vec::new());
        };
        let tree = self.repo.find_commit(commit)?.tree()?;
        let mut labels = Vec::new();
        for entry in tree.iter() {
            let Ok(name) = entry.name() else {
                continue;
            };
            let Some(id) = name.strip_suffix(".json").and_then(|id| SnapshotId::new(id).ok()) else {
                continue;
            };
            let blob = self.repo.find_blob(entry.id())?;
            let record: LabelRecord = serde_json::from_slice(blob.content())
                .map_err(|e| StoreError::corrupt(format!("bad label {name}: {e}")))?;
            labels.push((id, record.label));
        }
        Ok(labels)
    }
}
