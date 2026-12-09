//! Per-project settings (PRD PR-7), stored as JSON.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

/// A project's settings (PR-7).
///
/// Unknown fields are refused, so that a misspelt setting is reported
/// instead of silently falling back to its default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// The name the menu shows.
    pub name: String,
    /// The project folder, as an absolute path.
    pub root: PathBuf,
    /// When the daily snapshot is taken, in local time (SN-1).
    #[serde(default)]
    pub snapshot_time: SnapshotTime,
    /// Files and folders to leave out (PR-2), as glob patterns matched,
    /// ignoring case, against paths relative to the project folder. As in
    /// `.gitignore`:
    ///
    /// - a pattern without `/` matches a name at any depth: `*.indt`,
    ///   `Archive`;
    /// - a pattern with `/` matches from the project folder: `Old/*.indd`,
    ///   `Proofs/**`; a leading `/` or `./` anchors a name there:
    ///   `/Draft.indd`;
    /// - a trailing `/` is dropped, so `Archive/` is `Archive`.
    ///
    /// `*` and `?` stop at `/`, and `**` crosses folders. An excluded folder
    /// is left out with everything in it.
    #[serde(default)]
    pub exclude: Vec<String>,
    /// The git remote's SSH address, such as
    /// `git@example.com:books/novel.git` (ST-6). None until the owner sets
    /// one up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
}

impl Settings {
    /// Settings with the defaults: the daily snapshot at 08:00, nothing
    /// excluded and no remote.
    pub fn new(name: impl Into<String>, root: impl Into<PathBuf>) -> Self {
        Self {
            name: name.into(),
            root: root.into(),
            snapshot_time: SnapshotTime::default(),
            exclude: Vec::new(),
            remote: None,
        }
    }

    /// Reads settings from JSON and checks them.
    pub fn from_json(text: &str) -> Result<Self, SettingsError> {
        let settings: Settings = serde_json::from_str(text)?;
        settings.validate()?;
        Ok(settings)
    }

    /// The settings as JSON. They are checked first, so that invalid
    /// settings are never stored.
    pub fn to_json(&self) -> Result<String, SettingsError> {
        self.validate()?;
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Checks every setting, so that a mistake shows when the owner makes it
    /// rather than at the next snapshot.
    pub fn validate(&self) -> Result<(), SettingsError> {
        if self.name.trim().is_empty() {
            return Err(SettingsError::EmptyName);
        }
        if self.name.chars().any(char::is_control) {
            return Err(SettingsError::ControlInName(self.name.clone()));
        }
        if !self.root.is_absolute() {
            return Err(SettingsError::RelativeRoot(self.root.clone()));
        }
        if self.root.to_str().is_none() {
            return Err(SettingsError::InvalidRoot(self.root.clone()));
        }
        Excludes::new(&self.exclude)?;
        if let Some(remote) = &self.remote {
            check_remote(remote)?;
        }
        Ok(())
    }
}

/// Why settings were refused. The messages are written for the owner.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("invalid settings JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("the project name is empty")]
    EmptyName,
    #[error("the project name {0:?} contains a control character")]
    ControlInName(String),
    #[error("the project folder must be an absolute path, not {0:?}")]
    RelativeRoot(PathBuf),
    #[error("the project folder's path is not valid Unicode: {0:?}")]
    InvalidRoot(PathBuf),
    #[error("an exclude pattern is empty")]
    EmptyPattern,
    #[error("invalid exclude pattern {pattern:?}: {message}")]
    Pattern { pattern: String, message: String },
    #[error("invalid remote address {remote:?}: {reason}")]
    Remote { remote: String, reason: &'static str },
}

/// The time of the daily snapshot: a time of day on a 24-hour clock, to the
/// minute, written `HH:MM`. The default, 08:00, is when work usually starts,
/// so the snapshot holds the previous day's edits (SN-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct SnapshotTime {
    hour: u8,
    minute: u8,
}

impl SnapshotTime {
    /// None unless the hour is 0 to 23 and the minute 0 to 59.
    pub fn new(hour: u8, minute: u8) -> Option<Self> {
        (hour < 24 && minute < 60).then_some(Self { hour, minute })
    }

    /// The hour, 0 to 23.
    pub fn hour(self) -> u8 {
        self.hour
    }

    /// The minute, 0 to 59.
    pub fn minute(self) -> u8 {
        self.minute
    }
}

impl Default for SnapshotTime {
    fn default() -> Self {
        Self { hour: 8, minute: 0 }
    }
}

