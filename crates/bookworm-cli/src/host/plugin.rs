//! The InDesign plugin as a text source, and what the host makes of the
//! link's events (engine protocol, "Text extraction" and "Events").
//!
//! The plugin only opens and writes files inside the staging folder named
//! in `link.json` (`plugin/src/export.js`). The link file names the data
//! folder's `staging`, and the engine stages each file in a folder of its
//! own below it, so the staged copy, the IDML and the page map all lie
//! inside. The source checks every path as the plugin will before it asks.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bookworm_engine::{
    ExtractError, ExtractRequest, Extracted, PluginEvent, PluginInfo, ProjectStatus, TextSource, Transport,
    read_plugin_export,
};
use bookworm_link::{Link, LinkError};
use bookworm_project::FileKind;
use serde_json::json;

use super::log;

/// How long the plugin may take over one export before the converter is
/// used instead.
pub const EXPORT_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Reads text by asking the plugin to export the staged copy as IDML with
/// a page map (extractor `plugin`). Without a connected plugin it is
/// `Unsupported`, so a chain moves on to the converter quietly.
pub struct PluginSource {
    link: Link,
    /// The staging folder in the link file.
    staging: PathBuf,
    timeout: Duration,
}

impl PluginSource {
    pub fn new(link: Link, staging: PathBuf, timeout: Duration) -> Self {
        Self { link, staging, timeout }
    }
}

impl TextSource for PluginSource {
    fn name(&self) -> &str {
        "plugin"
    }

    fn extract(&self, request: &ExtractRequest<'_>) -> Result<Extracted, ExtractError> {
        if request.kind == FileKind::Book {
            return Err(ExtractError::Unsupported("the plugin does not export books".into()));
        }
        let Some(plugin) = self.link.plugin() else {
            return Err(ExtractError::Unsupported("the plugin is not connected".into()));
        };
        let (idml, pagemap) = export_paths(request.staging);
        let body = json!({
            "staged": staged_path("staged", request.file, &self.staging)?,
            "idml": staged_path("idml", &idml, &self.staging)?,
            "pagemap": staged_path("pagemap", &pagemap, &self.staging)?,
        });
        let path = request.path;
        let started = std::time::Instant::now();
        let answer = self.link.request_blocking("export", body, self.timeout, |stage| {
            log(&format!("plugin: {path}: {stage}"));
        });
        match answer {
            Ok(_) => {
                log(&format!(
                    "plugin: {path}: exported in {} ms",
                    started.elapsed().as_millis()
                ));
                let indesign = plugin.indesign.as_deref().unwrap_or("unknown");
                let pagemap = pagemap.exists().then_some(pagemap.as_path());
                read_plugin_export(&idml, pagemap, indesign)
            }
            // It went away before the request was sent.
            Err(LinkError::NotConnected) => Err(ExtractError::Unsupported("the plugin is not connected".into())),
            Err(error) => Err(ExtractError::Failed(error.to_string())),
        }
    }
}

/// Where the plugin writes one export: beside the staged copy, in the
/// file's own staging folder. Each export gets new names, so a late answer
/// to an earlier request is never read as this one's.
fn export_paths(folder: &Path) -> (PathBuf, PathBuf) {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let idml = folder.join(format!("bookworm-export-{n}.idml"));
    let pagemap = folder.join(format!("bookworm-pagemap-{n}.json"));
    for stale in [&idml, &pagemap] {
        let _ = fs::remove_file(stale);
    }
    (idml, pagemap)
}

/// A path as the plugin accepts it (`checkStagedPath` in
/// `plugin/src/export.js`): absolute, in UTF-8, without `.` or `..` parts,
/// and inside the staging folder.
fn staged_path<'a>(name: &str, path: &'a Path, staging: &Path) -> Result<&'a str, ExtractError> {
    let refuse = |why: &str| {
        Err(ExtractError::Failed(format!(
            "the {name} path {} {why}, so the plugin would refuse it",
            path.display()
        )))
    };
    let Some(text) = path.to_str() else {
        return refuse("is not UTF-8");
    };
    if !text.starts_with('/') {
        return refuse("is not absolute");
    }
    if text.split('/').any(|part| part == "." || part == "..") {
        return refuse("contains . or ..");
    }
    let root = staging.to_string_lossy();
    let root = root.trim_end_matches('/');
    if !text.starts_with(&format!("{root}/")) {
        return refuse("lies outside the staging folder");
    }
    Ok(text)
}

