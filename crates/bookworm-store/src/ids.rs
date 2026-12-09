//! Snapshot and file identifiers, and the UTC times they are built from.
//!
//! Both kinds of ID end up in git ref names and tree paths, so they are
//! limited to characters that are safe in both.

use std::collections::hash_map::RandomState;
use std::fmt;
use std::hash::{BuildHasher, Hasher};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Result, StoreError};

/// Longest file or snapshot ID, so that ref names and paths stay short.
const MAX_ID_LEN: usize = 64;

fn is_id_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-'
}

fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_LEN
        && id.chars().all(is_id_char)
        && !id.starts_with('.')
        && !id.starts_with('-')
        && !id.ends_with('.')
        && !id.contains("..")
        && !id.ends_with(".lock")
}

/// Identifies one snapshot: its UTC time and a random suffix, such as
/// `20261209T080000Z-3f9a1c`. It names the snapshot's chunk and text refs,
/// and it sorts by time.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SnapshotId(String);

impl SnapshotId {
    /// Checks an ID read from elsewhere, such as the command line.
    pub fn new(id: impl Into<String>) -> Result<Self> {
        let id = id.into();
        if is_valid_id(&id) {
            Ok(SnapshotId(id))
        } else {
            Err(StoreError::BadSnapshotId(id))
        }
    }

    /// A new ID for a snapshot taken at `time`.
    pub(crate) fn generate(time: SystemTime) -> Result<Self> {
        let seconds = unix_seconds(time)?;
        Ok(SnapshotId(format!("{}-{}", compact_utc(seconds), random_suffix())))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SnapshotId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for SnapshotId {
    type Error = StoreError;

    fn try_from(id: String) -> Result<Self> {
        SnapshotId::new(id)
    }
}

impl From<SnapshotId> for String {
    fn from(id: SnapshotId) -> String {
        id.0
    }
}

/// Identifies a tracked file across snapshots. The caller chooses it, so
/// that a file keeps its history when it is renamed (PR-5).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct FileId(String);

impl FileId {
    /// Checks a caller's ID: 1 to 64 ASCII letters, digits, `.`, `_` or `-`.
    pub fn new(id: impl Into<String>) -> Result<Self> {
        let id = id.into();
        if is_valid_id(&id) {
            Ok(FileId(id))
        } else {
            Err(StoreError::BadFileId(id))
        }
    }

    /// An ID derived from a path, for callers that track files by path
    /// alone, such as the S3 replay. It stays readable and short: a slug of
    /// the path plus a hash, so different paths never share an ID.
    pub fn from_path(path: &str) -> Self {
        const SLUG_LEN: usize = 40;
        let mut slug = String::new();
        for c in path.chars() {
            if slug.len() >= SLUG_LEN {
                break;
            }
            if c.is_ascii_alphanumeric() {
                slug.push(c.to_ascii_lowercase());
            } else if !slug.is_empty() && !slug.ends_with('-') {
                slug.push('-');
            }
        }
        let slug = slug.trim_end_matches('-');
        let hash = Sha256::digest(path.as_bytes());
        let short: String = hash.iter().take(4).map(|b| format!("{b:02x}")).collect();
        if slug.is_empty() {
            FileId(format!("f-{short}"))
        } else {
            FileId(format!("{slug}-{short}"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for FileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for FileId {
    type Error = StoreError;

    fn try_from(id: String) -> Result<Self> {
        FileId::new(id)
    }
}

impl From<FileId> for String {
    fn from(id: FileId) -> String {
        id.0
    }
}

pub(crate) fn unix_seconds(time: SystemTime) -> Result<i64> {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map_err(|_| StoreError::BadTime)?
        .as_secs();
    i64::try_from(seconds).map_err(|_| StoreError::BadTime)
}

/// Six hex digits that tell apart snapshots taken in the same second.
/// `RandomState` is seeded from the operating system's random source, so
/// this needs no random-number crate.
fn random_suffix() -> String {
    let mut hasher = RandomState::new().build_hasher();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    hasher.write_u128(nanos);
    hasher.write_u32(std::process::id());
    format!("{:06x}", hasher.finish() & 0xff_ffff)
}

/// A UTC date and time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Utc {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl Utc {
    pub fn from_unix(seconds: i64) -> Self {
        let days = seconds.div_euclid(86_400);
        let rest = seconds.rem_euclid(86_400) as u32;
        let (year, month, day) = civil_from_days(days);
        Utc {
            year,
            month,
            day,
            hour: rest / 3600,
            minute: rest / 60 % 60,
            second: rest % 60,
        }
    }
}

/// `20261209T080000Z`: the form used in snapshot IDs.
pub(crate) fn compact_utc(seconds: i64) -> String {
    let t = Utc::from_unix(seconds);
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

/// `2026-12-09 08:00:00 UTC`: the form used in commit messages.
pub fn readable_utc(seconds: i64) -> String {
    let t = Utc::from_unix(seconds);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

/// Year, month and day of a day count from 1970-01-01, after Howard
/// Hinnant's `civil_from_days`. It saves a date-time dependency.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn utc_dates() {
        assert_eq!(compact_utc(0), "19700101T000000Z");
        assert_eq!(compact_utc(951_782_400), "20000229T000000Z");
        assert_eq!(compact_utc(1_796_803_200), "20261209T080000Z");
        assert_eq!(compact_utc(1_796_803_199), "20261209T075959Z");
        assert_eq!(compact_utc(1_798_761_599), "20261231T235959Z");
        assert_eq!(compact_utc(4_102_444_800), "21000101T000000Z");
        assert_eq!(readable_utc(1_796_803_200), "2026-12-09 08:00:00 UTC");
    }

    #[test]
    fn snapshot_ids_carry_the_time() {
        let time = UNIX_EPOCH + Duration::from_secs(1_796_803_200);
        let id = SnapshotId::generate(time).expect("an ID");
        assert!(id.as_str().starts_with("20261209T080000Z-"), "{id}");
        assert_eq!(id.as_str().len(), "20261209T080000Z-".len() + 6);
        assert!(SnapshotId::new(id.as_str()).is_ok());
        assert!(SnapshotId::generate(UNIX_EPOCH - Duration::from_secs(1)).is_err());
    }

    #[test]
    fn ids_are_safe_in_refs_and_paths() {
        for good in ["ch01", "a.b_c-d", "20261209T080000Z-3f9a1c"] {
            assert!(FileId::new(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            ".hidden",
            "-x",
            "a/b",
            "a..b",
            "x.lock",
            "a b",
            "ä",
            "trailing.",
            "a:b",
            "a*",
        ] {
            assert!(FileId::new(bad).is_err(), "{bad:?}");
            assert!(SnapshotId::new(bad).is_err(), "{bad:?}");
        }
        assert!(FileId::new("x".repeat(65)).is_err());
    }

    #[test]
    fn file_ids_from_paths_are_stable_and_distinct() {
        let a = FileId::from_path("Chapters/01 Intro.indd");
        assert_eq!(a, FileId::from_path("Chapters/01 Intro.indd"));
        assert!(a.as_str().starts_with("chapters-01-intro-indd-"), "{a}");
        assert_ne!(a, FileId::from_path("chapters/01 intro.indd"));
        assert!(FileId::new(a.as_str()).is_ok());
        let odd = FileId::from_path("ąę/…");
        assert!(odd.as_str().starts_with("f-"), "{odd}");
        let long = FileId::from_path(&"Very long folder name/".repeat(10));
        assert!(FileId::new(long.as_str()).is_ok(), "{long}");
    }
}
