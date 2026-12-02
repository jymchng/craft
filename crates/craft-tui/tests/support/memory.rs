//! The fake's memory and instruction methods: `instructions.resolve` and
//! `memory.list/get/revisions/changes/save/update/delete/restore`.
//!
//! A tiny authoritative model of the daemon's contract: entries with
//! revisions (a delete is a tombstone, a restore copies an older revision),
//! active-name uniqueness per scope with `already_exists` and
//! `near_duplicates`, `expected_revision` with `revision_conflict`, and a
//! change feed with a floor (`cursor_expired` carrying `resync_from`).
//! Writes through a session context append the metadata-only `memory.*`
//! event to that session, as the daemon does.

use craft_protocol::error::ErrorKind;
use craft_protocol::jsonrpc::RpcError;
use serde_json::{Value, json};

use super::TS;

/// The memory methods of the fake.
pub const MEMORY_METHODS: [&str; 9] = [
    "instructions.resolve",
    "memory.list",
    "memory.get",
    "memory.revisions",
    "memory.changes",
    "memory.save",
    "memory.update",
    "memory.delete",
    "memory.restore",
];

#[derive(Default)]
struct Entry {
    /// The current `Memory` (with body).
    current: Value,
    /// `(MemoryRevisionInfo, Memory at that revision)`, oldest first.
    history: Vec<(Value, Value)>,
}

/// The memory model.
#[derive(Default)]
pub struct FakeMemory {
    entries: Vec<Entry>,
    feed: Vec<Value>,
    head: u64,
    floor: u64,
    counter: u64,
    /// What `instructions.resolve` answers (the session id is filled in).
    pub instructions: Value,
}

/// What a write did, for the session event.
pub struct Written {
    pub event_type: &'static str,
    pub payload: Value,
}

fn conflict(reason: &str, details: Value) -> RpcError {
    let mut details = details;
    details["reason"] = json!(reason);
    RpcError::from_kind(ErrorKind::SessionConflict, format!("memory {reason}"))
        .with_details(details)
}

fn summary(memory: &Value) -> Value {
    let mut summary = memory.clone();
    if let Some(object) = summary.as_object_mut() {
        object.remove("body");
        object.remove("links");
        object.remove("claims");
    }
    summary
}

impl FakeMemory {
    fn id(&mut self) -> String {
        self.counter += 1;
        format!("mem_01890a5d-ac96-774b-bcce-{:012}", self.counter)
    }

    fn find(&self, params: &Value) -> Option<usize> {
        if let Some(id) = params["memory_id"].as_str() {
            return self
                .entries
                .iter()
                .position(|e| e.current["memory_id"] == id);
        }
        let name = params["name"].as_str()?;
        self.entries
            .iter()
            .position(|e| e.current["name"] == name && e.current["status"] == "active")
    }

    /// Records a new revision of entry `at` with `change` and returns the
    /// session event.
    fn revise(&mut self, at: usize, change: &str, actor: &str, reason: Option<&str>) -> Written {
        self.head += 1;
        let seq = self.head;
        let entry = &mut self.entries[at];
        let revision = entry.history.len() as u64 + 1;
        entry.current["revision"] = json!(revision);
        entry.current["change_seq"] = json!(seq);
        entry.current["modified_at"] = json!(TS);
        entry.current["origin"] = json!({"actor": actor});
        let mut info = json!({
            "memory_id": entry.current["memory_id"], "revision": revision, "change": change,
            "status": entry.current["status"], "name": entry.current["name"],
            "type": entry.current["type"], "description": entry.current["description"],
            "content_sha256": format!("{revision:064}"), "change_seq": seq,
            "origin": {"actor": actor}, "recorded_at": TS
        });
        if let Some(reason) = reason {
            info["reason"] = json!(reason);
        }
        entry.history.push((info, entry.current.clone()));
        self.feed.push(json!({
            "seq": seq, "memory_id": entry.current["memory_id"], "revision": revision,
            "kind": change, "scope": entry.current["scope"], "name": entry.current["name"],
            "at": TS
        }));
        let event_type = match change {
            "created" => "memory.saved",
            "deleted" => "memory.deleted",
            "restored" => "memory.restored",
            _ => "memory.updated",
        };
        Written {
            event_type,
            payload: json!({
                "memory_id": entry.current["memory_id"], "revision": revision,
                "scope": entry.current["scope"], "name": entry.current["name"],
                "type": entry.current["type"], "change_seq": seq, "actor": actor
            }),
        }
    }

