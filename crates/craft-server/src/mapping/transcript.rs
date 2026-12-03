//! Domain to wire mapping for `transcript`.
//!
//! In the domain a transcript entry **is** an [`Item`](craft_domain::entities::Item)
//! (ADR 0010). The mapping, and what it loses:
//!
//! * `msg_<body>` is the item id with its prefix swapped; `item_id` carries the
//!   `itm_` form.
//! * `sequence` / `updated_sequence` are the item's **ordinal** (1-based
//!   position in the session), not an event sequence: items do not record the
//!   event that created them. Ordering is consistent, cross-referencing with
//!   `event.list` is not possible yet. `head_event_sequence` of the result is
//!   the real event head.
//! * `event_ids`, `links`, `agent_id`, `parent_agent` are empty: items carry no
//!   agent attribution or event links. `child_agent` / `handoff` are filled for
//!   delegation items.
//! * Redacted items have empty content and `state = redacted`; the redaction
//!   record (mode, time) is not loaded, so `redaction` is `None`.
//! * `reasoning_summary` has no wire kind and is reported as
//!   `assistant_message` (the summary is safe to show); command, file and
//!   search items are reported as `tool_call` / `tool_result` with structured
//!   content parts.

use craft_domain::entities::{self as d, ItemPayload};
use craft_domain::state::{DelegationStatus, ItemStatus};
use craft_protocol::dto as w;
use serde_json::json;

use super::common::{HandlerResult, wire};
use super::execution::{agent_to_wire, error_summary, rewire};

fn text_part(text: &str) -> w::ContentPart {
    w::ContentPart::text(text)
}

fn structured(kind: w::ContentKind, data: serde_json::Value, fallback: &str) -> w::ContentPart {
    w::ContentPart {
        kind,
        text: None,
        data: Some(data),
        artifact: None,
        fallback_text: Some(fallback.to_owned()),
    }
}

fn artifact_part(
    kind: w::ContentKind,
    id: &craft_domain::ids::ArtifactId,
    media_type: Option<&str>,
    name: Option<&str>,
    fallback: &str,
) -> HandlerResult<w::ContentPart> {
    let mut art = w::ArtifactRef::new(wire(id)?);
    art.media_type = media_type.map(str::to_owned);
    art.name = name.map(str::to_owned);
    Ok(w::ContentPart {
        kind,
        text: None,
        data: None,
        artifact: Some(art),
        fallback_text: Some(fallback.to_owned()),
    })
}

fn child_status(s: DelegationStatus) -> w::ExecutionStatus {
    match s {
        DelegationStatus::Pending => w::ExecutionStatus::Created,
        DelegationStatus::Running => w::ExecutionStatus::Running,
        DelegationStatus::Completed => w::ExecutionStatus::Completed,
        DelegationStatus::Failed => w::ExecutionStatus::Failed,
        DelegationStatus::Cancelled => w::ExecutionStatus::Interrupted,
        DelegationStatus::TimedOut => w::ExecutionStatus::Failed,
    }
}

fn state(s: ItemStatus) -> w::MessageState {
    match s {
        ItemStatus::Created => w::MessageState::Created,
        ItemStatus::InProgress => w::MessageState::Streaming,
        ItemStatus::Completed => w::MessageState::Finalized,
        ItemStatus::Failed => w::MessageState::Failed,
        ItemStatus::Cancelled | ItemStatus::Interrupted => w::MessageState::Interrupted,
        ItemStatus::Redacted => w::MessageState::Redacted,
    }
}

struct Shape {
    kind: w::TranscriptEntryKind,
    role: Option<w::MessageRole>,
    content: Vec<w::ContentPart>,
}

