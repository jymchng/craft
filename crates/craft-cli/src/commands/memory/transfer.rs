//! `craft memory export` and `craft memory import`: the Claude Code memory
//! layout (`MEMORY.md` plus one `<name>.md` per entry) on local disk.
//!
//! Both directions treat the other side as untrusted:
//!
//! * **export** writes files the *daemon* named. Every name must be a single
//!   plain file name ([`safe_file_name`]); all names are checked, and
//!   existing files detected, before the first byte is written. Files are
//!   created with `create_new` (`O_EXCL`), which never follows a symbolic
//!   link; `--force` only replaces existing *regular* files.
//! * **import** reads files from a *directory*: only `*.md` regular files
//!   directly inside it, never through a symbolic link, within the
//!   protocol's limits (2,001 files, 64 KiB each, 8 MiB in all), refused
//!   before anything is sent.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use craft_client::Client;
use craft_protocol::dto::MemoryFileDto;
use craft_protocol::ids::IdempotencyKey;
use serde_json::json;

use super::{context_params, params, refine};
use crate::cli::{MemoryConflictArg, MemoryContextArgs, MemoryScopeArg};
use crate::context::Ctx;
use crate::error::CliError;
use crate::output::schema::{
    MemoryExportOutput, MemoryExportedFile, MemoryIgnoredFile, MemoryImportOutput,
};
use crate::output::table::{Table, sanitize, text_of, truncate};

/// Most files one `memory.import` accepts.
pub const MAX_IMPORT_FILES: usize = 2_001;
/// Largest file `memory.import` accepts.
pub const MAX_IMPORT_FILE_BYTES: u64 = 64 * 1024;
/// Largest total `memory.import` accepts.
pub const MAX_IMPORT_TOTAL_BYTES: u64 = 8 * 1024 * 1024;

/// True when `name` is a single plain file name that stays inside the
/// directory it is joined to: not empty, not `.`/`..`, no separator (`/`,
/// `\`), no NUL or other control character, no drive prefix (`C:`), and at
/// most 255 bytes.
#[must_use]
pub fn safe_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
        && Path::new(name).components().count() == 1
        && matches!(
            Path::new(name).components().next(),
            Some(std::path::Component::Normal(_))
        )
}

/// Runs `craft memory export`.
pub(super) async fn export(
    ctx: &mut Ctx,
    client: &Client,
    dir: &Path,
    context: &MemoryContextArgs,
    scope: MemoryScopeArg,
    force: bool,
) -> Result<(), CliError> {
    let mut request = context_params(context);
    request["scope"] = json!(scope.wire());
    let result = client
        .memory()
        .export(params(request)?)
        .await
        .map_err(|e| refine(e.into(), context))?;
    let files = write_export(dir, &result.files, force)?;
    let output = MemoryExportOutput {
        directory: dir.display().to_string(),
        scope: scope.wire().to_owned(),
        files,
    };
    ctx.out.emit("memory.export", &output, |value, out| {
        let mut table = Table::new(&["FILE", "BYTES"]);
        for file in value["files"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            table.row(vec![text_of(&file["path"]), text_of(&file["bytes"])]);
        }
        format!(
            "{}wrote {} files to {}\n",
            table.render(out.color()),
            table.len(),
            sanitize(&text_of(&value["directory"]))
        )
    })
}

