//! The output of a container, line by line, as it is written.

use http_body_util::BodyExt;
use hyper::body::Incoming;

use crate::{ConnectorError, access};

/// A longer line is cut, so a container that never ends a line cannot fill the memory.
const MAX_LINE_BYTES: usize = 8 * 1024;
/// Docker puts 8 bytes in front of each piece of output that is not from a terminal.
const HEAD: usize = 8;

/// Which part of the output to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogRequest {
    /// How many of the last lines come first.
    pub tail: u32,
    /// Only lines from this second on.
    pub since_unix: Option<i64>,
    pub follow: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    /// Like `2026-11-02T10:00:00.123456789Z`. Empty when Docker gave none.
    pub time: String,
    pub text: String,
    /// It was written to the error stream.
    pub is_error: bool,
}

/// Open output of one container.
#[derive(Debug)]
pub struct LogStream {
    body: Incoming,
    reader: LineReader,
}

impl LogStream {
    pub(crate) fn new(body: Incoming, tty: bool) -> Self {
        let reader = LineReader::new(tty);
        Self { body, reader }
    }

    /// Waits for more output and adds its whole lines to `lines`.
    ///
    /// Returns `false` at the end of the output. Dropping the future loses nothing.
    pub async fn read(&mut self, lines: &mut Vec<LogLine>) -> Result<bool, ConnectorError> {
        let Some(frame) = self.body.frame().await else {
            self.reader.finish(lines);
            return Ok(false);
        };
        let frame = frame.map_err(|err| access::connection_error(&err))?;
        if let Ok(data) = frame.into_data() {
            self.reader.take(&data, lines);
        }
        Ok(true)
    }
}

/// Cuts the byte stream into lines. Docker cuts it anywhere, even inside a head or a letter.
#[derive(Debug)]
struct LineReader {
    tty: bool,
    head: Vec<u8>,
    left_in_piece: usize,
    is_error: bool,
    /// Unfinished lines of the output and the error stream.
    open: [OpenLine; 2],
}

#[derive(Debug, Default)]
struct OpenLine {
    bytes: Vec<u8>,
    cut: bool,
}

impl LineReader {
    fn new(tty: bool) -> Self {
        Self {
            tty,
            head: Vec::with_capacity(HEAD),
            left_in_piece: 0,
            is_error: false,
            open: Default::default(),
        }
    }

    fn take(&mut self, mut data: &[u8], lines: &mut Vec<LogLine>) {
        if self.tty {
            self.text(data, lines);
            return;
        }
        while !data.is_empty() {
            if self.left_in_piece == 0 {
                let (head, rest) = data.split_at(data.len().min(HEAD - self.head.len()));
                self.head.extend_from_slice(head);
                data = rest;
                if self.head.len() == HEAD {
                    self.is_error = self.head[0] == 2;
                    let size = [self.head[4], self.head[5], self.head[6], self.head[7]];
                    self.left_in_piece = u32::from_be_bytes(size) as usize;
                    self.head.clear();
                }
                continue;
            }
            let (piece, rest) = data.split_at(data.len().min(self.left_in_piece));
            self.left_in_piece -= piece.len();
            data = rest;
            self.text(piece, lines);
        }
    }

    fn text(&mut self, piece: &[u8], lines: &mut Vec<LogLine>) {
        let is_error = self.is_error;
        let open = &mut self.open[usize::from(is_error)];
        for part in piece.split_inclusive(|byte| *byte == b'\n') {
            let (part, ends) = match part.strip_suffix(b"\n") {
                Some(part) => (part, true),
                None => (part, false),
            };
            let room = MAX_LINE_BYTES - open.bytes.len();
            open.cut |= part.len() > room;
            open.bytes.extend_from_slice(&part[..part.len().min(room)]);
            if ends {
                lines.push(open.close(is_error));
            }
        }
    }

    fn finish(&mut self, lines: &mut Vec<LogLine>) {
        for (is_error, open) in [false, true].into_iter().zip(&mut self.open) {
            if !open.bytes.is_empty() {
                lines.push(open.close(is_error));
            }
        }
    }
}

impl OpenLine {
    fn close(&mut self, is_error: bool) -> LogLine {
        let line = String::from_utf8_lossy(&self.bytes);
        let (time, text) = match line.split_once(' ') {
            Some((time, text)) if is_time(time) => (time, text),
            _ if is_time(&line) => (&*line, ""),
            _ => ("", &*line),
        };
        let mut text = plain(text);
        if self.cut {
            text.push('…');
        }
        let time = time.to_owned();
        self.bytes.clear();
        self.cut = false;
        LogLine {
            time,
            text,
            is_error,
        }
    }
}

fn is_time(word: &str) -> bool {
    word.len() >= 20 && word.as_bytes()[4] == b'-' && word.contains('T')
}

/// Drops colour codes and other control characters, and what a progress bar wrote over.
fn plain(text: &str) -> String {
    let text = text.trim_end_matches('\r');
    let text = text.rsplit('\r').next().unwrap_or(text);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                // `ESC [ … letter`
                Some('[') => {
                    while let Some(c) = chars.next()
                        && !('@'..='~').contains(&c)
                    {}
                }
                // `ESC ] … BEL` or `ESC ] … ESC \`
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\t' => out.push_str("    "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{LineReader, LogLine, MAX_LINE_BYTES};

    fn piece(stream: u8, text: &str) -> Vec<u8> {
        let mut out = vec![stream, 0, 0, 0];
        out.extend_from_slice(&u32::try_from(text.len()).unwrap().to_be_bytes());
        out.extend_from_slice(text.as_bytes());
        out
    }

    fn line(time: &str, text: &str, is_error: bool) -> LogLine {
        LogLine {
            time: time.to_owned(),
            text: text.to_owned(),
            is_error,
        }
    }

    /// Risk: lines are torn, mixed up between the two streams or show the bytes of Docker's
    /// framing, because the network cuts the stream anywhere.
    #[test]
    fn lines_are_whole_wherever_the_stream_is_cut() {
        const TIME: &str = "2026-11-02T10:00:00.123456789Z";
        let mut stream = piece(
            1,
            &format!("{TIME} \u{1b}[32mready\u{1b}[0m ü\r\n{TIME} half"),
        );
        stream.extend(piece(2, &format!("{TIME} it broke\n")));
        stream.extend(piece(1, " done\n"));
        for size in [1, 3, 7, 50, stream.len()] {
            let mut reader = LineReader::new(false);
            let mut lines = Vec::new();
            for data in stream.chunks(size) {
                reader.take(data, &mut lines);
            }
            reader.finish(&mut lines);
            let expected = [
                line(TIME, "ready ü", false),
                line(TIME, "it broke", true),
                line(TIME, "half done", false),
            ];
            assert_eq!(lines, expected, "cut into {size}");
        }
    }

    /// Risk: a container that writes without line ends fills the memory of the Hub.
    #[test]
    fn a_line_without_an_end_is_cut() {
        let mut reader = LineReader::new(true);
        let mut lines = Vec::new();
        for _ in 0..100 {
            reader.take(&[b'x'; 1024], &mut lines);
        }
        assert!(reader.open[0].bytes.len() <= MAX_LINE_BYTES);
        reader.take(b"\nnext\n", &mut lines);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].text.ends_with("x…"));
        assert_eq!(lines[1], line("", "next", false));
    }
}
