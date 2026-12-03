//! Expansion of `turn.start` file references (`@path` mentions).
//!
//! A client sends `{kind: "file_reference", path, range?}`; the control plane
//! validates the path, reads it **once** through the
//! [`WorkspaceInspector`] (the executor's path policy: root confinement,
//! symlink checks, the sensitive-path denylist, secret redaction) and stores
//! the captured content on the user-message item
//! ([`UserMessage::file_references`](craft_domain::entities::UserMessage)).
//! The runtime renders it after the message text, the way Claude Code
//! attaches an `@file`:
//!
//! * a file becomes its text (the requested line range, else from line 1),
//!   capped at [`MAX_REFERENCE_LINES`] lines and [`MAX_REFERENCE_BYTES`]
//!   bytes, with a truncation note;
//! * a directory becomes a listing of its direct entries (directories end
//!   with `/`), capped at [`MAX_DIRECTORY_ENTRIES`];
//! * binary files and files above [`MAX_SOURCE_BYTES`] are recorded with a
//!   note and no content.
//!
//! All references of one message share [`MAX_TOTAL_REFERENCE_BYTES`].
//!
//! Refused (the whole `turn.start` fails with a `validation` error, nothing is
//! written): more than [`MAX_FILE_REFERENCES`] references, an absolute path,
//! `..`, control characters, a path that does not exist, a sensitive path or
//! one outside the workspace, a range on a directory, an invalid range.
//!
//! Capturing at submit time keeps the model view deterministic: later turns
//! and replays see the same content even when the file changes afterwards.

use craft_domain::entities::{FileReference, FileReferenceKind, LineRange, Workspace};

use super::error::{ServiceError, ServiceResult};
use super::workspace_view::{
    EntryKind, ReferenceQuery, ReferenceRead, WorkspaceInspector, normalize_relative,
};
use crate::ports::PortError;

/// Most references per message.
pub const MAX_FILE_REFERENCES: usize = 16;
/// Most lines of one file reference.
pub const MAX_REFERENCE_LINES: u32 = 2_000;
/// Most bytes of content of one file reference.
pub const MAX_REFERENCE_BYTES: usize = 64 * 1024;
/// Most bytes of content of all references of one message.
pub const MAX_TOTAL_REFERENCE_BYTES: usize = 256 * 1024;
/// Largest file read for a reference; bigger files get a note, no content.
pub const MAX_SOURCE_BYTES: u64 = 4 * 1024 * 1024;
/// Most entries of a directory listing.
pub const MAX_DIRECTORY_ENTRIES: usize = 500;

/// One requested reference (wire `{kind: "file_reference", path, range?}`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileReferenceRequest {
    /// Workspace-relative path as the client sent it.
    pub path: String,
    /// Requested lines.
    pub range: Option<LineRange>,
}

fn field(index: usize, name: &str) -> String {
    format!("input.references[{index}].{name}")
}

/// Validate the shape of the requests (no I/O). Returns them with
/// normalized paths.
pub(crate) fn validate(
    requests: &[FileReferenceRequest],
) -> ServiceResult<Vec<FileReferenceRequest>> {
    if requests.len() > MAX_FILE_REFERENCES {
        return Err(ServiceError::validation(
            "input.references",
            format!("at most {MAX_FILE_REFERENCES} references"),
        ));
    }
    let mut out: Vec<FileReferenceRequest> = Vec::with_capacity(requests.len());
    for (index, r) in requests.iter().enumerate() {
        let path = normalize_relative(r.path.trim_end_matches('/'), &field(index, "path"), false)?;
        if let Some(range) = r.range {
            if range.start_line == 0 {
                return Err(ServiceError::validation(
                    &field(index, "range"),
                    "start_line is 1-based",
                ));
            }
            if range.end_line.is_some_and(|end| end < range.start_line) {
                return Err(ServiceError::validation(
                    &field(index, "range"),
                    "end_line must not be before start_line",
                ));
            }
        }
        let request = FileReferenceRequest {
            path,
            range: r.range,
        };
        if !out.contains(&request) {
            out.push(request);
        }
    }
    Ok(out)
}

/// Read and capture every request. `requests` must come from [`validate`].
pub(crate) async fn expand(
    inspector: &dyn WorkspaceInspector,
    workspace: &Workspace,
    requests: &[FileReferenceRequest],
) -> ServiceResult<Vec<FileReference>> {
    let mut budget = MAX_TOTAL_REFERENCE_BYTES;
    let mut out = Vec::with_capacity(requests.len());
    for (index, request) in requests.iter().enumerate() {
        let query = ReferenceQuery {
            path: request.path.clone(),
            max_file_bytes: MAX_SOURCE_BYTES,
            max_entries: MAX_DIRECTORY_ENTRIES,
        };
        let read = inspector
            .read_reference(workspace, &query)
            .await
            .map_err(|e| port_error(e, index))?;
        let reference = capture(request, read, &mut budget)
            .map_err(|why| ServiceError::validation(&field(index, "range"), why))?;
        out.push(reference);
    }
    Ok(out)
}