impl fmt::Display for SnapshotTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

/// A snapshot time that is not a valid `HH:MM`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid snapshot time {value:?}: {reason}")]
pub struct TimeError {
    value: String,
    reason: &'static str,
}

impl FromStr for SnapshotTime {
    type Err = TimeError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let error = |reason| TimeError {
            value: text.to_string(),
            reason,
        };
        const SHAPE: &str = "write it as HH:MM, such as 08:00";
        let &[h1, h2, b':', m1, m2] = text.as_bytes() else {
            return Err(error(SHAPE));
        };
        let (Some(h1), Some(h2), Some(m1), Some(m2)) = (digit(h1), digit(h2), digit(m1), digit(m2)) else {
            return Err(error(SHAPE));
        };
        let (hour, minute) = (h1 * 10 + h2, m1 * 10 + m2);
        if hour > 23 {
            return Err(error("the hour must be 00 to 23"));
        }
        if minute > 59 {
            return Err(error("the minutes must be 00 to 59"));
        }
        Ok(Self { hour, minute })
    }
}

fn digit(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        _ => None,
    }
}

impl From<SnapshotTime> for String {
    fn from(time: SnapshotTime) -> String {
        time.to_string()
    }
}

impl TryFrom<String> for SnapshotTime {
    type Error = TimeError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

/// Compiled exclude patterns: see [`Settings::exclude`].
pub(crate) struct Excludes(GlobSet);

impl Excludes {
    pub(crate) fn new(patterns: &[String]) -> Result<Self, SettingsError> {
        let mut builder = GlobSetBuilder::new();
        for pattern in patterns {
            let glob = glob_for(pattern).ok_or(SettingsError::EmptyPattern)?;
            let glob = GlobBuilder::new(&fold(&glob))
                .literal_separator(true)
                .build()
                .map_err(|e| SettingsError::Pattern {
                    pattern: pattern.clone(),
                    message: e.kind().to_string(),
                })?;
            builder.add(glob);
        }
        let set = builder.build().map_err(|e| SettingsError::Pattern {
            pattern: patterns.join(" "),
            message: e.to_string(),
        })?;
        Ok(Self(set))
    }

