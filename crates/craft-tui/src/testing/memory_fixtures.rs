//! Memory and instruction fixtures shared by the dispatcher tests and the
//! snapshots of the memory surfaces.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::missing_panics_doc)]

use serde_json::{Value, json};

use super::fixtures::{Harness, SES, TS};
use crate::client::{ClientRequest, RequestId, ResponseData};
use crate::events::{ErrorClass, FailureKind, TuiFailure};

pub const DEPLOY: &str = "mem_01890a5d-ac96-774b-bcce-b302099a8001";
pub const STYLE: &str = "mem_01890a5d-ac96-774b-bcce-b302099a8002";
pub const ME: &str = "mem_01890a5d-ac96-774b-bcce-b302099a8003";
pub const OLD: &str = "mem_01890a5d-ac96-774b-bcce-b302099a8004";

pub fn from<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

pub fn summary_json(
    id: &str,
    name: &str,
    kind: &str,
    scope: &str,
    revision: u32,
    seq: u64,
    description: &str,
) -> Value {
    json!({
        "memory_id": id, "scope": {"kind": scope, "id": format!("{scope}_1")}, "name": name,
        "type": kind, "description": description, "status": "active", "revision": revision,
        "change_seq": seq, "created_at": "2026-11-20T09:00:00Z",
        "modified_at": "2026-11-28T09:30:00Z", "origin": {"actor": "model", "session_id": SES}
    })
}

/// Three active memories and a deleted one.
pub fn listing() -> ResponseData {
    let mut tainted = summary_json(
        STYLE,
        "review-style",
        "feedback",
        "project",
        1,
        7,
        "Prefer small PRs with a test per behaviour change",
    );
    tainted["origin"]["tainted_by"] = json!(["http.fetch"]);
    let mut old = summary_json(OLD, "old-ci", "project", "project", 2, 5, "CI used Jenkins");
    old["status"] = json!("deleted");
    ResponseData::Memories {
        items: from(json!([
            summary_json(
                DEPLOY,
                "deploy-steps",
                "project",
                "project",
                3,
                9,
                "Deploys go through make release; never by hand"
            ),
            tainted,
            summary_json(
                ME,
                "prefers-terse",
                "user",
                "user",
                1,
                4,
                "Wants terse answers"
            ),
            old,
        ])),
        truncated: false,
    }
}

pub fn memory_json(revision: u32, body: &str) -> Value {
    let mut memory = summary_json(
        DEPLOY,
        "deploy-steps",
        "project",
        "project",
        revision,
        9,
        "Deploys go through make release; never by hand",
    );
    memory["body"] = json!(body);
    memory["links"] = json!([{"to": "release-checklist", "relation": "related", "source": "body"}]);
    memory["claims"] = json!([
        {"kind": "path", "value": "Makefile", "result": "found", "checked_at": TS},
        {"kind": "symbol", "value": "--skip-tests", "result": "missing", "checked_at": TS}
    ]);
    memory
}

pub const BODY: &str = "Run `make release` from a clean main.\nIt tags, builds and uploads; see [[release-checklist]].\nNever use --skip-tests.";

pub fn memory(revision: u32, body: &str) -> ResponseData {
    ResponseData::Memory(Box::new(from(memory_json(revision, body))))
}

pub fn revisions() -> ResponseData {
    let revision = |n: u32, change: &str, actor: &str, reason: Option<&str>| {
        let mut r = json!({
            "memory_id": DEPLOY, "revision": n, "change": change, "status": "active",
            "name": "deploy-steps", "type": "project", "description": "d",
            "content_sha256": format!("{n:064}"), "change_seq": u64::from(n) + 2,
            "origin": {"actor": actor}, "recorded_at": format!("2026-11-2{n}T09:00:00Z")
        });
        if let Some(reason) = reason {
            r["reason"] = json!(reason);
        }
        r
    };
    ResponseData::MemoryRevisions(from(json!([
        revision(1, "created", "model", None),
        revision(2, "updated", "user", None),
        revision(3, "updated", "model", None),
    ])))
}

pub fn instructions() -> ResponseData {
    ResponseData::Instructions(Box::new(from(json!({
        "session_id": SES, "enabled": true, "total_bytes": 5_230, "budget_bytes": 40_000,
        "entries": [
            {"path": "/home/dev/.claude/CLAUDE.md", "scope": "user", "kind": "file", "depth": 0,
             "trust": "operator", "label": "user's private global instructions for all projects",
             "bytes": 812, "file_bytes": 812, "sha256": "a".repeat(64)},
            {"path": "/repo/CLAUDE.md", "relative_path": "CLAUDE.md", "scope": "project",
             "kind": "file", "depth": 0, "trust": "trusted_repository",
             "label": "project instructions, checked into the codebase",
             "bytes": 3_400, "file_bytes": 3_420, "sha256": "b".repeat(64)},
            {"path": "/repo/docs/style.md", "relative_path": "docs/style.md", "scope": "project",
             "kind": "import", "importer": "/repo/CLAUDE.md", "depth": 1,
             "trust": "trusted_repository",
             "label": "project instructions, checked into the codebase",
             "bytes": 600, "file_bytes": 600, "sha256": "c".repeat(64)},
            {"path": "/repo/docs/CLAUDE.md", "relative_path": "docs/CLAUDE.md", "scope": "project",
             "kind": "nested", "depth": 0, "trust": "untrusted_repository",
             "label": "project instructions, checked into the codebase; untrusted repository content",
             "bytes": 300, "file_bytes": 300, "sha256": "d".repeat(64),
             "activation": {"trigger": "docs/guide.md", "tool_name": "fs_read",
                            "activated_at_item": 4, "activated_at": TS}},
            {"path": "/etc/craft/managed.md", "scope": "managed", "kind": "file", "depth": 0,
             "trust": "operator", "label": "managed policy instructions",
             "bytes": 118, "file_bytes": 118, "sha256": "e".repeat(64)}
        ],
        "diagnostics": [
            {"code": "depth_exceeded", "path": "/repo/docs/depth5.md",
             "message": "imports nest at most four levels deep"}
        ]
    }))))
}

pub fn take(h: &mut Harness, what: impl Fn(&ClientRequest) -> bool) -> (RequestId, ClientRequest) {
    h.take_request(what).expect("the request was issued")
}

pub fn answer(h: &mut Harness, what: impl Fn(&ClientRequest) -> bool, data: ResponseData) {
    let (id, _) = take(h, what);
    h.respond(id, data);
}

pub fn rpc_failure(kind: FailureKind, code: i64, details: Value) -> TuiFailure {
    TuiFailure::new(ErrorClass::Application, kind, "refused").with_rpc(code, Some(details))
}

/// Opens the default session, then `/memory` with both answers in.
pub fn memory_open() -> Harness {
    let mut h = Harness::new();
    h.open_default();
    h.command("/memory");
    answer(
        &mut h,
        |r| matches!(r, ClientRequest::ResolveInstructions { .. }),
        instructions(),
    );
    answer(
        &mut h,
        |r| matches!(r, ClientRequest::ListMemories { .. }),
        listing(),
    );
    h
}
