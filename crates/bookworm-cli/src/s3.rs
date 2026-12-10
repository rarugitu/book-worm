//! Spike S3: how fast does history grow?
//!
//! Replays each book's versions, in order, as daily snapshots into a new
//! history repository and measures what each snapshot adds. Afterwards
//! every version is restored and compared with the bytes that went in.
//!
//! Books come from a folder, `<folder>/<book>/<version>/…` with versions
//! in name order, or from built-in synthetic sequences. Sizes are taken on
//! disk: what each snapshot wrote, as zlib-compressed loose objects, and
//! the whole repository after `git gc`, which packs and delta-compresses
//! it the way a git server keeps it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use bookworm_core::TextModel;
use bookworm_core::report::escape_inline;
use bookworm_idml::synthetic::IdmlBuilder;
use bookworm_store::{
    ChunkConfig, FileId, FileInput, FileKind, ProjectInfo, ProjectRepo, SnapshotId, SnapshotOptions, Trigger,
    sha256_hex,
};
use serde::Serialize;

use crate::load;

/// NFR-4's provisional budget: 30 daily snapshots of a book add at most
/// twice the book's size.
pub const TARGET_RATIO: f64 = 2.0;
/// The number of daily snapshots NFR-4 counts.
pub const TARGET_SNAPSHOTS: usize = 30;

/// The files a version folder contributes: InDesign documents, templates
/// and books, and IDML packages, which stand in for documents.
const TRACKED: [&str; 4] = ["indd", "indt", "indb", "idml"];

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;

/// How to replay the books.
#[derive(Debug, Clone)]
pub struct Options {
    pub chunking: ChunkConfig,
    /// Keep the repositories here instead of in a temporary folder.
    pub keep: Option<PathBuf>,
}

/// The results of one run, as written to `--json`.
#[derive(Debug, Serialize)]
pub struct StorageRun {
    pub chunking: ChunkConfig,
    /// Whether `git gc` packed the repositories before they were measured.
    pub packed: bool,
    /// Whether each snapshot was pushed to a bare remote. Both need the
    /// git command.
    pub pushed: bool,
    pub method: String,
    pub books: Vec<BookResult>,
}

impl StorageRun {
    /// Every book replayed and pushed, and every version restored byte for
    /// byte. The storage budget is reported, not enforced: S3 is what sets
    /// it.
    pub fn passed(&self) -> bool {
        self.books
            .iter()
            .all(|b| b.error.is_none() && b.restore_failures.is_empty() && b.push_failures.is_empty())
    }
}

/// One book replayed into its own repository, as one project.
#[derive(Debug, Serialize)]
pub struct BookResult {
    pub name: String,
    pub versions: Vec<VersionResult>,
    /// The raw size of the last version's files.
    pub book_bytes: u64,
    /// The repository after the first snapshot.
    pub first_repo_bytes: u64,
    /// The repository after the last snapshot.
    pub final_repo_bytes: u64,
    /// What the snapshots after the first added, over the book's size.
    pub growth_ratio: Option<f64>,
    /// The average growth per snapshot after the first, times 30, over
    /// the book's size: NFR-4's measure.
    pub projected_ratio: Option<f64>,
    pub within_target: Option<bool>,
    /// Pushes that succeeded, one per snapshot.
    pub pushes: usize,
    pub push_failures: Vec<String>,
    /// The remote after the last push, as received.
    pub remote_bytes: u64,
    /// Restores done: every file version from the history and, when
    /// pushed, again from the remote.
    pub restores_checked: usize,
    pub restore_failures: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One version replayed as one daily snapshot.
#[derive(Debug, Serialize)]
pub struct VersionResult {
    pub version: String,
    pub snapshot: String,
    pub files: usize,
    /// Files added or changed since the previous version.
    pub files_changed: usize,
    /// Files whose text could not be read: stored as bytes only.
    pub text_pending: usize,
    pub raw_bytes: u64,
    pub chunks_new: usize,
    pub chunks_reused: usize,
    /// The new chunks' size before compression.
    pub new_chunk_bytes: u64,
    /// What the snapshot added on disk before packing.
    pub written_bytes: u64,
    /// What the remote grew by on this snapshot's push, as received.
    pub pushed_bytes: u64,
    /// The repository after this snapshot, packed if `git gc` ran.
    pub repo_bytes: u64,
    /// The change in `repo_bytes` since the previous version.
    pub growth_bytes: i64,
    /// (repo_bytes − the first version's repo_bytes) / raw_bytes.
    pub cumulative_ratio: f64,
    pub extract_ms: u128,
    pub snapshot_ms: u128,
    pub push_ms: u128,
    pub gc_ms: u128,
}

/// One version of a book: its files, with paths relative to the version
/// folder.
pub struct Version {
    pub name: String,
    pub files: Vec<VersionFile>,
}

/// A tracked file of a version, read whole: the store takes bytes.
pub struct VersionFile {
    pub path: String,
    pub bytes: Vec<u8>,
}

/// A book's versions, made one at a time so that only one version is in
/// memory.
pub enum Book {
    Folder { name: String, versions: Vec<PathBuf> },
    Synthetic(Synthetic),
}

impl Book {
    pub fn name(&self) -> &str {
        match self {
            Book::Folder { name, .. } => name,
            Book::Synthetic(book) => &book.name,
        }
    }

