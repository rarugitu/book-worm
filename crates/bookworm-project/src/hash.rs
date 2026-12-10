//! Reading a file's content: the check just before it is opened, and its
//! SHA-256 (PRD §12.2, ST-3), read in a stream so that a large document
//! never sits in memory whole.

use std::fmt;
use std::fs::{self, Metadata};
use std::io::{self, Read};
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::cloud::is_online_only;

/// Bytes read at a time: large enough for fast reads, small enough to keep
/// memory flat whatever the file's size.
const BUFFER_BYTES: usize = 256 * 1024;

/// A SHA-256 digest. Text and JSON hold it as 64 lowercase hex digits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Sha256Hash([u8; 32]);

impl Sha256Hash {
    /// Wraps a digest computed elsewhere, such as by the storage layer.
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The digest's 32 bytes.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for Sha256Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Sha256Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sha256Hash({self})")
    }
}

/// Text that is not a SHA-256 digest in hex, such as a damaged record.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a SHA-256 digest: {0:?}; expected 64 hex digits")]
pub struct ParseHashError(String);

impl FromStr for Sha256Hash {
    type Err = ParseHashError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || ParseHashError(text.to_string());
        if text.len() != 64 {
            return Err(invalid());
        }
        let mut bytes = [0u8; 32];
        let (pairs, _) = text.as_bytes().as_chunks::<2>();
        for (byte, &[high, low]) in bytes.iter_mut().zip(pairs) {
            let (Some(high), Some(low)) = (hex_digit(high), hex_digit(low)) else {
                return Err(invalid());
            };
            *byte = (high << 4) | low;
        }
        Ok(Self(bytes))
    }
}

fn hex_digit(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

impl From<Sha256Hash> for String {
    fn from(hash: Sha256Hash) -> String {
        hash.to_string()
    }
}

impl TryFrom<String> for Sha256Hash {
    type Error = ParseHashError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

/// Why a file the scan found cannot be read now.
#[derive(Debug)]
pub(crate) enum NotReadable {
    /// It became online-only: reading it would download it.
    OnlineOnly,
    /// It is a link, a folder or another special file now.
    NotAFile,
    /// Its metadata cannot be read, for example because it is gone.
    Io(io::Error),
}

/// The metadata of a file about to be read, checked just before reading:
/// since the scan, the file may have been evicted to the cloud, replaced by
/// a link, or removed.
pub(crate) fn file_to_read(path: &Path) -> Result<Metadata, NotReadable> {
    let metadata = fs::symlink_metadata(path).map_err(NotReadable::Io)?;
    if !metadata.file_type().is_file() {
        return Err(NotReadable::NotAFile);
    }
    if is_online_only(&metadata) {
        return Err(NotReadable::OnlineOnly);
    }
    Ok(metadata)
}

/// SHA-256 of everything a reader gives, with the number of bytes read.
pub(crate) fn sha256_reader(mut reader: impl Read) -> io::Result<(Sha256Hash, u64)> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; BUFFER_BYTES];
    let mut total: u64 = 0;
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                hasher.update(&buffer[..read]);
                total += read as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok((Sha256Hash(hasher.finalize().into()), total))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    #[test]
    fn known_digests() {
        let (hash, read) = sha256_reader(&b"abc"[..]).expect("hash");
        assert_eq!(hash.to_string(), ABC);
        assert_eq!(read, 3);
        let (hash, read) = sha256_reader(&b""[..]).expect("hash");
        assert_eq!(hash.to_string(), EMPTY);
        assert_eq!(read, 0);
    }

    #[test]
    fn streams_input_larger_than_the_buffer() {
        let data: Vec<u8> = (0..BUFFER_BYTES * 3 + 17).map(|i| (i % 251) as u8).collect();
        let (hash, read) = sha256_reader(&data[..]).expect("hash");
        assert_eq!(read, data.len() as u64);
        let expected: [u8; 32] = Sha256::digest(&data).into();
        assert_eq!(hash, Sha256Hash::from_bytes(expected));
    }

    #[test]
    fn hex_round_trip() {
        let hash: Sha256Hash = ABC.parse().expect("valid digest");
        assert_eq!(hash.to_string(), ABC);
        assert_eq!(ABC.to_uppercase().parse::<Sha256Hash>(), Ok(hash));
        assert_eq!(hash.as_bytes()[0], 0xba);
        assert!(format!("{hash:?}").contains(ABC));
        for bad in ["", "abc", &ABC[1..], &format!("{ABC}0"), &ABC.replace('a', "g")] {
            let error = bad.parse::<Sha256Hash>().expect_err(bad);
            assert!(error.to_string().contains("64 hex digits"), "{error}");
        }
        // Multi-byte text of the right length is rejected, not split.
        assert!("ł".repeat(32).parse::<Sha256Hash>().is_err());
    }

    #[test]
    fn rechecks_a_file_before_reading_it() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("a.indd");
        fs::write(&file, b"abc").expect("write");
        assert_eq!(file_to_read(&file).expect("readable").len(), 3);
        assert!(matches!(file_to_read(dir.path()), Err(NotReadable::NotAFile)));
        assert!(matches!(
            file_to_read(&dir.path().join("gone.indd")),
            Err(NotReadable::Io(_))
        ));
        #[cfg(unix)]
        {
            let link = dir.path().join("link.indd");
            std::os::unix::fs::symlink(&file, &link).expect("link");
            assert!(matches!(file_to_read(&link), Err(NotReadable::NotAFile)));
        }
    }

    #[test]
    fn json_holds_hex() {
        let hash: Sha256Hash = ABC.parse().expect("valid digest");
        let json = serde_json::to_string(&hash).expect("serialize");
        assert_eq!(json, format!("\"{ABC}\""));
        assert_eq!(serde_json::from_str::<Sha256Hash>(&json).expect("deserialize"), hash);
        assert!(serde_json::from_str::<Sha256Hash>("\"abc\"").is_err());
    }
}
