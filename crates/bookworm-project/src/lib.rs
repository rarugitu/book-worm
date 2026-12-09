//! BookWorm projects: the files a project tracks, its settings, what changed
//! since the last snapshot, and staged copies (PRD §8.2, §8.4, §12.2).
//!
//! Before each snapshot the agent:
//!
//! 1. lists the project's documents, templates and books with [`scan`];
//! 2. compares them with the previous snapshot's records with
//!    [`detect_changes`], and takes no snapshot if nothing changed (SN-1);
//! 3. copies each new or changed file, with its Document fonts folder, into
//!    a staging folder with [`stage`], which checks that the copy is stable
//!    (SN-3).
//!
//! [`Settings`] hold each project's own settings (PR-7), and
//! [`check_nesting`] warns when a new project's folder overlaps another
//! project's (PR-9).
//!
//! Nothing here writes to the owner's files (AG-4). They are only read, and
//! files that a cloud service keeps online only are never even opened,
//! since opening one makes macOS download it (PR-6).

mod changes;
mod cloud;
mod hash;
mod nesting;
mod scan;
mod settings;
mod stage;
#[cfg(test)]
mod test_util;

pub use changes::{Change, Changes, FileChange, FileRecord, detect_changes};
pub use cloud::is_dataless;
pub use hash::{ParseHashError, Sha256Hash};
pub use nesting::{Nesting, Overlap, check_nesting};
pub use scan::{FileKind, FoundFile, Scan, ScanError, ScanWarning, WarningKind, scan, unix_nanos};
pub use settings::{Settings, SettingsError, SnapshotTime, TimeError};
pub use stage::{StageError, StageOptions, Staged, stage};