fn shape(p: &ItemPayload) -> HandlerResult<Shape> {
    use w::{ContentKind as C, MessageRole as R, TranscriptEntryKind as K};
    let s = |kind, role, content| Shape {
        kind,
        role,
        content,
    };
    Ok(match p {
        ItemPayload::UserMessage(m) => s(K::UserMessage, Some(R::User), vec![text_part(&m.text)]),
        ItemPayload::AssistantMessage(m) => s(
            K::AssistantMessage,
            Some(R::Assistant),
            vec![text_part(m.content.text())],
        ),
        ItemPayload::ReasoningSummary(r) => s(
            K::AssistantMessage,
            Some(R::Assistant),
            vec![text_part(r.summary.text())],
        ),
        ItemPayload::ToolCall(c) => s(
            K::ToolCall,
            Some(R::Tool),
            vec![structured(
                C::ToolCall,
                json!({"tool_execution_id": c.tool_execution_id.to_string(), "tool_id": c.tool_id.to_string(), "arguments": c.arguments}),
                &format!("[tool call: {}]", c.tool_id),
            )],
        ),
        ItemPayload::ToolResult(r) => {
            let mut part = w::ContentPart {
                kind: C::ToolResult,
                text: Some(r.output.clone()),
                data: Some(
                    json!({"tool_execution_id": r.tool_execution_id.to_string(), "is_error": r.is_error, "truncated": r.truncated}),
                ),
                artifact: None,
                fallback_text: None,
            };
            if let Some(a) = &r.artifact_id {
                part.artifact = Some(w::ArtifactRef::new(wire(a)?));
            }
            s(K::ToolResult, Some(R::Tool), vec![part])
        }
        ItemPayload::CommandExecution(c) => s(
            K::ToolCall,
            Some(R::Tool),
            vec![structured(
                C::Structured,
                json!({"command": c.command, "args": c.args, "working_directory": c.working_directory, "exit_code": c.exit_code, "process_id": c.process_id.map(|p| p.to_string())}),
                &format!("[command: {}]", c.command),
            )],
        ),
        ItemPayload::FileRead(f) => s(
            K::ToolResult,
            Some(R::Tool),
            vec![structured(
                C::Structured,
                json!({"path": f.path, "line_range": f.line_range}),
                &format!("[read {}]", f.path),
            )],
        ),
        ItemPayload::FileChange(f) => s(
            K::ToolResult,
            Some(R::Tool),
            vec![structured(
                C::Structured,
                json!({"path": f.path, "change": f.change, "diff_artifact_id": f.diff_artifact_id.map(|a| a.to_string())}),
                &format!("[change {}]", f.path),
            )],
        ),
        ItemPayload::SearchResult(r) => s(
            K::ToolResult,
            Some(R::Tool),
            vec![structured(
                C::Structured,
                json!({"query": r.query, "hits": r.hits, "truncated": r.truncated}),
                &format!("[search: {}]", r.query),
            )],
        ),
        ItemPayload::ApprovalRequest(a) => s(
            K::ApprovalRequest,
            None,
            vec![structured(
                C::Structured,
                json!({"approval_id": a.approval_id.to_string()}),
                "[approval requested]",
            )],
        ),
        ItemPayload::ApprovalResponse(a) => s(
            K::ApprovalResult,
            None,
            vec![structured(
                C::Structured,
                json!({"approval_id": a.approval_id.to_string(), "decision": a.decision}),
                "[approval decided]",
            )],
        ),
        ItemPayload::AgentDelegation(x) => {
            s(K::AgentHandoff, None, vec![text_part(&x.task_summary)])
        }
        ItemPayload::AgentResult(x) => s(K::SubagentActivity, None, vec![text_part(&x.summary)]),
        ItemPayload::ImageInput(i) => s(
            K::UserMessage,
            Some(R::User),
            vec![artifact_part(
                C::Image,
                &i.artifact_id,
                Some(&i.media_type),
                None,
                i.alt_text.as_deref().unwrap_or("[image]"),
            )?],
        ),
        ItemPayload::Attachment(a) => s(
            K::UserMessage,
            Some(R::User),
            vec![artifact_part(
                C::File,
                &a.artifact_id,
                Some(&a.media_type),
                Some(&a.name),
                &format!("[file: {}]", a.name),
            )?],
        ),
        ItemPayload::Error(e) => s(K::Error, Some(R::System), vec![text_part(&e.error.message)]),
        ItemPayload::StatusUpdate(u) => s(
            K::ExecutionStatus,
            Some(R::System),
            vec![text_part(&u.message)],
        ),
        // Never the user role: another session, an agent or the daemon wrote
        // it (WP11).
        ItemPayload::Message(m) => s(K::SessionMessage, None, vec![text_part(&m.body)]),
        ItemPayload::CompactionRequest(r) => s(
            K::ExecutionStatus,
            Some(R::System),
            vec![text_part(&match &r.instructions {
                Some(focus) => format!("Compaction requested: {focus}"),
                None => "Compaction requested.".to_owned(),
            })],
        ),
        ItemPayload::CompactionSummary(c) => s(
            K::ExecutionStatus,
            Some(R::System),
            vec![text_part(&format!(
                "Earlier conversation compacted (items {}-{}).",
                c.covers_from, c.covers_through
            ))],
        ),
    })
}

/// Wire transcript entry of an item.
pub(crate) fn entry(i: &d::Item) -> HandlerResult<w::TranscriptEntry> {
    let sh = shape(&i.payload)?;
    let redacted = i.status == ItemStatus::Redacted;
    let content = if redacted { Vec::new() } else { sh.content };
    let fallback_text = content.iter().find_map(|c| c.text.clone());
    let mut out = w::TranscriptEntry {
        schema_version: w::default_schema_version(),
        id: rewire(&i.id, "msg")?,
        session_id: wire(&i.session_id)?,
        kind: sh.kind,
        state: state(i.status),
        role: sh.role,
        execution_id: i.execution_id.as_ref().map(wire).transpose()?,
        turn_id: Some(wire(&i.turn_id)?),
        agent_id: None,
        parent_agent: None,
        child_agent: None,
        handoff: None,
        sequence: i.ordinal.get(),
        updated_sequence: i.ordinal.get(),
        content,
        fallback_text,
        partial: matches!(i.status, ItemStatus::Created | ItemStatus::InProgress),
        item_id: Some(wire(&i.id)?),
        event_ids: Vec::new(),
        links: Vec::new(),
        error: None,
        redaction: None,
        created_at: i.created_at,
        updated_at: i.completed_at,
        finalized_at: if i.status == ItemStatus::Completed {
            i.completed_at
        } else {
            None
        },
    };
    match &i.payload {
        ItemPayload::Error(e) if !redacted => out.error = Some(error_summary(&e.error)),
        ItemPayload::AgentDelegation(x) => {
            out.child_agent = Some(w::AgentRef {
                agent_id: agent_to_wire(&x.agent_id)?,
                session_id: Some(wire(&x.child_session_id)?),
                execution_id: None,
                name: None,
            });
            out.handoff = Some(w::HandoffInfo {
                delegation_id: Some(wire(&x.delegation_id)?),
                task: Some(x.task_summary.clone()).filter(|_| !redacted),
                ..w::HandoffInfo::default()
            });
        }
        ItemPayload::AgentResult(x) => {
            out.handoff = Some(w::HandoffInfo {
                delegation_id: Some(wire(&x.delegation_id)?),
                child_status: Some(child_status(x.status)),
                result_summary: Some(x.summary.clone()).filter(|_| !redacted),
                ..w::HandoffInfo::default()
            });
        }
        _ => {}
    }
    Ok(out)
}
