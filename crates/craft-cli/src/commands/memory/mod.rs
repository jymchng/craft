//! `craft memory ...`: agentic memory and the resolved instruction files,
//! over the `memory.*` and `instructions.resolve` protocol methods.
//!
//! ```text
//!  run ── prepare (local input: body text, import files) ── connect ── dispatch
//!           │                                                           ├─ list, show, save, rm, restore (this module)
//!           │                                                           ├─ edit ($EDITOR round trip: editor.rs)
//!           └─ transfer::read_import_dir                                ├─ export, import (transfer.rs)
//!                                                                       └─ instructions (instructions.rs)
//! ```
//!
//! Memory names, descriptions and bodies are untrusted text (often
//! model-written, possibly derived from injected tool output): table cells
//! are sanitized by the table renderer and bodies go through
//! [`text::neutralize`] before they reach a terminal. Files written by
//! `export` are named by the daemon and validated as plain file names first.

mod editor;
mod instructions;
pub mod text;
pub mod transfer;

use std::path::Path;

use craft_client::Client;
use craft_protocol::ids::IdempotencyKey;
use serde_json::{Value, json};

use super::{next_page_hint, params, with_page};
use crate::cli::{MemoryCommand, MemoryContextArgs, MemoryScopeArg, MemoryStatusArg};
use crate::connect;
use crate::context::Ctx;
use crate::error::{CliError, ExitCode};
use crate::output::Output;
use crate::output::schema::MemoryShowOutput;
use crate::output::table::{
    Col, Table, col, key_values, lookup, sanitize, short_col, table_or, text_of, time_col, truncate,
};

/// Largest body file `--file` reads (the server's own limit is far lower and
/// is reported precisely by the server).
const MAX_BODY_FILE_BYTES: u64 = 1024 * 1024;

/// Which entry a command addresses, in which context.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Target<'a> {
    context: &'a MemoryContextArgs,
    /// A name, or an id (`mem_...`).
    target: &'a str,
    scope: Option<MemoryScopeArg>,
}

impl Target<'_> {
    /// Params naming the context and the entry.
    fn params(&self) -> Value {
        let mut value = context_params(self.context);
        if self.target.starts_with("mem_") {
            value["memory_id"] = json!(self.target);
        } else {
            value["name"] = json!(self.target);
        }
        value["scope"] = json!(self.scope.map(MemoryScopeArg::wire));
        value
    }
}

/// The context members of every memory call (absent ones are dropped).
fn context_params(context: &MemoryContextArgs) -> Value {
    json!({
        "session_id": context.session,
        "workspace_id": context.workspace,
        "project_id": context.project,
    })
}

/// The context flags as typed, for hints that repeat a command.
fn context_flags(context: &MemoryContextArgs) -> String {
    let mut flags = String::new();
    for (flag, value) in [
        ("--session", &context.session),
        ("--workspace", &context.workspace),
        ("--project", &context.project),
    ] {
        if let Some(value) = value {
            flags.push_str(&format!(" {flag} {value}"));
        }
    }
    flags
}

/// Input read before connecting, so a bad file fails fast and offline.
enum Local {
    None,
    Body(Option<String>),
    Import(transfer::ImportFiles),
}

/// Runs a `craft memory` command.
pub async fn run(ctx: &mut Ctx, command: MemoryCommand) -> Result<(), CliError> {
    let local = prepare(&command).await?;
    let client = connect::connect(ctx).await?;
    let result = dispatch(ctx, &client, command, local).await;
    client.close().await;
    result
}

async fn prepare(command: &MemoryCommand) -> Result<Local, CliError> {
    Ok(match command {
        MemoryCommand::Save {
            text, body, file, ..
        } => {
            let body = read_body(text.as_ref().or(body.as_ref()), file.as_deref()).await?;
            match body {
                Some(body) if !body.trim().is_empty() => Local::Body(Some(body)),
                _ => {
                    return Err(CliError::usage(
                        "the memory body is empty: pass TEXT, --body, or --file",
                    ));
                }
            }
        }
        MemoryCommand::Edit { body, file, .. } => {
            Local::Body(read_body(body.as_ref(), file.as_deref()).await?)
        }
        MemoryCommand::Import { dir, .. } => Local::Import(transfer::read_import_dir(dir)?),
        _ => Local::None,
    })
}

