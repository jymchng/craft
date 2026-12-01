//! Parsers for the NUL-delimited plumbing formats used by [`crate::GitRepo`].

use std::path::PathBuf;

use crate::error::{GitError, GitResult};
use crate::status::ChangeKind;
use crate::types::{ChangedFile, CommitInfo, FileStat, Signature};

fn perr(what: &str) -> GitError {
    GitError::Parse(what.to_owned())
}

#[cfg(unix)]
pub(crate) fn path_from_bytes(b: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(b))
}

#[cfg(not(unix))]
pub(crate) fn path_from_bytes(b: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(b).into_owned())
}

/// Parse `git diff --numstat -z`.
pub fn parse_numstat(raw: &[u8]) -> GitResult<Vec<FileStat>> {
    let mut out = Vec::new();
    // Rename records are "A\tD\t" followed by two path tokens, so only the
    // *first* token of a record is never empty.
    let raw = raw.strip_suffix(&[0]).unwrap_or(raw);
    let mut it = raw.split(|b| *b == 0);
    while let Some(tok) = it.next() {
        if tok.is_empty() {
            continue;
        }
        let mut parts = tok.splitn(3, |b| *b == b'\t');
        let (Some(add), Some(del), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            return Err(perr("numstat: malformed record"));
        };
        let num = |s: &[u8]| -> GitResult<Option<u64>> {
            if s == b"-" {
                return Ok(None);
            }
            std::str::from_utf8(s)
                .ok()
                .and_then(|s| s.parse().ok())
                .map(Some)
                .ok_or_else(|| perr("numstat: bad count"))
        };
        let (additions, deletions) = (num(add)?, num(del)?);
        if path.is_empty() {
            let old = it
                .next()
                .ok_or_else(|| perr("numstat: rename missing old path"))?;
            let new = it
                .next()
                .ok_or_else(|| perr("numstat: rename missing new path"))?;
            out.push(FileStat {
                path: path_from_bytes(new),
                orig_path: Some(path_from_bytes(old)),
                additions,
                deletions,
            });
        } else {
            out.push(FileStat {
                path: path_from_bytes(path),
                orig_path: None,
                additions,
                deletions,
            });
        }
    }
    Ok(out)
}

/// Parse `git diff --name-status -z`.
pub fn parse_name_status(raw: &[u8]) -> GitResult<Vec<ChangedFile>> {
    let mut out = Vec::new();
    let raw = raw.strip_suffix(&[0]).unwrap_or(raw);
    let mut it = raw.split(|b| *b == 0);
    while let Some(status) = it.next() {
        if status.is_empty() {
            continue;
        }
        let kind = match status[0] {
            b'M' => ChangeKind::Modified,
            b'A' => ChangeKind::Added,
            b'D' => ChangeKind::Deleted,
            b'R' => ChangeKind::Renamed,
            b'C' => ChangeKind::Copied,
            b'T' => ChangeKind::TypeChanged,
            b'U' => ChangeKind::Unmerged,
            _ => return Err(perr("name-status: unknown status")),
        };
        let first = it.next().ok_or_else(|| perr("name-status: missing path"))?;
        if matches!(kind, ChangeKind::Renamed | ChangeKind::Copied) {
            let second = it
                .next()
                .ok_or_else(|| perr("name-status: missing new path"))?;
            out.push(ChangedFile {
                path: path_from_bytes(second),
                orig_path: Some(path_from_bytes(first)),
                change: kind,
                untracked: false,
            });
        } else {
            out.push(ChangedFile {
                path: path_from_bytes(first),
                orig_path: None,
                change: kind,
                untracked: false,
            });
        }
    }
    Ok(out)
}

/// Parse NUL-separated path lists (`ls-files -z`).
pub fn parse_nul_paths(raw: &[u8]) -> Vec<PathBuf> {
    raw.split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(path_from_bytes)
        .collect()
}

/// `--format` used with `log -z`: ten NUL separated fields per commit.
pub(crate) const LOG_FORMAT: &str =
    "--format=%H%x00%P%x00%an%x00%ae%x00%at%x00%cn%x00%ce%x00%ct%x00%s%x00%b";
