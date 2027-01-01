//! Lines of JSON with a size limit.

use std::io::{self, BufRead};

#[derive(Debug, PartialEq)]
pub enum Line {
    Text(String),
    /// Longer than the limit, or not UTF-8. The line was skipped.
    Bad(&'static str),
    End,
}

/// Reads one line, and never keeps more than `limit` bytes of it.
pub fn read_line(reader: &mut impl BufRead, limit: usize) -> io::Result<Line> {
    let (mut line, mut too_long, mut any) = (Vec::new(), false, false);
    loop {
        let chunk = match reader.fill_buf() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            chunk => chunk?,
        };
        if chunk.is_empty() {
            if !any {
                return Ok(Line::End);
            }
            break;
        }
        any = true;
        let end = chunk.iter().position(|b| *b == b'\n');
        let part = &chunk[..end.unwrap_or(chunk.len())];
        too_long |= line.len() + part.len() > limit;
        if too_long {
            line = Vec::new();
        } else {
            line.extend_from_slice(part);
        }
        let used = end.map_or(chunk.len(), |e| e + 1);
        reader.consume(used);
        if end.is_some() {
            break;
        }
    }
    if too_long {
        return Ok(Line::Bad("the message is too long"));
    }
    Ok(String::from_utf8(line).map_or(Line::Bad("the message is not UTF-8"), Line::Text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Cursor};

    #[test]
    fn reads_lines_and_skips_bad_ones() {
        let input = b"one\n\n123456\n\xff\nlast".to_vec();
        let mut reader = BufReader::with_capacity(2, Cursor::new(input));
        let mut next = || read_line(&mut reader, 5).unwrap();
        assert_eq!(next(), Line::Text("one".into()));
        assert_eq!(next(), Line::Text(String::new()));
        assert!(matches!(next(), Line::Bad(m) if m.contains("long")));
        assert!(matches!(next(), Line::Bad(m) if m.contains("UTF-8")));
        assert_eq!(next(), Line::Text("last".into()));
        assert_eq!(next(), Line::End);
    }
}