async fn dispatch(
    ctx: &mut Ctx,
    client: &Client,
    command: MemoryCommand,
    local: Local,
) -> Result<(), CliError> {
    match command {
        MemoryCommand::List {
            context,
            scopes,
            types,
            status,
            page,
        } => {
            let request = with_page(
                {
                    let mut value = context_params(&context);
                    value["scopes"] = json!(scopes.iter().map(|s| s.wire()).collect::<Vec<_>>());
                    value["types"] = json!(types.iter().map(|t| t.wire()).collect::<Vec<_>>());
                    value["status"] = json!(status.wire());
                    value
                },
                &page,
            );
            let result = client.memory().list(params(request)?).await?;
            let show_status = status != MemoryStatusArg::Active;
            ctx.out.emit("memory.list", &result, |value, out| {
                let cols = list_cols(show_status);
                let mut text = table_or(
                    &value["items"],
                    &cols,
                    out.now(),
                    out.color(),
                    "no memories",
                );
                text.push_str(&next_page_hint(value));
                text
            })
        }
        MemoryCommand::Show {
            target,
            context,
            scope,
            revision,
            history,
        } => {
            let target = Target {
                context: &context,
                target: &target,
                scope,
            };
            let mut request = target.params();
            request["revision"] = json!(revision);
            let result = client
                .memory()
                .get(params(request)?)
                .await
                .map_err(|e| refine(e.into(), &context))?;
            let revisions = if history {
                let request = target.params();
                let listed = client
                    .memory()
                    .revisions(params(request)?)
                    .await
                    .map_err(|e| refine(e.into(), &context))?;
                Some(json_of(&listed.items)?)
            } else {
                None
            };
            let output = MemoryShowOutput {
                memory: json_of(&result.memory)?,
                revisions,
            };
            ctx.out.emit("memory.show", &output, render_show)
        }
        MemoryCommand::Save {
            context,
            name,
            memory_type,
            scope,
            description,
            ..
        } => {
            let Local::Body(Some(body)) = local else {
                return Err(CliError::usage("the memory body is empty"));
            };
            let description = match description {
                Some(d) => d,
                None => {
                    text::first_line(&body).ok_or_else(|| CliError::usage("pass --description"))?
                }
            };
            let name = match name {
                Some(name) => name,
                None => text::slugify(&description)
                    .or_else(|| text::slugify(&body))
                    .ok_or_else(|| {
                        CliError::usage("cannot derive a name from the text; pass --name")
                    })?,
            };
            let mut request = context_params(&context);
            request["name"] = json!(name);
            request["type"] = json!(memory_type.wire());
            request["description"] = json!(description);
            request["body"] = json!(body);
            request["scope"] = json!(scope.map(MemoryScopeArg::wire));
            // `memory.save` is keyed: one key per invocation, so a retry the
            // SDK makes after a lost answer never saves twice.
            let saved = client
                .memory()
                .save(params(request)?)
                .idempotency_key(IdempotencyKey::generate())
                .await;
            let result = match saved {
                Ok(result) => result,
                Err(error) => {
                    let error = refine(error.into(), &context);
                    report_near_duplicates(&mut ctx.out, &error);
                    return Err(error);
                }
            };
            if let Some(guidance) = &result.index_guidance {
                ctx.out.note(&format!("note: {}", sanitize(guidance)));
            }
            ctx.out.emit("memory.save", &result, |value, _| {
                format!("saved {}\n", entry_line(&value["memory"]))
            })
        }
        MemoryCommand::Edit {
            target,
            context,
            scope,
            description,
            rename,
            expected_revision,
            ..
        } => {
            let body = match local {
                Local::Body(body) => body,
                _ => None,
            };
            let target = Target {
                context: &context,
                target: &target,
                scope,
            };
            let change = editor::Change {
                description,
                body,
                rename,
                expected_revision,
            };
            editor::edit(ctx, client, target, change).await
        }
        MemoryCommand::Rm {
            target,
            context,
            scope,
            reason,
        } => {
            let mut request = Target {
                context: &context,
                target: &target,
                scope,
            }
            .params();
            request["reason"] = json!(reason);
            let result = client
                .memory()
                .delete(params(request)?)
                .await
                .map_err(|e| refine(e.into(), &context))?;
            let flags = context_flags(&context);
            ctx.out.emit("memory.rm", &result, |value, _| {
                let memory = &value["memory"];
                let revision = memory["revision"].as_u64().unwrap_or(1);
                format!(
                    "deleted {}\nrestore it with: craft memory restore {} --revision {}{flags}\n",
                    entry_line(memory),
                    text_of(&memory["memory_id"]),
                    revision.saturating_sub(1).max(1),
                )
            })
        }
        MemoryCommand::Restore {
            target,
            context,
            scope,
            revision,
        } => {
            let mut request = Target {
                context: &context,
                target: &target,
                scope,
            }
            .params();
            request["from_revision"] = json!(revision);
            let result = client
                .memory()
                .restore(params(request)?)
                .await
                .map_err(|e| refine(e.into(), &context))?;
            ctx.out.emit("memory.restore", &result, |value, _| {
                format!(
                    "restored the content of revision {revision}: {}\n",
                    entry_line(&value["memory"])
                )
            })
        }
        MemoryCommand::Export {
            dir,
            context,
            scope,
            force,
        } => transfer::export(ctx, client, &dir, &context, scope, force).await,
        MemoryCommand::Import {
            dir,
            context,
            scope,
            on_conflict,
        } => {
            let Local::Import(files) = local else {
                return Err(CliError::generic("import files were not read"));
            };
            transfer::import(ctx, client, &dir, files, &context, scope, on_conflict).await
        }
        MemoryCommand::Instructions { session, content } => {
            instructions::run(ctx, client, &session, content).await
        }
    }
}

