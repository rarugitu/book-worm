//! Standard input: the app's requests, one per line.
//!
//! A thread of its own reads standard input, so a read that blocks never
//! holds up the runtime, and the process can exit while it waits. Lines
//! are bounded: a longer one is skipped to its end and reported.

use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::thread;

use tokio::sync::mpsc;

use super::log;

/// The longest request line read, in bytes. Requests are small; this is a
/// guard against a runaway writer, not a limit the app should meet.
pub const MAX_LINE: usize = 1024 * 1024;

/// What the reader hands on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// A line without its ending. Bytes that are not UTF-8 are replaced.
    Line(String),
    /// A line longer than the limit; it was skipped.
    TooLong,
}

/// Starts reading `source` on a thread. The channel closes at the end of
/// input, or when reading fails.
pub fn start(source: impl Read + Send + 'static) -> mpsc::Receiver<Input> {
    let (sender, receiver) = mpsc::channel(16);
    thread::Builder::new()
        .name("stdin".into())
        .spawn(move || {
            read_lines(BufReader::new(source), MAX_LINE, |input| {
                sender.blocking_send(input).is_ok()
            })
        })
        .unwrap_or_else(|error| panic!("cannot start the input thread: {error}"));
    receiver
}

/// Reads lines of at most `max` bytes and hands each to `deliver`, which
/// returns false to stop. Empty lines are skipped. A last line without an
/// ending counts.
pub fn read_lines(mut reader: impl BufRead, max: usize, mut deliver: impl FnMut(Input) -> bool) {
    let mut line = Vec::new();
    let mut too_long = false;
    loop {
        let (used, ended) = match reader.fill_buf() {
            Ok([]) => break,
            Ok(buffer) => {
                let (chunk, ended) = match buffer.iter().position(|&byte| byte == b'\n') {
                    Some(end) => (&buffer[..end], true),
                    None => (buffer, false),
                };
                if !too_long {
                    if line.len() + chunk.len() > max {
                        too_long = true;
                        line = Vec::new();
                    } else {
                        line.extend_from_slice(chunk);
                    }
                }
                (chunk.len() + usize::from(ended), ended)
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => {
                log(&format!("cannot read standard input: {error}"));
                return;
            }
        };
        reader.consume(used);
        if ended && !finish(&mut line, &mut too_long, &mut deliver) {
            return;
        }
    }
    finish(&mut line, &mut too_long, &mut deliver);
}

/// Hands on the line read so far, if any, and starts the next.
fn finish(line: &mut Vec<u8>, too_long: &mut bool, deliver: &mut impl FnMut(Input) -> bool) -> bool {
    let input = if *too_long {
        Input::TooLong
    } else if line.iter().all(u8::is_ascii_whitespace) {
        line.clear();
        return true;
    } else {
        Input::Line(String::from_utf8_lossy(line).into_owned())
    };
    line.clear();
    *too_long = false;
    deliver(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn lines(text: &[u8], max: usize, capacity: usize) -> Vec<Input> {
        let mut out = Vec::new();
        let reader = BufReader::with_capacity(capacity, Cursor::new(text.to_vec()));
        read_lines(reader, max, |input| {
            out.push(input);
            true
        });
        out
    }

    fn line(text: &str) -> Input {
        Input::Line(text.to_string())
    }

    #[test]
    fn lines_are_split_and_bounded() {
        let text = b"{\"id\":\"a\"}\n\n  \nshort\r\n0123456789ABC\nlast";
        for capacity in [1, 3, 8, 64] {
            assert_eq!(
                lines(text, 10, capacity),
                [line("{\"id\":\"a\"}"), line("short\r"), Input::TooLong, line("last")],
                "buffer of {capacity}"
            );
        }
        assert_eq!(lines(b"", 10, 8), []);
        assert_eq!(lines(b"0123456789ABCDEF", 10, 4), [Input::TooLong]);
        assert_eq!(lines(b"caf\xc3\xa9 \xff\n", 100, 4), [line("café \u{fffd}")]);
    }

    #[test]
    fn delivery_can_stop_reading() {
        let mut seen = Vec::new();
        read_lines(Cursor::new(b"a\nb\nc\n".to_vec()), 10, |input| {
            seen.push(input);
            seen.len() < 2
        });
        assert_eq!(seen, [line("a"), line("b")]);
    }
}
