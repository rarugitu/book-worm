//! `bookworm`: BookWorm's command line. `bookworm engine` is the helper
//! process the Mac app runs (`prd/engine-protocol.md`); the other commands
//! extract text, compare versions and check the converter, for
//! development, spikes and scripting.

mod check;
mod host;
mod info;
mod load;
mod s3;
mod s4;
mod scan;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use bookworm_core::report::{self, Labels};
use bookworm_core::{DiffOptions, diff_models};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "bookworm",
    version,
    about = "Text extraction and text diffs for InDesign files"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the engine for the Mac app: requests as JSON lines on standard
    /// input, replies and events on standard output, logs on standard
    /// error (prd/engine-protocol.md).
    Engine(host::EngineArgs),
    /// Print a file's canonical text: one paragraph per line, stories in
    /// reading order. Reads .idml, .indd and .indt files.
    Text {
        file: PathBuf,
        /// Print the text model as JSON instead.
        #[arg(long)]
        json: bool,
        /// The plugin's page map for this file: paragraphs get pages.
        #[arg(long, value_name = "FILE")]
        pagemap: Option<PathBuf>,
    },
    /// Compare the text of two versions (.idml, .indd or .indt).
    Diff {
        old: PathBuf,
        new: PathBuf,
        /// Write the Markdown report to this file ("-" for standard output).
        /// Without --markdown or --json, Markdown goes to standard output.
        #[arg(long, value_name = "FILE")]
        markdown: Option<PathBuf>,
        /// Write the JSON report to this file ("-" for standard output).
        #[arg(long, value_name = "FILE")]
        json: Option<PathBuf>,
        /// Hide changes to punctuation alone.
        #[arg(long)]
        ignore_punctuation: bool,
        /// The plugin's page map for the old version.
        #[arg(long, value_name = "FILE")]
        old_pagemap: Option<PathBuf>,
        /// The plugin's page map for the new version.
        #[arg(long, value_name = "FILE")]
        new_pagemap: Option<PathBuf>,
    },
    /// Convert an .indd or .indt file to IDML without InDesign.
    Convert {
        file: PathBuf,
        /// Where to write the IDML; defaults to the input with .idml.
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
        /// Replace the output file if it exists.
        #[arg(long)]
        force: bool,
    },
    /// Spike S1: convert every .indd and .indt file under a folder and,
    /// where InDesign's own IDML export sits next to it (same name, .idml),
    /// compare the two texts.
    CheckConverter {
        folder: PathBuf,
        /// Also write the full results as JSON to this file.
        #[arg(long, value_name = "FILE")]
        json: Option<PathBuf>,
    },
    /// Spike S4: score the diff against annotated pairs. A pair is a
    /// sub-folder with old.idml (or .indd), new.idml and expected.json.
    CheckDiff {
        /// Folder of pairs. Leave out with --synthetic.
        #[arg(required_unless_present = "synthetic")]
        folder: Option<PathBuf>,
        /// Use the built-in scenarios instead: edits to a generated chapter.
        #[arg(long, conflicts_with = "folder")]
        synthetic: bool,
        /// Also write each pair, its annotation and its report to this folder.
        #[arg(long, value_name = "FOLDER")]
        write: Option<PathBuf>,
        /// Also write the full results as JSON to this file.
        #[arg(long, value_name = "FILE")]
        json: Option<PathBuf>,
    },
    /// List the InDesign files a project in this folder would track, with
    /// their kind and size, then the files and folders skipped and why.
    Scan {
        folder: PathBuf,
        /// Leave out files and folders matching this glob, ignoring case;
        /// repeat for more. Without a "/" it matches names at any depth, as
        /// "Old" or "*.indt"; with one, paths from the folder, as "Old/**".
        #[arg(long, value_name = "GLOB")]
        exclude: Vec<String>,
        /// Print JSON instead.
        #[arg(long)]
        json: bool,
    },
    /// Show what a file is, the InDesign version that saved it, and its XMP
    /// metadata: document and instance IDs, dates and linked files. Reads
    /// .indd, .indt and .idml files.
    Info {
        file: PathBuf,
        /// Print JSON instead.
        #[arg(long)]
        json: bool,
    },
    /// Spike S3: replay version sequences as daily snapshots into a history
    /// repository, measure its growth, push each snapshot to a bare remote
    /// in a temporary folder and restore every version. FOLDER holds
    /// <book>/<version>/ folders, versions in name order.
    CheckStorage {
        /// Folder of books. Leave out with --synthetic.
        #[arg(required_unless_present = "synthetic")]
        folder: Option<PathBuf>,
        /// Use built-in generated sequences instead: 20 MiB documents edited
        /// in place, with shifting insertions and with appends.
        #[arg(long, conflicts_with = "folder")]
        synthetic: bool,
        /// Also write the full results as JSON to this file.
        #[arg(long, value_name = "FILE")]
        json: Option<PathBuf>,
        /// FastCDC chunk sizes in KiB: minimum, average and maximum.
        #[arg(long, value_name = "MIN,AVG,MAX", default_value = "16,64,256", value_parser = s3::parse_chunks)]
        chunks: bookworm_store::ChunkConfig,
        /// Keep the replayed repositories in this folder for inspection.
        #[arg(long, value_name = "FOLDER")]
        keep: Option<PathBuf>,
    },
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Engine(args) => host::run(args),
        Command::Text { file, json, pagemap } => {
            let mut loaded = load::load_text(&file)?;
            load::apply_page_map(&mut loaded.model, pagemap.as_deref())?;
            load::print_warnings(&loaded.warnings);
            if json {
                println!("{}", serde_json::to_string_pretty(&loaded.model)?);
            } else {
                print!("{}", loaded.model.canonical_text());
            }
        }
        Command::Diff {
            old,
            new,
            markdown,
            json,
            ignore_punctuation,
            old_pagemap,
            new_pagemap,
        } => {
            let mut old_text = load::load_text(&old)?;
            let mut new_text = load::load_text(&new)?;
            load::apply_page_map(&mut old_text.model, old_pagemap.as_deref())?;
            load::apply_page_map(&mut new_text.model, new_pagemap.as_deref())?;
            load::print_warnings(&old_text.warnings);
            load::print_warnings(&new_text.warnings);
            let diff = diff_models(&old_text.model, &new_text.model, DiffOptions { ignore_punctuation });
            let (old_label, new_label) = (load::file_name(&old), load::file_name(&new));
            let labels = Labels {
                old: &old_label,
                new: &new_label,
            };
            let markdown = match (&markdown, &json) {
                (None, None) => Some(PathBuf::from("-")),
                _ => markdown,
            };
            if let Some(target) = markdown {
                write_output(&target, &report::markdown(&diff, labels))?;
            }
            if let Some(target) = json {
                write_output(&target, &report::json(&diff, labels))?;
            }
            let s = &diff.summary;
            eprintln!(
                "{} paragraphs inserted, {} deleted, {} changed, {} moved; {} words inserted, {} deleted",
                s.paragraphs_inserted,
                s.paragraphs_deleted,
                s.paragraphs_modified,
                s.paragraphs_moved,
                s.words_inserted,
                s.words_deleted
            );
        }
        Command::Convert { file, output, force } => {
            let output = output.unwrap_or_else(|| file.with_extension("idml"));
            if output.exists() && !force {
                bail!("{} exists; pass --force to replace it", output.display());
            }
            let bytes = fs::read(&file).with_context(|| format!("cannot read {}", file.display()))?;
            let converted = bookworm_convert::convert(&bytes, &load::file_name(&file))?;
            load::print_warnings(&converted.warnings);
            fs::write(&output, &converted.idml).with_context(|| format!("cannot write {}", output.display()))?;
            eprintln!(
                "wrote {} ({} bytes, {} warnings)",
                output.display(),
                converted.idml.len(),
                converted.warnings.len()
            );
        }
        Command::CheckDiff {
            folder,
            synthetic,
            write,
            json,
        } => {
            let pairs = match folder {
                Some(folder) if !synthetic => s4::pairs_from_folder(&folder)?,
                _ => s4::synthetic_pairs(),
            };
            let results: Vec<s4::PairResult> = pairs.iter().map(|p| s4::evaluate(p).0).collect();
            print!("{}", s4::markdown(&results));
            if let Some(target) = write {
                s4::write_pairs(&pairs, &target)?;
            }
            if let Some(target) = json {
                write_output(&target, &serde_json::to_string_pretty(&results)?)?;
            }
            if results.iter().any(|r| !r.passed) {
                std::process::exit(1);
            }
        }
        Command::CheckConverter { folder, json } => {
            let results = check::check_folder(&folder)?;
            print!("{}", check::markdown(&results));
            if let Some(target) = json {
                write_output(&target, &serde_json::to_string_pretty(&results)?)?;
            }
        }
        Command::Scan { folder, exclude, json } => scan::run(&folder, exclude, json)?,
        Command::Info { file, json } => {
            let info = info::info(&file)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&info)?);
            } else {
                print!("{}", info::text(&info));
            }
        }
        Command::CheckStorage {
            folder,
            synthetic,
            json,
            chunks,
            keep,
        } => {
            let books = match folder {
                Some(folder) if !synthetic => s3::books_from_folder(&folder)?,
                _ => s3::synthetic_books(s3::Scale::FULL),
            };
            let run = s3::check(books, &s3::Options { chunking: chunks, keep })?;
            print!("{}", s3::markdown(&run));
            if let Some(target) = json {
                write_output(&target, &serde_json::to_string_pretty(&run)?)?;
            }
            if !run.passed() {
                std::process::exit(1);
            }
        }
    }
    Ok(())
}

/// Writes text to a file, or to standard output for "-".
fn write_output(target: &Path, text: &str) -> Result<()> {
    if target.as_os_str() == "-" {
        let mut stdout = std::io::stdout().lock();
        stdout.write_all(text.as_bytes())?;
        if !text.ends_with('\n') {
            stdout.write_all(b"\n")?;
        }
        return Ok(());
    }
    fs::write(target, text).with_context(|| format!("cannot write {}", target.display()))
}
