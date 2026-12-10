//! The project list, `projects.json` (engine protocol, "Data folder").

use std::collections::hash_map::RandomState;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use bookworm_project::Settings;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::data::write_atomic;
use crate::error::EngineError;

/// The format named in `projects.json`.
pub const PROJECTS_FORMAT: &str = "bookworm.projects/1";

/// Longest slug in a project ID.
const SLUG_LEN: usize = 40;

/// The whole project list.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProjectList {
    pub format: String,
    pub projects: Vec<ProjectEntry>,
}

/// One project in `projects.json`. The fields after `settings` are the
/// engine's own state, kept here so that it survives a restart. The
/// protocol allows extra fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEntry {
    /// A slug of the name, a hyphen and 6 hexadecimal digits. It never
    /// changes.
    pub id: String,
    pub name: String,
    pub folder: PathBuf,
    pub created: Timestamp,
    #[serde(default)]
    pub paused: bool,
    /// `bookworm_project::Settings` (PR-7). Its name and root are kept the
    /// same as the entry's.
    pub settings: Settings,
    /// When the last push was tried.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_push: Option<Timestamp>,
    /// Whether that push worked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_push_ok: Option<bool>,
    /// When a push last worked, so the app can tell how long pushes have
    /// been failing (ST-6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_push_succeeded: Option<Timestamp>,
    /// Why the last push failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_push_error: Option<String>,
    /// Why the last snapshot failed; cleared by one that works.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// When the last daily or catch-up snapshot ran to the end, whether or
    /// not anything had changed. The schedule's catch-up rule reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_scheduled: Option<Timestamp>,
}

impl ProjectEntry {
    /// A new entry with default settings.
    pub fn new(id: String, settings: Settings, created: Timestamp) -> Self {
        Self {
            id,
            name: settings.name.clone(),
            folder: settings.root.clone(),
            created,
            paused: false,
            settings,
            last_push: None,
            last_push_ok: None,
            last_push_succeeded: None,
            last_push_error: None,
            last_error: None,
            last_scheduled: None,
        }
    }

    /// Forgets the push state, as when the remote changes.
    pub(crate) fn reset_push(&mut self) {
        self.last_push = None;
        self.last_push_ok = None;
        self.last_push_succeeded = None;
        self.last_push_error = None;
    }
}

impl ProjectList {
    pub fn new() -> Self {
        Self {
            format: PROJECTS_FORMAT.to_string(),
            projects: Vec::new(),
        }
    }

    /// Reads the list; a missing file is an empty list.
    pub fn load(path: &Path) -> Result<Self, EngineError> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::new()),
            Err(error) => return Err(EngineError::io("read", path, &error)),
        };
        let list: ProjectList = serde_json::from_str(&text)
            .map_err(|e| EngineError::failed(format!("The project list {} is damaged: {e}", path.display())))?;
        if list.format != PROJECTS_FORMAT {
            return Err(EngineError::failed(format!(
                "The project list {} has format {:?}, which this engine does not know",
                path.display(),
                list.format
            )));
        }
        Ok(list)
    }

    /// Writes the list atomically: a crash leaves the old list or the new.
    pub fn save(&self, path: &Path) -> Result<(), EngineError> {
        let mut bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| EngineError::failed(format!("Cannot write the project list: {e}")))?;
        bytes.push(b'\n');
        write_atomic(path, &bytes)
    }

    pub fn get(&self, id: &str) -> Result<&ProjectEntry, EngineError> {
        self.projects
            .iter()
            .find(|p| p.id == id)
            .ok_or_else(|| EngineError::no_project(id))
    }

    pub fn get_mut(&mut self, id: &str) -> Result<&mut ProjectEntry, EngineError> {
        self.projects
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| EngineError::no_project(id))
    }
}

/// A new project ID for `name`: a slug of up to 40 characters of `a-z0-9-`,
/// a hyphen, then 6 random hexadecimal digits. `taken` says whether an ID
/// is in use already, including by a removed project whose history stays.
pub fn new_project_id(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let slug = slug(name);
    loop {
        let id = format!("{slug}-{:06x}", random() & 0xff_ffff);
        if !taken(&id) {
            return id;
        }
    }
}

