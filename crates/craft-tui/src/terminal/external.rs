//! Side effects that need the terminal itself: editing the prompt in an
//! external editor and copying text with OSC 52.
//!
//! Both are executed by the event loop for an [`Effect`](crate::actions::Effect);
//! nothing here is reachable from rendering or from the dispatcher.
//!
//! # External editor
//!
//! [`edit_in_editor`] writes the draft to a private temporary file, runs the
//! editor named by `$VISUAL`, then `$EDITOR`, then `vi` with the terminal
//! handed over (the caller leaves raw mode and the alternate screen first and
//! stops reading input), waits for it and reads the file back. The command is
//! split on whitespace and executed directly, never through a shell, so the
//! draft's content and the file name cannot inject commands. The file is
//! created exclusively (`create_new`, mode 0600 on Unix) so a pre-planted
//! symlink is never followed, and it is removed afterwards.
//!
//! # Clipboard
//!
//! [`osc52`] builds the OSC 52 sequence that asks the terminal to put text on
//! the system clipboard. It works over SSH and inside tmux (with
//! `set-clipboard on`) because the terminal emulator, not this process, owns
//! the clipboard.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Largest text sent to the clipboard (many terminals refuse longer OSC 52
/// payloads).
pub const MAX_CLIPBOARD_BYTES: usize = 100_000;
/// Largest file read back from the editor (the composer's own cap).
pub const MAX_EDITED_BYTES: usize = crate::components::editor::MAX_INPUT_BYTES;

/// The editor command: `$VISUAL`, then `$EDITOR`, then `vi`, split on
/// whitespace into a program and its arguments.
#[must_use]
pub fn editor_command(visual: Option<&str>, editor: Option<&str>) -> (String, Vec<String>) {
    let chosen = [visual, editor]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|value| !value.is_empty())
        .unwrap_or("vi");
    let mut words = chosen.split_whitespace().map(str::to_owned);
    let program = words.next().unwrap_or_else(|| "vi".to_owned());
    (program, words.collect())
}

/// [`editor_command`] from `$VISUAL` and `$EDITOR`.
#[must_use]
pub fn editor_from_environment() -> (String, Vec<String>) {
    let visual = std::env::var("VISUAL").ok();
    let editor = std::env::var("EDITOR").ok();
    editor_command(visual.as_deref(), editor.as_deref())
}

fn temp_path(dir: &Path) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    dir.join(format!("craft-prompt-{}-{nanos}.md", std::process::id()))
}

fn create_private(path: &Path) -> io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Runs the external editor on `text` and returns the edited text. The
/// terminal must already be handed over (cooked mode, main screen, no input
/// reader). Blocking: call it from a blocking task.
///
/// # Errors
///
/// A message for the user when the file cannot be written or read, the
/// editor cannot be started, or it exits unsuccessfully (the draft is then
/// left unchanged by the caller).
pub fn edit_in_editor(text: &str, program: &str, args: &[String]) -> Result<String, String> {
    let path = temp_path(&std::env::temp_dir());
    let result = (|| {
        let mut file =
            create_private(&path).map_err(|e| format!("cannot create a temporary file: {e}"))?;
        file.write_all(text.as_bytes())
            .and_then(|()| file.flush())
            .map_err(|e| format!("cannot write the temporary file: {e}"))?;
        drop(file);
        let status = Command::new(program)
            .args(args)
            .arg(&path)
            .status()
            .map_err(|e| format!("cannot start `{program}`: {e}"))?;
        if !status.success() {
            return Err(format!(
                "`{program}` exited with {status}; the draft was not changed"
            ));
        }
        let mut edited = String::new();
        std::fs::File::open(&path)
            .and_then(|file| {
                file.take(MAX_EDITED_BYTES as u64 + 1)
                    .read_to_string(&mut edited)
            })
            .map_err(|e| format!("cannot read the edited text: {e}"))?;
        Ok(edited)
    })();
    let _ = std::fs::remove_file(&path);
    result.map(|edited| {
        // Editors end the file with a newline; the composer does not want it.
        let trimmed = edited.strip_suffix('\n').unwrap_or(&edited);
        let trimmed = trimmed.strip_suffix('\r').unwrap_or(trimmed);
        trimmed.to_owned()
    })
}

/// Checks that `path` names a regular file of this machine that may be
/// handed to an editor: absolute (so it can never be read as an option),
/// free of `..` and NUL, and existing. The path comes from the server, which
/// may run elsewhere: a file that is not here is refused, never created.
///
/// # Errors
///
/// A message for the user saying why the file is not opened.
pub fn check_local_file(path: &str) -> Result<PathBuf, String> {
    let candidate = PathBuf::from(path);
    if path.contains('\0') || !candidate.is_absolute() {
        return Err(format!("`{path}` is not an absolute path"));
    }
    if candidate
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(format!("`{path}` leaves its directory"));
    }
    match std::fs::metadata(&candidate) {
        Ok(meta) if meta.is_file() => Ok(candidate),
        Ok(_) => Err(format!("`{path}` is not a regular file")),
        Err(_) => Err(format!(
            "`{path}` is not on this machine (the daemon may run elsewhere)"
        )),
    }
}