    /// Creates an entry (no session event: another client wrote it).
    pub fn add(
        &mut self,
        name: &str,
        kind: &str,
        scope: &str,
        description: &str,
        body: &str,
    ) -> String {
        let id = self.id();
        self.entries.push(Entry {
            current: json!({
                "memory_id": id, "scope": {"kind": scope, "id": format!("{scope}_1")},
                "name": name, "type": kind, "description": description, "status": "active",
                "revision": 0, "change_seq": 0, "created_at": TS, "modified_at": TS,
                "origin": {"actor": "model"}, "body": body, "links": [], "claims": []
            }),
            history: Vec::new(),
        });
        let at = self.entries.len() - 1;
        self.revise(at, "created", "model", None);
        id
    }

    /// Prunes the change feed up to its head.
    pub fn prune(&mut self) {
        self.floor = self.head;
        self.feed.clear();
    }

    /// The current revision and body of `name`.
    pub fn current(&self, name: &str) -> Option<(u64, String, String)> {
        self.entries
            .iter()
            .find(|e| e.current["name"] == name)
            .map(|e| {
                (
                    e.current["revision"].as_u64().unwrap_or(0),
                    e.current["body"].as_str().unwrap_or_default().to_owned(),
                    e.current["status"].as_str().unwrap_or_default().to_owned(),
                )
            })
    }

    fn check_revision(&self, at: usize, params: &Value) -> Result<(), RpcError> {
        let current = self.entries[at].current["revision"].as_u64().unwrap_or(0);
        match params["expected_revision"].as_u64() {
            Some(expected) if expected != current => Err(conflict(
                "revision_conflict",
                json!({"current_revision": current}),
            )),
            _ => Ok(()),
        }
    }

