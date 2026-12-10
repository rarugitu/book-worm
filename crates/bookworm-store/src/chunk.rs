//! Content-defined chunking of file bytes (ST-3, ST-4).
//!
//! FastCDC cuts where the content says, not at fixed offsets, so an
//! insertion moves only the chunks around it and the rest dedupe against
//! earlier versions.

use std::ops::Range;

use fastcdc::v2020::{self, FastCDC};
use serde::{Deserialize, Serialize};

use crate::error::{Result, StoreError};

const KIB: u32 = 1024;

/// FastCDC chunk sizes, in bytes. Spike S3 tunes them; a repository keeps
/// the sizes it was created with, so every snapshot chunks the same way
/// and dedupes against the ones before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkConfig {
    pub min: u32,
    pub avg: u32,
    pub max: u32,
}

impl Default for ChunkConfig {
    /// 16, 64 and 256 KiB: InDesign files run from about 1 MB to a few
    /// hundred, so a chapter makes tens to thousands of chunks.
    fn default() -> Self {
        ChunkConfig {
            min: 16 * KIB,
            avg: 64 * KIB,
            max: 256 * KIB,
        }
    }
}

impl ChunkConfig {
    /// Checks the sizes against FastCDC's limits, which it would otherwise
    /// enforce with a panic.
    pub fn new(min: u32, avg: u32, max: u32) -> Result<Self> {
        let config = ChunkConfig { min, avg, max };
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        let bad = |message: String| Err(StoreError::BadChunkConfig(message));
        if !(v2020::MINIMUM_MIN..=v2020::MINIMUM_MAX).contains(&self.min) {
            return bad(format!(
                "minimum {} is outside {}..={}",
                self.min,
                v2020::MINIMUM_MIN,
                v2020::MINIMUM_MAX
            ));
        }
        if !(v2020::AVERAGE_MIN..=v2020::AVERAGE_MAX).contains(&self.avg) {
            return bad(format!(
                "average {} is outside {}..={}",
                self.avg,
                v2020::AVERAGE_MIN,
                v2020::AVERAGE_MAX
            ));
        }
        if !(v2020::MAXIMUM_MIN..=v2020::MAXIMUM_MAX).contains(&self.max) {
            return bad(format!(
                "maximum {} is outside {}..={}",
                self.max,
                v2020::MAXIMUM_MIN,
                v2020::MAXIMUM_MAX
            ));
        }
        if !(self.min < self.avg && self.avg < self.max) {
            return bad(format!(
                "need minimum < average < maximum, got {} / {} / {}",
                self.min, self.avg, self.max
            ));
        }
        // FastCDC scans two bytes at a time; odd sizes shift its cut points.
        if !self.min.is_multiple_of(2) || !self.avg.is_multiple_of(2) || !self.max.is_multiple_of(2) {
            return bad(format!(
                "sizes must be even, got {} / {} / {}",
                self.min, self.avg, self.max
            ));
        }
        Ok(())
    }
}

/// Where to cut `bytes` into chunks. The ranges are in order and cover
/// every byte.
///
/// A file small enough to make a single chunk is cut in half, so that no
/// tracked file is ever stored as one whole blob (ST-4). The cut is at a
/// fixed place, so equal files still give equal chunks.
pub(crate) fn cut(bytes: &[u8], config: &ChunkConfig) -> Result<Vec<Range<usize>>> {
    config.validate()?;
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let mut ranges: Vec<Range<usize>> = FastCDC::new(bytes, config.min, config.avg, config.max)
        .map(|chunk| chunk.offset..chunk.offset + chunk.length)
        .collect();
    if ranges.len() == 1 && bytes.len() >= 2 {
        let middle = bytes.len() / 2;
        ranges = vec![0..middle, middle..bytes.len()];
    }
    Ok(ranges)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic pseudo-random bytes (SplitMix64).
    fn noise(len: usize, mut seed: u64) -> Vec<u8> {
        let mut out = Vec::with_capacity(len + 8);
        while out.len() < len {
            seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = seed;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            out.extend_from_slice(&(z ^ (z >> 31)).to_le_bytes());
        }
        out.truncate(len);
        out
    }

    fn small() -> ChunkConfig {
        ChunkConfig::new(1024, 4096, 16_384).expect("valid sizes")
    }

    fn covers(ranges: &[Range<usize>], len: usize) -> bool {
        let mut next = 0;
        for r in ranges {
            if r.start != next || r.is_empty() {
                return false;
            }
            next = r.end;
        }
        next == len
    }

    #[test]
    fn default_sizes_are_valid() {
        assert!(ChunkConfig::default().validate().is_ok());
    }

    #[test]
    fn bad_sizes_are_errors_not_panics() {
        for (min, avg, max) in [
            (0, 64 * KIB, 256 * KIB),
            (16 * KIB, 64 * KIB, 64 * KIB),
            (64 * KIB, 16 * KIB, 256 * KIB),
            (16 * KIB + 1, 64 * KIB, 256 * KIB),
            (16 * KIB, 64 * KIB, 64 * 1024 * KIB),
        ] {
            assert!(ChunkConfig::new(min, avg, max).is_err(), "{min} {avg} {max}");
            let config = ChunkConfig { min, avg, max };
            assert!(cut(b"some bytes", &config).is_err());
        }
    }

    #[test]
    fn chunks_cover_the_file_within_the_limits() {
        let bytes = noise(300_000, 1);
        let config = small();
        let ranges = cut(&bytes, &config).expect("chunks");
        assert!(covers(&ranges, bytes.len()));
        assert!(ranges.len() > 10, "{} chunks", ranges.len());
        for r in &ranges[..ranges.len() - 1] {
            assert!(
                r.len() >= config.min as usize && r.len() <= config.max as usize,
                "{r:?}"
            );
        }
    }

    #[test]
    fn a_small_file_is_still_two_chunks() {
        let config = small();
        for len in [2, 3, 100, 1023, 1500] {
            let ranges = cut(&noise(len, 2), &config).expect("chunks");
            assert_eq!(ranges.len(), 2, "{len} bytes");
            assert!(covers(&ranges, len));
        }
        assert_eq!(cut(&[7], &config).expect("chunks"), vec![0..1]);
        assert!(cut(&[], &config).expect("chunks").is_empty());
    }

    #[test]
    fn an_insertion_keeps_most_chunks() {
        let config = small();
        let old = noise(400_000, 3);
        let mut new = old.clone();
        new.splice(200_000..200_000, noise(777, 4));
        let chunks = |bytes: &[u8]| -> Vec<Vec<u8>> {
            cut(bytes, &config)
                .expect("chunks")
                .into_iter()
                .map(|r| bytes[r].to_vec())
                .collect()
        };
        let before = chunks(&old);
        let after = chunks(&new);
        let kept = after.iter().filter(|c| before.contains(c)).count();
        assert!(kept + 3 >= after.len(), "{kept} of {} chunks kept", after.len());
    }
}