/// The name in lower-case ASCII letters, digits and single hyphens.
/// Accents are dropped, so "Zażółć" gives "zazolc".
pub fn slug(name: &str) -> String {
    let mut slug = String::new();
    for c in name.nfd().filter(|c| !is_combining_mark(*c)) {
        let c = match c {
            'ł' | 'Ł' => 'l',
            'ø' | 'Ø' => 'o',
            'đ' | 'Đ' => 'd',
            other => other,
        };
        if c.is_ascii_alphanumeric() {
            if slug.len() >= SLUG_LEN {
                break;
            }
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            if slug.len() >= SLUG_LEN {
                break;
            }
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "project".to_string()
    } else {
        slug.to_string()
    }
}

/// 64 random bits from the standard library's hasher keys, mixed with the
/// time and a counter. Enough to tell IDs apart; not for secrets.
fn random() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.write_i128(Timestamp::now().as_nanosecond());
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, folder: &str) -> ProjectEntry {
        let settings = Settings::new("Novel", folder);
        ProjectEntry::new(
            id.to_string(),
            settings,
            Timestamp::from_second(1_796_112_000).expect("time"),
        )
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Novel"), "novel");
        assert_eq!(slug("Pan Tadeusz, księga 1"), "pan-tadeusz-ksiega-1");
        assert_eq!(slug("Zażółć gęślą jaźń"), "zazolc-gesla-jazn");
        assert_eq!(slug("  --Hello__World!!  "), "hello-world");
        assert_eq!(slug("日本語"), "project");
        assert_eq!(slug(""), "project");
        let long = slug(&"abc def ".repeat(20));
        assert!(long.len() <= SLUG_LEN, "{long}");
        assert!(!long.ends_with('-'));
    }

    #[test]
    fn ids_are_slug_hyphen_six_hex_digits_and_unique() {
        let id = new_project_id("Novel", |_| false);
        let (slug, hex) = id.rsplit_once('-').expect("hyphen");
        assert_eq!(slug, "novel");
        assert_eq!(hex.len(), 6);
        assert!(hex.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        // Taken IDs are skipped.
        let first = new_project_id("Novel", |_| false);
        let second = new_project_id("Novel", |candidate| candidate == first);
        assert_ne!(first, second);
        // The ID is a valid store file and ref name, so it can name folders.
        assert!(bookworm_store::FileId::new(id).is_ok());
    }

    #[test]
    fn the_list_round_trips() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("projects.json");
        assert_eq!(ProjectList::load(&path).expect("missing is empty"), ProjectList::new());

        let mut list = ProjectList::new();
        let mut first = entry("novel-3f2a1c", "/Users/me/Books/Novel");
        first.last_push = Some(Timestamp::from_second(1_796_112_004).expect("time"));
        first.last_push_ok = Some(true);
        list.projects.push(first);
        list.projects.push(entry("other-000001", "/Users/me/Books/Other"));
        list.save(&path).expect("save");
        assert_eq!(ProjectList::load(&path).expect("load"), list);

        let json: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("json");
        assert_eq!(json["format"], "bookworm.projects/1");
        let project = &json["projects"][0];
        assert_eq!(project["id"], "novel-3f2a1c");
        assert_eq!(project["name"], "Novel");
        assert_eq!(project["folder"], "/Users/me/Books/Novel");
        assert_eq!(project["created"], "2026-12-01T08:00:00Z");
        assert_eq!(project["paused"], false);
        assert_eq!(project["settings"]["snapshot_time"], "08:00");
        assert_eq!(project["lastPush"], "2026-12-01T08:00:04Z");
        assert_eq!(project["lastPushOk"], true);
        assert!(project.get("lastError").is_none());
    }

    #[test]
    fn damaged_or_unknown_lists_are_errors() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("projects.json");
        fs::write(&path, "{not json").expect("write");
        assert!(ProjectList::load(&path).is_err());
        fs::write(&path, r#"{"format": "bookworm.projects/9", "projects": []}"#).expect("write");
        let error = ProjectList::load(&path).expect_err("unknown format");
        assert!(error.message.contains("bookworm.projects/9"), "{error}");
    }

    #[test]
    fn lookups() {
        let mut list = ProjectList::new();
        list.projects.push(entry("novel-3f2a1c", "/Books/Novel"));
        assert!(list.get("novel-3f2a1c").is_ok());
        let error = list.get_mut("missing").expect_err("missing");
        assert_eq!(error.code, crate::ErrorCode::NotFound);
        assert_eq!(error.message, "No project with ID missing");
    }
}