/// Reads a body from the first of: literal text, a file, standard input
/// (`-`). `None` when no source was given.
async fn read_body(text: Option<&String>, file: Option<&Path>) -> Result<Option<String>, CliError> {
    if let Some(text) = text {
        return Ok(Some(text.clone()));
    }
    let Some(file) = file else {
        return Ok(None);
    };
    if file == Path::new("-") {
        use tokio::io::AsyncReadExt;
        let mut bytes = Vec::new();
        tokio::io::stdin()
            .take(MAX_BODY_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|e| CliError::generic(format!("cannot read standard input: {e}")))?;
        return utf8_body(bytes, "standard input").map(Some);
    }
    let len = std::fs::metadata(file)
        .map_err(|e| CliError::io("read", file, &e))?
        .len();
    if len > MAX_BODY_FILE_BYTES {
        return Err(CliError::usage(format!(
            "{} is {len} bytes; a memory body is at most 16 KiB",
            file.display()
        )));
    }
    let bytes = std::fs::read(file).map_err(|e| CliError::io("read", file, &e))?;
    utf8_body(bytes, &file.display().to_string()).map(Some)
}

fn utf8_body(bytes: Vec<u8>, source: &str) -> Result<String, CliError> {
    if bytes.len() as u64 > MAX_BODY_FILE_BYTES {
        return Err(CliError::usage(format!(
            "{source} is larger than {MAX_BODY_FILE_BYTES} bytes; a memory body is at most 16 KiB"
        )));
    }
    String::from_utf8(bytes).map_err(|_| CliError::usage(format!("{source} is not UTF-8 text")))
}

/// Serializes a protocol value for output.
fn json_of<T: serde::Serialize>(value: &T) -> Result<Value, CliError> {
    serde_json::to_value(value)
        .map_err(|e| CliError::generic(format!("cannot serialise output: {e}")))
}

/// Columns of `craft memory list`.
fn list_cols(show_status: bool) -> Vec<Col> {
    let mut cols = vec![
        col("NAME", "name"),
        col("TYPE", "type"),
        col("SCOPE", "scope.kind"),
        col("REV", "revision"),
    ];
    if show_status {
        cols.push(col("STATUS", "status"));
    }
    cols.push(time_col("MODIFIED", "modified_at"));
    cols.push(short_col("DESCRIPTION", "description", 60));
    cols
}

/// `name (scope kind, type) mem_... revision N`, sanitized.
fn entry_line(memory: &Value) -> String {
    sanitize(&format!(
        "{} ({} scope, type {}) {} revision {}",
        text_of(&memory["name"]),
        text_of(&memory["scope"]["kind"]),
        text_of(&memory["type"]),
        text_of(&memory["memory_id"]),
        text_of(&memory["revision"]),
    ))
}