/// Runs the external editor on a file of this machine, in place. The
/// terminal must already be handed over. Blocking: call it from a blocking
/// task. The command is executed directly, never through a shell.
///
/// # Errors
///
/// A message for the user when the file is refused by
/// [`check_local_file`], the editor cannot be started, or it exits
/// unsuccessfully.
pub fn open_in_editor(path: &str, program: &str, args: &[String]) -> Result<(), String> {
    let file = check_local_file(path)?;
    let status = Command::new(program)
        .args(args)
        .arg(&file)
        .status()
        .map_err(|e| format!("cannot start `{program}`: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("`{program}` exited with {status}"))
    }
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard Base64 with padding.
#[must_use]
pub fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for (index, shift) in [18u32, 12, 6, 0].into_iter().enumerate() {
            if index <= chunk.len() {
                out.push(char::from(BASE64[((n >> shift) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The OSC 52 sequence that puts `text` on the clipboard, cut to
/// [`MAX_CLIPBOARD_BYTES`] on a character boundary. Returns the sequence and
/// whether the text was cut.
#[must_use]
pub fn osc52(text: &str) -> (String, bool) {
    let mut end = text.len().min(MAX_CLIPBOARD_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (
        format!("\x1b]52;c;{}\x07", base64(&text.as_bytes()[..end])),
        end < text.len(),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn base64_matches_the_rfc_vectors() {
        let cases = [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ];
        for (input, expected) in cases {
            assert_eq!(base64(input.as_bytes()), expected, "{input}");
        }
    }

    #[test]
    fn osc52_wraps_and_caps() {
        assert_eq!(osc52("hi"), ("\x1b]52;c;aGk=\x07".to_owned(), false));
        let long = "é".repeat(MAX_CLIPBOARD_BYTES);
        let (sequence, cut) = osc52(&long);
        assert!(cut);
        assert!(sequence.len() < MAX_CLIPBOARD_BYTES * 2);
    }

    #[test]
    fn the_editor_comes_from_visual_then_editor_then_vi() {
        assert_eq!(
            editor_command(Some("code --wait"), Some("nano")),
            ("code".to_owned(), vec!["--wait".to_owned()])
        );
        assert_eq!(editor_command(Some("  "), Some("nano")).0, "nano");
        assert_eq!(editor_command(None, None).0, "vi");
    }

    #[cfg(unix)]
    #[test]
    fn only_existing_absolute_files_are_opened_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("CLAUDE.md");
        std::fs::write(&file, "be terse").unwrap();
        let path = file.to_str().unwrap();
        assert!(check_local_file(path).is_ok());
        assert!(
            check_local_file("CLAUDE.md")
                .unwrap_err()
                .contains("absolute")
        );
        assert!(check_local_file("-rf").unwrap_err().contains("absolute"));
        let dotted = format!("{}/../CLAUDE.md", dir.path().display());
        assert!(check_local_file(&dotted).unwrap_err().contains("leaves"));
        let missing = format!("{}/missing.md", dir.path().display());
        assert!(
            check_local_file(&missing)
                .unwrap_err()
                .contains("not on this machine")
        );
        assert!(
            check_local_file(dir.path().to_str().unwrap())
                .unwrap_err()
                .contains("regular file")
        );
        // `sh -c 'printf x >> "$0"'` stands in for an editor.
        let args = vec!["-c".to_owned(), "printf ' and kind' >> \"$0\"".to_owned()];
        open_in_editor(path, "sh", &args).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "be terse and kind");
        assert!(open_in_editor(&missing, "sh", &args).is_err());
        assert!(!std::path::Path::new(&missing).exists(), "never created");
    }

    #[cfg(unix)]
    #[test]
    fn an_editor_rewrites_the_draft_through_a_private_file() {
        // `sh -c 'printf edited > "$0"'` stands in for an editor: the file
        // name arrives as the last argument.
        let args = vec![
            "-c".to_owned(),
            "printf 'edited text\\n' > \"$0\"".to_owned(),
        ];
        assert_eq!(
            edit_in_editor("draft", "sh", &args).as_deref(),
            Ok("edited text")
        );
        let failing = vec!["-c".to_owned(), "exit 3".to_owned()];
        let error = edit_in_editor("draft", "sh", &failing).unwrap_err();
        assert!(error.contains("draft was not changed"), "{error}");
        let missing = edit_in_editor("draft", "/nonexistent/editor-xyz", &[]).unwrap_err();
        assert!(missing.contains("cannot start"), "{missing}");
    }
}