/// Validates every server-supplied file, then writes them into `dir`.
/// Nothing is written unless every name is safe and unique and, without
/// `force`, no file exists yet.
pub fn write_export(
    dir: &Path,
    files: &[MemoryFileDto],
    force: bool,
) -> Result<Vec<MemoryExportedFile>, CliError> {
    let mut seen = std::collections::HashSet::new();
    for file in files {
        if !safe_file_name(&file.path) {
            return Err(CliError::generic(format!(
                "the daemon returned an unsafe file name `{}`; nothing was written",
                sanitize(&file.path)
            )));
        }
        if !seen.insert(file.path.as_str()) {
            return Err(CliError::generic(format!(
                "the daemon returned the file `{}` twice; nothing was written",
                sanitize(&file.path)
            )));
        }
    }
    std::fs::create_dir_all(dir).map_err(|e| CliError::io("create", dir, &e))?;
    let mut replace = Vec::new();
    for file in files {
        let path = dir.join(&file.path);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if force && meta.file_type().is_file() => replace.push(path),
            Ok(_) if force => {
                return Err(CliError::usage(format!(
                    "{} exists and is not a regular file; nothing was written",
                    path.display()
                )));
            }
            Ok(_) => {
                return Err(CliError::usage(format!(
                    "{} already exists; nothing was written",
                    path.display()
                ))
                .with_hint(
                    "pass --force to replace existing files, or export into an empty directory",
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(CliError::io("inspect", &path, &e)),
        }
    }
    for path in &replace {
        std::fs::remove_file(path).map_err(|e| CliError::io("replace", path, &e))?;
    }
    let mut written = Vec::with_capacity(files.len());
    for file in files {
        let path = dir.join(&file.path);
        create_new(&path)
            .and_then(|mut f| {
                f.write_all(file.content.as_bytes())
                    .and_then(|()| f.sync_all())
            })
            .map_err(|e| {
                CliError::io("write", &path, &e).with_hint(format!(
                    "{} of {} files were written before the failure",
                    written.len(),
                    files.len()
                ))
            })?;
        written.push(MemoryExportedFile {
            path: file.path.clone(),
            bytes: file.content.len() as u64,
        });
    }
    Ok(written)
}

/// Creates a new file (never an existing one, never through a symbolic
/// link), readable by the owner only on unix.
fn create_new(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// The files of an import, read and checked before connecting.
#[derive(Debug, Clone, Default)]
pub struct ImportFiles {
    /// Files to send, in name order.
    pub files: Vec<MemoryFileDto>,
    /// `*.md` entries that were not read, with the reason.
    pub ignored: Vec<MemoryIgnoredFile>,
}

/// Reads the `*.md` files directly inside `dir` (sorted by name). Symbolic
/// links and non-regular files are ignored and reported; limits and
/// non-UTF-8 content are refused with an error before anything is sent.
pub fn read_import_dir(dir: &Path) -> Result<ImportFiles, CliError> {
    let entries = std::fs::read_dir(dir).map_err(|e| CliError::io("read", dir, &e))?;
    let mut candidates: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| CliError::io("read", dir, &e))?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.ends_with(".md") {
            candidates.push((name, entry.path()));
        }
    }
    candidates.sort();
    let mut out = ImportFiles::default();
    let mut total = 0_u64;
    for (name, path) in candidates {
        let meta =
            std::fs::symlink_metadata(&path).map_err(|e| CliError::io("inspect", &path, &e))?;
        let kind = meta.file_type();
        if kind.is_symlink() || !kind.is_file() {
            out.ignored.push(MemoryIgnoredFile {
                path: name,
                reason: if kind.is_symlink() {
                    "symbolic link".to_owned()
                } else {
                    "not a regular file".to_owned()
                },
            });
            continue;
        }
        if out.files.len() == MAX_IMPORT_FILES {
            return Err(CliError::usage(format!(
                "{} holds more than {MAX_IMPORT_FILES} .md files; an import takes at most \
                 {MAX_IMPORT_FILES}",
                dir.display()
            )));
        }
        let content = read_regular(&path, &meta)?;
        total += content.len() as u64;
        if total > MAX_IMPORT_TOTAL_BYTES {
            return Err(CliError::usage(format!(
                "the .md files in {} exceed {MAX_IMPORT_TOTAL_BYTES} bytes in all; an import \
                 takes at most 8 MiB",
                dir.display()
            )));
        }
        out.files.push(MemoryFileDto {
            path: name,
            content,
        });
    }
    Ok(out)
}

/// Reads one file that `lstat` saw as a regular file, refusing it if it was
/// swapped (for example for a symbolic link) before it was opened, or if it
/// is too large or not UTF-8.
fn read_regular(path: &Path, seen: &std::fs::Metadata) -> Result<String, CliError> {
    if seen.len() > MAX_IMPORT_FILE_BYTES {
        return Err(too_large(path, seen.len()));
    }
    let file = File::open(path).map_err(|e| CliError::io("read", path, &e))?;
    let opened = file
        .metadata()
        .map_err(|e| CliError::io("inspect", path, &e))?;
    if !opened.file_type().is_file() || !same_file(seen, &opened) {
        return Err(CliError::generic(format!(
            "{} changed while it was being read; nothing was sent",
            path.display()
        )));
    }
    let mut bytes = Vec::new();
    file.take(MAX_IMPORT_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| CliError::io("read", path, &e))?;
    if bytes.len() as u64 > MAX_IMPORT_FILE_BYTES {
        return Err(too_large(path, bytes.len() as u64));
    }
    String::from_utf8(bytes).map_err(|_| {
        CliError::usage(format!(
            "{} is not UTF-8 text; nothing was sent",
            path.display()
        ))
    })
}

fn too_large(path: &Path, len: u64) -> CliError {
    CliError::usage(format!(
        "{} is {len} bytes; an imported file is at most {MAX_IMPORT_FILE_BYTES} bytes; nothing \
         was sent",
        path.display()
    ))
}

#[cfg(unix)]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_file(_: &std::fs::Metadata, _: &std::fs::Metadata) -> bool {
    true
}

