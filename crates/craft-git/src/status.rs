//! Parser for `git status --porcelain=v2 -z --branch`.
//!
//! With `-z` every record is NUL terminated and paths are emitted verbatim
//! (no quoting), so file names containing spaces, newlines, quotes or invalid
//! UTF-8 round trip exactly. Rename records (`2`) are followed by an extra
//! NUL-terminated record carrying the original path.
//!
//! The parser is total: arbitrary bytes yield `Ok` or a
//! [`GitError::Parse`], never a panic.

use std::path::PathBuf;

use crate::error::{GitError, GitResult};

/// Kind of change in one side (index or worktree) of a status entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChangeKind {
    /// No change (`.`).
    Unmodified,
    /// Content modified (`M`).
    Modified,
    /// Added (`A`).
    Added,
    /// Deleted (`D`).
    Deleted,
    /// Renamed (`R`).
    Renamed,
    /// Copied (`C`).
    Copied,
    /// File type changed (`T`).
    TypeChanged,
    /// Unmerged (`U`) - only used for conflicts.
    Unmerged,
}

impl ChangeKind {
    fn from_byte(b: u8) -> Option<Self> {
        Some(match b {
            b'.' | b' ' => Self::Unmodified,
            b'M' => Self::Modified,
            b'A' => Self::Added,
            b'D' => Self::Deleted,
            b'R' => Self::Renamed,
            b'C' => Self::Copied,
            b'T' => Self::TypeChanged,
            b'U' => Self::Unmerged,
            _ => return None,
        })
    }
}

/// Kind of status record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntryKind {
    /// Ordinary changed entry.
    Ordinary,
    /// Renamed or copied entry (`orig_path` is set).
    Renamed,
    /// Unmerged (conflicted) entry.
    Conflicted,
    /// Untracked file.
    Untracked,
    /// Ignored file (only with `--ignored`).
    Ignored,
}

/// State of a submodule entry (`S<c><m><u>` field).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubmoduleState {
    /// The submodule's checked-out commit differs.
    pub commit_changed: bool,
    /// Tracked content in the submodule is modified.
    pub tracked_modified: bool,
    /// The submodule contains untracked files.
    pub untracked: bool,
}

/// One entry of `git status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusEntry {
    /// Path relative to the repository root (exact bytes on unix).
    pub path: PathBuf,
    /// Original path for renames/copies.
    pub orig_path: Option<PathBuf>,
    /// Record kind.
    pub kind: EntryKind,
    /// Change staged in the index (`X`).
    pub index: ChangeKind,
    /// Change in the working tree (`Y`).
    pub worktree: ChangeKind,
    /// Rename/copy similarity score (percent), if applicable.
    pub score: Option<u8>,
    /// Submodule state, if the entry is a submodule.
    pub submodule: Option<SubmoduleState>,
}

impl StatusEntry {
    /// The entry has a staged change.
    #[must_use]
    pub fn is_staged(&self) -> bool {
        matches!(self.kind, EntryKind::Ordinary | EntryKind::Renamed)
            && self.index != ChangeKind::Unmodified
    }

    /// The entry has an unstaged working-tree change.
    #[must_use]
    pub fn is_unstaged(&self) -> bool {
        matches!(self.kind, EntryKind::Ordinary | EntryKind::Renamed)
            && self.worktree != ChangeKind::Unmodified
    }
}

/// Branch header information.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchStatus {
    /// HEAD commit id; `None` for an unborn branch.
    pub oid: Option<String>,
    /// Branch name; `None` when detached.
    pub head: Option<String>,
    /// HEAD is detached.
    pub detached: bool,
    /// Upstream tracking branch.
    pub upstream: Option<String>,
    /// Commits ahead of upstream.
    pub ahead: Option<u32>,
    /// Commits behind upstream.
    pub behind: Option<u32>,
}

/// Parsed `git status`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepoStatus {
    /// Branch information.
    pub branch: BranchStatus,
    /// All entries in git's order.
    pub entries: Vec<StatusEntry>,
}

impl RepoStatus {
    /// No entries at all (ignored files excluded).
    #[must_use]
    pub fn is_clean(&self) -> bool {
        !self.entries.iter().any(|e| e.kind != EntryKind::Ignored)
    }

    /// Any conflicted entries.
    #[must_use]
    pub fn has_conflicts(&self) -> bool {
        self.entries.iter().any(|e| e.kind == EntryKind::Conflicted)
    }

