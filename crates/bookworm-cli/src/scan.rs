//! `bookworm scan`: the InDesign files a project in a folder would track,
//! found the way the agent finds them before each snapshot (PRD PR-2, PR-6).

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use bookworm_project::{FileKind, Scan, Settings};

/// Scans a folder, then prints its files and the warnings, or JSON.
pub fn run(folder: &Path, exclude: Vec<String>, json: bool) -> Result<()> {
    let root = fs::canonicalize(folder).with_context(|| format!("cannot open {}", folder.display()))?;
    let name = root.file_name().map_or_else(
        || root.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let settings = Settings {
        exclude,
        ..Settings::new(name, &root)
    };
    let scan = bookworm_project::scan(&root, &settings)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&scan)?);
    } else {
        print!("{}", listing(&scan));
        for warning in &scan.warnings {
            eprintln!("warning: {warning}");
        }
    }
    Ok(())
}

/// One line per file with its kind and size, then the counts.
fn listing(scan: &Scan) -> String {
    let mut out = String::new();
    for file in &scan.files {
        out.push_str(&format!(
            "{:<8}  {:>9}  {}\n",
            file.kind,
            human_size(file.size),
            file.path
        ));
    }
    let count = |kind| scan.files.iter().filter(|f| f.kind == kind).count();
    out.push_str(&format!(
        "{}: {}, {}, {}",
        plural(scan.files.len(), "file"),
        plural(count(FileKind::Document), "document"),
        plural(count(FileKind::Template), "template"),
        plural(count(FileKind::Book), "book"),
    ));
    if !scan.warnings.is_empty() {
        out.push_str(&format!("; {} skipped", plural(scan.warnings.len(), "entry")));
    }
    out.push('\n');
    out
}

fn plural(count: usize, noun: &str) -> String {
    match (count, noun.strip_suffix('y')) {
        (1, _) => format!("1 {noun}"),
        (_, Some(stem)) => format!("{count} {stem}ies"),
        _ => format!("{count} {noun}s"),
    }
}

fn human_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= KIB * KIB {
        format!("{:.1} MiB", b / KIB / KIB)
    } else if b >= KIB {
        format!("{:.0} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bookworm_project::{FoundFile, ScanWarning, WarningKind};

    fn found(path: &str, kind: FileKind, size: u64) -> FoundFile {
        FoundFile {
            path: path.into(),
            kind,
            size,
            modified_ns: 0,
        }
    }

    #[test]
    fn lists_files_with_kind_and_size() {
        let mut scan = Scan {
            root: "/Books/Novel".into(),
            files: vec![
                found("Book.indb", FileKind::Book, 512),
                found("Chapters/01 Opening.indd", FileKind::Document, 12_900_000),
                found("Chapters/02.indd", FileKind::Document, 40_000),
                found("Templates/Chapter.indt", FileKind::Template, 2048),
            ],
            warnings: Vec::new(),
        };
        assert_eq!(
            listing(&scan),
            "book          512 B  Book.indb\n\
             document   12.3 MiB  Chapters/01 Opening.indd\n\
             document     39 KiB  Chapters/02.indd\n\
             template      2 KiB  Templates/Chapter.indt\n\
             4 files: 2 documents, 1 template, 1 book\n"
        );
        scan.files.clear();
        scan.warnings.push(ScanWarning {
            path: "Chapters/03.indd".into(),
            kind: WarningKind::OnlineOnly,
            detail: None,
        });
        assert_eq!(
            listing(&scan),
            "0 files: 0 documents, 0 templates, 0 books; 1 entry skipped\n"
        );
    }
}