    /// True when a path relative to the project folder, with `/` between
    /// folders, is excluded.
    pub(crate) fn matches(&self, path: &str) -> bool {
        self.0.is_match(fold(path))
    }
}

/// Text in one case and one Unicode form. globset ignores case only for
/// ASCII letters, so patterns and paths are both folded here instead: then
/// `rozdział*` matches `ROZDZIAŁ 1.indd`, whether the name's accents were
/// stored composed or decomposed.
fn fold(text: &str) -> String {
    text.to_lowercase().nfc().collect()
}

/// The glob an exclude pattern stands for, with `.gitignore`'s anchoring;
/// None for an empty pattern.
fn glob_for(pattern: &str) -> Option<String> {
    let (body, anchored) = match pattern.strip_prefix('/').or_else(|| pattern.strip_prefix("./")) {
        Some(rest) => (rest, true),
        None => (pattern, false),
    };
    let body = body.trim_end_matches('/');
    if body.trim().is_empty() {
        return None;
    }
    Some(if anchored || body.contains('/') {
        body.to_string()
    } else {
        format!("**/{body}")
    })
}

/// What to write instead of an address that is not SSH.
const SSH_FORMS: &str =
    "use an SSH address, such as git@example.com:books/novel.git or ssh://git@example.com/books/novel.git";

/// Accepts the two forms of SSH address git knows, since v1 pushes only over
/// SSH (ST-6). An address or host starting with `-` would reach git or ssh as
/// an option, so it is refused.
fn check_remote(remote: &str) -> Result<(), SettingsError> {
    let refuse = |reason| {
        Err(SettingsError::Remote {
            remote: remote.to_string(),
            reason,
        })
    };
    if remote.is_empty() {
        return refuse("it is empty; leave it out instead");
    }
    if remote.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return refuse("it contains spaces or control characters");
    }
    if remote.starts_with('-') {
        return refuse("it must not start with -");
    }
    let (authority, path) = match remote.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("ssh") => rest.split_once('/').unwrap_or((rest, "")),
        Some(_) => return refuse(SSH_FORMS),
        // git reads `host:path` as SSH only when no `/` comes before the `:`.
        None => match remote.split_once(':') {
            Some((host, path)) if !host.contains('/') => (host, path),
            _ => return refuse(SSH_FORMS),
        },
    };
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    if host.is_empty() || host.starts_with('-') {
        return refuse("the host name is missing or starts with -");
    }
    if path.trim_matches('/').is_empty() {
        return refuse("the repository path is missing");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings_json(extra: &str) -> String {
        format!(r#"{{"name": "Pan Tadeusz", "root": "/Users/ola/Books/Pan Tadeusz"{extra}}}"#)
    }

    fn error_of(json: &str) -> String {
        Settings::from_json(json).expect_err(json).to_string()
    }

    #[test]
    fn reads_full_settings() {
        let settings = Settings::from_json(&settings_json(
            r#", "snapshot_time": "07:30", "exclude": ["Old", "*.indt"],
            "remote": "git@books.example.org:ola/pan-tadeusz.git""#,
        ))
        .expect("valid settings");
        assert_eq!(settings.name, "Pan Tadeusz");
        assert_eq!(settings.root, PathBuf::from("/Users/ola/Books/Pan Tadeusz"));
        assert_eq!(settings.snapshot_time, SnapshotTime::new(7, 30).expect("valid time"));
        assert_eq!(settings.exclude, ["Old", "*.indt"]);
        assert_eq!(
            settings.remote.as_deref(),
            Some("git@books.example.org:ola/pan-tadeusz.git")
        );
    }

    #[test]
    fn fills_in_defaults() {
        let settings = Settings::from_json(&settings_json("")).expect("valid settings");
        assert_eq!(settings, Settings::new("Pan Tadeusz", "/Users/ola/Books/Pan Tadeusz"));
        assert_eq!(settings.snapshot_time.to_string(), "08:00");
        assert!(settings.exclude.is_empty());
        assert_eq!(settings.remote, None);
    }

    #[test]
    fn round_trips_through_json() {
        let mut settings = Settings::new("Księga", "/Volumes/Work/Księga");
        settings.snapshot_time = SnapshotTime::new(23, 5).expect("valid time");
        settings.exclude = vec!["Archive/".into(), "/Draft.indd".into()];
        settings.remote = Some("ssh://git@example.com:2222/books/ksiega.git".into());
        let json = settings.to_json().expect("valid settings");
        assert!(json.contains(r#""snapshot_time": "23:05""#), "{json}");
        assert_eq!(Settings::from_json(&json).expect("valid settings"), settings);

        let json = Settings::new("Book", "/x").to_json().expect("valid settings");
        assert!(!json.contains("\"remote\""), "{json}");
    }

    #[test]
    fn snapshot_times() {
        for (text, hour, minute) in [("00:00", 0, 0), ("08:00", 8, 0), ("23:59", 23, 59)] {
            let time: SnapshotTime = text.parse().expect(text);
            assert_eq!((time.hour(), time.minute()), (hour, minute));
            assert_eq!(time.to_string(), text);
        }
        for (text, reason) in [
            ("8:00", "HH:MM"),
            ("08.00", "HH:MM"),
            ("08:00 ", "HH:MM"),
            ("noon!", "HH:MM"),
            ("+8:00", "HH:MM"),
            ("24:00", "hour"),
            ("12:60", "minutes"),
        ] {
            let error = text.parse::<SnapshotTime>().expect_err(text).to_string();
            assert!(error.starts_with("invalid snapshot time"), "{error}");
            assert!(error.contains(reason), "{error}");
        }
        assert_eq!(SnapshotTime::new(24, 0), None);
        assert_eq!(SnapshotTime::new(0, 60), None);

        let error = error_of(&settings_json(r#", "snapshot_time": "25:00""#));
        assert!(
            error.contains(r#"invalid snapshot time "25:00": the hour must be 00 to 23"#),
            "{error}"
        );
    }

    #[test]
    fn checks_name_and_folder() {
        assert_eq!(error_of(r#"{"name": "  ", "root": "/x"}"#), "the project name is empty");
        assert!(error_of(r#"{"name": "a\nb", "root": "/x"}"#).contains("control character"));
        assert_eq!(
            error_of(r#"{"name": "Book", "root": "Books/Book"}"#),
            r#"the project folder must be an absolute path, not "Books/Book""#
        );
        assert!(error_of(r#"{"root": "/x"}"#).contains("missing field `name`"));
    }

    #[test]
    fn refuses_unknown_fields() {
        let error = error_of(&settings_json(r#", "exlude": ["Old"]"#));
        assert!(error.contains("unknown field `exlude`"), "{error}");
    }

    #[test]
    fn checks_exclude_patterns() {
        let error = error_of(&settings_json(r#", "exclude": ["Old", "[abc"]"#));
        assert!(error.starts_with(r#"invalid exclude pattern "[abc": "#), "{error}");
        assert!(error.contains("unclosed character class"), "{error}");
        let error = error_of(&settings_json(r#", "exclude": ["{Old,New"]"#));
        assert!(error.starts_with(r#"invalid exclude pattern "{Old,New": "#), "{error}");
        for empty in ["", " ", "/", "//", "./", ".//"] {
            assert_eq!(
                Settings {
                    exclude: vec![empty.into()],
                    ..Settings::new("Book", "/x")
                }
                .validate()
                .expect_err(empty)
                .to_string(),
                "an exclude pattern is empty"
            );
        }
    }

    #[test]
    fn exclude_patterns_follow_gitignore() {
        let cases: &[(&str, &[&str], &[&str])] = &[
            ("*.indt", &["a.indt", "x/y/B.INDT"], &["a.indd", "a.indt.bak"]),
            (
                "Archive",
                &["Archive", "x/Archive", "x/archive"],
                &["Archives", "Archive.indd"],
            ),
            ("Archive/", &["Archive", "x/Archive"], &["Archives"]),
            (
                "Old/*.indd",
                &["Old/a.indd", "old/B.INDD"],
                &["Old/sub/a.indd", "x/Old/a.indd"],
            ),
            ("/Draft.indd", &["Draft.indd"], &["sub/Draft.indd"]),
            ("./Draft.indd", &["Draft.indd"], &["sub/Draft.indd"]),
            ("Proofs/**", &["Proofs/a.indd", "Proofs/x/b.indd"], &["x/Proofs/a.indd"]),
            (
                "**/Backup/**",
                &["Backup/a.indd", "x/Backup/y/b.indd"],
                &["Backups/a.indd"],
            ),
            (
                "Chapter ?.indd",
                &["Chapter 1.indd", "x/Chapter 2.indd"],
                &["Chapter 10.indd"],
            ),
            (
                "Rozdział*",
                &["ROZDZIAŁ 1.indd", "rozdział 2.indd"],
                &["Rozdzial 1.indd"],
            ),
            // A decomposed "ó" in the pattern, a composed one in the name.
            ("Źro\u{301}dła", &["ŹRÓDŁA", "x/Źródła"], &["Zrodla", "Zródła"]),
            ("Źródła", &["Źro\u{301}dła"], &[]),
        ];
        for &(pattern, excluded, kept) in cases {
            let excludes = Excludes::new(&[pattern.to_string()]).expect(pattern);
            for path in excluded {
                assert!(excludes.matches(path), "{pattern} should exclude {path}");
            }
            for path in kept {
                assert!(!excludes.matches(path), "{pattern} should keep {path}");
            }
        }
        assert!(!Excludes::new(&[]).expect("no patterns").matches("a.indd"));
    }

    #[test]
    fn accepts_only_ssh_remotes() {
        for remote in [
            "git@example.com:books/novel.git",
            "example.com:novel.git",
            "ssh://git@example.com/books/novel.git",
            "SSH://example.com:2222/~/novel.git",
            "ssh://git@[2001:db8::1]:22/novel.git",
        ] {
            let settings = Settings {
                remote: Some(remote.into()),
                ..Settings::new("Book", "/x")
            };
            assert!(settings.validate().is_ok(), "{remote} should pass");
        }
        for (remote, reason) in [
            ("", "empty"),
            ("https://github.com/ola/novel.git", "use an SSH address"),
            ("file:///srv/git/novel.git", "use an SSH address"),
            ("/srv/git/novel.git", "use an SSH address"),
            ("books/novel.git", "use an SSH address"),
            ("./a:b", "use an SSH address"),
            ("-oProxyCommand=evil:x", "must not start with -"),
            ("git@-oProxyCommand=evil:x", "host name"),
            ("ssh://-oProxyCommand=evil/x", "host name"),
            ("git@:novel.git", "host name"),
            ("example.com:", "repository path"),
            ("ssh://example.com", "repository path"),
            ("ssh://example.com/", "repository path"),
            ("git@exa mple.com:novel.git", "spaces"),
        ] {
            let settings = Settings {
                remote: Some(remote.into()),
                ..Settings::new("Book", "/x")
            };
            let error = settings.validate().expect_err(remote).to_string();
            assert!(error.starts_with("invalid remote address"), "{error}");
            assert!(error.contains(reason), "{remote}: {error}");
        }
    }
}