    fn version_count(&self) -> usize {
        match self {
            Book::Folder { versions, .. } => versions.len(),
            Book::Synthetic(book) => book.versions,
        }
    }

    fn root(&self) -> String {
        match self {
            Book::Folder { versions, .. } => versions
                .first()
                .and_then(|v| v.parent())
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            Book::Synthetic(book) => format!("synthetic/{}", book.name),
        }
    }

    /// The next version. Versions come in order, from the first.
    fn next_version(&mut self, index: usize) -> Result<Version> {
        match self {
            Book::Folder { versions, .. } => {
                let dir = versions.get(index).context("no such version")?;
                read_version(dir)
            }
            Book::Synthetic(book) => Ok(book.next_version()),
        }
    }
}

// ---------------------------------------------------------------------------
// Books from a folder

/// Books under `folder`: each sub-folder is a book, each of its
/// sub-folders a version, in name order.
pub fn books_from_folder(folder: &Path) -> Result<Vec<Book>> {
    let mut books = Vec::new();
    for book in subfolders(folder)? {
        let versions = subfolders(&book)?;
        if !versions.is_empty() {
            books.push(Book::Folder {
                name: load::file_name(&book),
                versions,
            });
        }
    }
    if books.is_empty() {
        bail!(
            "no books under {}: expected <book>/<version>/ folders holding .indd, .indt, .indb or .idml files",
            folder.display()
        );
    }
    Ok(books)
}

fn subfolders(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut folders = Vec::new();
    for entry in fs::read_dir(dir).with_context(|| format!("cannot list {}", dir.display()))? {
        let entry = entry?;
        if !entry.file_name().to_string_lossy().starts_with('.') && entry.file_type()?.is_dir() {
            folders.push(entry.path());
        }
    }
    folders.sort();
    Ok(folders)
}

fn read_version(dir: &Path) -> Result<Version> {
    let mut paths = Vec::new();
    collect_files(dir, &mut paths).with_context(|| format!("cannot list {}", dir.display()))?;
    paths.sort();
    let mut files = Vec::new();
    for path in paths {
        let relative = path.strip_prefix(dir).unwrap_or(&path);
        let relative: Vec<String> = relative
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        let bytes = fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
        files.push(VersionFile {
            path: relative.join("/"),
            bytes,
        });
    }
    Ok(Version {
        name: load::file_name(dir),
        files,
    })
}

fn collect_files(dir: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            collect_files(&path, files)?;
        } else if kind.is_file() && tracked(&path.to_string_lossy()) {
            files.push(path);
        }
    }
    Ok(())
}

