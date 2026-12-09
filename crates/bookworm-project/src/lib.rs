//! BookWorm projects: the files a project tracks, and its settings (PRD
//! §8.2).
//!
//! [`scan`] lists a project's documents, templates and books, as the agent
//! does before each snapshot, and [`Settings`] hold each project's own
//! settings (PR-7).
//!
//! Nothing here writes to the owner's files (AG-4). They are only read, and
//! files that a cloud service keeps online only are never even opened,
//! since opening one makes macOS download it (PR-6).

mod cloud;
mod scan;
mod settings;
#[cfg(test)]
mod test_util;

pub use cloud::is_dataless;
pub use scan::{FileKind, FoundFile, Scan, ScanError, ScanWarning, WarningKind, scan, unix_nanos};
pub use settings::{Settings, SettingsError, SnapshotTime, TimeError};