    /// Entries with a staged change.
    pub fn staged(&self) -> impl Iterator<Item = &StatusEntry> {
        self.entries.iter().filter(|e| e.is_staged())
    }

    /// Entries with an unstaged change.
    pub fn unstaged(&self) -> impl Iterator<Item = &StatusEntry> {
        self.entries.iter().filter(|e| e.is_unstaged())
    }

    /// Untracked entries.
    pub fn untracked(&self) -> impl Iterator<Item = &StatusEntry> {
        self.entries
            .iter()
            .filter(|e| e.kind == EntryKind::Untracked)
    }

    /// Conflicted entries.
    pub fn conflicted(&self) -> impl Iterator<Item = &StatusEntry> {
        self.entries
            .iter()
            .filter(|e| e.kind == EntryKind::Conflicted)
    }

    /// Number of non-ignored entries.
    #[must_use]
    pub fn dirty_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.kind != EntryKind::Ignored)
            .count()
    }
}

fn parse_err(msg: impl Into<String>) -> GitError {
    GitError::Parse(format!("status: {}", msg.into()))
}

use crate::parse::path_from_bytes;

fn xy(field: &[u8]) -> GitResult<(ChangeKind, ChangeKind)> {
    match field {
        [x, y] => match (ChangeKind::from_byte(*x), ChangeKind::from_byte(*y)) {
            (Some(x), Some(y)) => Ok((x, y)),
            _ => Err(parse_err("unknown XY status code")),
        },
        _ => Err(parse_err("malformed XY field")),
    }
}

fn submodule(field: &[u8]) -> GitResult<Option<SubmoduleState>> {
    match field {
        [b'N', b'.', b'.', b'.'] => Ok(None),
        [b'S', c, m, u] => Ok(Some(SubmoduleState {
            commit_changed: *c == b'C',
            tracked_modified: *m == b'M',
            untracked: *u == b'U',
        })),
        _ => Err(parse_err("malformed submodule field")),
    }
}

/// Split off `n` space-separated fields; the remainder (which may contain
/// spaces) is returned as the last element.
fn fields(rec: &[u8], n: usize) -> GitResult<Vec<&[u8]>> {
    let mut out = Vec::with_capacity(n + 1);
    let mut rest = rec;
    for _ in 0..n {
        match rest.iter().position(|b| *b == b' ') {
            Some(p) => {
                out.push(&rest[..p]);
                rest = &rest[p + 1..];
            }
            None => return Err(parse_err("truncated record")),
        }
    }
    out.push(rest);
    Ok(out)
}

fn parse_header(line: &str, branch: &mut BranchStatus) {
    if let Some(v) = line.strip_prefix("branch.oid ") {
        branch.oid = (v != "(initial)").then(|| v.to_owned());
    } else if let Some(v) = line.strip_prefix("branch.head ") {
        if v == "(detached)" {
            branch.detached = true;
        } else {
            branch.head = Some(v.to_owned());
        }
    } else if let Some(v) = line.strip_prefix("branch.upstream ") {
        branch.upstream = Some(v.to_owned());
    } else if let Some(v) = line.strip_prefix("branch.ab ") {
        let mut it = v.split(' ');
        let a = it
            .next()
            .and_then(|s| s.strip_prefix('+'))
            .and_then(|s| s.parse().ok());
        let b = it
            .next()
            .and_then(|s| s.strip_prefix('-'))
            .and_then(|s| s.parse().ok());
        branch.ahead = a;
        branch.behind = b;
    }
    // Unknown headers (e.g. `stash`) are ignored for forward compatibility.
}

