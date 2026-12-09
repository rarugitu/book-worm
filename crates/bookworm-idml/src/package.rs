//! Reading parts of the IDML ZIP package, with size limits.

use std::io::{Cursor, Read};

use zip::ZipArchive;
use zip::result::ZipError;

use crate::IdmlError;

/// Largest uncompressed part accepted. Story and spread files are far
/// smaller; the limit stops a crafted package from exhausting memory.
const MAX_PART_BYTES: u64 = 256 * 1024 * 1024;

pub(crate) struct Package<'a> {
    archive: ZipArchive<Cursor<&'a [u8]>>,
}

impl<'a> Package<'a> {
    pub fn open(bytes: &'a [u8]) -> Result<Self, IdmlError> {
        let archive = ZipArchive::new(Cursor::new(bytes)).map_err(|e| IdmlError::NotIdml(e.to_string()))?;
        Ok(Self { archive })
    }

    /// Reads a part as UTF-8 text, without a byte-order mark.
    pub fn read_text(&mut self, name: &str) -> Result<String, IdmlError> {
        let read_error = |message: String| IdmlError::Read {
            part: name.to_string(),
            message,
        };
        let file = match self.archive.by_name(name) {
            Ok(file) => file,
            Err(ZipError::FileNotFound) => return Err(IdmlError::MissingPart(name.to_string())),
            Err(e) => return Err(read_error(e.to_string())),
        };
        if file.size() > MAX_PART_BYTES {
            return Err(IdmlError::PartTooLarge(name.to_string()));
        }
        let mut bytes = Vec::new();
        file.take(MAX_PART_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| read_error(e.to_string()))?;
        if bytes.len() as u64 > MAX_PART_BYTES {
            return Err(IdmlError::PartTooLarge(name.to_string()));
        }
        let text = String::from_utf8(bytes).map_err(|_| read_error("not UTF-8 text".to_string()))?;
        Ok(match text.strip_prefix('\u{FEFF}') {
            Some(rest) => rest.to_string(),
            None => text,
        })
    }
}
