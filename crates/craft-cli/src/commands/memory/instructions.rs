//! `craft memory instructions`: the instruction files (`CLAUDE.md` family) a
//! session's model requests carry (`instructions.resolve`), in injection
//! order, then the files that were skipped, cut or refused.

use craft_client::Client;
use serde_json::{Value, json};

use super::params;
use super::text::neutralize;
use crate::context::Ctx;
use crate::error::CliError;
use crate::output::Output;
use crate::output::table::{Table, dim, lookup, sanitize, text_of, truncate};

/// Runs `craft memory instructions`.
pub(super) async fn run(
    ctx: &mut Ctx,
    client: &Client,
    session: &str,
    content: bool,
) -> Result<(), CliError> {
    let request = params(json!({"session_id": session, "include_content": content}))?;
    let result = client.instructions().resolve(request).await?;
    ctx.out.emit("memory.instructions", &result, |value, out| {
        render(value, out)
    })
}

/// The path to show: workspace-relative when available.
fn shown_path(entry: &Value) -> String {
    lookup(entry, "relative_path")
        .or_else(|| lookup(entry, "path"))
        .map(text_of)
        .unwrap_or_default()
}

fn render(value: &Value, out: &Output) -> String {
    let mut text = String::new();
    if value["enabled"] == json!(false) {
        text.push_str("instruction files are disabled on this daemon ([instructions] enabled)\n");
    }
    let entries = value["entries"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if entries.is_empty() {
        text.push_str("no instruction files\n");
    } else {
        let mut table = Table::new(&[
            "#", "SCOPE", "KIND", "TRUST", "BYTES", "LABEL", "PATH", "TRIGGER",
        ]);
        for (index, entry) in entries.iter().enumerate() {
            let mut bytes = text_of(&entry["bytes"]);
            if entry["truncated"] == json!(true) {
                bytes.push_str(" (cut)");
            }
            let trigger = lookup(entry, "activation.trigger")
                .map(text_of)
                .unwrap_or_else(|| "-".to_owned());
            table.row(vec![
                (index + 1).to_string(),
                text_of(&entry["scope"]),
                text_of(&entry["kind"]),
                text_of(&entry["trust"]),
                bytes,
                truncate(&sanitize(&text_of(&entry["label"])), 40),
                shown_path(entry),
                trigger,
            ]);
        }
        text.push_str(&table.render(out.color()));
    }
    text.push_str(&format!(
        "{} files, {} of {} bytes\n",
        entries.len(),
        text_of(&value["total_bytes"]),
        text_of(&value["budget_bytes"]),
    ));
    let diagnostics = value["diagnostics"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if !diagnostics.is_empty() {
        let mut table = Table::new(&["CODE", "PATH", "MESSAGE"]);
        for diagnostic in diagnostics {
            table.row(vec![
                text_of(&diagnostic["code"]),
                text_of(&diagnostic["path"]),
                text_of(&diagnostic["message"]),
            ]);
        }
        text.push_str("\ndiagnostics:\n");
        text.push_str(&table.render(out.color()));
    }
    for (index, entry) in entries.iter().enumerate() {
        let Some(body) = lookup(entry, "content") else {
            continue;
        };
        text.push_str(&format!(
            "\n{}\n",
            dim(
                &format!(
                    "--- {} {} (untrusted text) ---",
                    index + 1,
                    sanitize(&shown_path(entry))
                ),
                out.color()
            )
        ));
        let body = neutralize(&text_of(body));
        text.push_str(&body);
        if !body.ends_with('\n') {
            text.push('\n');
        }
    }
    text
}
