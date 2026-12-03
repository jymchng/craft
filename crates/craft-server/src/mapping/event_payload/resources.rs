//! Per event type: the documented wire payload.
//!
//! Each family follows the same two-step shape:
//!
//! 1. the resource DTO: the stored record through the same mapping function
//!    the request handlers use (`item.get` and `item.completed` cannot
//!    disagree), or, when the record is gone, a DTO rebuilt from the event's
//!    own fields ([`from_json`] validates it against the wire type);
//! 2. the documented payload struct around it, serialized.
//!
//! Fallback values when the record is missing, by field:
//!
//! | Field | Value |
//! |---|---|
//! | identifiers, session | from the event |
//! | `status` / `state` | the one the event type implies |
//! | `created_at`, `started_at`, ... | the event's `occurred_at` |
//! | ordinals / sequences the event does not carry | `0` |
//! | texts the event does not carry | empty; names become `"unknown"` |
//!
//! Three payloads cannot be fully faithful and say so here:
//!
//! * `session.*` resource events of a session that no longer exists: only
//!   `session.created` and `session.deleted` carry enough to rebuild a DTO
//!   (the deleted one has the deleting user as `owner_id`, an empty title and
//!   status `archived`); the others are an error for that event.
//! * `permission.evaluated` without a tool execution: `tool_invocation_id`,
//!   `tool_execution_id` and `tool_name` are absent (never invented); the
//!   `category` says what was evaluated.
//! * `replay.*`: the manifest is the stored one (current state, like every
//!   other resource), with the status the event announces; only when the
//!   manifest is gone (deleted session data) is it rebuilt from the event
//!   alone. `replay.diverged` carries the structured divergence recorded with
//!   the event; events written before that field existed get index 0 and no
//!   sides.
//! * `monitor.ended`: the monitor is built from the event alone (the server
//!   reads no background-task record), so the facts only `monitor.started`
//!   carries take neutral values: empty `description` and `command`,
//!   `timeout_ms` `0`, `wake` `false`, no `filter`, `created_at` or
//!   `deadline_at`. Clients merge it into the monitor they know by
//!   `process_id` (from `monitor.started` or `monitor.list`).
//!
//! The other background-work events (`process.backgrounded`,
//! `monitor.started`, `monitor.output`) are self-contained: their payloads are
//! built from the event alone and are faithful.

use chrono::{DateTime, Utc};
use craft_domain::entities as d;
use craft_domain::events::payloads::OutputStream;
use craft_domain::events::{Event, EventPayload as P};
use craft_protocol::dto as w;
use craft_protocol::events as we;
use serde::Serialize;
use serde_json::{Value, json};

use super::super::common::{HandlerResult, enum_to_wire};
use super::super::execution::{agent_to_wire, artifact_ref, error_summary, rewire};
use super::super::{
    agent as agent_map, checkpoint as checkpoint_map, execution as execution_map,
    invocation as invocation_map, item as item_map, permission as permission_map,
    process as process_map, runtime as runtime_map, session as session_map,
    transcript as transcript_map, turn as turn_map,
};
use super::{Loaded, from_json, to_value, unmappable};

/// The serde name of a domain enum value (`"waiting_for_approval"`).
fn name<T: Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

fn chk(id: &impl std::fmt::Display) -> HandlerResult<String> {
    rewire::<craft_protocol::ids::CheckpointId>(id, "chk").map(|c| c.to_string())
}

fn tli(id: &impl std::fmt::Display) -> HandlerResult<String> {
    rewire::<craft_protocol::ids::ToolInvocationId>(id, "tli").map(|c| c.to_string())
}

fn msg(id: &impl std::fmt::Display) -> HandlerResult<String> {
    rewire::<craft_protocol::ids::MessageId>(id, "msg").map(|c| c.to_string())
}

fn log_stream(stream: OutputStream) -> &'static str {
    match stream {
        OutputStream::Stdout => "stdout",
        OutputStream::Stderr => "stderr",
        OutputStream::Log => "combined",
    }
}

struct Ctx<'a> {
    ev: &'a Event,
    l: &'a Loaded,
}