fn port_error(e: PortError, index: usize) -> ServiceError {
    match e {
        PortError::NotFound { .. } => {
            ServiceError::validation(&field(index, "path"), "no such file or directory")
                .with_detail("reason", "not_found")
        }
        PortError::Constraint(why) => {
            ServiceError::validation(&field(index, "path"), format!("the path is refused: {why}"))
                .with_detail("reason", "refused")
        }
        PortError::Unsupported(reason) => {
            ServiceError::unsupported(format!("file references are not available: {reason}"))
                .with_detail("reason", reason)
        }
        other => other.into(),
    }
}

/// Turn what was read into the stored reference, charging `budget`.
fn capture(
    request: &FileReferenceRequest,
    read: ReferenceRead,
    budget: &mut usize,
) -> Result<FileReference, &'static str> {
    let mut reference = FileReference {
        path: request.path.clone(),
        kind: FileReferenceKind::File,
        range: request.range,
        content: String::new(),
        first_line: None,
        last_line: None,
        total: None,
        size_bytes: None,
        truncated: false,
        note: None,
    };
    match read {
        ReferenceRead::TooLarge { size } => {
            reference.size_bytes = Some(size);
            reference.truncated = true;
            reference.note = Some(format!(
                "file too large to attach ({size} bytes); read the parts you need with a tool"
            ));
        }
        ReferenceRead::File {
            binary: true, size, ..
        } => {
            reference.size_bytes = Some(size);
            reference.note = Some("binary file; content not attached".to_owned());
        }
        ReferenceRead::File { text, size, .. } => {
            reference.size_bytes = Some(size);
            capture_lines(&mut reference, &text, request.range, budget);
        }
        ReferenceRead::Directory { entries, truncated } => {
            if request.range.is_some() {
                return Err("a line range applies to files only");
            }
            reference.kind = FileReferenceKind::Directory;
            capture_listing(&mut reference, &entries, truncated, budget);
        }
    }
    Ok(reference)
}

fn capture_lines(
    reference: &mut FileReference,
    text: &str,
    range: Option<LineRange>,
    budget: &mut usize,
) {
    let lines: Vec<&str> = text.lines().collect();
    let total = u32::try_from(lines.len()).unwrap_or(u32::MAX);
    reference.total = Some(u64::from(total));
    let start = range.map_or(1, |r| r.start_line);
    if total == 0 || start > total {
        reference.note = Some(if total == 0 {
            "empty file".to_owned()
        } else {
            format!("the file has only {total} lines")
        });
        return;
    }
    let wanted_end = range.and_then(|r| r.end_line).unwrap_or(total).min(total);
    let cap = (*budget).min(MAX_REFERENCE_BYTES);
    let mut content = String::new();
    let mut last = start - 1;
    for n in start..=wanted_end {
        if n - start >= MAX_REFERENCE_LINES {
            break;
        }
        let line = lines[(n - 1) as usize];
        if content.len() + line.len() + 1 > cap {
            break;
        }
        content.push_str(line);
        content.push('\n');
        last = n;
    }
    if last < start {
        reference.truncated = true;
        reference.note =
            Some("no room left for this file in the message's reference budget".to_owned());
        return;
    }
    *budget = budget.saturating_sub(content.len());
    reference.first_line = Some(start);
    reference.last_line = Some(last);
    reference.truncated = last < wanted_end;
    if reference.truncated {
        reference.note = Some(format!(
            "showing lines {start}-{last} of {total}; read the rest with a tool"
        ));
    }
    reference.content = content;
}

