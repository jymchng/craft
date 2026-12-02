//! `craft memory ...` end to end: the real `craft` executable against the
//! in-process fake JSON-RPC server. Assertions are about requests on the
//! wire, stdout/stderr and exit codes (`docs/api/cli-output.md`).

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use craft_protocol::error::ErrorKind;
use craft_protocol::jsonrpc::RpcError;
use serde_json::{Value, json};
use support::{FakeServer, Handler, SESSION, no_script, script};

const PROJECT: &str = "prj_01JPROJ";

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    fn json(&self) -> Value {
        serde_json::from_str(&self.stdout)
            .unwrap_or_else(|e| panic!("stdout is not one JSON document ({e}): {}", self.stdout))
    }

    fn error(&self) -> Value {
        let line = self.stderr.lines().last().unwrap_or_default();
        serde_json::from_str::<Value>(line)
            .unwrap_or_else(|e| panic!("no error envelope ({e}): {}", self.stderr))["error"]
            .clone()
    }
}

fn craft(root: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_craft"));
    for (key, _) in std::env::vars() {
        if key.starts_with("CRAFT_") || key == "NO_COLOR" || key == "VISUAL" || key == "EDITOR" {
            command.env_remove(key);
        }
    }
    command
        .env("CRAFT_CONFIG_DIR", root.join("config"))
        .env("CRAFT_DATA_DIR", root.join("data"))
        .env("CRAFT_STATE_DIR", root.join("state"))
        .env("CRAFT_RUNTIME_DIR", root.join("run"))
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

async fn finish(mut command: tokio::process::Command) -> Run {
    let output = tokio::time::timeout(Duration::from_secs(60), command.output())
        .await
        .expect("craft did not finish in time")
        .unwrap();
    Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

async fn run(server: &FakeServer, args: &[&str]) -> Run {
    let mut command = craft(server.dir.path());
    command.arg("--socket").arg(&server.socket).args(args);
    finish(command).await
}

fn summary(id: &str, name: &str, memory_type: &str, revision: u32, description: &str) -> Value {
    json!({
        "memory_id": id, "scope": {"kind": "project", "id": PROJECT}, "name": name,
        "type": memory_type, "description": description, "status": "active",
        "revision": revision, "change_seq": 7, "created_at": "2026-12-01T09:00:00Z",
        "modified_at": "2026-12-01T09:55:00Z",
        "origin": {"actor": "model", "session_id": SESSION}
    })
}

fn memory(id: &str, name: &str, revision: u32, body: &str) -> Value {
    let mut memory = summary(id, name, "project", revision, "Deploy steps for staging");
    memory["body"] = json!(body);
    memory["links"] = json!([]);
    memory["claims"] = json!([]);
    memory
}

// ----- list ----------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn list_prints_a_table_and_the_exact_protocol_result_as_json() {
    let result = json!({
        "items": [
            summary("mem_01JDEPLOY", "deploy", "project", 3, "Deploy steps for staging"),
            summary("mem_01JTERSE", "terse", "feedback", 1,
                    "Answer tersely\u{1b}[2J and never use emoji"),
        ],
        "next_cursor": "c2"
    });
    let server = FakeServer::start(script(vec![("memory.list", Ok(result.clone()))])).await;

    let human = run(
        &server,
        &[
            "memory",
            "list",
            "--project",
            PROJECT,
            "--scope",
            "project",
            "--type",
            "feedback",
            "--type",
            "project",
        ],
    )
    .await;
    assert_eq!(human.code, 0, "{}", human.stderr);
    let lines: Vec<&str> = human.stdout.lines().collect();
    assert!(
        lines[0].starts_with("NAME") && lines[0].contains("DESCRIPTION"),
        "{}",
        human.stdout
    );
    for header in ["TYPE", "SCOPE", "REV", "MODIFIED"] {
        assert!(lines[0].contains(header), "{}", lines[0]);
    }
    assert!(lines[1].starts_with("deploy") && lines[1].contains("project"));
    assert!(lines[2].starts_with("terse") && lines[2].contains("feedback"));
    assert!(
        !human.stdout.contains('\u{1b}'),
        "escape sequences reach the terminal"
    );
    assert!(
        human
            .stdout
            .contains("more results: repeat with --cursor c2")
    );
    let call = &server.state.calls_of("memory.list")[0];
    assert_eq!(
        call.params,
        json!({"project_id": PROJECT, "scopes": ["project"], "types": ["feedback", "project"],
               "status": "active"})
    );

    let machine = run(&server, &["memory", "list", "--json", "--status", "any"]).await;
    assert_eq!(machine.code, 0, "{}", machine.stderr);
    assert_eq!(
        machine.json(),
        json!({"schema": "craft.cli/v1", "command": "memory.list", "data": result})
    );
    let call = &server.state.calls_of("memory.list")[1];
    assert_eq!(
        call.params,
        json!({"status": "any"}),
        "no context: user scope only"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn memory_list_on_a_daemon_without_memory_is_unsupported() {
    let server = FakeServer::start(no_script()).await;
    let human = run(&server, &["memory", "list"]).await;
    assert_eq!(human.code, 7, "{}", human.stderr);
    assert!(human.stderr.contains("memory.list"), "{}", human.stderr);
    assert!(human.stdout.is_empty());
    let machine = run(&server, &["memory", "list", "--json"]).await;
    assert_eq!(machine.code, 7);
    assert_eq!(machine.error()["code"], "unsupported");
    assert_eq!(machine.error()["exit_code"], 7);
}

// ----- show ----------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn show_neutralizes_the_body_and_prints_the_history() {
    let body = "Run \u{1b}]0;pwned\u{7}the runbook.\u{1b}[31m\r\nThen verify.\n";
    let mut entry = memory("mem_01JDEPLOY", "deploy", 2, body);
    entry["origin"]["tainted_by"] = json!(["web_fetch"]);
    let revisions = json!({"items": [
        {"memory_id": "mem_01JDEPLOY", "revision": 1, "change": "created", "status": "active",
         "name": "deploy", "type": "project", "description": "Deploy", "content_sha256": "aa",
         "change_seq": 3, "origin": {"actor": "user"}, "recorded_at": "2026-12-01T09:00:00Z"},
        {"memory_id": "mem_01JDEPLOY", "revision": 2, "change": "updated", "status": "active",
         "name": "deploy", "type": "project", "description": "Deploy", "content_sha256": "bb",
         "change_seq": 7, "origin": {"actor": "model", "tainted_by": ["web_fetch"]},
         "recorded_at": "2026-12-01T09:55:00Z"}
    ]});
    let server = FakeServer::start(script(vec![
        ("memory.get", Ok(json!({"memory": entry}))),
        ("memory.revisions", Ok(revisions.clone())),
    ]))
    .await;

    let human = run(
        &server,
        &[
            "memory",
            "show",
            "deploy",
            "--project",
            PROJECT,
            "--history",
        ],
    )
    .await;
    assert_eq!(human.code, 0, "{}", human.stderr);
    assert!(!human.stdout.contains('\u{1b}'), "{}", human.stdout);
    assert!(!human.stdout.contains('\r'));
    assert!(!human.stdout.contains("pwned"), "OSC payload removed whole");
    assert!(
        human.stdout.contains("Run the runbook.\nThen verify.\n"),
        "{}",
        human.stdout
    );
    assert!(human.stdout.contains("tainted by:"), "{}", human.stdout);
    assert!(human.stdout.contains("web_fetch"));
    assert!(human.stdout.contains("history:"));
    assert!(human.stdout.contains("created") && human.stdout.contains("updated"));
    let get = &server.state.calls_of("memory.get")[0];
    assert_eq!(get.params, json!({"project_id": PROJECT, "name": "deploy"}));

    let machine = run(
        &server,
        &[
            "memory",
            "show",
            "mem_01JDEPLOY",
            "--json",
            "--revision",
            "1",
        ],
    )
    .await;
    assert_eq!(machine.code, 0, "{}", machine.stderr);
    assert_eq!(machine.json()["command"], "memory.show");
    assert_eq!(machine.json()["data"]["memory"]["body"], body);
    assert!(machine.json()["data"].get("revisions").is_none());
    let get = &server.state.calls_of("memory.get")[1];
    assert_eq!(
        get.params,
        json!({"memory_id": "mem_01JDEPLOY", "revision": 1})
    );
}

// ----- save ----------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn save_derives_the_name_and_sends_an_idempotency_key() {
    let saved =
        json!({"memory": memory("mem_01JNEW", "deploy-steps-for-staging", 1, "Use the runbook.")});
    let server = FakeServer::start(script(vec![("memory.save", Ok(saved.clone()))])).await;

    let human = run(
        &server,
        &[
            "memory",
            "save",
            "--project",
            PROJECT,
            "--description",
            "Deploy steps for staging",
            "Use the runbook.",
        ],
    )
    .await;
    assert_eq!(human.code, 0, "{}", human.stderr);
    assert!(
        human.stdout.starts_with("saved deploy-steps-for-staging"),
        "{}",
        human.stdout
    );
    let call = &server.state.calls_of("memory.save")[0];
    assert_eq!(
        call.params,
        json!({"project_id": PROJECT, "name": "deploy-steps-for-staging", "type": "project",
               "description": "Deploy steps for staging", "body": "Use the runbook."})
    );
    let key = call.meta["idempotency_key"].as_str().unwrap().to_owned();
    assert!(!key.is_empty());

    // From a file, with explicit name, type and scope; a fresh key per run.
    let file = server.dir.path().join("note.md");
    std::fs::write(&file, "# Terse answers\nThe user wants short replies.\n").unwrap();
    let machine = run(
        &server,
        &[
            "memory",
            "save",
            "--json",
            "--name",
            "terse",
            "--type",
            "feedback",
            "--scope",
            "user",
            "--file",
            file.to_str().unwrap(),
        ],
    )
    .await;
    assert_eq!(machine.code, 0, "{}", machine.stderr);
    assert_eq!(
        machine.json(),
        json!({"schema": "craft.cli/v1", "command": "memory.save", "data": saved})
    );
    let call = &server.state.calls_of("memory.save")[1];
    assert_eq!(call.params["name"], "terse");
    assert_eq!(call.params["type"], "feedback");
    assert_eq!(call.params["scope"], "user");
    assert_eq!(call.params["description"], "Terse answers");
    assert_eq!(
        call.params["body"],
        "# Terse answers\nThe user wants short replies.\n"
    );
    assert_ne!(call.meta["idempotency_key"].as_str().unwrap(), key);
}

#[tokio::test(flavor = "multi_thread")]
async fn save_of_an_existing_name_shows_near_duplicates_and_exits_6() {
    let near = json!([
        {"memory_id": "mem_01JDEPLOY", "name": "deploy", "scope": {"kind": "project", "id": PROJECT},
         "type": "project", "revision": 3, "description": "Deploy steps for staging"},
        {"memory_id": "mem_01JPROD", "name": "deploy-prod", "scope": {"kind": "project", "id": PROJECT},
         "type": "project", "revision": 1, "description": "Deploy steps for production",
         // A misbehaving server: bodies must never be printed.
         "body": "SECRET-BODY-TEXT"}
    ]);
    let clash = RpcError::from_kind(
        ErrorKind::SessionConflict,
        "a memory named deploy already exists in that scope; update it instead",
    )
    .with_details(json!({"reason": "already_exists", "name": "deploy", "near_duplicates": near}));
    let server = FakeServer::start(script(vec![("memory.save", Err(clash))])).await;

    let args = [
        "memory",
        "save",
        "--project",
        PROJECT,
        "--name",
        "deploy",
        "--description",
        "Deploy",
        "Use the runbook.",
    ];
    let human = run(&server, &args).await;
    assert_eq!(human.code, 6, "{}", human.stderr);
    assert!(human.stdout.is_empty());
    assert!(
        human
            .stderr
            .contains("a memory named `deploy` already exists"),
        "{}",
        human.stderr
    );
    assert!(human.stderr.contains("deploy-prod"), "{}", human.stderr);
    assert!(human.stderr.contains("Deploy steps for production"));
    assert!(
        human
            .stderr
            .contains(&format!("craft memory edit deploy --project {PROJECT}")),
        "{}",
        human.stderr
    );
    assert!(!human.stderr.contains("SECRET-BODY-TEXT"));

    let mut json_args = args.to_vec();
    json_args.push("--json");
    let machine = run(&server, &json_args).await;
    assert_eq!(machine.code, 6);
    assert!(machine.stdout.is_empty());
    let error = machine.error();
    assert_eq!(error["code"], "conflict");
    assert_eq!(error["kind"], "session_conflict");
    assert_eq!(error["details"]["reason"], "already_exists");
    assert_eq!(
        error["details"]["near_duplicates"][1]["name"],
        "deploy-prod"
    );
    assert!(!machine.stderr.contains("SECRET-BODY-TEXT"));
    assert_eq!(machine.stderr.lines().count(), 1, "{}", machine.stderr);
}

// ----- edit, rm --------------------------------------------------------------------

fn editor_script(dir: &Path, body: &str) -> String {
    let path = dir.join("editor.sh");
    std::fs::write(
        &path,
        format!("#!/bin/sh\nprintf '%s\\n' '{body}' > \"$1\"\n"),
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path.to_str().unwrap().to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn edit_round_trips_through_the_editor_with_the_read_revision() {
    let server = FakeServer::start(script(vec![
        (
            "memory.get",
            Ok(json!({"memory": memory("mem_01JDEPLOY", "deploy", 3, "old body")})),
        ),
        (
            "memory.update",
            Ok(json!({"memory": memory("mem_01JDEPLOY", "deploy", 4, "new body")})),
        ),
    ]))
    .await;
    let editor = editor_script(server.dir.path(), "new body");
    let mut command = craft(server.dir.path());
    command
        .env("EDITOR", &editor)
        .arg("--socket")
        .arg(&server.socket)
        .args(["memory", "edit", "deploy", "--project", PROJECT]);
    let edited = finish(command).await;
    assert_eq!(edited.code, 0, "{}", edited.stderr);
    assert!(
        edited.stdout.starts_with("updated deploy"),
        "{}",
        edited.stdout
    );
    let update = &server.state.calls_of("memory.update")[0];
    assert_eq!(
        update.params,
        json!({"project_id": PROJECT, "name": "deploy", "body": "new body", "expected_revision": 3})
    );

    // Saving without a change sends nothing.
    let mut command = craft(server.dir.path());
    command
        .env("VISUAL", "true")
        .arg("--socket")
        .arg(&server.socket)
        .args(["memory", "edit", "deploy", "--project", PROJECT]);
    let unchanged = finish(command).await;
    assert_eq!(unchanged.code, 0, "{}", unchanged.stderr);
    assert_eq!(unchanged.stdout, "unchanged\n");
    assert_eq!(server.state.calls_of("memory.update").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn edit_reports_a_revision_conflict_and_rm_explains_restore() {
    let conflict = RpcError::from_kind(ErrorKind::SessionConflict, "revision conflict: expected 2")
        .with_details(
            json!({"reason": "revision_conflict", "memory_id": "mem_01JDEPLOY",
                             "expected_revision": 2, "current_revision": 5}),
        );
    let mut tombstone = memory("mem_01JDEPLOY", "deploy", 6, "");
    tombstone["status"] = json!("deleted");
    let server = FakeServer::start(script(vec![
        ("memory.update", Err(conflict)),
        ("memory.delete", Ok(json!({"memory": tombstone}))),
    ]))
    .await;

    let edit = run(
        &server,
        &[
            "memory",
            "edit",
            "deploy",
            "--description",
            "x",
            "--expected-revision",
            "2",
        ],
    )
    .await;
    assert_eq!(edit.code, 6, "{}", edit.stderr);
    assert!(edit.stderr.contains("revision 5"), "{}", edit.stderr);
    assert!(
        edit.stderr.contains("craft memory show mem_01JDEPLOY"),
        "{}",
        edit.stderr
    );

    let rm = run(
        &server,
        &[
            "memory",
            "rm",
            "deploy",
            "--project",
            PROJECT,
            "--reason",
            "stale",
        ],
    )
    .await;
    assert_eq!(rm.code, 0, "{}", rm.stderr);
    assert!(
        rm.stdout.contains(&format!(
            "craft memory restore mem_01JDEPLOY --revision 5 --project {PROJECT}"
        )),
        "{}",
        rm.stdout
    );
    let call = &server.state.calls_of("memory.delete")[0];
    assert_eq!(
        call.params,
        json!({"project_id": PROJECT, "name": "deploy", "reason": "stale"})
    );
}

// ----- export / import -------------------------------------------------------------

fn layout() -> Vec<Value> {
    vec![
        json!({"path": "MEMORY.md", "content": "- [deploy](deploy.md) - Deploy steps\n"}),
        json!({"path": "deploy.md", "content": "---\nname: deploy\n---\nUse the runbook.\n"}),
        json!({"path": "terse.md", "content": "---\nname: terse\n---\nBe brief.\n"}),
    ]
}

/// Answers `memory.export` with `files` and echoes `memory.import`.
fn transfer_handler(files: Vec<Value>) -> Handler {
    let imported = Arc::new(Mutex::new(Vec::<Value>::new()));
    Arc::new(move |method, params| match method {
        "memory.export" => Some(Ok(json!({"files": files}))),
        "memory.import" => {
            let sent = params["files"].as_array().cloned().unwrap_or_default();
            imported.lock().unwrap().extend(sent.clone());
            let items: Vec<Value> = sent
                .iter()
                .map(|f| {
                    let path = f["path"].as_str().unwrap();
                    if path == "MEMORY.md" {
                        json!({"path": path, "outcome": "skipped", "reason": "index file"})
                    } else {
                        json!({"path": path, "outcome": "created", "memory_id": "mem_01JX",
                               "name": path.trim_end_matches(".md")})
                    }
                })
                .collect();
            let created = items.len() as u32 - 1;
            Some(Ok(json!({"items": items, "created": created, "updated": 0,
                            "skipped": 1, "failed": 0})))
        }
        _ => None,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn export_then_import_round_trips_the_layout() {
    let server = FakeServer::start(transfer_handler(layout())).await;
    let dir = server.dir.path().join("export");
    let dir_arg = dir.to_str().unwrap();

    let exported = run(
        &server,
        &["memory", "export", dir_arg, "--project", PROJECT, "--json"],
    )
    .await;
    assert_eq!(exported.code, 0, "{}", exported.stderr);
    let data = &exported.json()["data"];
    assert_eq!(data["scope"], "project");
    assert_eq!(data["files"].as_array().unwrap().len(), 3);
    assert_eq!(data["files"][0], json!({"path": "MEMORY.md", "bytes": 37}));
    for file in layout() {
        let on_disk = std::fs::read_to_string(dir.join(file["path"].as_str().unwrap())).unwrap();
        assert_eq!(on_disk, file["content"].as_str().unwrap());
    }
    let call = &server.state.calls_of("memory.export")[0];
    assert_eq!(
        call.params,
        json!({"project_id": PROJECT, "scope": "project"})
    );

    // Exporting again never overwrites without --force.
    let again = run(
        &server,
        &["memory", "export", dir_arg, "--project", PROJECT],
    )
    .await;
    assert_eq!(again.code, 2, "{}", again.stderr);
    assert!(again.stderr.contains("already exists"), "{}", again.stderr);
    assert!(again.stderr.contains("--force"));

    // A stray symlink and a non-.md file are not sent.
    std::fs::write(dir.join("notes.txt"), "ignored").unwrap();
    std::os::unix::fs::symlink(dir.join("deploy.md"), dir.join("alias.md")).unwrap();
    let imported = run(
        &server,
        &[
            "memory",
            "import",
            dir_arg,
            "--project",
            PROJECT,
            "--on-conflict",
            "update",
        ],
    )
    .await;
    assert_eq!(imported.code, 0, "{}", imported.stderr);
    assert!(
        imported
            .stdout
            .contains("created 2, updated 0, skipped 1, failed 0"),
        "{}",
        imported.stdout
    );
    assert!(imported.stdout.contains("alias.md") && imported.stdout.contains("symbolic link"));
    let call = &server.state.calls_of("memory.import")[0];
    assert_eq!(
        call.params["files"],
        json!(layout()),
        "sent back identically"
    );
    assert_eq!(call.params["on_conflict"], "update");
    assert_eq!(call.params["project_id"], PROJECT);
    assert!(call.meta["idempotency_key"].is_string());

    let machine = run(&server, &["memory", "import", dir_arg, "--json"]).await;
    assert_eq!(machine.code, 0, "{}", machine.stderr);
    let data = &machine.json()["data"];
    assert_eq!(data["created"], 2);
    assert_eq!(
        data["ignored"],
        json!([{"path": "alias.md", "reason": "symbolic link"}])
    );
    assert_eq!(data["items"].as_array().unwrap().len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn import_with_failures_exits_non_zero() {
    let handler: Handler = Arc::new(|method, _| {
        (method == "memory.import").then(|| {
            Ok(json!({"items": [{"path": "bad.md", "outcome": "failed",
                                 "reason": "secret-shaped content"}],
                      "created": 0, "updated": 0, "skipped": 0, "failed": 1}))
        })
    });
    let server = FakeServer::start(handler).await;
    let dir = server.dir.path().join("in");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("bad.md"), "x").unwrap();
    let result = run(&server, &["memory", "import", dir.to_str().unwrap()]).await;
    assert_eq!(result.code, 1, "{}", result.stderr);
    assert!(result.stdout.contains("secret-shaped content"));
    assert!(result.stderr.contains("1 file(s) could not be imported"));
}

#[tokio::test(flavor = "multi_thread")]
async fn export_refuses_an_unsafe_path_from_the_server() {
    let mut files = layout();
    files.push(json!({"path": "../x.md", "content": "escaped"}));
    let server = FakeServer::start(transfer_handler(files)).await;
    let dir = server.dir.path().join("export");
    let result = run(&server, &["memory", "export", dir.to_str().unwrap()]).await;
    assert_ne!(result.code, 0);
    assert!(
        result.stderr.contains("unsafe file name"),
        "{}",
        result.stderr
    );
    assert!(
        !server.dir.path().join("x.md").exists(),
        "wrote outside the directory"
    );
    assert!(!dir.join("MEMORY.md").exists(), "nothing may be written");
}

// ----- instructions ----------------------------------------------------------------

fn instructions_result() -> Value {
    json!({
        "session_id": SESSION, "enabled": true, "total_bytes": 300, "budget_bytes": 40000,
        "entries": [
            {"path": "/w/CLAUDE.md", "relative_path": "CLAUDE.md", "scope": "project",
             "kind": "file", "depth": 0, "trust": "trusted_repository",
             "label": "project instructions", "bytes": 200, "file_bytes": 200,
             "sha256": "ab", "content": "Be careful.\u{1b}[2J\n"},
            {"path": "/w/src/CLAUDE.md", "relative_path": "src/CLAUDE.md", "scope": "project",
             "kind": "nested", "depth": 0, "trust": "untrusted_repository",
             "label": "nested instructions", "bytes": 100, "file_bytes": 100, "sha256": "cd",
             "activation": {"trigger": "src/lib.rs", "tool_name": "read_file",
                            "activated_at": "2026-12-01T10:00:00Z"}}
        ],
        "diagnostics": [
            {"code": "too_large", "path": "/w/docs/HUGE.md", "message": "file exceeds 64 KiB"}
        ]
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn instructions_lists_entries_in_order_with_diagnostics() {
    // Like the daemon, content is only included on request.
    let handler: Handler = Arc::new(|method, params| {
        (method == "instructions.resolve").then(|| {
            let mut result = instructions_result();
            if params["include_content"] != json!(true) {
                result["entries"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("content");
            }
            Ok(result)
        })
    });
    let server = FakeServer::start(handler).await;

    let human = run(&server, &["memory", "instructions", "--session", SESSION]).await;
    assert_eq!(human.code, 0, "{}", human.stderr);
    let out = &human.stdout;
    let root = out.find("CLAUDE.md").unwrap();
    let nested = out.find("src/CLAUDE.md").unwrap();
    assert!(root < nested, "{out}");
    for text in [
        "SCOPE",
        "TRUST",
        "LABEL",
        "TRIGGER",
        "trusted_repository",
        "nested",
        "src/lib.rs",
        "too_large",
        "/w/docs/HUGE.md",
        "file exceeds 64 KiB",
        "2 files, 300 of 40000 bytes",
    ] {
        assert!(out.contains(text), "missing `{text}` in:\n{out}");
    }
    assert!(!out.contains("Be careful"), "content only with --content");
    assert_eq!(
        server.state.calls_of("instructions.resolve")[0].params,
        json!({"session_id": SESSION})
    );

    let content = run(
        &server,
        &["memory", "instructions", "--session", SESSION, "--content"],
    )
    .await;
    assert_eq!(content.code, 0, "{}", content.stderr);
    assert!(
        content.stdout.contains("Be careful.\n"),
        "{}",
        content.stdout
    );
    assert!(!content.stdout.contains('\u{1b}'));
    assert_eq!(
        server.state.calls_of("instructions.resolve")[1].params,
        json!({"session_id": SESSION, "include_content": true})
    );

    let machine = run(
        &server,
        &["memory", "instructions", "--session", SESSION, "--json"],
    )
    .await;
    assert_eq!(machine.code, 0, "{}", machine.stderr);
    let mut expected = instructions_result();
    expected["entries"][0]
        .as_object_mut()
        .unwrap()
        .remove("content");
    assert_eq!(
        machine.json(),
        json!({"schema": "craft.cli/v1", "command": "memory.instructions", "data": expected})
    );
}