const LOG_FIELDS: usize = 10;

/// Parse `git log -z` output produced with [`LOG_FORMAT`].
pub fn parse_log(raw: &[u8]) -> GitResult<Vec<CommitInfo>> {
    let mut toks: Vec<&[u8]> = raw.split(|b| *b == 0).collect();
    if toks.last().is_some_and(|t| t.is_empty()) {
        toks.pop();
    }
    if !toks.len().is_multiple_of(LOG_FIELDS) {
        return Err(perr("log: unexpected field count"));
    }
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let time = |b: &[u8]| -> GitResult<i64> {
        std::str::from_utf8(b)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .ok_or_else(|| perr("log: bad timestamp"))
    };
    toks.chunks_exact(LOG_FIELDS)
        .map(|c| {
            let id = text(c[0]).trim().to_owned();
            if id.is_empty() {
                return Err(perr("log: empty commit id"));
            }
            Ok(CommitInfo {
                id,
                parents: text(c[1]).split_whitespace().map(str::to_owned).collect(),
                author: Signature {
                    name: text(c[2]),
                    email: text(c[3]),
                    time: time(c[4])?,
                },
                committer: Signature {
                    name: text(c[5]),
                    email: text(c[6]),
                    time: time(c[7])?,
                },
                subject: text(c[8]),
                body: text(c[9]).trim_end().to_owned(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn numstat_plain_binary_and_rename() {
        let raw = b"3\t1\tsrc/a b.rs\0-\t-\timg.png\x000\t0\t\0old.rs\0new name.rs\0";
        let v = parse_numstat(raw).unwrap();
        assert_eq!(v.len(), 3);
        assert_eq!((v[0].additions, v[0].deletions), (Some(3), Some(1)));
        assert_eq!(v[0].path, PathBuf::from("src/a b.rs"));
        assert!(v[1].is_binary());
        assert_eq!(v[2].orig_path, Some(PathBuf::from("old.rs")));
        assert_eq!(v[2].path, PathBuf::from("new name.rs"));
    }

    #[test]
    fn numstat_errors() {
        assert!(parse_numstat(b"x\ty\tp\0").is_err());
        assert!(parse_numstat(b"1\t1\t\0only-old\0").is_err());
        assert!(parse_numstat(b"garbage\0").is_err());
        assert!(parse_numstat(b"").unwrap().is_empty());
    }

    #[test]
    fn name_status_forms() {
        let raw = b"M\0a.rs\0A\0new\nline.rs\0D\0gone\0R087\0old.rs\0renamed.rs\0";
        let v = parse_name_status(raw).unwrap();
        assert_eq!(v.len(), 4);
        assert_eq!(v[1].path, PathBuf::from("new\nline.rs"));
        assert_eq!(v[3].change, ChangeKind::Renamed);
        assert_eq!(v[3].orig_path, Some(PathBuf::from("old.rs")));
        assert!(parse_name_status(b"X\0a\0").is_err());
        assert!(parse_name_status(b"M\0").is_err());
    }

    #[test]
    fn log_records() {
        let mut raw = Vec::new();
        for (id, subj, body) in [("a1", "first", "line1\nline2\n"), ("b2", "second", "")] {
            raw.extend(format!("{id}\0p1 p2\0An Author\0a@x\01700000000\0Com\0c@x\01700000001\0{subj}\0{body}\0").bytes());
        }
        let v = parse_log(&raw).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].parents, vec!["p1", "p2"]);
        assert_eq!(v[0].body, "line1\nline2");
        assert_eq!(v[0].author.time, 1_700_000_000);
        assert_eq!(v[1].body, "");
        assert!(parse_log(b"").unwrap().is_empty());
        assert!(parse_log(b"a\0b\0").is_err());
    }

    proptest! {
        #[test]
        fn parsers_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..400)) {
            let _ = parse_numstat(&bytes);
            let _ = parse_name_status(&bytes);
            let _ = parse_log(&bytes);
            let _ = parse_nul_paths(&bytes);
        }
    }
}