    /// Answers one method; `Ok((result, event))`.
    pub fn handle(
        &mut self,
        method: &str,
        session: &str,
        params: &Value,
    ) -> Result<(Value, Option<Written>), RpcError> {
        let not_found = || RpcError::from_kind(ErrorKind::NotFound, "memory not found");
        match method {
            "instructions.resolve" => {
                let mut result = self.instructions.clone();
                result["session_id"] = json!(session);
                Ok((result, None))
            }
            "memory.list" => {
                let status = params["status"].as_str().unwrap_or("active");
                let items: Vec<Value> = self
                    .entries
                    .iter()
                    .filter(|e| status == "any" || e.current["status"] == status)
                    .map(|e| summary(&e.current))
                    .collect();
                Ok((json!({"items": items, "page": {}}), None))
            }
            "memory.get" => {
                let at = self.find(params).ok_or_else(not_found)?;
                let entry = &self.entries[at];
                let memory = match params["revision"].as_u64() {
                    Some(r) => entry
                        .history
                        .get(usize::try_from(r).unwrap().saturating_sub(1))
                        .map(|(_, m)| m.clone())
                        .ok_or_else(not_found)?,
                    None => entry.current.clone(),
                };
                Ok((json!({"memory": memory}), None))
            }
            "memory.revisions" => {
                let at = self.find(params).ok_or_else(not_found)?;
                let items: Vec<Value> = self.entries[at]
                    .history
                    .iter()
                    .map(|(i, _)| i.clone())
                    .collect();
                Ok((json!({"items": items}), None))
            }
            "memory.changes" => {
                let since = params["since"].as_u64().unwrap_or(0);
                if since < self.floor || since > self.head {
                    let (kind, reason) = if since < self.floor {
                        (ErrorKind::CursorExpired, "cursor_expired")
                    } else {
                        (ErrorKind::CursorInvalid, "cursor_invalid")
                    };
                    return Err(RpcError::from_kind(kind, "resync").with_details(json!({
                        "feed": "memory", "reason": reason, "requested_since": since,
                        "floor": self.floor, "head": self.head, "resync_from": self.head
                    })));
                }
                let changes: Vec<Value> = self
                    .feed
                    .iter()
                    .filter(|c| c["seq"].as_u64().unwrap() > since)
                    .cloned()
                    .collect();
                Ok((
                    json!({"changes": changes, "next_since": self.head, "head": self.head,
                           "has_more": false}),
                    None,
                ))
            }
            "memory.save" => {
                let name = params["name"].as_str().unwrap_or_default();
                let scope = params["scope"].as_str().unwrap_or("project");
                let clash: Vec<Value> = self
                    .entries
                    .iter()
                    .filter(|e| {
                        e.current["status"] == "active"
                            && e.current["scope"]["kind"] == scope
                            && e.current["name"] == name
                    })
                    .map(|e| {
                        json!({
                            "memory_id": e.current["memory_id"], "name": e.current["name"],
                            "scope": e.current["scope"], "type": e.current["type"],
                            "revision": e.current["revision"],
                            "description": e.current["description"]
                        })
                    })
                    .collect();
                if !clash.is_empty() {
                    return Err(conflict(
                        "already_exists",
                        json!({"near_duplicates": clash}),
                    ));
                }
                let id = self.id();
                self.entries.push(Entry {
                    current: json!({
                        "memory_id": id, "scope": {"kind": scope, "id": format!("{scope}_1")},
                        "name": name, "type": params["type"], "description": params["description"],
                        "status": "active", "revision": 0, "change_seq": 0, "created_at": TS,
                        "modified_at": TS, "origin": {"actor": "user"}, "body": params["body"],
                        "links": [], "claims": []
                    }),
                    history: Vec::new(),
                });
                let at = self.entries.len() - 1;
                let written = self.revise(at, "created", "user", None);
                Ok((json!({"memory": self.entries[at].current}), Some(written)))
            }
            "memory.update" => {
                let at = self.find(params).ok_or_else(not_found)?;
                self.check_revision(at, params)?;
                for field in ["description", "body"] {
                    if !params[field].is_null() {
                        self.entries[at].current[field] = params[field].clone();
                    }
                }
                let written = self.revise(at, "updated", "user", None);
                Ok((json!({"memory": self.entries[at].current}), Some(written)))
            }
            "memory.delete" => {
                let at = self.find(params).ok_or_else(not_found)?;
                self.check_revision(at, params)?;
                self.entries[at].current["status"] = json!("deleted");
                let reason = params["reason"].as_str().map(str::to_owned);
                let written = self.revise(at, "deleted", "user", reason.as_deref());
                Ok((json!({"memory": self.entries[at].current}), Some(written)))
            }
            "memory.restore" => {
                let at = self.find(params).ok_or_else(not_found)?;
                self.check_revision(at, params)?;
                let from = params["from_revision"].as_u64().unwrap_or(1);
                let old = self.entries[at]
                    .history
                    .get(usize::try_from(from).unwrap().saturating_sub(1))
                    .map(|(_, m)| m.clone())
                    .ok_or_else(not_found)?;
                for field in ["description", "body", "name"] {
                    self.entries[at].current[field] = old[field].clone();
                }
                self.entries[at].current["status"] = json!("active");
                let mut written = self.revise(at, "restored", "user", None);
                written.payload["from_revision"] = json!(from);
                Ok((json!({"memory": self.entries[at].current}), Some(written)))
            }
            other => Err(RpcError::method_not_found(other)),
        }
    }
}