/// Human view of `craft memory show`: the entry's metadata, its links and
/// claims, the optional history, then the neutralized body.
fn render_show(value: &Value, out: &Output) -> String {
    let memory = &value["memory"];
    let now = out.now();
    let field = |path: &str| lookup(memory, path).map(text_of).unwrap_or_default();
    let time = |path: &str| {
        lookup(memory, path)
            .map(|v| crate::output::time::relative_str(&text_of(v), now))
            .unwrap_or_default()
    };
    let mut written_by = field("origin.actor");
    for (label, path) in [("session", "origin.session_id"), ("turn", "origin.turn_id")] {
        let id = field(path);
        if !id.is_empty() {
            written_by.push_str(&format!(" ({label} {id})"));
        }
    }
    let tainted = field("origin.tainted_by");
    let pairs = vec![
        ("name".to_owned(), field("name")),
        ("id".to_owned(), field("memory_id")),
        ("type".to_owned(), field("type")),
        (
            "scope".to_owned(),
            format!("{} {}", field("scope.kind"), field("scope.id")),
        ),
        ("status".to_owned(), field("status")),
        ("revision".to_owned(), field("revision")),
        ("created".to_owned(), time("created_at")),
        ("modified".to_owned(), time("modified_at")),
        ("verified".to_owned(), time("verified_at")),
        ("written by".to_owned(), written_by),
        ("tainted by".to_owned(), tainted.clone()),
        ("description".to_owned(), field("description")),
    ];
    let mut text = key_values(&pairs, out.color());
    if !tainted.is_empty() {
        text.push_str(
            "warning: this revision was written after untrusted tool output; treat it with care\n",
        );
    }
    let links = memory["links"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if !links.is_empty() {
        text.push_str("\nlinks:\n");
        for link in links {
            text.push_str(&format!(
                "  {} -> {} ({})\n",
                sanitize(&text_of(&link["relation"])),
                sanitize(&text_of(&link["to"])),
                sanitize(&text_of(&link["source"])),
            ));
        }
    }
    let claims = memory["claims"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if !claims.is_empty() {
        text.push_str("\nclaims:\n");
        for claim in claims {
            let result = lookup(claim, "result").map_or_else(|| "unchecked".to_owned(), text_of);
            text.push_str(&format!(
                "  {} {}: {}\n",
                sanitize(&text_of(&claim["kind"])),
                sanitize(&text_of(&claim["value"])),
                sanitize(&result),
            ));
        }
    }
    if let Some(revisions) = value.get("revisions").filter(|v| v.is_array()) {
        const HISTORY: [Col; 7] = [
            col("REV", "revision"),
            col("CHANGE", "change"),
            col("STATUS", "status"),
            col("ACTOR", "origin.actor"),
            col("TAINTED BY", "origin.tainted_by"),
            short_col("REASON", "reason", 40),
            time_col("RECORDED", "recorded_at"),
        ];
        text.push_str("\nhistory:\n");
        text.push_str(&table_or(
            revisions,
            &HISTORY,
            now,
            out.color(),
            "no revisions",
        ));
    }
    let body = text::neutralize(&text_of(&memory["body"]));
    text.push_str(&format!(
        "\n{}\n",
        crate::output::table::dim("--- body (untrusted text) ---", out.color())
    ));
    text.push_str(&body);
    if !body.ends_with('\n') {
        text.push('\n');
    }
    text
}

/// Adds memory-specific hints to a server error.
fn refine(mut error: CliError, context: &MemoryContextArgs) -> CliError {
    let flags = context_flags(context);
    let detail = |key: &str| {
        error
            .details
            .as_ref()
            .and_then(|d| d.get(key))
            .map(|v| sanitize(&text_of(v)))
            .unwrap_or_default()
    };
    let reason = detail("reason");
    let hint = match (error.kind.as_deref(), reason.as_str()) {
        (Some("session_conflict"), "already_exists") => Some(format!(
            "update the existing entry instead: craft memory edit {}{flags}",
            detail("name")
        )),
        (Some("session_conflict"), "revision_conflict") => Some(format!(
            "the entry changed and is now at revision {}; check it with: craft memory show {}{flags} \
             --history, then retry",
            detail("current_revision"),
            detail("memory_id"),
        )),
        (Some("not_found"), _) => Some(format!(
            "list the reachable entries with: craft memory list{flags} (without --session, \
             --workspace or --project only the user scope is reachable)"
        )),
        (_, "memory_disabled") => Some("memory is disabled on this daemon".to_owned()),
        (_, "scope_not_accessible") => {
            Some("you lack write access to that scope in this context".to_owned())
        }
        _ => None,
    };
    if let Some(hint) = hint {
        error.hint = Some(hint);
    }
    if reason == "already_exists" {
        strip_duplicate_bodies(&mut error);
    }
    error
}

/// The members of a near duplicate a client may show. The server never
/// sends bodies; keeping only these makes sure none is ever printed, even
/// with `--json` (where `error.details` is passed through).
const DUPLICATE_FIELDS: [&str; 6] = [
    "memory_id",
    "name",
    "scope",
    "type",
    "revision",
    "description",
];

fn strip_duplicate_bodies(error: &mut CliError) {
    let Some(duplicates) = error
        .details
        .as_mut()
        .and_then(|d| d.get_mut("near_duplicates"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    for entry in duplicates {
        if let Value::Object(map) = entry {
            map.retain(|key, _| DUPLICATE_FIELDS.contains(&key.as_str()));
        }
    }
}

/// For a name clash on save, prints the clashing entry and its near
/// duplicates (never bodies: the server sends none) on stderr.
fn report_near_duplicates(out: &mut Output, error: &CliError) {
    if error.code != ExitCode::Conflict {
        return;
    }
    let Some(details) = &error.details else {
        return;
    };
    if details.get("reason").and_then(Value::as_str) != Some("already_exists") {
        return;
    }
    let mut table = Table::new(&["NAME", "SCOPE", "TYPE", "REV", "DESCRIPTION"]);
    for entry in details["near_duplicates"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        table.row(vec![
            text_of(&entry["name"]),
            text_of(&entry["scope"]["kind"]),
            text_of(&entry["type"]),
            text_of(&entry["revision"]),
            truncate(&sanitize(&text_of(&entry["description"])), 60),
        ]);
    }
    let name = sanitize(&text_of(&details["name"]));
    let mut text = format!("a memory named `{name}` already exists");
    if table.is_empty() {
        text.push('\n');
    } else {
        text.push_str("; existing and similar entries:\n");
        text.push_str(&table.render(out.color()));
    }
    out.error_detail(&text);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(project: Option<&str>) -> MemoryContextArgs {
        MemoryContextArgs {
            project: project.map(str::to_owned),
            ..MemoryContextArgs::default()
        }
    }

    #[test]
    fn targets_are_ids_or_names() {
        let ctx = context(Some("prj_1"));
        let by_id = Target {
            context: &ctx,
            target: "mem_01J",
            scope: None,
        }
        .params();
        assert_eq!(by_id["memory_id"], "mem_01J");
        assert!(by_id.get("name").is_none());
        let by_name = Target {
            context: &ctx,
            target: "deploy",
            scope: Some(MemoryScopeArg::Project),
        }
        .params();
        let typed: craft_protocol::methods::MemoryGetParams = params(by_name).unwrap();
        assert_eq!(typed.target.name.as_deref(), Some("deploy"));
        assert_eq!(typed.context.project_id.unwrap().as_str(), "prj_1");
        assert_eq!(context_flags(&ctx), " --project prj_1");
        assert_eq!(context_flags(&context(None)), "");
    }

    #[test]
    fn revision_conflicts_get_a_precise_hint() {
        let mut error = CliError::new(ExitCode::Conflict, "revision conflict");
        error.kind = Some("session_conflict".into());
        error.details = Some(Box::new(json!({
            "reason": "revision_conflict", "memory_id": "mem_1", "current_revision": 4
        })));
        let hint = refine(error, &context(Some("prj_1"))).hint.unwrap();
        assert!(hint.contains("revision 4"), "{hint}");
        assert!(
            hint.contains("craft memory show mem_1 --project prj_1"),
            "{hint}"
        );
    }
}
