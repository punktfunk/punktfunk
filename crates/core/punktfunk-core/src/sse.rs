//! Server-Sent Events, read: the frames of a `text/event-stream` body, in order. One reader for
//! a door tailing its seat hosts and for a client watching a host's library.

use std::io::{BufRead, Read};

/// One frame: its `event:` name, its `id:` when it had one, and its `data:` lines joined by
/// newlines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    pub event: String,
    pub id: Option<String>,
    pub data: String,
}

/// The most a stream may send between two blank lines. Past it the reader ends, so a peer
/// can't make it hold more.
pub const FRAME_LIMIT: u64 = 1 << 20;

/// Each frame in `reader`, in order. A comment line (the `:` keep-alive) and a frame with no
/// field are skipped. Ends with the stream, at a line cut short, or at a frame longer than
/// [`FRAME_LIMIT`].
pub fn frames(mut reader: impl BufRead) -> impl Iterator<Item = Frame> {
    std::iter::from_fn(move || {
        let mut frame = Frame::default();
        let mut data: Vec<String> = Vec::new();
        let (mut raw, mut left) = (Vec::new(), FRAME_LIMIT);
        loop {
            raw.clear();
            let n = (&mut reader).take(left).read_until(b'\n', &mut raw).ok()?;
            if raw.last() != Some(&b'\n') {
                return None;
            }
            left -= n as u64;
            let line = std::str::from_utf8(&raw).ok()?;
            let line = line.strip_suffix('\n').unwrap_or(line);
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.is_empty() {
                if frame.event.is_empty() && frame.id.is_none() && data.is_empty() {
                    left = FRAME_LIMIT;
                    continue;
                }
                frame.data = data.join("\n");
                return Some(frame);
            }
            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "event" => frame.event = value.to_string(),
                "id" => frame.id = Some(value.to_string()),
                "data" => data.push(value.to_string()),
                _ => {}
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(raw: &str) -> Vec<Frame> {
        frames(std::io::Cursor::new(raw.as_bytes().to_vec())).collect()
    }

    fn frame(event: &str, id: Option<&str>, data: &str) -> Frame {
        Frame {
            event: event.into(),
            id: id.map(Into::into),
            data: data.into(),
        }
    }

    #[test]
    fn frames_split_on_the_blank_line_and_join_data_lines() {
        let raw = "event: live\ndata: {\"live\":true}\n\nid: 7\nevent: library.changed\ndata: {\"a\":1,\ndata: \"b\":2}\n\n\n";
        assert_eq!(
            read(raw),
            [
                frame("live", None, "{\"live\":true}"),
                frame("library.changed", Some("7"), "{\"a\":1,\n\"b\":2}"),
            ]
        );
    }

    /// A keep-alive is a comment, never a frame; an `id:` alone is one, since it moves a cursor.
    #[test]
    fn comments_are_skipped_and_an_id_alone_is_a_frame() {
        let raw = ":\n\n: ping\n\nid: 9\n\nevent: x\r\ndata:1\r\n\r\n";
        assert_eq!(read(raw), [frame("", Some("9"), ""), frame("x", None, "1")]);
    }

    #[test]
    fn a_frame_past_the_limit_ends_the_stream() {
        let long = "x".repeat(FRAME_LIMIT as usize);
        let raw = format!("event: a\ndata: 1\n\ndata: {long}\n\nevent: b\ndata: 2\n\n");
        assert_eq!(read(&raw), [frame("a", None, "1")]);
        let keep_alives = ":\n\n".repeat(FRAME_LIMIT as usize);
        let raw = format!("{keep_alives}event: c\ndata: 3\n\n");
        assert_eq!(read(&raw).len(), 1);
    }

    #[test]
    fn a_line_cut_short_ends_the_stream() {
        assert_eq!(
            read("event: a\ndata: 1\n\nevent: b\ndata: 2"),
            [frame("a", None, "1")]
        );
    }
}