/// The plugin as `status` reports it.
pub fn plugin_status(info: &bookworm_link::PluginInfo) -> PluginInfo {
    PluginInfo {
        transport: transport(info.transport),
        plugin: info.plugin.clone().unwrap_or_else(|| "unknown".into()),
        indesign: info.indesign.clone().unwrap_or_else(|| "unknown".into()),
    }
}

/// The `plugin` event for a connection, or for none.
pub fn plugin_event(info: Option<&bookworm_link::PluginInfo>) -> PluginEvent {
    match info {
        Some(info) => PluginEvent {
            connected: true,
            transport: Some(transport(info.transport)),
            plugin: info.plugin.clone(),
            indesign: info.indesign.clone(),
        },
        None => PluginEvent {
            connected: false,
            transport: None,
            plugin: None,
            indesign: None,
        },
    }
}

fn transport(transport: bookworm_link::Transport) -> Transport {
    match transport {
        bookworm_link::Transport::Websocket => Transport::Websocket,
        bookworm_link::Transport::Http => Transport::Http,
    }
}

/// The projects whose folder holds a document, for a snapshot asked for
/// from InDesign (PL-11). Nested projects all hold it. Paths are compared
/// with links resolved where they exist.
pub fn projects_holding(document: &Path, projects: &[ProjectStatus]) -> Vec<String> {
    let document = resolved(document);
    projects
        .iter()
        .filter(|project| {
            let folder = resolved(&project.folder);
            document != folder && document.starts_with(&folder)
        })
        .map(|project| project.id.clone())
        .collect()
}

/// A path with links resolved in the part that exists, and `.` and `..`
/// resolved by name in the rest.
fn resolved(path: &Path) -> PathBuf {
    for existing in path.ancestors() {
        let Ok(mut resolved) = fs::canonicalize(existing) else {
            continue;
        };
        let rest = path.strip_prefix(existing).unwrap_or(Path::new(""));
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
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bookworm_project::Settings;

    #[test]
    fn paths_are_checked_as_the_plugin_checks_them() {
        let staging = Path::new("/data/staging");
        let ok = |path: &str| staged_path("idml", Path::new(path), staging).map(str::to_string);
        assert_eq!(ok("/data/staging/0/a.indd"), Ok("/data/staging/0/a.indd".into()));
        assert_eq!(
            staged_path("idml", Path::new("/data/staging/0/a.indd"), Path::new("/data/staging/")),
            Ok("/data/staging/0/a.indd")
        );
        for bad in [
            "/data/staging",
            "/data/stagingX/a.indd",
            "/data/staging/../a.indd",
            "/data/staging/./a.indd",
            "data/staging/0/a.indd",
            "/elsewhere/a.indd",
        ] {
            assert!(matches!(ok(bad), Err(ExtractError::Failed(_))), "{bad}");
        }
    }

    #[test]
    fn export_paths_are_new_each_time() {
        let (a, b) = export_paths(Path::new("/data/staging/0"));
        let (c, _) = export_paths(Path::new("/data/staging/0"));
        assert!(a.starts_with("/data/staging/0") && b.starts_with("/data/staging/0"));
        assert_ne!(a, c);
        assert_eq!(a.extension().and_then(|e| e.to_str()), Some("idml"));
        assert_eq!(b.extension().and_then(|e| e.to_str()), Some("json"));
    }

    #[test]
    fn documents_belong_to_the_projects_that_hold_them() {
        let dir = tempfile::tempdir().expect("temp dir");
        let books = dir.path().join("Books");
        let novel = books.join("Novel");
        fs::create_dir_all(novel.join("Chapters")).expect("folders");
        let project = |id: &str, folder: &Path| ProjectStatus {
            id: id.into(),
            name: id.into(),
            folder: folder.to_path_buf(),
            paused: false,
            last_snapshot: None,
            next_due: None,
            text_pending: 0,
            last_error: None,
            remote: None,
            settings: Settings::new(id, folder),
        };
        let projects = [
            project("books", &books),
            project("novel", &novel),
            project("other", &dir.path().join("Other")),
        ];
        let document = novel.join("Chapters/01.indd");
        assert_eq!(projects_holding(&document, &projects), ["books", "novel"]);
        assert_eq!(projects_holding(&books.join("a.indd"), &projects), ["books"]);
        assert!(projects_holding(&dir.path().join("NovelX/a.indd"), &projects).is_empty());
        assert!(projects_holding(&novel, &projects[1..]).is_empty());
        // A document not saved yet still has its folder.
        assert_eq!(
            projects_holding(&novel.join("New/Untitled.indd"), &projects[1..]),
            ["novel"]
        );
    }
}
