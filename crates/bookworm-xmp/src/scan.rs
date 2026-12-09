//! Finding the document's packet by its markers, for files whose structure
//! is damaged or unknown. See [`crate::read`] for the rule.

use std::ops::Range;

use memchr::memmem;

use crate::{Source, Xmp};

const BEGIN: &[u8] = b"<?xpacket begin=";
const END: &[u8] = b"<?xpacket end=";
const META_OPEN: &[u8] = b"<x:xmpmeta";
const META_CLOSE: &[u8] = b"</x:xmpmeta>";

/// The packet in `bytes` that best passes for the document's own, if any.
pub(crate) fn best(bytes: &[u8]) -> Option<Xmp> {
    best_of(bytes, wrapped(bytes)).or_else(|| best_of(bytes, pairs(bytes, META_OPEN, META_CLOSE)))
}

fn best_of(bytes: &[u8], candidates: impl Iterator<Item = Range<usize>>) -> Option<Xmp> {
    let mut best: Option<(Option<i64>, Xmp)> = None;
    for range in candidates {
        let Some(packet) = bytes.get(range.clone()) else {
            continue;
        };
        let source = Source::Scan {
            offset: range.start,
            length: range.len(),
        };
        let Ok(xmp) = crate::parse(packet, source) else {
            continue;
        };
        if !xmp.describes_indesign_document() {
            continue;
        }
        let date = xmp.metadata_date.as_deref().and_then(instant);
        // Candidates come in file order, so a later one wins a tie.
        if best.as_ref().is_none_or(|(best_date, _)| date >= *best_date) {
            best = Some((date, xmp));
        }
    }
    best.map(|(_, xmp)| xmp)
}

/// Complete packets, from `<?xpacket begin=` to the end of the
/// `<?xpacket end=…?>` after it.
fn wrapped(bytes: &[u8]) -> impl Iterator<Item = Range<usize>> + '_ {
    pairs(bytes, BEGIN, END).map(move |range| {
        // Take in the rest of the end marker, such as `"w"?>`.
        let tail = bytes
            .get(range.end..bytes.len().min(range.end + 16))
            .unwrap_or_default();
        let rest = memmem::find(tail, b"?>").map_or(0, |i| i + 2);
        range.start..range.end + rest
    })
}

/// Pairs each `open` marker with the first `close` marker after it, unless
/// another `open` comes first: then the first one belongs to a packet cut
/// short. One pass over the bytes, however many markers they hold.
fn pairs<'a>(bytes: &'a [u8], open: &'a [u8], close: &'a [u8]) -> impl Iterator<Item = Range<usize>> + 'a {
    let mut opens = memmem::find_iter(bytes, open).peekable();
    let mut closes = memmem::find_iter(bytes, close).peekable();
    std::iter::from_fn(move || {
        loop {
            let start = opens.next()?;
            while closes.next_if(|&end| end < start).is_some() {}
            let end = *closes.peek()?;
            if opens.peek().is_some_and(|&next| next < end) {
                continue;
            }
            return Some(start..end + close.len());
        }
    })
}

/// Seconds since 1970 UTC of an XMP date such as `2025-06-28T12:42:54-04:00`,
/// for ordering packets. XMP dates may stop after the year, month, day or
/// minutes; a missing time counts as midnight and a missing zone as UTC.
fn instant(text: &str) -> Option<i64> {
    let s = text.trim().as_bytes();
    let number = |from: usize, len: usize| -> Option<i64> {
        let digits = s.get(from..from + len)?;
        digits
            .iter()
            .try_fold(0i64, |n, &d| d.is_ascii_digit().then(|| n * 10 + i64::from(d - b'0')))
    };
    let year = number(0, 4)?;
    let (mut month, mut day, mut i) = (1, 1, 4);
    if s.get(i) == Some(&b'-') {
        month = number(5, 2)?;
        i = 7;
        if s.get(i) == Some(&b'-') {
            day = number(8, 2)?;
            i = 10;
        }
    }
    let mut seconds = 0;
    if s.get(i) == Some(&b'T') {
        let hour = number(i + 1, 2)?;
        if s.get(i + 3) != Some(&b':') {
            return None;
        }
        let minute = number(i + 4, 2)?;
        i += 6;
        let mut second = 0;
        if s.get(i) == Some(&b':') {
            second = number(i + 1, 2)?;
            i += 3;
            if s.get(i) == Some(&b'.') {
                i += 1;
                while s.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
            }
        }
        if hour > 23 || minute > 59 || second > 60 {
            return None;
        }
        seconds = hour * 3600 + minute * 60 + second;
        match s.get(i) {
            Some(b'Z') => i += 1,
            Some(&sign @ (b'+' | b'-')) => {
                if s.get(i + 3) != Some(&b':') {
                    return None;
                }
                let offset = number(i + 1, 2)? * 3600 + number(i + 4, 2)? * 60;
                seconds += if sign == b'+' { -offset } else { offset };
                i += 6;
            }
            _ => {}
        }
    }
    if i != s.len() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86_400 + seconds)
}

/// Days since 1970-01-01 of a date in the proleptic Gregorian calendar.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let year_of_era = y - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranges(bytes: &[u8]) -> Vec<&str> {
        wrapped(bytes)
            .map(|r| std::str::from_utf8(&bytes[r]).unwrap())
            .collect()
    }

    #[test]
    fn finds_complete_packets_only() {
        let bytes = b"junk<?xpacket begin='' id='cut'?>stale<?xpacket begin=\"\"?>one<?xpacket end=\"w\"?>\x00\x01\
<?xpacket begin=\"\"?>two<?xpacket end='r'?><?xpacket begin=\"\"?>no end";
        assert_eq!(
            ranges(bytes),
            [
                "<?xpacket begin=\"\"?>one<?xpacket end=\"w\"?>",
                "<?xpacket begin=\"\"?>two<?xpacket end='r'?>"
            ]
        );
    }

    #[test]
    fn end_marker_without_its_close_is_kept_short() {
        let bytes = b"<?xpacket begin=''?>x<?xpacket end=";
        assert_eq!(ranges(bytes), ["<?xpacket begin=''?>x<?xpacket end="]);
    }

    #[test]
    fn many_markers_take_one_pass() {
        let mut bytes = BEGIN.repeat(200_000);
        bytes.extend_from_slice(b"x<?xpacket end='w'?>");
        assert_eq!(wrapped(&bytes).count(), 1);
    }

    #[test]
    fn reads_xmp_dates() {
        let base = days_from_civil(2025, 6, 28) * 86_400;
        assert_eq!(
            instant("2025-06-28T12:42:54-04:00"),
            Some(base + 16 * 3600 + 42 * 60 + 54)
        );
        assert_eq!(
            instant("2025-06-28T12:42:54.25Z"),
            Some(base + 12 * 3600 + 42 * 60 + 54)
        );
        assert_eq!(instant("2025-06-28T12:42+01:30"), Some(base + 11 * 3600 + 12 * 60));
        assert_eq!(instant("2025-06-28T12:42"), Some(base + 12 * 3600 + 42 * 60));
        assert_eq!(instant(" 2025-06-28 "), Some(base));
        assert_eq!(instant("2025-06"), Some(days_from_civil(2025, 6, 1) * 86_400));
        assert_eq!(instant("2025"), Some(days_from_civil(2025, 1, 1) * 86_400));
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        for bad in [
            "",
            "20x5",
            "2025-13-01",
            "2025-06-28T25:00Z",
            "2025-06-28T12",
            "2025-06-28T12:42+0100",
            "2025-06-28 extra",
        ] {
            assert_eq!(instant(bad), None, "{bad}");
        }
    }
}