/// Runs `craft memory import`: sends the files read by
/// [`read_import_dir`], prints one row per file and the totals, and fails
/// (exit 1) when any file was refused.
pub(super) async fn import(
    ctx: &mut Ctx,
    client: &Client,
    dir: &Path,
    local: ImportFiles,
    context: &MemoryContextArgs,
    scope: Option<MemoryScopeArg>,
    on_conflict: MemoryConflictArg,
) -> Result<(), CliError> {
    if local.files.is_empty() {
        return Err(CliError::usage(format!(
            "{} holds no .md files to import",
            dir.display()
        )));
    }
    let mut request = context_params(context);
    request["files"] = json!(local.files);
    request["scope"] = json!(scope.map(MemoryScopeArg::wire));
    request["on_conflict"] = json!(on_conflict.wire());
    let result = client
        .memory()
        .import(params(request)?)
        .idempotency_key(IdempotencyKey::generate())
        .await
        .map_err(|e| refine(e.into(), context))?;
    let failed = result.failed;
    let output = MemoryImportOutput {
        directory: dir.display().to_string(),
        ignored: local.ignored,
        items: result.items,
        created: result.created,
        updated: result.updated,
        skipped: result.skipped,
        failed: result.failed,
    };
    ctx.out.emit("memory.import", &output, |value, out| {
        let mut table = Table::new(&["FILE", "OUTCOME", "NAME", "REASON"]);
        for item in value["items"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            table.row(vec![
                text_of(&item["path"]),
                text_of(&item["outcome"]),
                text_of(&item["name"]),
                truncate(&sanitize(&text_of(&item["reason"])), 60),
            ]);
        }
        for item in value["ignored"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            table.row(vec![
                text_of(&item["path"]),
                "ignored".to_owned(),
                String::new(),
                text_of(&item["reason"]),
            ]);
        }
        format!(
            "{}created {}, updated {}, skipped {}, failed {}\n",
            table.render(out.color()),
            value["created"],
            value["updated"],
            value["skipped"],
            value["failed"],
        )
    })?;
    if failed > 0 {
        return Err(CliError::generic(format!(
            "{failed} file(s) could not be imported"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, content: &str) -> MemoryFileDto {
        MemoryFileDto {
            path: path.to_owned(),
            content: content.to_owned(),
        }
    }

    #[test]
    fn only_plain_file_names_are_safe() {
        for ok in ["MEMORY.md", "deploy.md", "a-b_c.md", ".hidden.md", "x"] {
            assert!(safe_file_name(ok), "{ok}");
        }
        for bad in [
            "",
            ".",
            "..",
            "../x.md",
            "a/b.md",
            "/etc/passwd",
            "a\\b.md",
            "..\\x.md",
            "C:x.md",
            "nul\0.md",
            "tab\t.md",
            "new\nline.md",
        ] {
            assert!(!safe_file_name(bad), "{bad:?}");
        }
        assert!(!safe_file_name(&"a".repeat(256)));
    }

    #[test]
    fn export_refuses_unsafe_and_duplicate_names_before_writing() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("out");
        let err =
            write_export(&dir, &[file("ok.md", "x"), file("../x.md", "y")], false).unwrap_err();
        assert!(err.message.contains("unsafe"), "{}", err.message);
        assert!(!dir.exists(), "nothing may be written");
        assert!(!tmp.path().join("x.md").exists());
        let err = write_export(&dir, &[file("a.md", "x"), file("a.md", "y")], false).unwrap_err();
        assert!(err.message.contains("twice"), "{}", err.message);
    }

    #[test]
    fn export_never_overwrites_without_force_and_never_follows_links() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("a.md"), "old").unwrap();
        let err = write_export(dir, &[file("b.md", "b"), file("a.md", "new")], false).unwrap_err();
        assert!(err.message.contains("already exists"));
        assert!(!dir.join("b.md").exists(), "checked before writing");
        let written = write_export(dir, &[file("a.md", "new")], true).unwrap();
        assert_eq!(written[0].bytes, 3);
        assert_eq!(std::fs::read_to_string(dir.join("a.md")).unwrap(), "new");
        #[cfg(unix)]
        {
            let target = dir.join("target.txt");
            std::fs::write(&target, "keep").unwrap();
            std::os::unix::fs::symlink(&target, dir.join("l.md")).unwrap();
            let err = write_export(dir, &[file("l.md", "evil")], true).unwrap_err();
            assert!(
                err.message.contains("not a regular file"),
                "{}",
                err.message
            );
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
        }
    }

    #[test]
    fn import_reads_md_files_only_and_skips_links() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("b.md"), "bee").unwrap();
        std::fs::write(dir.join("MEMORY.md"), "index").unwrap();
        std::fs::write(dir.join("notes.txt"), "no").unwrap();
        std::fs::create_dir(dir.join("sub.md")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("b.md"), dir.join("link.md")).unwrap();
        let read = read_import_dir(dir).unwrap();
        let names: Vec<&str> = read.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(names, ["MEMORY.md", "b.md"]);
        assert_eq!(read.files[1].content, "bee");
        let ignored: Vec<&str> = read.ignored.iter().map(|f| f.path.as_str()).collect();
        #[cfg(unix)]
        assert_eq!(ignored, ["link.md", "sub.md"]);
        #[cfg(not(unix))]
        assert_eq!(ignored, ["sub.md"]);
    }

    #[test]
    fn import_limits_are_refused_early() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("big.md"), vec![b'a'; 64 * 1024 + 1]).unwrap();
        let err = read_import_dir(dir).unwrap_err();
        assert!(
            err.message.contains("at most 65536 bytes"),
            "{}",
            err.message
        );
        std::fs::remove_file(dir.join("big.md")).unwrap();
        std::fs::write(dir.join("bin.md"), [0xff, 0xfe]).unwrap();
        assert!(read_import_dir(dir).unwrap_err().message.contains("UTF-8"));
        std::fs::remove_file(dir.join("bin.md")).unwrap();
        // 130 files of 64 KiB exceed the 8 MiB total.
        let chunk = vec![b'a'; 64 * 1024];
        for i in 0..130 {
            std::fs::write(dir.join(format!("f{i:03}.md")), &chunk).unwrap();
        }
        assert!(read_import_dir(dir).unwrap_err().message.contains("8 MiB"));
    }

    #[test]
    fn import_file_count_is_limited() {
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..=MAX_IMPORT_FILES {
            std::fs::write(tmp.path().join(format!("f{i:04}.md")), "x").unwrap();
        }
        let err = read_import_dir(tmp.path()).unwrap_err();
        assert!(err.message.contains("2001"), "{}", err.message);
    }
}