impl Ctx<'_> {
    fn at(&self) -> DateTime<Utc> {
        self.ev.envelope.timestamp
    }

    fn session_id(&self) -> String {
        self.ev.envelope.session_id.to_string()
    }

    // ---- session ---------------------------------------------------------

    fn session(&self, rebuilt: Option<Value>) -> HandlerResult<Value> {
        let session = match (&self.l.session, rebuilt) {
            (Some(s), _) => s.clone(),
            (None, Some(v)) => from_json::<w::Session>(v)?,
            (None, None) => {
                return Err(unmappable(
                    "the session of this event no longer exists and the event does not describe it",
                ));
            }
        };
        to_value(&we::SessionEventPayload { session })
    }

    fn attachment(
        &self,
        id: &craft_domain::ids::AttachmentId,
        client: &craft_domain::ids::ClientId,
        user: Option<&craft_domain::ids::UserId>,
        access: Value,
    ) -> HandlerResult<Value> {
        let attachment = match self.l.attachments.get(id) {
            Some(a) => session_map::attachment(a)?,
            None => from_json::<w::Attachment>(json!({
                "id": id.to_string(),
                "session_id": self.session_id(),
                "client_id": client.to_string(),
                "user_id": user.map(ToString::to_string),
                "access_level": access,
                "connected_at": self.at(),
                "last_seen_at": self.at(),
            }))?,
        };
        to_value(&we::SessionAttachmentPayload { attachment })
    }

    // ---- turn ------------------------------------------------------------

    fn turn(&self, status: &str, sequence: u64, extra: Value) -> HandlerResult<Value> {
        let id = self
            .ev
            .envelope
            .turn_id
            .ok_or_else(|| unmappable("turn event without a turn id"))?;
        let turn = match self.l.turns.get(&id) {
            Some(t) => turn_map::turn(t)?,
            None => {
                let mut v = json!({
                    "id": id.to_string(),
                    "session_id": self.session_id(),
                    "sequence": sequence,
                    "status": status,
                    "created_at": self.at(),
                });
                merge(&mut v, extra);
                from_json::<w::Turn>(v)?
            }
        };
        to_value(&we::TurnEventPayload { turn })
    }

    // ---- item / message --------------------------------------------------

    fn item_dto(
        &self,
        id: &craft_domain::ids::ItemId,
        status: &str,
        ordinal: u64,
        payload: Option<&d::ItemPayload>,
    ) -> HandlerResult<w::Item> {
        if let Some(row) = self.l.items.get(id) {
            return item_map::item(row);
        }
        let (kind, body) = match payload {
            Some(p) => (name(&p.kind()), item_map::payload(p)?),
            None => (json!("unknown"), json!({})),
        };
        from_json::<w::Item>(json!({
            "id": id.to_string(),
            "session_id": self.session_id(),
            "turn_id": self.ev.envelope.turn_id.map(|t| t.to_string()),
            "kind": kind,
            "status": status,
            "sequence": ordinal,
            "created_at": self.at(),
            "payload": body,
        }))
    }

    fn item(
        &self,
        id: &craft_domain::ids::ItemId,
        status: &str,
        ordinal: u64,
        payload: Option<&d::ItemPayload>,
    ) -> HandlerResult<Value> {
        let item = self.item_dto(id, status, ordinal, payload)?;
        to_value(&we::ItemEventPayload { item })
    }

    /// The transcript entry of a message event. `message.updated` is the
    /// durable "a newer snapshot of the streamed content is stored" notice:
    /// it carries the entry **without content** plus [`we::MessageSnapshotInfo`];
    /// clients that want the text fetch it (`item.get` / `transcript.entry`).
    fn message(
        &self,
        id: &craft_domain::ids::ItemId,
        state: &str,
        kind: Value,
        snapshot: Option<we::MessageSnapshotInfo>,
    ) -> HandlerResult<Value> {
        let mut entry = match self.l.items.get(id) {
            Some(row) => transcript_map::entry(row)?,
            None => from_json::<w::TranscriptEntry>(json!({
                "id": msg(id)?,
                "session_id": self.session_id(),
                "kind": kind,
                "state": state,
                "turn_id": self.ev.envelope.turn_id.map(|t| t.to_string()),
                "sequence": 0,
                "updated_sequence": 0,
                "item_id": id.to_string(),
                "created_at": self.at(),
            }))?,
        };
        if snapshot.is_some() {
            entry.content.clear();
            entry.fallback_text = None;
            entry.partial = true;
        }
        to_value(&we::MessageEventPayload { entry, snapshot })
    }

    // ---- runtime ---------------------------------------------------------

    fn runtime(&self, status: &str, extra: Value) -> HandlerResult<Value> {
        let id = self
            .ev
            .envelope
            .runtime_id
            .ok_or_else(|| unmappable("runtime event without a runtime id"))?;
        let runtime = match self.l.runtimes.get(&id) {
            Some(r) => runtime_map::runtime(r)?,
            None => {
                let mut v = json!({
                    "id": id.to_string(),
                    "session_id": self.session_id(),
                    "status": status,
                    "generation": self.ev.envelope.runtime_generation.map_or(0, |g| g.get()),
                    "recovery_state": "none",
                });
                merge(&mut v, extra);
                from_json::<w::Runtime>(v)?
            }
        };
        to_value(&we::RuntimeEventPayload { runtime })
    }

    // ---- tool ------------------------------------------------------------

    fn tool(
        &self,
        id: &craft_domain::ids::ToolExecutionId,
        tool_name: Option<String>,
        summary: Option<String>,
        error: Option<String>,
    ) -> HandlerResult<Value> {
        let tool_name = tool_name
            .or_else(|| self.l.tools.get(id).map(|t| t.tool_id.to_string()))
            .unwrap_or_else(|| "unknown".to_owned());
        let payload: we::ToolExecutionPayload = from_json(json!({
            "tool_execution_id": id.to_string(),
            "tool_name": tool_name,
            "summary": summary,
            "error": error.map(|e| crate::error_map::sanitize_message(&e)),
        }))?;
        to_value(&payload)
    }

    // ---- permission ------------------------------------------------------

    /// The stored approval, else the snapshot the event carries (events
    /// written since snapshots exist), else one rebuilt from the event.
    fn approval(
        &self,
        id: &craft_domain::ids::ApprovalId,
        snapshot: Option<&d::ApprovalRequest>,
        status: &str,
        extra: Value,
    ) -> HandlerResult<Value> {
        let approval = match self.l.approvals.get(id).or(snapshot) {
            Some(a) => permission_map::approval_request(a)?,
            None => {
                let mut v = json!({
                    "id": id.to_string(),
                    "session_id": self.session_id(),
                    "turn_id": self.ev.envelope.turn_id.map(|t| t.to_string()),
                    "runtime_id": self.ev.envelope.runtime_id.map(|r| r.to_string()),
                    "action_description": "",
                    "risk_level": "medium",
                    "status": status,
                    "created_at": self.at(),
                });
                merge(&mut v, extra);
                from_json::<w::ApprovalRequest>(v)?
            }
        };
        to_value(&we::PermissionEventPayload { approval })
    }

    // ---- agent -----------------------------------------------------------

    fn delegation(
        &self,
        row: Option<&d::AgentDelegation>,
        rebuilt: Value,
        message: Option<String>,
    ) -> HandlerResult<Value> {
        let delegation = match row {
            Some(x) => agent_map::delegation(x)?,
            None => from_json::<w::AgentDelegation>(rebuilt)?,
        };
        to_value(&we::AgentEventPayload {
            delegation,
            message,
        })
    }

    fn delegation_fallback(
        &self,
        id: String,
        child: Option<String>,
        agent: Option<&craft_domain::names::AgentId>,
        task: &str,
        status: &str,
    ) -> HandlerResult<Value> {
        Ok(json!({
            "id": id,
            "parent_session_id": self.session_id(),
            "child_session_id": child,
            "assigned_agent_id": agent.map(agent_to_wire).transpose()?.map(|a| a.to_string()),
            "task_description": task,
            "status": status,
            "created_at": self.at(),
        }))
    }

    // ---- process ---------------------------------------------------------

    fn process(
        &self,
        id: &craft_domain::ids::ProcessId,
        status: &str,
        extra: Value,
    ) -> HandlerResult<Value> {
        let process = match self.l.processes.get(id) {
            Some(p) => process_map::process(p)?,
            None => {
                let mut v = json!({
                    "id": id.to_string(),
                    "session_id": self.session_id(),
                    "runtime_id": self.ev.envelope.runtime_id.map(|r| r.to_string()),
                    "command": "",
                    "status": status,
                });
                merge(&mut v, extra);
                from_json::<w::Process>(v)?
            }
        };
        to_value(&we::ProcessEventPayload { process })
    }

    // ---- background work (WP5) -------------------------------------------

    /// `monitor.started` / `monitor.ended`: the monitor rebuilt from the event
    /// (`extra` holds what this event type knows) plus the end notice. The
    /// notice is redacted and bounded like every other free-text message.
    fn monitor(
        &self,
        id: &craft_domain::ids::ProcessId,
        extra: Value,
        message: Option<&str>,
    ) -> HandlerResult<Value> {
        let mut v = json!({
            "process_id": id.to_string(),
            "session_id": self.session_id(),
            "description": "",
            "command": "",
            "timeout_ms": 0,
            "wake": false,
            "events_delivered": 0,
        });
        merge(&mut v, extra);
        let monitor = from_json::<w::Monitor>(v)?;
        to_value(&we::MonitorEventPayload {
            monitor,
            message: message.map(crate::error_map::sanitize_message),
        })
    }

    // ---- execution -------------------------------------------------------

    fn execution(
        &self,
        id: &craft_domain::ids::ExecutionId,
        status: &str,
        extra: Value,
        related: Option<String>,
        reason: Option<String>,
    ) -> HandlerResult<Value> {
        let execution = match self.l.executions.get(id) {
            Some(e) => execution_map::execution(e)?,
            None => {
                let mut v = json!({
                    "id": id.to_string(),
                    "session_id": self.session_id(),
                    "kind": "initial",
                    "status": status,
                    "created_at": self.at(),
                });
                merge(&mut v, extra);
                from_json::<w::Execution>(v)?
            }
        };
        let mut out = to_value(&we::ExecutionEventPayload {
            execution,
            from: None,
            related_execution_id: None,
            reason,
        })?;
        if let Some(related) = related {
            merge(&mut out, json!({ "related_execution_id": related }));
            // Validate the identifier against the wire type.
            from_json::<we::ExecutionEventPayload>(out.clone())?;
        }
        Ok(out)
    }

    // ---- provider --------------------------------------------------------

    fn invocation(
        &self,
        id: &craft_domain::ids::ProviderInvocationId,
        status: &str,
        extra: Value,
    ) -> HandlerResult<Value> {
        let invocation = match self.l.invocations.get(id) {
            Some(i) => invocation_map::provider_invocation(i, false)?,
            None => {
                let mut v = json!({
                    "id": id.to_string(),
                    "session_id": self.session_id(),
                    "execution_id": self.ev.envelope.execution_id.map(|e| e.to_string()),
                    "turn_id": self.ev.envelope.turn_id.map(|t| t.to_string()),
                    "provider": "unknown",
                    "model": "unknown",
                    "status": status,
                    "started_at": self.at(),
                });
                merge(&mut v, extra);
                from_json::<w::ProviderInvocation>(v)?
            }
        };
        to_value(&we::ProviderInvocationEventPayload { invocation })
    }

    fn progress(
        &self,
        id: &craft_domain::ids::ProviderInvocationId,
        extra: Value,
    ) -> HandlerResult<Value> {
        let row = self.l.invocations.get(id);
        let mut v = json!({
            "invocation_id": id.to_string(),
            "provider": row.map_or_else(|| "unknown".to_owned(), |i| i.provider_id.to_string()),
            "model": row.map_or_else(|| "unknown".to_owned(), |i| i.model_id.to_string()),
            "attempt": row.map_or(1, |i| i.attempt),
        });
        merge(&mut v, extra);
        to_value(&from_json::<we::ProviderProgressPayload>(v)?)
    }

    // ---- worker / checkpoint / replay -----------------------------------

    fn worker(&self, v: Value) -> HandlerResult<Value> {
        to_value(&from_json::<we::WorkerEventPayload>(v)?)
    }

    fn checkpoint(
        &self,
        id: &craft_domain::ids::CheckpointId,
        sequence: u64,
        execution: Option<String>,
        content_hash: Option<&String>,
        restored_into: Option<String>,
    ) -> HandlerResult<Value> {
        let checkpoint = match self.l.checkpoints.get(id) {
            Some(c) => checkpoint_map::checkpoint(c)?,
            None => from_json::<w::Checkpoint>(json!({
                "id": chk(id)?,
                "session_id": self.session_id(),
                "execution_id": execution,
                "turn_id": self.ev.envelope.turn_id.map(|t| t.to_string()),
                "event_sequence": sequence,
                "trigger": "explicit",
                "payload_schema_version": 0,
                "content_hash": content_hash,
                "validity": "unverified",
                "created_at": self.at(),
            }))?,
        };
        let mut out = to_value(&we::CheckpointEventPayload {
            checkpoint,
            restored_into_execution_id: None,
        })?;
        if let Some(into) = restored_into {
            merge(&mut out, json!({ "restored_into_execution_id": into }));
            from_json::<we::CheckpointEventPayload>(out.clone())?;
        }
        Ok(out)
    }

    fn replay(
        &self,
        id: &craft_domain::ids::ReplayId,
        status: &str,
        extra: Value,
    ) -> HandlerResult<Value> {
        if let Some(m) = self.l.replays.get(id) {
            let mut replay = super::super::debug::manifest(m)?;
            if let Ok(s) = from_json::<w::ReplayStatus>(json!(status)) {
                // The status this event announces (a cancelled replay stays
                // `cancelled` on its failure event).
                if !(status == "failed" && replay.status == w::ReplayStatus::Cancelled) {
                    replay.status = s;
                }
            }
            return to_value(&we::ReplayEventPayload { replay });
        }
        let mut v = json!({
            "id": id.to_string(),
            "session_id": self.session_id(),
            "mode": "inspection",
            "status": status,
            "source": {},
            "config": {},
            "provider_calls_possible": false,
            "side_effects_possible": false,
            "created_at": self.at(),
        });
        merge(&mut v, extra);
        let replay = from_json::<w::ReplayManifest>(v)?;
        to_value(&we::ReplayEventPayload { replay })
    }

    // ---- sequenced stream chunks (logs written before ADR 0015) ----------

    fn offset(&self) -> u64 {
        self.l
            .offsets
            .get(&self.ev.sequence.get())
            .copied()
            .unwrap_or(0)
    }

    fn chunk(&self, stream: OutputStream, text: &str) -> Value {
        json!({
            "offset": self.offset(),
            "stream": log_stream(stream),
            "text": text,
            "timestamp": self.at(),
        })
    }
}

