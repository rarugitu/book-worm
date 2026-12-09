//! Projects whose folders overlap (PRD PR-9).
//!
//! A file under two project folders is versioned in both. That is allowed,
//! as for a template a series shares, but the owner should know when adding
//! the second project.

use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::settings::Settings;

/// How a new project's folder relates to an existing project's folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Overlap {
    /// They are the same folder.
    Same,
    /// The new folder lies inside the existing one.
    Inside,
    /// The new folder contains the existing one.
    Contains,
}

/// An existing project whose folder overlaps a new project's folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nesting {
    /// The existing project's name.
    pub project: String,
    /// The existing project's folder, resolved.
    pub root: PathBuf,
    pub overlap: Overlap,
}

impl fmt::Display for Nesting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let relation = match self.overlap {
            Overlap::Same => "is the folder of",
            Overlap::Inside => "lies inside the folder of",
            Overlap::Contains => "contains the folder of",
        };
        write!(
            f,
            "the new project's folder {relation} project {:?} ({})",
            self.project,
            self.root.display()
        )
    }
}

/// The existing projects whose folders contain, lie inside or are
/// `new_root`.
///
/// Paths are compared after resolving symbolic links, `.` and `..`, so two
/// spellings of one folder match. A folder that does not exist, such as one
/// on a drive that is not connected, is resolved as far as it exists and
/// taken as written beyond that.
pub fn check_nesting(new_root: &Path, existing: &[Settings]) -> Vec<Nesting> {
    let new_root = resolve(new_root);
    existing
        .iter()
        .filter_map(|project| {
            let root = resolve(&project.root);
            let overlap = if root == new_root {
                Overlap::Same
            } else if new_root.starts_with(&root) {
                Overlap::Inside
            } else if root.starts_with(&new_root) {
                Overlap::Contains
            } else {
                return None;
            };
            Some(Nesting {
                project: project.name.clone(),
                root,
                overlap,
            })
        })
        .collect()
}

/// An absolute path with links resolved in the part that exists, and `.`
/// and `..` resolved by name in the rest.
pub(crate) fn resolve(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    for existing in absolute.ancestors() {
        let Ok(mut resolved) = fs::canonicalize(existing) else {
            continue;
        };
        let rest = absolute.strip_prefix(existing).unwrap_or(Path::new(""));
        for component in rest.components() {
            match component {
                Component::Normal(name) => resolved.push(name),
                Component::ParentDir => {
                    resolved.pop();
                }
                Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
            }
        }
        return resolved;
    }
    absolute
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::settings;

    fn overlaps(new_root: &Path, existing: &[Settings]) -> Vec<(String, Overlap)> {
        check_nesting(new_root, existing)
            .into_iter()
            .map(|n| (n.project, n.overlap))
            .collect()
    }

    fn project(name: &str, root: &Path) -> Settings {
        Settings {
            name: name.into(),
            ..settings(root, &[])
        }
    }

    #[test]
    fn finds_folders_inside_around_and_equal() {
        let dir = tempfile::tempdir().expect("temp dir");
        let base = dir.path();
        for folder in ["Series/Book", "Series/Book 2", "Series/Book/Covers", "Other"] {
            fs::create_dir_all(base.join(folder)).expect("folders");
        }
        let existing = [
            project("Book", &base.join("Series/Book")),
            project("Book 2", &base.join("Series/Book 2")),
        ];
        assert_eq!(
            overlaps(&base.join("Series/Book/Covers"), &existing),
            [("Book".to_string(), Overlap::Inside)]
        );
        assert_eq!(
            overlaps(&base.join("Series"), &existing),
            [
                ("Book".to_string(), Overlap::Contains),
                ("Book 2".to_string(), Overlap::Contains)
            ]
        );
        assert_eq!(
            overlaps(&base.join("Series/Book"), &existing),
            [("Book".to_string(), Overlap::Same)]
        );
        // "Series/Book 2" only shares a prefix with "Series/Book".
        assert_eq!(
            overlaps(&base.join("Series/Book 2"), &existing),
            [("Book 2".to_string(), Overlap::Same)]
        );
        assert!(overlaps(&base.join("Other"), &existing).is_empty());

        let nesting = check_nesting(&base.join("Series/Book/Covers"), &existing);
        let message = nesting[0].to_string();
        assert!(
            message.starts_with(r#"the new project's folder lies inside the folder of project "Book" ("#),
            "{message}"
        );
    }

    #[test]
    fn handles_folders_that_do_not_exist() {
        let dir = tempfile::tempdir().expect("temp dir");
        let base = dir.path();
        fs::create_dir_all(base.join("Book")).expect("folders");
        let existing = [
            project("Book", &base.join("Book")),
            project("Unplugged", &base.join("Drive/Novel")),
        ];
        assert_eq!(
            overlaps(&base.join("Book/New/Deeper"), &existing),
            [("Book".to_string(), Overlap::Inside)]
        );
        assert_eq!(
            overlaps(&base.join("Drive"), &existing),
            [("Unplugged".to_string(), Overlap::Contains)]
        );
        assert_eq!(
            overlaps(&base.join("Drive/Novel/../Novel/./Part"), &existing),
            [("Unplugged".to_string(), Overlap::Inside)]
        );
        assert!(overlaps(&base.join("Drive/Novel/../Other"), &existing).is_empty());
    }

    #[test]
    fn resolves_dot_dot_through_existing_folders() {
        let dir = tempfile::tempdir().expect("temp dir");
        let base = dir.path();
        for folder in ["Book/Parts", "Other"] {
            fs::create_dir_all(base.join(folder)).expect("folders");
        }
        let existing = [project("Book", &base.join("Book"))];
        assert_eq!(
            overlaps(&base.join("Other/../Book/Parts"), &existing),
            [("Book".to_string(), Overlap::Inside)]
        );
    }

    #[cfg(unix)]
    #[test]
    fn sees_through_symbolic_links() {
        let dir = tempfile::tempdir().expect("temp dir");
        let base = dir.path();
        fs::create_dir_all(base.join("Real/Book/Parts")).expect("folders");
        std::os::unix::fs::symlink(base.join("Real"), base.join("Alias")).expect("link");
        let existing = [project("Book", &base.join("Real/Book"))];
        assert_eq!(
            overlaps(&base.join("Alias/Book/Parts"), &existing),
            [("Book".to_string(), Overlap::Inside)]
        );
        assert_eq!(
            overlaps(&base.join("Alias/Book/Missing"), &existing),
            [("Book".to_string(), Overlap::Inside)]
        );
    }
}
