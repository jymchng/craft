//! `craft memory edit`: a patch from flags, or a body round trip through
//! `$VISUAL` / `$EDITOR`.
//!
//! The editor round trip reads the entry (`memory.get`), writes its body to
//! a private temporary file, runs the editor, and sends the result with
//! `expected_revision` set to the revision that was read, so a concurrent
//! change is reported as a `revision_conflict` instead of being overwritten.
//! An unchanged body sends nothing.

use std::path::Path;

use craft_client::Client;
use serde_json::json;

use super::{Target, entry_line, params, refine};
use crate::context::Ctx;
use crate::error::CliError;

/// What `craft memory edit` changes; all `None` opens the editor.
#[derive(Debug, Clone, Default)]
pub(super) struct Change {
    pub description: Option<String>,
    pub body: Option<String>,
    pub rename: Option<String>,
    pub expected_revision: Option<u32>,
}

impl Change {
    fn has_content(&self) -> bool {
        self.description.is_some() || self.body.is_some() || self.rename.is_some()
    }
}

/// Runs `craft memory edit`.
pub(super) async fn edit(
    ctx: &mut Ctx,
    client: &Client,
    target: Target<'_>,
    mut change: Change,
) -> Result<(), CliError> {
    if !change.has_content() {
        let editor = editor_command(|name| ctx.env_var(name)).ok_or_else(|| {
            CliError::usage(
                "no editor: set $VISUAL or $EDITOR, or pass --body, --file or --description",
            )
        })?;
        let current = client
            .memory()
            .get(params(target.params())?)
            .await
            .map_err(|e| refine(e.into(), target.context))?;
        let original = current.memory.body.clone();
        let edited = run_editor(&editor, &original, &current.memory.summary.name).await?;
        let Some(edited) = changed_body(&original, &edited) else {
            // `--json` prints the entry as read (the shape of an update).
            return ctx
                .out
                .emit("memory.edit", &current, |_, _| "unchanged\n".to_owned());
        };
        change.body = Some(edited);
        change.expected_revision = Some(
            change
                .expected_revision
                .unwrap_or(current.memory.summary.revision),
        );
    }
    let mut request = target.params();
    request["description"] = json!(change.description);
    request["body"] = json!(change.body);
    request["new_name"] = json!(change.rename);
    request["expected_revision"] = json!(change.expected_revision);
    let result = client
        .memory()
        .update(params(request)?)
        .await
        .map_err(|e| refine(e.into(), target.context))?;
    ctx.out.emit("memory.edit", &result, |value, _| {
        format!("updated {}\n", entry_line(&value["memory"]))
    })
}

/// The editor command: `$VISUAL`, then `$EDITOR` (empty values ignored).
pub(super) fn editor_command(env: impl Fn(&str) -> Option<String>) -> Option<String> {
    ["VISUAL", "EDITOR"]
        .into_iter()
        .find_map(|name| env(name).filter(|v| !v.trim().is_empty()))
}

/// The body to send after an edit, or `None` when nothing changed. Editors
/// commonly add a final newline; it is ignored when the original had none,
/// so opening and saving without changes is "unchanged".
pub(super) fn changed_body(original: &str, edited: &str) -> Option<String> {
    let edited = if original.ends_with('\n') {
        edited.to_owned()
    } else {
        edited.trim_end_matches(['\n', '\r']).to_owned()
    };
    (edited != original).then_some(edited)
}

/// Writes `initial` to a private temporary file, runs `editor` on it with the
/// terminal attached, and returns the file's content afterwards.
async fn run_editor(editor: &str, initial: &str, name: &str) -> Result<String, CliError> {
    let editor = editor.to_owned();
    let initial = initial.to_owned();
    let prefix = format!(
        "craft-memory-{}-",
        super::text::slugify(name).unwrap_or_default()
    );
    tokio::task::spawn_blocking(move || {
        // `tempfile` creates the file with mode 0600 and O_EXCL in the
        // temporary directory; it is removed when `file` is dropped.
        let file = tempfile::Builder::new()
            .prefix(&prefix)
            .suffix(".md")
            .tempfile()
            .map_err(|e| CliError::generic(format!("cannot create a temporary file: {e}")))?;
        std::fs::write(file.path(), initial.as_bytes())
            .map_err(|e| CliError::io("write", file.path(), &e))?;
        let status = editor_process(&editor, file.path())
            .status()
            .map_err(|e| CliError::generic(format!("cannot run the editor `{editor}`: {e}")))?;
        if !status.success() {
            return Err(CliError::generic(format!(
                "the editor `{editor}` exited with {status}; nothing was saved"
            )));
        }
        let bytes =
            std::fs::read(file.path()).map_err(|e| CliError::io("read", file.path(), &e))?;
        String::from_utf8(bytes).map_err(|_| CliError::usage("the edited body is not UTF-8 text"))
    })
    .await
    .map_err(|e| CliError::generic(format!("the editor task failed: {e}")))?
}

/// The editor process. On unix the command runs through `sh` like git does,
/// so `EDITOR="code --wait"` works; the file path is passed as a separate
/// argument (`"$1"`), never interpolated into the shell text.
fn editor_process(editor: &str, path: &Path) -> std::process::Command {
    #[cfg(unix)]
    {
        let mut command = std::process::Command::new("sh");
        command
            .arg("-c")
            .arg(format!("{editor} \"$1\""))
            .arg("sh")
            .arg(path);
        command
    }
    #[cfg(not(unix))]
    {
        let mut parts = editor.split_whitespace();
        let mut command = std::process::Command::new(parts.next().unwrap_or("notepad"));
        command.args(parts).arg(path);
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_wins_over_editor_and_blanks_are_ignored() {
        let env = |vars: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                vars.iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        assert_eq!(
            editor_command(env(&[("VISUAL", "vim"), ("EDITOR", "nano")])).as_deref(),
            Some("vim")
        );
        assert_eq!(
            editor_command(env(&[("VISUAL", " "), ("EDITOR", "nano")])).as_deref(),
            Some("nano")
        );
        assert!(editor_command(env(&[])).is_none());
    }

    #[test]
    fn an_added_final_newline_is_not_a_change() {
        assert_eq!(changed_body("text", "text\n"), None);
        assert_eq!(changed_body("text\n", "text\n"), None);
        assert_eq!(changed_body("text", "new\n").as_deref(), Some("new"));
        assert_eq!(changed_body("text\n", "text").as_deref(), Some("text"));
    }
}
