//! Reading the daemon log file: the last N lines, and following appends.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// At most this much of the file's end is read to find the last lines.
const TAIL_WINDOW: u64 = 4 * 1024 * 1024;

/// The last `lines` lines of `path` and the file offset just after them.
pub fn tail(path: &Path, lines: usize) -> std::io::Result<(String, u64)> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(TAIL_WINDOW);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let end = start + bytes.len() as u64;
    let text = String::from_utf8_lossy(&bytes);
    Ok((last_lines(&text, lines), end))
}

/// The last `count` lines of `text`, each terminated by a newline.
#[must_use]
pub fn last_lines(text: &str, count: usize) -> String {
    if count == 0 {
        return String::new();
    }
    let all: Vec<&str> = text.lines().collect();
    let from = all.len().saturating_sub(count);
    let mut out = String::new();
    for line in &all[from..] {
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Reads what was appended after `offset`. A file that shrank (truncated or
/// rotated) is read again from the start. Returns the text and the new offset.
pub fn read_appended(path: &Path, offset: u64) -> std::io::Result<(String, u64)> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let from = if len < offset { 0 } else { offset };
    if len == from {
        return Ok((String::new(), from));
    }
    file.seek(SeekFrom::Start(from))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let end = from + bytes.len() as u64;
    Ok((String::from_utf8_lossy(&bytes).into_owned(), end))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn tail_returns_the_last_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("daemon.log");
        std::fs::write(&path, "one\ntwo\nthree\nfour\n").unwrap();
        let (text, offset) = tail(&path, 2).unwrap();
        assert_eq!(text, "three\nfour\n");
        assert_eq!(offset, 19);
        assert_eq!(tail(&path, 100).unwrap().0, "one\ntwo\nthree\nfour\n");
        assert_eq!(tail(&path, 0).unwrap().0, "");
        assert!(tail(&tmp.path().join("missing"), 1).is_err());
    }

    #[test]
    fn follow_reads_appends_and_survives_truncation() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("daemon.log");
        std::fs::write(&path, "one\n").unwrap();
        let (_, offset) = tail(&path, 10).unwrap();
        assert_eq!(read_appended(&path, offset).unwrap(), (String::new(), 4));

        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(b"two\n").unwrap();
        let (text, offset) = read_appended(&path, offset).unwrap();
        assert_eq!((text.as_str(), offset), ("two\n", 8));

        std::fs::write(&path, "new\n").unwrap();
        let (text, offset) = read_appended(&path, offset).unwrap();
        assert_eq!((text.as_str(), offset), ("new\n", 4));
    }
}