fn extension(path: &str) -> String {
    path.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

fn tracked(path: &str) -> bool {
    TRACKED.contains(&extension(path).as_str())
}

/// The kind a file is stored as. IDML packages count as documents.
fn kind_of(path: &str) -> FileKind {
    FileKind::from_path(path).unwrap_or(FileKind::Document)
}

/// The text of a document, template or IDML package, through the same
/// loader as `bookworm text`. `None` means "text pending" (FU-8).
fn text_of(file: &VersionFile) -> Option<TextModel> {
    if !matches!(extension(&file.path).as_str(), "indd" | "indt" | "idml") {
        return None;
    }
    let name = file.path.rsplit('/').next().unwrap_or(&file.path);
    load::text_from_bytes(&file.bytes, name).ok().map(|loaded| loaded.model)
}

// ---------------------------------------------------------------------------
// Replay

/// Replays every book into its own repository and checks the restores.
pub fn check(books: Vec<Book>, options: &Options) -> Result<StorageRun> {
    let work = WorkDir::new(options.keep.as_deref())?;
    let git = git_works();
    let mut results = Vec::new();
    for (index, book) in books.into_iter().enumerate() {
        eprintln!("replaying {} ({} versions)", book.name(), book.version_count());
        let dir = work
            .path
            .join(format!("{:02}-{}", index + 1, FileId::from_path(book.name())));
        results.push(replay(book, &dir, options.chunking, git));
    }
    let method = if git {
        "the bare repository's size on disk after `git gc --quiet`, which packs and delta-compresses every object; \
         \"written\" is what the snapshot added before that, as zlib-compressed loose objects"
    } else {
        "the bare repository's size on disk as written, in zlib-compressed loose objects (git was not found, so \
         nothing was packed or pushed)"
    };
    Ok(StorageRun {
        chunking: options.chunking,
        packed: git,
        pushed: git,
        method: method.to_string(),
        books: results,
    })
}

fn replay(mut book: Book, dir: &Path, chunking: ChunkConfig, git: bool) -> BookResult {
    let mut result = BookResult {
        name: book.name().to_string(),
        versions: Vec::new(),
        book_bytes: 0,
        first_repo_bytes: 0,
        final_repo_bytes: 0,
        growth_ratio: None,
        projected_ratio: None,
        within_target: None,
        pushes: 0,
        push_failures: Vec::new(),
        remote_bytes: 0,
        restores_checked: 0,
        restore_failures: Vec::new(),
        error: None,
    };
    if let Err(e) = replay_into(&mut book, dir, chunking, git, &mut result) {
        result.error = Some(format!("{e:#}"));
    }
    finish(&mut result);
    result
}

/// The files of one replayed version: ID, path and SHA-256.
type Captured = Vec<(FileId, String, String)>;

fn replay_into(book: &mut Book, dir: &Path, chunking: ChunkConfig, git: bool, result: &mut BookResult) -> Result<()> {
    let repo_path = dir.join("history");
    let repo = ProjectRepo::create(&repo_path, chunking)?;
    // The remote is a bare repository beside the history, so pushes never
    // leave this machine. It is made as a history too, so that it can be
    // opened to restore from.
    let remote = if git {
        let path = dir.join("remote.git");
        let url = path
            .to_str()
            .context("git needs the work folder's path as UTF-8")?
            .to_string();
        Some((ProjectRepo::create(&path, chunking)?, url))
    } else {
        None
    };
    let root = book.root();
    let mut captured: Vec<(SnapshotId, Captured)> = Vec::new();
    let mut first_size = None;
    let mut previous_size = 0u64;
    for index in 0..book.version_count() {
        let version = book.next_version(index)?;
        let started = Instant::now();
        let texts: Vec<Option<TextModel>> = version.files.iter().map(text_of).collect();
        let extract_ms = started.elapsed().as_millis();

        let before = dir_size(&repo_path)?;
        let started = Instant::now();
        let options = SnapshotOptions::new(
            ProjectInfo::new(book.name(), root.clone()),
            Trigger::Daily,
            env!("CARGO_PKG_VERSION"),
        )
        .at(day(index));
        let mut writer = repo.begin_snapshot(options)?;
        for (file, text) in version.files.iter().zip(&texts) {
            let id = FileId::from_path(&file.path);
            let mut input = FileInput::new(id, file.path.clone(), kind_of(&file.path), &file.bytes);
            if let Some(text) = text {
                input = input.with_text(text);
            }
            writer
                .add_file(input)
                .with_context(|| format!("{}: cannot store {}", version.name, file.path))?;
        }
        let committed = writer.commit()?;
        let snapshot_ms = started.elapsed().as_millis();
        let written = dir_size(&repo_path)?.saturating_sub(before);

        let (push_ms, pushed_bytes) = match &remote {
            Some((remote, url)) => {
                let before = dir_size(remote.path())?;
                let started = Instant::now();
                match repo.push(url) {
                    Ok(()) => result.pushes += 1,
                    Err(e) => result.push_failures.push(format!("{}: {e}", version.name)),
                }
                let push_ms = started.elapsed().as_millis();
                (push_ms, dir_size(remote.path())?.saturating_sub(before))
            }
            None => (0, 0),
        };

        let started = Instant::now();
        if git {
            git_gc(&repo_path)?;
        }
        let gc_ms = started.elapsed().as_millis();
        let size = dir_size(&repo_path)?;
        let first = *first_size.get_or_insert(size);
        let raw: u64 = version.files.iter().map(|f| f.bytes.len() as u64).sum();
        let stats = committed.stats;
        result.versions.push(VersionResult {
            version: version.name.clone(),
            snapshot: committed.info.id.to_string(),
            files: stats.files,
            files_changed: stats.files_added + stats.files_changed,
            text_pending: texts.iter().filter(|t| t.is_none()).count(),
            raw_bytes: raw,
            chunks_new: stats.chunks_new,
            chunks_reused: stats.chunks_reused,
            new_chunk_bytes: stats.bytes_new,
            written_bytes: written,
            pushed_bytes,
            repo_bytes: size,
            growth_bytes: size as i64 - previous_size as i64,
            cumulative_ratio: ratio(size.saturating_sub(first), raw),
            extract_ms,
            snapshot_ms,
            push_ms,
            gc_ms,
        });
        previous_size = size;
        let files = version
            .files
            .iter()
            .map(|f| (FileId::from_path(&f.path), f.path.clone(), sha256_hex(&f.bytes)))
            .collect();
        captured.push((committed.info.id, files));
    }

    let restore_dir = dir.join("restore");
    result.restores_checked += check_restores(&repo, "history", &captured, &restore_dir, &mut result.restore_failures);
    if let Some((remote, _)) = &remote {
        result.remote_bytes = dir_size(remote.path())?;
        // Opened afresh, as on a Mac that has only the pushed copy.
        let remote = ProjectRepo::open(remote.path())?;
        result.restores_checked +=
            check_restores(&remote, "remote", &captured, &restore_dir, &mut result.restore_failures);
    }
    Ok(())
}

/// Restores every version of every file from `repo` and compares it with
/// the input. Returns the number of restores.
fn check_restores(
    repo: &ProjectRepo,
    from: &str,
    captured: &[(SnapshotId, Captured)],
    dir: &Path,
    failures: &mut Vec<String>,
) -> usize {
    let mut checked = 0;
    for (snapshot, files) in captured {
        for (file, path, sha256) in files {
            checked += 1;
            let target = dir.join(snapshot.as_str()).join(file.as_str());
            let restored = repo
                .restore_file(snapshot, file, &target)
                .map_err(anyhow::Error::from)
                .and_then(|_| fs::read(&target).with_context(|| format!("cannot read {}", target.display())));
            match restored {
                Ok(bytes) if sha256_hex(&bytes) == *sha256 => {}
                Ok(_) => failures.push(format!("{from}, {snapshot} {path}: the restored bytes differ")),
                Err(e) => failures.push(format!("{from}, {snapshot} {path}: {e:#}")),
            }
            let _ = fs::remove_file(&target);
        }
    }
    let _ = fs::remove_dir_all(dir);
    checked
}

fn finish(result: &mut BookResult) {
    let (Some(first), Some(last)) = (result.versions.first(), result.versions.last()) else {
        return;
    };
    result.book_bytes = last.raw_bytes;
    result.first_repo_bytes = first.repo_bytes;
    result.final_repo_bytes = last.repo_bytes;
    if result.book_bytes == 0 {
        return;
    }
    let growth = last.repo_bytes.saturating_sub(first.repo_bytes);
    result.growth_ratio = Some(ratio(growth, result.book_bytes));
    if result.versions.len() >= 2 {
        let per_snapshot = growth as f64 / (result.versions.len() - 1) as f64;
        let projected = per_snapshot * TARGET_SNAPSHOTS as f64 / result.book_bytes as f64;
        result.projected_ratio = Some(projected);
        result.within_target = Some(projected <= TARGET_RATIO);
    }
}

fn ratio(part: u64, whole: u64) -> f64 {
    if whole == 0 { 0.0 } else { part as f64 / whole as f64 }
}

/// 08:00 UTC on 2026-12-01, plus `index` days: one snapshot a day.
fn day(index: usize) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_796_112_000 + index as u64 * 86_400)
}