fn capture_listing(
    reference: &mut FileReference,
    entries: &[super::workspace_view::FileEntry],
    truncated: bool,
    budget: &mut usize,
) {
    let cap = (*budget).min(MAX_REFERENCE_BYTES);
    let mut content = String::new();
    let mut shown = 0usize;
    for e in entries {
        let line = match e.kind {
            EntryKind::Directory => format!("{}/\n", e.path),
            EntryKind::File | EntryKind::Symlink => format!("{}\n", e.path),
        };
        if content.len() + line.len() > cap {
            break;
        }
        content.push_str(&line);
        shown += 1;
    }
    *budget = budget.saturating_sub(content.len());
    reference.total = Some(entries.len() as u64);
    reference.truncated = truncated || shown < entries.len();
    if reference.truncated {
        reference.note = Some(format!(
            "showing {shown} entries{}; list the directory with a tool for the rest",
            if truncated { " of more" } else { "" }
        ));
    } else if entries.is_empty() {
        reference.note = Some("empty directory".to_owned());
    }
    reference.content = content;
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::services::workspace_view::FileEntry;

    fn req(path: &str, range: Option<(u32, Option<u32>)>) -> FileReferenceRequest {
        FileReferenceRequest {
            path: path.to_owned(),
            range: range.map(|(start_line, end_line)| LineRange {
                start_line,
                end_line,
            }),
        }
    }

    fn file(text: &str) -> ReferenceRead {
        ReferenceRead::File {
            text: text.to_owned(),
            size: text.len() as u64,
            binary: false,
        }
    }

    #[test]
    fn traversal_and_bad_ranges_are_refused() {
        assert!(validate(&[req("../etc/passwd", None)]).is_err());
        assert!(validate(&[req("a/../../b", None)]).is_err());
        assert!(validate(&[req("/etc/passwd", None)]).is_err());
        assert!(validate(&[req("", None)]).is_err());
        assert!(validate(&[req("a\u{7}", None)]).is_err());
        assert!(validate(&[req("a", Some((0, None)))]).is_err());
        assert!(validate(&[req("a", Some((5, Some(4))))]).is_err());
        let many: Vec<_> = (0..=MAX_FILE_REFERENCES)
            .map(|n| req(&format!("f{n}"), None))
            .collect();
        assert!(validate(&many).is_err());
        let ok = validate(&[req("./src/", None), req("src", None)]).unwrap();
        assert_eq!(ok, vec![req("src", None)], "normalized and deduplicated");
    }

    #[test]
    fn a_file_is_captured_with_its_range() {
        let text: String = (1..=10).map(|n| format!("line {n}\n")).collect();
        let mut budget = MAX_TOTAL_REFERENCE_BYTES;
        let r = capture(&req("a.txt", Some((3, Some(5)))), file(&text), &mut budget).unwrap();
        assert_eq!(r.content, "line 3\nline 4\nline 5\n");
        assert_eq!(
            (r.first_line, r.last_line, r.total),
            (Some(3), Some(5), Some(10))
        );
        assert!(!r.truncated);
        assert_eq!(budget, MAX_TOTAL_REFERENCE_BYTES - r.content.len());
        let r = capture(&req("a.txt", None), file(&text), &mut budget).unwrap();
        assert_eq!(r.last_line, Some(10));
        let r = capture(&req("a.txt", Some((20, None))), file(&text), &mut budget).unwrap();
        assert!(r.content.is_empty());
        assert_eq!(r.note.as_deref(), Some("the file has only 10 lines"));
    }

    #[test]
    fn big_files_are_capped_with_a_note() {
        let text: String = (1..=5_000).map(|n| format!("{n}\n")).collect();
        let mut budget = MAX_TOTAL_REFERENCE_BYTES;
        let r = capture(&req("big.txt", None), file(&text), &mut budget).unwrap();
        assert!(r.truncated);
        assert_eq!(r.last_line, Some(MAX_REFERENCE_LINES));
        assert!(r.note.unwrap().contains("of 5000"));
        let wide = "x".repeat(1_000);
        let text: String = (0..200).map(|_| format!("{wide}\n")).collect();
        let r = capture(&req("wide.txt", None), file(&text), &mut budget).unwrap();
        assert!(r.truncated);
        assert!(r.content.len() <= MAX_REFERENCE_BYTES);
        let r = capture(
            &req("huge.bin", None),
            ReferenceRead::TooLarge { size: 9 << 20 },
            &mut budget,
        )
        .unwrap();
        assert!(r.content.is_empty() && r.truncated && r.note.is_some());
        let r = capture(
            &req("x.png", None),
            ReferenceRead::File {
                text: String::new(),
                size: 10,
                binary: true,
            },
            &mut budget,
        )
        .unwrap();
        assert_eq!(r.note.as_deref(), Some("binary file; content not attached"));
    }

    #[test]
    fn the_total_budget_is_shared() {
        let text: String = (0..60)
            .map(|_| format!("{}\n", "y".repeat(1_000)))
            .collect();
        let mut budget = MAX_TOTAL_REFERENCE_BYTES;
        let mut total = 0;
        for n in 0..6 {
            let r = capture(&req(&format!("f{n}"), None), file(&text), &mut budget).unwrap();
            total += r.content.len();
        }
        assert!(total <= MAX_TOTAL_REFERENCE_BYTES);
        let r = capture(&req("late", None), file(&text), &mut budget).unwrap();
        assert!(r.truncated);
    }

    #[test]
    fn a_directory_becomes_a_listing() {
        let entries = vec![
            FileEntry {
                path: "lib.rs".into(),
                kind: EntryKind::File,
                size: Some(3),
            },
            FileEntry {
                path: "nested".into(),
                kind: EntryKind::Directory,
                size: None,
            },
        ];
        let mut budget = MAX_TOTAL_REFERENCE_BYTES;
        let read = ReferenceRead::Directory {
            entries,
            truncated: false,
        };
        let r = capture(&req("src", None), read.clone(), &mut budget).unwrap();
        assert_eq!(r.kind, FileReferenceKind::Directory);
        assert_eq!(r.content, "lib.rs\nnested/\n");
        assert_eq!(r.total, Some(2));
        assert!(capture(&req("src", Some((1, None))), read, &mut budget).is_err());
    }
}