/// Parse the output of `git status --porcelain=v2 -z --branch`.
///
/// ```
/// use craft_git::parse_status_v2;
/// let raw = b"# branch.oid abc\0# branch.head main\0? new file.txt\0";
/// let st = parse_status_v2(raw).unwrap();
/// assert_eq!(st.branch.head.as_deref(), Some("main"));
/// assert_eq!(st.entries.len(), 1);
/// ```
///
/// # Errors
/// [`GitError::Parse`] for malformed records.
pub fn parse_status_v2(raw: &[u8]) -> GitResult<RepoStatus> {
    let mut status = RepoStatus::default();
    let mut records = raw.split(|b| *b == 0).peekable();
    while let Some(rec) = records.next() {
        let Some(&tag) = rec.first() else { continue };
        match tag {
            b'#' => {
                let line = String::from_utf8_lossy(rec.get(2..).unwrap_or_default());
                parse_header(&line, &mut status.branch);
            }
            b'1' => {
                // 1 XY sub mH mI mW hH hI path
                let f = fields(rec, 8)?;
                let (index, worktree) = xy(f[1])?;
                status.entries.push(StatusEntry {
                    path: path_from_bytes(f[8]),
                    orig_path: None,
                    kind: EntryKind::Ordinary,
                    index,
                    worktree,
                    score: None,
                    submodule: submodule(f[2])?,
                });
            }
            b'2' => {
                // 2 XY sub mH mI mW hH hI Xscore path NUL origPath
                let f = fields(rec, 9)?;
                let (index, worktree) = xy(f[1])?;
                let score = f[8]
                    .get(1..)
                    .and_then(|s| std::str::from_utf8(s).ok())
                    .and_then(|s| s.parse::<u8>().ok());
                let orig = records
                    .next()
                    .ok_or_else(|| parse_err("rename record missing original path"))?;
                status.entries.push(StatusEntry {
                    path: path_from_bytes(f[9]),
                    orig_path: Some(path_from_bytes(orig)),
                    kind: EntryKind::Renamed,
                    index,
                    worktree,
                    score,
                    submodule: submodule(f[2])?,
                });
            }
            b'u' => {
                // u XY sub m1 m2 m3 mW h1 h2 h3 path
                let f = fields(rec, 10)?;
                status.entries.push(StatusEntry {
                    path: path_from_bytes(f[10]),
                    orig_path: None,
                    kind: EntryKind::Conflicted,
                    index: ChangeKind::Unmerged,
                    worktree: ChangeKind::Unmerged,
                    score: None,
                    submodule: submodule(f[2])?,
                });
            }
            b'?' | b'!' => {
                let path = rec
                    .get(2..)
                    .ok_or_else(|| parse_err("truncated untracked record"))?;
                status.entries.push(StatusEntry {
                    path: path_from_bytes(path),
                    orig_path: None,
                    kind: if tag == b'?' {
                        EntryKind::Untracked
                    } else {
                        EntryKind::Ignored
                    },
                    index: ChangeKind::Unmodified,
                    worktree: ChangeKind::Unmodified,
                    score: None,
                    submodule: None,
                });
            }
            other => return Err(parse_err(format!("unknown record type 0x{other:02x}"))),
        }
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const H: &str = "1111111111111111111111111111111111111111";

    fn rec1(xy: &str, path: &str) -> Vec<u8> {
        format!("1 {xy} N... 100644 100644 100644 {H} {H} {path}\0").into_bytes()
    }

    #[test]
    fn golden_branch_headers() {
        let raw = format!(
            "# branch.oid {H}\0# branch.head feature/x\0# branch.upstream origin/feature/x\0# branch.ab +3 -2\0"
        );
        let st = parse_status_v2(raw.as_bytes()).unwrap();
        let b = &st.branch;
        assert_eq!(b.oid.as_deref(), Some(H));
        assert_eq!(b.head.as_deref(), Some("feature/x"));
        assert_eq!(b.upstream.as_deref(), Some("origin/feature/x"));
        assert_eq!((b.ahead, b.behind), (Some(3), Some(2)));
        assert!(st.is_clean());
    }

    #[test]
    fn initial_and_detached() {
        let st = parse_status_v2(b"# branch.oid (initial)\0# branch.head main\0").unwrap();
        assert!(st.branch.oid.is_none());
        assert_eq!(st.branch.head.as_deref(), Some("main"));
        let st = parse_status_v2(b"# branch.oid abc\0# branch.head (detached)\0").unwrap();
        assert!(st.branch.detached && st.branch.head.is_none());
    }

    #[test]
    fn ordinary_staged_unstaged_untracked() {
        let mut raw = Vec::new();
        raw.extend(rec1("M.", "staged.rs"));
        raw.extend(rec1(".M", "unstaged.rs"));
        raw.extend(rec1("AM", "both.rs"));
        raw.extend(rec1(".D", "gone.rs"));
        raw.extend(b"? untracked.txt\0! ignored.log\0");
        let st = parse_status_v2(&raw).unwrap();
        assert_eq!(st.entries.len(), 6);
        assert_eq!(st.staged().count(), 2);
        assert_eq!(st.unstaged().count(), 3);
        assert_eq!(st.untracked().count(), 1);
        assert_eq!(st.dirty_count(), 5);
        assert_eq!(st.entries[0].index, ChangeKind::Modified);
        assert_eq!(st.entries[3].worktree, ChangeKind::Deleted);
        assert_eq!(st.entries[5].kind, EntryKind::Ignored);
    }

    #[test]
    fn rename_consumes_original_path_record() {
        let mut raw =
            format!("2 R. N... 100644 100644 100644 {H} {H} R87 new name.rs\0old name.rs\0")
                .into_bytes();
        raw.extend(b"? after.txt\0");
        let st = parse_status_v2(&raw).unwrap();
        assert_eq!(st.entries.len(), 2);
        let e = &st.entries[0];
        assert_eq!(e.kind, EntryKind::Renamed);
        assert_eq!(e.path, PathBuf::from("new name.rs"));
        assert_eq!(e.orig_path, Some(PathBuf::from("old name.rs")));
        assert_eq!(e.score, Some(87));
        assert_eq!(st.entries[1].path, PathBuf::from("after.txt"));
    }

    #[test]
    fn conflicts() {
        let raw = format!("u UU N... 100644 100644 100644 100644 {H} {H} {H} src/a b.rs\0");
        let st = parse_status_v2(raw.as_bytes()).unwrap();
        assert!(st.has_conflicts());
        assert_eq!(
            st.conflicted().next().unwrap().path,
            PathBuf::from("src/a b.rs")
        );
    }

    #[test]
    fn odd_filenames_round_trip() {
        let names = [
            "with\nnewline.txt",
            "quote\"d.txt",
            "ünïcødé 日本.txt",
            "-leading-dash",
            " lead space",
            "tab\there",
        ];
        let mut raw = Vec::new();
        for n in names {
            raw.extend(rec1(".M", n));
            raw.extend(format!("? {n}\0").into_bytes());
        }
        let st = parse_status_v2(&raw).unwrap();
        assert_eq!(st.entries.len(), names.len() * 2);
        for (i, n) in names.iter().enumerate() {
            assert_eq!(st.entries[i * 2].path, PathBuf::from(n));
            assert_eq!(st.entries[i * 2 + 1].path, PathBuf::from(n));
        }
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_paths_are_preserved() {
        use std::os::unix::ffi::OsStrExt;
        let mut raw = b"? bad".to_vec();
        raw.extend([0xff, 0xfe]);
        raw.extend(b".txt\0");
        let st = parse_status_v2(&raw).unwrap();
        assert_eq!(
            st.entries[0].path.as_os_str().as_bytes(),
            b"bad\xff\xfe.txt"
        );
    }

    #[test]
    fn submodule_state() {
        let raw = format!("1 .M SCMU 160000 160000 160000 {H} {H} sub\0");
        let st = parse_status_v2(raw.as_bytes()).unwrap();
        assert_eq!(
            st.entries[0].submodule,
            Some(SubmoduleState {
                commit_changed: true,
                tracked_modified: true,
                untracked: true
            })
        );
    }

    #[test]
    fn malformed_is_error_not_panic() {
        for bad in [
            &b"1 M. N..."[..],
            b"2 R. N... a b c d e f",
            b"Z weird\0",
            b"1 ?? N... 1 1 1 a b p\0",
            b"?\0",
        ] {
            assert!(
                parse_status_v2(bad).is_err(),
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
        assert!(parse_status_v2(b"").unwrap().entries.is_empty());
    }

    proptest! {
        #[test]
        fn never_panics_on_arbitrary_bytes(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = parse_status_v2(&bytes);
        }

        #[test]
        fn never_panics_on_recordish_input(
            tag in prop::sample::select(vec!['1', '2', 'u', '?', '!', '#']),
            body in "[ -~\\n]{0,80}",
            tail in "[ -~]{0,20}",
        ) {
            let raw = format!("{tag} {body}\0{tail}\0");
            let _ = parse_status_v2(raw.as_bytes());
        }

        #[test]
        fn untracked_paths_round_trip(name in "[^\\x00]{1,40}") {
            let raw = format!("? {name}\0");
            let st = parse_status_v2(raw.as_bytes()).unwrap();
            prop_assert_eq!(st.entries.len(), 1);
            prop_assert_eq!(&st.entries[0].path, &PathBuf::from(&name));
        }
    }
}