fn git_works() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn git_gc(repo: &Path) -> Result<()> {
    let output = Command::new("git")
        .arg("--git-dir")
        .arg(repo)
        .args(["gc", "--quiet"])
        .output()
        .context("cannot run git gc")?;
    if !output.status.success() {
        bail!("git gc failed: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(())
}

/// The total size of the files under `path`.
fn dir_size(path: &Path) -> Result<u64> {
    tree_size(path).with_context(|| format!("cannot measure {}", path.display()))
}

/// The total size of the files under `path`. An entry that disappears
/// between being listed and being measured counts as nothing: git can
/// still be removing a lock or temporary file when a command returns.
fn tree_size(path: &Path) -> std::io::Result<u64> {
    let mut total = 0;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let size = match entry.metadata() {
            Ok(metadata) if metadata.is_dir() => tree_size(&entry.path()),
            Ok(metadata) => Ok(metadata.len()),
            Err(e) => Err(e),
        };
        match size {
            Ok(size) => total += size,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(total)
}

/// The folder the repositories go in: a temporary one, removed at the
/// end, or the one the owner asked to keep.
struct WorkDir {
    path: PathBuf,
    keep: bool,
}

impl WorkDir {
    fn new(keep: Option<&Path>) -> Result<Self> {
        let (path, keep) = match keep {
            Some(path) => (path.to_path_buf(), true),
            None => {
                let nanos = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or_default();
                // The count keeps runs in one process apart, as tests in
                // parallel, even where the clock ticks in microseconds.
                static RUNS: AtomicUsize = AtomicUsize::new(0);
                let run = RUNS.fetch_add(1, Ordering::Relaxed);
                let name = format!("bookworm-s3-{}-{nanos}-{run}", std::process::id());
                (std::env::temp_dir().join(name), false)
            }
        };
        fs::create_dir_all(&path).with_context(|| format!("cannot create {}", path.display()))?;
        // Absolute, so that git takes the remote's path as a local path and
        // never as `host:path`.
        let path = fs::canonicalize(&path).with_context(|| format!("cannot resolve {}", path.display()))?;
        Ok(WorkDir { path, keep })
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

/// Parses `--chunks MIN,AVG,MAX`, in KiB.
pub fn parse_chunks(text: &str) -> Result<ChunkConfig, String> {
    let sizes: Vec<u32> = text
        .split(',')
        .map(|part| {
            part.trim()
                .parse::<u32>()
                .map_err(|_| format!("{part:?} is not a number of KiB"))
        })
        .collect::<Result<_, _>>()?;
    let [min, avg, max] = sizes[..] else {
        return Err("expected three sizes in KiB: MIN,AVG,MAX".to_string());
    };
    let kib = |n: u32| n.checked_mul(1024).ok_or_else(|| format!("{n} KiB is too large"));
    ChunkConfig::new(kib(min)?, kib(avg)?, kib(max)?).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Report

/// The report: a table of books, then one table of versions per book.
pub fn markdown(run: &StorageRun) -> String {
    let mut out = String::from("# Storage check (spike S3)\n\n");
    let c = &run.chunking;
    out.push_str(&format!(
        "- **Chunks:** FastCDC 2020, {} / {} / {} (minimum / average / maximum).\n",
        size(c.min.into()),
        size(c.avg.into()),
        size(c.max.into())
    ));
    out.push_str(&format!("- **Sizes:** {}.\n", run.method));
    if run.pushed {
        out.push_str(
            "- **Pushes:** after each snapshot, `git push --atomic` of `main` and `refs/bookworm/*` to a bare \
             repository in the same temporary folder. \"Pushed\" is what that remote grew by, as received: git \
             unpacks a push of fewer than 100 objects into loose objects and keeps a larger one as a pack.\n",
        );
    }
    out.push_str(&format!(
        "- **Target** (NFR-4, provisional): {TARGET_SNAPSHOTS} daily snapshots add at most {TARGET_RATIO:.0}× the \
         book's size. \"{TARGET_SNAPSHOTS} snapshots\" is the average growth per snapshot after the first, times \
         {TARGET_SNAPSHOTS}, over the size of the last version.\n\n"
    ));
    let versions: usize = run.books.iter().map(|b| b.versions.len()).sum();
    let pushes: usize = run.books.iter().map(|b| b.pushes).sum();
    let checked: usize = run.books.iter().map(|b| b.restores_checked).sum();
    let failed: usize = run.books.iter().map(|b| b.restore_failures.len()).sum();
    out.push_str(&format!("{} books, {versions} versions.", run.books.len()));
    if run.pushed {
        out.push_str(&format!(" {pushes} of {versions} pushes succeeded."));
    }
    out.push_str(&format!(
        " {checked} restores{}, {} byte-identical.\n\n",
        if run.pushed {
            " (every file version, from the history and from the remote)"
        } else {
            ""
        },
        checked.saturating_sub(failed)
    ));
    out.push_str("| Book | Versions | Book size | After first snapshot | After last | Growth | Growth ÷ book | ");
    out.push_str(&format!(
        "{TARGET_SNAPSHOTS} snapshots ÷ book | Within {TARGET_RATIO:.0}× | Pushes | Restores |\n"
    ));
    out.push_str("|---|---:|---:|---:|---:|---:|---:|---:|---|---|---|\n");
    for b in &run.books {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
            escape_inline(&b.name),
            b.versions.len(),
            size(b.book_bytes),
            size(b.first_repo_bytes),
            size(b.final_repo_bytes),
            size(b.final_repo_bytes.saturating_sub(b.first_repo_bytes)),
            times(b.growth_ratio),
            times(b.projected_ratio),
            match b.within_target {
                Some(true) => "yes",
                Some(false) => "**no**",
                None => "",
            },
            if !run.pushed {
                "not run".to_string()
            } else if b.push_failures.is_empty() {
                format!("{} of {}", b.pushes, b.versions.len())
            } else {
                format!("**{} failed**", b.push_failures.len())
            },
            if b.error.is_some() {
                "**error**".to_string()
            } else if b.restore_failures.is_empty() {
                format!("{} of {} identical", b.restores_checked, b.restores_checked)
            } else {
                format!("**{} failed**", b.restore_failures.len())
            }
        ));
    }
    for b in &run.books {
        out.push_str(&format!("\n## {}\n\n", escape_inline(&b.name)));
        if let Some(error) = &b.error {
            out.push_str(&format!("**Error:** {}\n\n", escape_inline(error)));
        }
        out.push_str(
            "| Version | Files | Changed | Text pending | Raw size | Chunks new | Chunks reused | New chunk bytes | \
             Written | Pushed | Repository | Growth | Cumulative ÷ book | Text | Snapshot | Push | `git gc` |\n",
        );
        out.push_str("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n");
        for v in &b.versions {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {:.3}× | {} ms | {} ms | {} ms | {} ms |\n",
                escape_inline(&v.version),
                v.files,
                v.files_changed,
                v.text_pending,
                size(v.raw_bytes),
                v.chunks_new,
                v.chunks_reused,
                size(v.new_chunk_bytes),
                size(v.written_bytes),
                size(v.pushed_bytes),
                size(v.repo_bytes),
                signed_size(v.growth_bytes),
                v.cumulative_ratio,
                v.extract_ms,
                v.snapshot_ms,
                v.push_ms,
                v.gc_ms
            ));
        }
        let failures = b.push_failures.iter().map(|f| ("Push", f));
        let failures: Vec<_> = failures
            .chain(b.restore_failures.iter().map(|f| ("Restore", f)))
            .collect();
        for (what, failure) in &failures {
            out.push_str(&format!("\n- {what} failed: {}", escape_inline(failure)));
        }
        if !failures.is_empty() {
            out.push('\n');
        }
    }
    out
}

fn times(value: Option<f64>) -> String {
    value.map(|v| format!("{v:.2}×")).unwrap_or_default()
}

fn size(bytes: u64) -> String {
    let b = bytes as f64;
    let (kib, mib) = (KIB as f64, MIB as f64);
    if b >= 1024.0 * mib {
        format!("{:.2} GiB", b / mib / 1024.0)
    } else if b >= mib {
        format!("{:.1} MiB", b / mib)
    } else if b >= kib {
        format!("{:.0} KiB", b / kib)
    } else {
        format!("{bytes} B")
    }
}

fn signed_size(bytes: i64) -> String {
    if bytes < 0 {
        format!("−{}", size(bytes.unsigned_abs()))
    } else {
        size(bytes.unsigned_abs())
    }
}

// ---------------------------------------------------------------------------
// Synthetic sequences

/// Sizes of the synthetic books.
#[derive(Debug, Clone, Copy)]
pub struct Scale {
    pub document: usize,
    pub template: usize,
    /// Versions per book: the first snapshot and the daily ones after it.
    pub versions: usize,
}

impl Scale {
    /// 20 MiB documents and 31 versions: a first snapshot, then 30 daily
    /// ones, as NFR-4 counts them.
    pub const FULL: Scale = Scale {
        document: 20 * MIB,
        template: 4 * MIB,
        versions: TARGET_SNAPSHOTS + 1,
    };
}

/// How a synthetic file changes from one version to the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edit {
    /// Never: a template shared by a series of books (PR-9).
    None,
    /// A few 4 KiB pages are overwritten in place.
    InPlace,
    /// Runs of bytes are inserted and deleted, shifting what follows.
    Shifts,
    /// Bytes are added at the end, the way a file saved over and over
    /// tends to grow.
    Appends,
    /// An IDML package whose text gains a paragraph a day and changes a
    /// word: it exercises the text path.
    Notes,
}

struct SyntheticFile {
    path: String,
    bytes: Vec<u8>,
    edit: Edit,
}

/// A generated version sequence. Every edit also rewrites the first
/// 512 bytes, as saving rewrites a document's header.
pub struct Synthetic {
    name: String,
    versions: usize,
    next: usize,
    rng: Rng,
    files: Vec<SyntheticFile>,
}

impl Synthetic {
    fn new(name: &str, scale: Scale, seed: u64, files: Vec<SyntheticFile>) -> Self {
        Synthetic {
            name: name.to_string(),
            versions: scale.versions,
            next: 0,
            rng: Rng(seed),
            files,
        }
    }

    fn next_version(&mut self) -> Version {
        if self.next > 0 {
            for file in &mut self.files {
                edit(file, &mut self.rng, self.next);
            }
        }
        self.next += 1;
        Version {
            name: format!("v{:02}", self.next),
            files: self
                .files
                .iter()
                .map(|f| VersionFile {
                    path: f.path.clone(),
                    bytes: f.bytes.clone(),
                })
                .collect(),
        }
    }
}

/// Three books:
///
/// - `edits-in-place`: a document edited in place, a template shared with
///   `appends`, and an IDML file with text;
/// - `insertions`: a document with insertions and deletions that shift
///   bytes;
/// - `appends`: a document that grows at the end, and the shared template.
pub fn synthetic_books(scale: Scale) -> Vec<Book> {
    let template = Rng(7).bytes(scale.template);
    let file = |path: &str, bytes: Vec<u8>, edit: Edit| SyntheticFile {
        path: path.to_string(),
        bytes,
        edit,
    };
    vec![
        Book::Synthetic(Synthetic::new(
            "edits-in-place",
            scale,
            1,
            vec![
                file("chapter-01.indd", Rng(11).bytes(scale.document), Edit::InPlace),
                file("series-template.indt", template.clone(), Edit::None),
                file("notes.idml", notes_idml(0), Edit::Notes),
            ],
        )),
        Book::Synthetic(Synthetic::new(
            "insertions",
            scale,
            2,
            vec![file("chapter-01.indd", Rng(12).bytes(scale.document), Edit::Shifts)],
        )),
        Book::Synthetic(Synthetic::new(
            "appends",
            scale,
            3,
            vec![
                file("chapter-01.indd", Rng(13).bytes(scale.document / 2), Edit::Appends),
                file("series-template.indt", template, Edit::None),
            ],
        )),
    ]
}

fn edit(file: &mut SyntheticFile, rng: &mut Rng, day: usize) {
    const PAGE: usize = 4 * KIB;
    const HEADER: usize = 512;
    if file.edit == Edit::None {
        return;
    }
    if file.edit == Edit::Notes {
        file.bytes = notes_idml(day);
        return;
    }
    let header = rng.bytes(HEADER.min(file.bytes.len()));
    file.bytes[..header.len()].copy_from_slice(&header);
    let len = file.bytes.len();
    match file.edit {
        Edit::InPlace => {
            for _ in 0..1 + rng.below(6) {
                let pages = (len / PAGE).max(1);
                let start = (rng.below(pages) * PAGE).min(len);
                let end = (start + PAGE).min(len);
                let fresh = rng.bytes(end - start);
                file.bytes[start..end].copy_from_slice(&fresh);
            }
        }
        Edit::Shifts => {
            for _ in 0..1 + rng.below(3) {
                let at = rng.below(file.bytes.len() + 1);
                let run = KIB + rng.below(len / 640);
                let fresh = rng.bytes(run);
                file.bytes.splice(at..at, fresh);
            }
            if rng.below(2) == 0 {
                let run = (KIB + rng.below(len / 1280)).min(file.bytes.len() / 2);
                let at = rng.below(file.bytes.len() - run + 1);
                file.bytes.drain(at..at + run);
            }
        }
        Edit::Appends => {
            let run = len / 80 + rng.below(len / 26);
            file.bytes.extend(rng.bytes(run));
        }
        Edit::None | Edit::Notes => {}
    }
}

/// The notes file on a given day: a few paragraphs, one more each day, and
/// one word that changes every other day.
fn notes_idml(day: usize) -> Vec<u8> {
    let mut paragraphs = vec![
        "Notatki do rozdziału pierwszego".to_string(),
        "Sprawdzić nazwy stacji i godziny przyjazdu pociągów.".to_string(),
        if day.is_multiple_of(2) {
            "Ujednolicić pisownię nazw własnych w całym tekście.".to_string()
        } else {
            "Ujednolicić zapis nazw własnych w całym tekście.".to_string()
        },
    ];
    for n in 1..=day {
        paragraphs.push(format!("Dzień {n}: poprawki naniesione po lekturze korekty numer {n}."));
    }
    let paragraphs: Vec<&str> = paragraphs.iter().map(String::as_str).collect();
    let mut builder = IdmlBuilder::new();
    let page = builder.page("1");
    builder.story("u_notes", &paragraphs).frame("u_notes", page, 50.0, 50.0);
    builder.build()
}

/// Deterministic pseudo-random numbers (SplitMix64), so that every run
/// replays the same sequences.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number in `0..n`, or 0 when `n` is 0.
    fn below(&mut self, n: usize) -> usize {
        if n == 0 { 0 } else { (self.next() % n as u64) as usize }
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len + 8);
        while out.len() < len {
            out.extend_from_slice(&self.next().to_le_bytes());
        }
        out.truncate(len);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn small() -> Scale {
        Scale {
            document: 256 * KIB,
            template: 64 * KIB,
            versions: 4,
        }
    }

    fn options() -> Options {
        Options {
            chunking: parse_chunks("1,4,16").expect("valid sizes"),
            keep: None,
        }
    }

    #[test]
    fn synthetic_books_replay_and_restore() {
        let run = check(synthetic_books(small()), &options()).expect("a run");
        let table = markdown(&run);
        assert!(run.passed(), "{table}");
        assert_eq!(run.books.len(), 3);
        // Without git there is no packing and no push, only restores from
        // the history.
        let copies = if run.pushed { 2 } else { 1 };
        for book in &run.books {
            assert_eq!(book.versions.len(), 4, "{table}");
            let file_versions: usize = book.versions.iter().map(|v| v.files).sum();
            assert_eq!(book.restores_checked, file_versions * copies, "{table}");
            if run.pushed {
                assert_eq!(book.pushes, 4, "{table}");
                assert!(book.versions.iter().all(|v| v.pushed_bytes > 0), "{table}");
                assert!(
                    book.remote_bytes >= book.versions.iter().map(|v| v.pushed_bytes).sum(),
                    "{table}"
                );
            }
            for later in &book.versions[1..] {
                assert!(later.chunks_reused > later.chunks_new, "{}: {table}", book.name);
                let changing = if book.name == "edits-in-place" { 2 } else { 1 };
                assert_eq!(later.files_changed, changing, "{}: {table}", book.name);
            }
            assert!(book.projected_ratio.is_some(), "{table}");
        }
        // The notes file is read as text; the generated documents are not.
        let first = &run.books[0].versions[0];
        assert_eq!((first.files, first.text_pending), (3, 2));
        assert!(table.contains("| edits-in-place | 4 |"), "{table}");
    }

    #[test]
    fn books_come_from_folders_in_name_order() {
        let root = WorkDir::new(None).expect("a temporary folder");
        let book = root.path.join("Book A");
        let bytes = Rng(5).bytes(40 * KIB);
        for (version, extra) in [("2026-12-02", 1usize), ("2026-12-01", 0)] {
            let dir = book.join(version).join("Chapters");
            fs::create_dir_all(&dir).expect("folders");
            let mut chapter = bytes.clone();
            chapter.extend(Rng(6).bytes(extra * 3000));
            fs::write(dir.join("ch01.indd"), &chapter).expect("a file");
            fs::write(dir.join("notes.txt"), b"not tracked").expect("a file");
            fs::write(book.join(version).join(".hidden.indd"), b"hidden").expect("a file");
        }
        fs::create_dir_all(root.path.join("empty book")).expect("a folder");

        let books = books_from_folder(&root.path).expect("books");
        assert_eq!(books.len(), 1);
        assert_eq!(books[0].name(), "Book A");
        let run = check(books, &options()).expect("a run");
        assert!(run.passed(), "{}", markdown(&run));
        let versions = &run.books[0].versions;
        let names: Vec<&str> = versions.iter().map(|v| v.version.as_str()).collect();
        assert_eq!(names, ["2026-12-01", "2026-12-02"]);
        assert_eq!(versions[0].files, 1);
        assert_eq!(versions[1].raw_bytes, 40 * KIB as u64 + 3000);
        assert_eq!(versions[0].text_pending, 1, "random bytes are no InDesign file");

        assert!(books_from_folder(&root.path.join("empty book")).is_err());
    }

    #[test]
    fn chunk_sizes_parse_in_kib() {
        let config = parse_chunks("16,64,256").expect("valid sizes");
        assert_eq!((config.min, config.avg, config.max), (16_384, 65_536, 262_144));
        assert_eq!(config, ChunkConfig::default());
        assert!(parse_chunks("16,64").is_err());
        assert!(parse_chunks("64,16,256").is_err());
        assert!(parse_chunks("a,b,c").is_err());
        assert!(parse_chunks("16,64,99999999").is_err());
    }

    #[test]
    fn synthetic_edits_behave_as_described() {
        let mut rng = Rng(1);
        let base = Rng(2).bytes(64 * KIB);
        let mut in_place = SyntheticFile {
            path: "a.indd".into(),
            bytes: base.clone(),
            edit: Edit::InPlace,
        };
        edit(&mut in_place, &mut rng, 1);
        assert_eq!(in_place.bytes.len(), base.len());
        assert_ne!(in_place.bytes, base);
        let mut appends = SyntheticFile {
            path: "b.indd".into(),
            bytes: base.clone(),
            edit: Edit::Appends,
        };
        edit(&mut appends, &mut rng, 1);
        assert!(appends.bytes.len() > base.len());
        assert_eq!(appends.bytes[512..base.len()], base[512..]);
        let mut shared = SyntheticFile {
            path: "c.indt".into(),
            bytes: base.clone(),
            edit: Edit::None,
        };
        edit(&mut shared, &mut rng, 1);
        assert_eq!(shared.bytes, base);
        let notes = load::text_from_bytes(&notes_idml(3), "notes.idml").expect("readable IDML");
        assert_eq!(notes.model.paragraph_count(), 6);
    }
}
