//! Online-only files in cloud folders (PRD PR-6).
//!
//! iCloud Drive, Dropbox, OneDrive, Google Drive and other apps built on
//! Apple's File Provider leave placeholders on disk for files they keep only
//! online. Opening a placeholder makes macOS download the file, so BookWorm
//! decides from metadata alone and never opens one.

use std::fs::Metadata;

/// The `st_flags` bit macOS sets on a placeholder whose content is not on
/// disk (`SF_DATALESS` in `<sys/stat.h>`).
const SF_DATALESS: u32 = 0x4000_0000;

/// The name suffix of the placeholders iCloud Drive used before the File
/// Provider.
const ICLOUD_SUFFIX: &str = ".icloud";

/// True when a file's flags (`st_flags`) mark a cloud placeholder whose
/// content is not on this Mac. It is kept apart from the macOS-only call so
/// that tests on every system cover it.
pub fn is_dataless(flags: u32) -> bool {
    flags & SF_DATALESS != 0
}

/// True when a file or folder is online-only. Reading metadata never starts
/// a download. Always false outside macOS.
pub(crate) fn is_online_only(metadata: &Metadata) -> bool {
    is_dataless(file_flags(metadata))
}

#[cfg(target_os = "macos")]
fn file_flags(metadata: &Metadata) -> u32 {
    use std::os::macos::fs::MetadataExt;
    metadata.st_flags()
}

#[cfg(not(target_os = "macos"))]
fn file_flags(_metadata: &Metadata) -> u32 {
    0
}

/// The name of the file behind a legacy iCloud placeholder: `Chapter.indd`
/// for `.Chapter.indd.icloud`. Older iCloud Drive versions replaced a file
/// that was not downloaded with such a hidden file.
pub(crate) fn icloud_placeholder_target(name: &str) -> Option<&str> {
    let inner = name.strip_prefix('.')?;
    let cut = inner.len().checked_sub(ICLOUD_SUFFIX.len())?;
    if !inner.get(cut..)?.eq_ignore_ascii_case(ICLOUD_SUFFIX) {
        return None;
    }
    inner.get(..cut).filter(|real| !real.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dataless_flag() {
        assert!(!is_dataless(0));
        assert!(is_dataless(0x4000_0000));
        // With UF_COMPRESSED and UF_HIDDEN beside it.
        assert!(is_dataless(0x4000_8020));
        assert!(!is_dataless(0x0000_8020));
        assert!(!is_dataless(0x8000_0000));
        assert!(is_dataless(u32::MAX));
    }

    #[test]
    fn local_files_are_not_online_only() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("Chapter.indd");
        std::fs::write(&file, b"bytes").expect("write");
        let metadata = std::fs::symlink_metadata(&file).expect("metadata");
        assert!(!is_online_only(&metadata));
    }

    #[test]
    fn icloud_placeholder_names() {
        assert_eq!(
            icloud_placeholder_target(".Chapter 1.indd.icloud"),
            Some("Chapter 1.indd")
        );
        assert_eq!(
            icloud_placeholder_target(".Rozdział.indd.iCloud"),
            Some("Rozdział.indd")
        );
        assert_eq!(icloud_placeholder_target(".x.icloud"), Some("x"));
        assert_eq!(icloud_placeholder_target("Chapter.indd.icloud"), None);
        assert_eq!(icloud_placeholder_target(".Chapter.indd"), None);
        assert_eq!(icloud_placeholder_target(".icloud"), None);
        assert_eq!(icloud_placeholder_target("..icloud"), None);
        assert_eq!(icloud_placeholder_target(".ł"), None);
        assert_eq!(icloud_placeholder_target(".łłłł"), None);
    }
}