/// Shallow-merges the members of `extra` (an object) into `into`, skipping
/// nulls so that an absent fact never overwrites a default.
fn merge(into: &mut Value, extra: Value) {
    if let (Some(target), Value::Object(extra)) = (into.as_object_mut(), extra) {
        for (k, v) in extra {
            if !v.is_null() {
                target.insert(k, v);
            }
        }
    }
}

fn opt_str<T: ToString>(v: Option<&T>) -> Value {
    v.map_or(Value::Null, |x| Value::String(x.to_string()))
}

/// The documented wire payload of `ev`. Exhaustive over the domain catalog: a
/// new event type does not compile until it has a wire payload here.
#[allow(clippy::too_many_lines)]
pub(super) fn payload(ev: &Event, l: &Loaded) -> HandlerResult<Value> {
    let c = Ctx { ev, l };
    let env = &ev.envelope;
    match &env.payload {
        // ---- session -----------------------------------------------------
        P::SessionCreated(p) => c.session(Some(json!({
            "id": c.session_id(),
            "project_id": p.project_id.to_string(),
            "workspace_id": p.workspace_id.to_string(),
            "parent_session_id": opt_str(p.parent_session_id.as_ref()),
            "owner_id": p.owner_id.to_string(),
            "title": p.title,
            "status": "created",
            "execution_mode": name(&p.execution_mode),
            "created_at": c.at(),
            "updated_at": c.at(),
        }))),
        P::SessionDeleted(p) => c.session(Some(json!({
            "id": c.session_id(),
            "owner_id": p.deleted_by.to_string(),
            "title": "",
            "status": "archived",
            "execution_mode": "foreground",
            "created_at": c.at(),
            "updated_at": c.at(),
        }))),
        P::SessionUpdated(_) | P::SessionArchived(_) | P::SessionForked(_) => c.session(None),
        P::SessionStatusChanged(p) => to_value(&we::SessionStatusChangedPayload {
            from: Some(enum_to_wire(&p.from)?),
            to: enum_to_wire(&p.to)?,
            reason: p.reason.clone(),
        }),
        P::SessionExecutionModeChanged(p) => to_value(&we::ExecutionModeChangedPayload {
            from: Some(enum_to_wire(&p.from)?),
            to: enum_to_wire(&p.to)?,
        }),
        P::SessionPermissionModeChanged(p) => to_value(&we::PermissionModeChangedPayload {
            from: enum_to_wire(&p.from)?,
            to: enum_to_wire(&p.to)?,
            changed_by: p
                .changed_by
                .as_ref()
                .map(super::super::common::wire)
                .transpose()?,
            reason: p.reason.clone(),
        }),
        P::SessionAttached(p) => c.attachment(
            &p.attachment_id,
            &p.client_id,
            Some(&p.user_id),
            name(&p.access_level),
        ),
        P::SessionDetached(p) => {
            c.attachment(&p.attachment_id, &p.client_id, None, json!("observer"))
        }
        // ---- turn --------------------------------------------------------
        P::TurnCreated(p) => c.turn(
            "pending",
            p.ordinal.get(),
            json!({ "input_message_id": opt_str(p.input_item_id.as_ref()) }),
        ),
        P::TurnQueued(_) => c.turn("queued", 0, Value::Null),
        P::TurnStarted(_) => c.turn("running", 0, json!({ "started_at": c.at() })),
        P::TurnCompleted(p) => c.turn(
            "completed",
            0,
            json!({
                "completed_at": c.at(),
                "token_usage": {
                    "input_tokens": p.token_usage.input_tokens,
                    "output_tokens": p.token_usage.output_tokens,
                },
                "cost_usage": { "currency": "USD", "micros": p.cost_micro_usd },
            }),
        ),
        P::TurnFailed(p) => c.turn(
            "failed",
            0,
            json!({ "completed_at": c.at(), "error": to_value(&error_summary(&p.error))? }),
        ),
        P::TurnInterrupted(_) => c.turn("interrupted", 0, json!({ "completed_at": c.at() })),
        P::TurnCancelled(_) => c.turn("cancelled", 0, json!({ "completed_at": c.at() })),
        // ---- item --------------------------------------------------------
        P::ItemCreated(p) => c.item(&p.item_id, "pending", p.ordinal.get(), Some(&p.payload)),
        P::ItemStarted(p) => c.item(&p.item_id, "in_progress", 0, None),
        P::ItemUpdated(p) => c.item(&p.item_id, "in_progress", 0, Some(&p.payload)),
        P::ItemCompleted(p) => c.item(&p.item_id, "completed", 0, Some(&p.payload)),
        P::ItemFailed(p) => c.item(&p.item_id, "failed", 0, None),
        P::ItemCancelled(p) => c.item(&p.item_id, "cancelled", 0, None),
        P::ItemDelta(p) => to_value(&we::ItemDeltaPayload {
            item_id: super::super::common::wire(&p.item_id)?,
            field: "text".to_owned(),
            offset: c.offset(),
            delta: p.text.clone(),
        }),
        // ---- message -----------------------------------------------------
        P::MessageCreated(p) => c.message(&p.message_id, "created", name(&p.entry_kind), None),
        P::MessageUpdated(p) => c.message(
            &p.message_id,
            "streaming",
            json!("assistant_message"),
            Some(we::MessageSnapshotInfo {
                through_stream_seq: p.through_delta_index,
                text_bytes: p.chars,
            }),
        ),
        P::MessageFinalized(p) => {
            c.message(&p.message_id, "finalized", json!("assistant_message"), None)
        }
        P::MessageRedacted(p) => {
            c.message(&p.message_id, "redacted", json!("assistant_message"), None)
        }
        // ---- runtime -----------------------------------------------------
        P::RuntimeCreated(p) => c.runtime(
            "created",
            json!({
                "worker_id": opt_str(p.worker_id.as_ref()),
                "executor_id": opt_str(p.executor_id.as_ref()),
            }),
        ),
        P::RuntimeStarted(p) => c.runtime(
            "running",
            json!({ "worker_id": p.worker_id.to_string(), "started_at": c.at() }),
        ),
        P::RuntimeHeartbeat(p) => c.runtime(
            "running",
            json!({ "worker_id": p.worker_id.to_string(), "heartbeat_at": c.at() }),
        ),
        P::RuntimeStalled(p) => {
            c.runtime("stalled", json!({ "heartbeat_at": p.last_heartbeat_at }))
        }
        P::RuntimeRecovering(_) => {
            c.runtime("recovering", json!({ "recovery_state": "in_progress" }))
        }
        P::RuntimeRestarted(p) => c.runtime(
            "running",
            json!({
                "worker_id": p.worker_id.to_string(),
                "generation": p.new_generation.get(),
                "checkpoint_id": p.checkpoint_id.as_ref().map(chk).transpose()?,
                "recovery_state": "succeeded",
            }),
        ),
        P::RuntimeTerminated(_) => c.runtime("terminated", json!({ "terminated_at": c.at() })),
        P::RuntimeFailed(_) => c.runtime("failed", json!({ "terminated_at": c.at() })),
        // ---- tool --------------------------------------------------------
        P::ToolExecutionStarted(p) => c.tool(
            &p.tool_execution_id,
            Some(p.tool_id.to_string()),
            Some(p.input_summary.clone()).filter(|s| !s.is_empty()),
            None,
        ),
        P::ToolExecutionCompleted(p) => c.tool(
            &p.tool_execution_id,
            None,
            Some(format!(
                "completed in {} ms{}",
                p.duration_ms,
                if p.truncated {
                    " (output truncated)"
                } else {
                    ""
                }
            )),
            None,
        ),
        P::ToolExecutionFailed(p) => c.tool(
            &p.tool_execution_id,
            None,
            None,
            Some(p.error.message.clone()),
        ),
        P::ToolExecutionCancelled(p) => c.tool(&p.tool_execution_id, None, p.reason.clone(), None),
        P::ToolExecutionOutput(p) => {
            let payload: we::ToolOutputPayload = from_json(json!({
                "tool_execution_id": p.tool_execution_id.to_string(),
                "chunk": c.chunk(p.stream, &p.text),
            }))?;
            to_value(&payload)
        }
        // ---- permission --------------------------------------------------
        P::PermissionRequested(p) => c.approval(
            &p.approval_id,
            p.approval.as_deref(),
            "pending",
            json!({
                "tool_execution_id": opt_str(p.tool_execution_id.as_ref()),
                "requesting_agent": agent_to_wire(&p.requesting_agent)?.to_string(),
                "action_description": p.action_description,
                "risk_level": name(&p.risk_level),
                "requested_permissions": name(&p.requested_permissions),
                "request_payload_summary": p.request_payload_summary,
                "expires_at": p.expires_at,
            }),
        ),
        P::PermissionApproved(p) => c.approval(
            &p.approval_id,
            p.approval.as_deref(),
            "approved",
            Value::Null,
        ),
        P::PermissionRejected(p) => c.approval(
            &p.approval_id,
            p.approval.as_deref(),
            "rejected",
            Value::Null,
        ),
        P::PermissionExpired(p) => c.approval(
            &p.approval_id,
            p.approval.as_deref(),
            "expired",
            Value::Null,
        ),
        P::PermissionEvaluated(p) => {
            // An evaluation is not always tied to a tool execution; the
            // invocation id is then absent (never invented: it must resolve
            // with `tool_invocation.get`).
            let row = p.tool_execution_id.as_ref().and_then(|id| l.tools.get(id));
            let outcome = match p.decision {
                d::PolicyEffect::Allow => "allowed",
                d::PolicyEffect::Deny => "denied",
                d::PolicyEffect::Ask => "approval_required",
            };
            let payload: we::PermissionEvaluatedPayload = from_json(json!({
                "tool_invocation_id": p.tool_execution_id.as_ref().map(tli).transpose()?,
                "tool_execution_id": opt_str(p.tool_execution_id.as_ref()),
                "tool_name": row.map(|t| t.tool_id.to_string()),
                "category": name(&p.category),
                "requires_approval": p.requires_approval,
                "decision": {
                    "outcome": outcome,
                    "policy_id": opt_str(p.policy_id.as_ref()),
                    "risk": p.risk.as_ref().map(name),
                    "reason": p.reason,
                    "evaluated_at": c.at(),
                },
            }))?;
            to_value(&payload)
        }
        // ---- agent -------------------------------------------------------
        P::AgentSpawned(p) => {
            let row = p
                .child_session_id
                .as_ref()
                .and_then(|s| l.delegations_by_child.get(s));
            // No delegation record: the id is derived from the agent
            // execution, which is what identifies the spawn.
            let id = rewire::<craft_protocol::ids::DelegationId>(&p.agent_execution_id, "dlg")?;
            let rebuilt = c.delegation_fallback(
                id.to_string(),
                p.child_session_id.map(|s| s.to_string()),
                Some(&p.agent_id),
                "",
                "pending",
            )?;
            c.delegation(row, rebuilt, None)
        }
        P::AgentDelegated(p) => {
            let rebuilt = c.delegation_fallback(
                p.delegation_id.to_string(),
                Some(p.child_session_id.to_string()),
                Some(&p.assigned_agent_id),
                &p.task_summary,
                "pending",
            )?;
            c.delegation(l.delegations.get(&p.delegation_id), rebuilt, None)
        }
        P::AgentStarted(p) => {
            let row = p
                .delegation_id
                .as_ref()
                .and_then(|id| l.delegations.get(id));
            let id = match &p.delegation_id {
                Some(id) => id.to_string(),
                None => rewire::<craft_protocol::ids::DelegationId>(&p.agent_execution_id, "dlg")?
                    .to_string(),
            };
            let rebuilt = c.delegation_fallback(id, None, Some(&p.agent_id), "", "running")?;
            c.delegation(row, rebuilt, None)
        }
        P::AgentProgress(p) => {
            let rebuilt =
                c.delegation_fallback(p.delegation_id.to_string(), None, None, "", "running")?;
            c.delegation(
                l.delegations.get(&p.delegation_id),
                rebuilt,
                Some(p.message.clone()),
            )
        }
        P::AgentCompleted(p) => {
            let rebuilt = c.delegation_fallback(
                p.delegation_id.to_string(),
                Some(p.child_session_id.to_string()),
                None,
                "",
                "completed",
            )?;
            c.delegation(
                l.delegations.get(&p.delegation_id),
                rebuilt,
                Some(p.summary.clone()),
            )
        }
        P::AgentFailed(p) => {
            let rebuilt = c.delegation_fallback(
                p.delegation_id.to_string(),
                Some(p.child_session_id.to_string()),
                None,
                "",
                "failed",
            )?;
            c.delegation(
                l.delegations.get(&p.delegation_id),
                rebuilt,
                Some(crate::error_map::sanitize_message(&p.error.message)),
            )
        }
        // ---- process -----------------------------------------------------
        P::ProcessStarted(p) => c.process(
            &p.process_id,
            "running",
            json!({
                "command": p.command,
                "arguments": p.arguments,
                "working_directory": p.working_directory,
                "pid": p.pid,
                "started_at": c.at(),
            }),
        ),
        P::ProcessOutput(p) => {
            let payload: we::ProcessOutputPayload = from_json(json!({
                "process_id": p.process_id.to_string(),
                "chunk": c.chunk(p.stream, &p.text),
            }))?;
            to_value(&payload)
        }
        P::ProcessExited(p) => c.process(
            &p.process_id,
            "exited",
            json!({ "exit_code": p.exit_code, "ended_at": c.at() }),
        ),
        P::ProcessTerminated(p) => {
            c.process(&p.process_id, "terminated", json!({ "ended_at": c.at() }))
        }
        P::ProcessFailed(p) => c.process(&p.process_id, "failed", json!({ "ended_at": c.at() })),
        // ---- background work (WP5) ---------------------------------------
        // Texts (description, command, filter, output) were redacted and
        // bounded by the producer; like `process.output`, they are passed
        // through as untrusted data.
        P::ProcessBackgrounded(p) => {
            let payload: we::ProcessBackgroundedPayload = from_json(json!({
                "process_id": p.process_id.to_string(),
                "tool_execution_id": opt_str(p.tool_execution_id.as_ref()),
                "description": p.description,
                "promoted": p.promoted,
            }))?;
            to_value(&payload)
        }
        P::MonitorStarted(p) => {
            // An unrepresentable deadline (overflow) is left out rather than
            // invented; `timeout_ms` still carries the fact.
            let deadline = i64::try_from(p.timeout_ms)
                .ok()
                .and_then(chrono::TimeDelta::try_milliseconds)
                .and_then(|d| c.at().checked_add_signed(d));
            c.monitor(
                &p.process_id,
                json!({
                    "description": p.description,
                    "command": p.command,
                    "status": "running",
                    "timeout_ms": p.timeout_ms,
                    "deadline_at": deadline,
                    "filter": p.filter,
                    "wake": p.wake,
                    "created_at": c.at(),
                }),
                None,
            )
        }
        P::MonitorOutput(p) => to_value(&we::MonitorOutputPayload {
            process_id: super::super::common::wire(&p.process_id)?,
            batch_index: p.batch_index,
            line_count: p.line_count,
            truncated_lines: p.truncated_lines,
            text: p.text.clone(),
        }),
        P::MonitorEnded(p) => c.monitor(
            &p.process_id,
            json!({
                "status": p.reason.as_str(),
                "exit_code": p.exit_code,
                "events_delivered": p.events_delivered,
                "ended_at": c.at(),
            }),
            Some(&p.message),
        ),
        // ---- execution ---------------------------------------------------
        P::ExecutionCreated(p) => c.execution(
            &p.execution_id,
            "created",
            json!({
                "kind": name(&p.kind),
                "parent_execution_id": opt_str(p.parent_execution_id.as_ref()),
                "runtime_version": p.runtime_version,
            }),
            None,
            None,
        ),
        P::ExecutionStarted(p) => c.execution(
            &p.execution_id,
            "running",
            json!({ "started_at": c.at() }),
            None,
            None,
        ),
        P::ExecutionCompleted(p) => c.execution(
            &p.execution_id,
            "completed",
            json!({ "completed_at": c.at() }),
            None,
            None,
        ),
        P::ExecutionFailed(p) => c.execution(
            &p.execution_id,
            "failed",
            json!({ "completed_at": c.at(), "error": to_value(&error_summary(&p.error))? }),
            None,
            None,
        ),
        P::ExecutionInterrupted(p) => c.execution(
            &p.execution_id,
            "interrupted",
            json!({ "completed_at": c.at() }),
            None,
            p.reason.clone(),
        ),
        P::ExecutionRetried(p) => c.execution(
            &p.execution_id,
            "created",
            json!({ "kind": "retry" }),
            Some(p.previous_execution_id.to_string()),
            p.reason.clone(),
        ),
        P::ExecutionRecovered(p) => c.execution(
            &p.execution_id,
            "running",
            Value::Null,
            None,
            Some(if p.operations_requiring_intervention > 0 {
                "recovered_with_operations_requiring_intervention".to_owned()
            } else {
                "recovered".to_owned()
            }),
        ),
        P::ExecutionBranched(p) => c.execution(
            &p.execution_id,
            "created",
            json!({
                "kind": "branch",
                "branched_from_checkpoint_id":
                    p.source_checkpoint_id.as_ref().map(chk).transpose()?,
            }),
            Some(p.source_execution_id.to_string()),
            None,
        ),
        // ---- provider ----------------------------------------------------
        P::ProviderInvocationStarted(p) => c.invocation(
            &p.invocation_id,
            "in_progress",
            json!({
                "execution_id": p.execution_id.to_string(),
                "provider": p.provider_id.to_string(),
                "model": p.model_id.to_string(),
                "attempt": p.attempt,
                "root_invocation_id": opt_str(p.original_invocation_id.as_ref()),
            }),
        ),
        P::ProviderInvocationCompleted(p) => c.invocation(
            &p.invocation_id,
            "completed",
            json!({
                "completed_at": c.at(),
                "latency_ms": p.latency_ms,
                "time_to_first_token_ms": p.time_to_first_token_ms,
            }),
        ),
        P::ProviderInvocationFailed(p) => c.invocation(
            &p.invocation_id,
            "failed",
            json!({
                "completed_at": c.at(),
                "attempt": p.attempt,
                "http_status": p.http_status,
                "error": to_value(&error_summary(&p.error))?,
            }),
        ),
        P::ProviderInvocationCancelled(p) => c.invocation(
            &p.invocation_id,
            "cancelled",
            json!({ "completed_at": c.at() }),
        ),
        P::ProviderRequestPrepared(p) => c.progress(
            &p.invocation_id,
            json!({
                "request": p
                    .normalized_request
                    .as_ref()
                    .map(|a| artifact_ref(a, w::ArtifactSensitivity::Standard))
                    .transpose()?
                    .map(|a| to_value(&a))
                    .transpose()?,
            }),
        ),
        P::ProviderRequestSent(p) => c.progress(&p.invocation_id, Value::Null),
        P::ProviderFirstToken(p) => c.progress(
            &p.invocation_id,
            json!({ "time_to_first_token_ms": p.time_to_first_token_ms }),
        ),
        P::ProviderRetryScheduled(p) => {
            let payload: we::ProviderRetryScheduledPayload = from_json(json!({
                "invocation_id": p.failed_invocation_id.to_string(),
                "next_attempt": p.next_attempt,
                "backoff_ms": p.backoff_ms,
                "reason": name(&p.reason).as_str().unwrap_or("other"),
                "retry_policy": p.policy,
            }))?;
            to_value(&payload)
        }
        // ---- worker ------------------------------------------------------
        P::WorkerAssigned(p) => c.worker(json!({
            "worker_id": p.worker_id.to_string(),
            "runtime_id": p.runtime_id.to_string(),
            "execution_id": env.execution_id.map(|e| e.to_string()),
        })),
        P::WorkerLeaseAcquired(p) => c.worker(json!({
            "worker_id": p.worker_id.to_string(),
            "runtime_id": p.runtime_id.to_string(),
            "execution_id": env.execution_id.map(|e| e.to_string()),
            "lease": {
                "generation": p.generation.get(),
                "acquired_at": c.at(),
                "expires_at": p.expires_at,
            },
        })),
        P::WorkerLeaseRenewed(p) => c.worker(json!({
            "worker_id": p.worker_id.to_string(),
            "runtime_id": p.runtime_id.to_string(),
            "execution_id": env.execution_id.map(|e| e.to_string()),
            "lease": {
                "generation": p.generation.get(),
                "renewed_at": c.at(),
                "expires_at": p.expires_at,
            },
        })),
        P::WorkerLeaseExpired(p) => c.worker(json!({
            "worker_id": p.worker_id.to_string(),
            "runtime_id": p.runtime_id.to_string(),
            "execution_id": env.execution_id.map(|e| e.to_string()),
            "lease": { "generation": p.generation.get(), "expires_at": p.expires_at },
            "reason": "lease_expired",
        })),
        P::WorkerLost(p) => c.worker(json!({
            "worker_id": p.worker_id.to_string(),
            "runtime_id": opt_str(p.runtime_id.as_ref()),
            "execution_id": env.execution_id.map(|e| e.to_string()),
            "reason": p.reason.clone().unwrap_or_else(|| "worker_lost".to_owned()),
        })),
        P::WorkerRecovered(p) => c.worker(json!({
            "worker_id": p.worker_id.to_string(),
            "runtime_id": opt_str(p.runtime_id.as_ref()),
            "execution_id": env.execution_id.map(|e| e.to_string()),
        })),
        // ---- checkpoint --------------------------------------------------
        P::CheckpointCreated(p) => c.checkpoint(
            &p.checkpoint_id,
            p.event_sequence.get(),
            p.execution_id.map(|e| e.to_string()),
            p.content_hash.as_ref(),
            None,
        ),
        P::CheckpointRestored(p) => c.checkpoint(
            &p.checkpoint_id,
            p.event_sequence.get(),
            None,
            None,
            p.execution_id.map(|e| e.to_string()),
        ),
        // ---- replay ------------------------------------------------------
        P::ReplayCreated(p) => c.replay(
            &p.replay_id,
            "created",
            json!({
                "mode": name(&p.mode),
                "source": {
                    "execution_id": p.source_execution_id.to_string(),
                    "event_sequence": p.source_event_sequence.get(),
                },
                "side_effects_possible": p.may_cause_external_side_effects,
            }),
        ),
        P::ReplayStarted(p) => c.replay(
            &p.replay_id,
            "running",
            json!({
                "replay_execution_id": opt_str(p.target_execution_id.as_ref()),
                "started_at": c.at(),
            }),
        ),
        P::ReplayCompleted(p) => c.replay(
            &p.replay_id,
            "completed",
            json!({ "divergence_count": p.divergence_count, "completed_at": c.at() }),
        ),
        P::ReplayFailed(p) => c.replay(
            &p.replay_id,
            "failed",
            json!({ "completed_at": c.at(), "error": to_value(&error_summary(&p.error))? }),
        ),
        P::ReplayDiverged(p) if p.divergence.is_some() => {
            let d = p
                .divergence
                .as_deref()
                .map(super::super::debug::divergence)
                .transpose()?;
            let payload: we::ReplayDivergedPayload = from_json(json!({
                "replay_id": p.replay_id.to_string(),
                "divergence": d,
            }))?;
            to_value(&payload)
        }
        P::ReplayDiverged(p) => {
            let payload: we::ReplayDivergedPayload = from_json(json!({
                "replay_id": p.replay_id.to_string(),
                "divergence": {
                    "index": 0,
                    "kind": name(&p.kind),
                    "severity": "warning",
                    "description": p.description,
                },
            }))?;
            to_value(&payload)
        }
        // ---- checkpoints and rewind (ADR 0021): self-contained ------------
        P::SessionRewound(p) => to_value(p),
        P::FilesRestored(p) => to_value(p),
        P::SnapshotPruned(p) => to_value(p),
        // ---- messaging (WP11): self-contained ------------------------------
        P::MessageSent(p) => to_value(p),
        P::MessageDelivered(p) => to_value(p),
        P::MessageIdleWatchSubscribed(p) => to_value(p),
        P::MessageIdleWatchFired(p) => to_value(p),
        // ---- agentic memory (WP12): self-contained, metadata only ----------
        P::MemorySaved(p) | P::MemoryUpdated(p) | P::MemoryDeleted(p) | P::MemoryRestored(p) => {
            to_value(p)
        }
        P::MemoryLinked(p) => to_value(p),
        P::MemoryRecalled(p) => to_value(p),
        P::MemoryClaimFailed(p) => to_value(p),
        // ---- forward compatibility ---------------------------------------
        P::Unknown(raw) => Ok(raw.clone()),
    }
}
