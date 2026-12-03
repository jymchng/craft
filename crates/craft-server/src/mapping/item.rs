//! Domain to wire mapping for `item.*`, plus the offset pager used by lists
//! that the repositories cannot page natively.
//!
//! Item payloads are mapped variant by variant onto the typed protocol
//! payloads (`craft_protocol::dto::*Payload`); the wire `sequence` of an item
//! is its 1-based ordinal in the session (events carry event sequences).

use craft_domain::entities::{FileChangeKind as DFileChange, Item, ItemPayload as DPayload};
use craft_domain::state::{DelegationStatus, ItemStatus};
use craft_protocol::dto::{
    AgentDelegationPayload, AgentResultPayload, ApprovalRequestPayload, ApprovalResponsePayload,
    AssistantMessagePayload, AttachmentPayload, CommandExecutionPayload, CompactionRequestPayload,
    CompactionSummaryPayload, ErrorItemPayload, FileChangeKind, FileChangePayload, FileReadPayload,
    FileReferenceInfo, FileReferenceKind, ImageInputPayload, Item as WireItem,
    ItemKind as WireKind, ItemStatus as WireStatus, LineRange, RawRepresentation,
    ReasoningSummaryPayload, SearchHit, SearchResultPayload, StatusUpdatePayload, ToolCallPayload,
    ToolResultPayload, UserMessagePayload,
};
use craft_protocol::events::{CursorInvalidDetails, cursor_invalid_error};
use craft_protocol::ids::{
    ApprovalId, ArtifactId, DelegationId, ItemId, ProcessId, SessionId, ToolExecutionId, TurnId,
};
use craft_protocol::pagination::{PageInfo, PageRequest};
use serde_json::Value;

use super::common::{HandlerError, HandlerResult, enum_to_wire, wire};
use super::turn::error_kind_from_code;

fn to_value<T: serde::Serialize>(p: &T) -> HandlerResult<Value> {
    serde_json::to_value(p)
        .map_err(|e| HandlerError::Rpc(crate::error_map::internal_error(&e.to_string(), None)))
}

fn message_author(
    a: &craft_domain::entities::MessageAuthor,
) -> HandlerResult<craft_protocol::dto::MessageAuthor> {
    use craft_domain::entities::MessageAuthor as A;
    Ok(match a {
        A::User { user_id } => craft_protocol::dto::MessageAuthor {
            kind: "user".to_owned(),
            user_id: Some(wire(user_id)?),
            session_id: None,
            delegation_id: None,
        },
        A::Agent {
            session_id,
            delegation_id,
        } => craft_protocol::dto::MessageAuthor {
            kind: "agent".to_owned(),
            user_id: None,
            session_id: Some(wire::<SessionId>(session_id)?),
            delegation_id: delegation_id
                .as_ref()
                .map(wire::<DelegationId>)
                .transpose()?,
        },
        A::System => craft_protocol::dto::MessageAuthor {
            kind: "system".to_owned(),
            user_id: None,
            session_id: None,
            delegation_id: None,
        },
    })
}

fn status_to_wire(s: ItemStatus) -> WireStatus {
    match s {
        ItemStatus::Created => WireStatus::Pending,
        ItemStatus::InProgress => WireStatus::InProgress,
        ItemStatus::Completed | ItemStatus::Redacted => WireStatus::Completed,
        ItemStatus::Failed => WireStatus::Failed,
        ItemStatus::Cancelled | ItemStatus::Interrupted => WireStatus::Cancelled,
    }
}

/// Maps a domain item payload to its typed wire payload, serialized.
///
/// # Errors
///
/// An internal error when an identifier is not representable on the wire.
pub fn payload(p: &DPayload) -> HandlerResult<Value> {
    match p {
        DPayload::UserMessage(m) => to_value(&UserMessagePayload {
            text: m.text.clone(),
            artifact_ids: Vec::new(),
            author_id: match m.author {
                Some(craft_domain::entities::MessageAuthor::User { user_id }) => {
                    Some(wire(&user_id)?)
                }
                _ => None,
            },
            author: m.author.as_ref().map(message_author).transpose()?,
            file_references: m.file_references.iter().map(file_reference).collect(),
        }),
        DPayload::AssistantMessage(m) => to_value(&AssistantMessagePayload {
            text: m.content.text().to_owned(),
            model: m.model.as_ref().map(ToString::to_string),
        }),
        DPayload::ReasoningSummary(r) => to_value(&ReasoningSummaryPayload {
            summary: r.summary.text().to_owned(),
        }),
        DPayload::ToolCall(c) => to_value(&ToolCallPayload {
            tool_call_id: c.tool_execution_id.to_string(),
            tool_name: c.tool_id.to_string(),
            arguments: c.arguments.clone(),
            tool_execution_id: Some(wire::<ToolExecutionId>(&c.tool_execution_id)?),
        }),
        DPayload::ToolResult(r) => to_value(&ToolResultPayload {
            tool_call_id: r.tool_execution_id.to_string(),
            is_error: r.is_error,
            output: r.output.clone(),
            truncated: r.truncated,
            tool_execution_id: Some(wire::<ToolExecutionId>(&r.tool_execution_id)?),
        }),
        DPayload::CommandExecution(c) => to_value(&CommandExecutionPayload {
            command: c.command.clone(),
            arguments: c.args.clone(),
            working_directory: c.working_directory.clone(),
            exit_code: c.exit_code,
            output_excerpt: None,
            process_id: c.process_id.as_ref().map(wire::<ProcessId>).transpose()?,
        }),
        DPayload::FileRead(f) => to_value(&FileReadPayload {
            path: f.path.clone(),
            start_line: f.line_range.map(|(a, _)| u64::from(a)),
            end_line: f.line_range.map(|(_, b)| u64::from(b)),
        }),
        DPayload::FileChange(f) => {
            let (change, old_path) = match &f.change {
                DFileChange::Create => (FileChangeKind::Created, None),
                DFileChange::Modify => (FileChangeKind::Modified, None),
                DFileChange::Delete => (FileChangeKind::Deleted, None),
                DFileChange::Rename { from } => (FileChangeKind::Renamed, Some(from.clone())),
            };
            to_value(&FileChangePayload {
                path: f.path.clone(),
                old_path,
                change,
                diff: None,
                additions: 0,
                deletions: 0,
            })
        }
        DPayload::ApprovalRequest(a) => to_value(&ApprovalRequestPayload {
            approval_id: wire::<ApprovalId>(&a.approval_id)?,
            summary: "approval requested".to_owned(),
        }),
        DPayload::ApprovalResponse(a) => to_value(&ApprovalResponsePayload {
            approval_id: wire::<ApprovalId>(&a.approval_id)?,
            outcome: match a.decision {
                craft_domain::entities::DecisionKind::Approve => "approved",
                craft_domain::entities::DecisionKind::Reject => "rejected",
            }
            .to_owned(),
            decided_by: None,
        }),
        DPayload::AgentDelegation(d) => to_value(&AgentDelegationPayload {
            delegation_id: wire::<DelegationId>(&d.delegation_id)?,
            child_session_id: Some(wire::<SessionId>(&d.child_session_id)?),
            task: d.task_summary.clone(),
        }),
        DPayload::AgentResult(r) => to_value(&AgentResultPayload {
            delegation_id: wire::<DelegationId>(&r.delegation_id)?,
            child_session_id: Some(wire::<SessionId>(&r.child_session_id)?),
            success: r.status == DelegationStatus::Completed,
            summary: r.summary.clone(),
            status: enum_to_wire(&r.status).ok(),
            structured: r.structured.clone(),
            artifact_ids: r
                .artifact_ids
                .iter()
                .map(wire)
                .collect::<HandlerResult<Vec<_>>>()?,
        }),
        DPayload::SearchResult(s) => to_value(&SearchResultPayload {
            query: s.query.clone(),
            hits: s
                .hits
                .iter()
                .map(|h| SearchHit {
                    location: h.path.clone(),
                    line: h.line.map(u64::from),
                    snippet: Some(h.snippet.clone()),
                })
                .collect(),
        }),
        DPayload::ImageInput(i) => to_value(&ImageInputPayload {
            artifact_id: wire::<ArtifactId>(&i.artifact_id)?,
            media_type: i.media_type.clone(),
            alt_text: i.alt_text.clone(),
        }),
        DPayload::Attachment(a) => to_value(&AttachmentPayload {
            artifact_id: wire::<ArtifactId>(&a.artifact_id)?,
            file_name: a.name.clone(),
            media_type: Some(a.media_type.clone()),
            size_bytes: None,
        }),
        DPayload::Error(e) => to_value(&ErrorItemPayload {
            kind: error_kind_from_code(&e.error.code),
            message: crate::error_map::sanitize_message(&e.error.message),
        }),
        DPayload::StatusUpdate(s) => to_value(&StatusUpdatePayload {
            message: s.message.clone(),
            phase: s.phase.clone(),
        }),
        // Same JSON shape as `craft_protocol::dto::MessagePayload`.
        DPayload::Message(m) => to_value(m),
        DPayload::CompactionRequest(r) => to_value(&CompactionRequestPayload {
            instructions: r.instructions.clone(),
        }),
        DPayload::CompactionSummary(c) => to_value(&CompactionSummaryPayload {
            summary: c.summary.clone(),
            covers_from: c.covers_from.get(),
            covers_through: c.covers_through.get(),
            covered_items: c.covered_items,
            trigger: c.trigger.clone(),
            tokens_before: c.tokens_before,
            tokens_after: c.tokens_after,
            model: c.model.clone(),
        }),
    }
}

/// A file reference of a user message, without its content.
fn file_reference(r: &craft_domain::entities::FileReference) -> FileReferenceInfo {
    FileReferenceInfo {
        path: r.path.clone(),
        kind: match r.kind {
            craft_domain::entities::FileReferenceKind::File => FileReferenceKind::File,
            craft_domain::entities::FileReferenceKind::Directory => FileReferenceKind::Directory,
        },
        range: r.range.map(|x| LineRange {
            start_line: x.start_line,
            end_line: x.end_line,
        }),
        first_line: r.first_line,
        last_line: r.last_line,
        total: r.total,
        size_bytes: r.size_bytes,
        truncated: r.truncated,
        note: r.note.clone(),
    }
}

/// Maps an item to its DTO.
///
/// # Errors
///
/// An internal error when an identifier is not representable on the wire.
pub fn item(i: &Item) -> HandlerResult<WireItem> {
    let kind: String = enum_to_wire(&i.payload.kind())?;
    Ok(WireItem {
        schema_version: craft_protocol::dto::default_schema_version(),
        id: wire::<ItemId>(&i.id)?,
        session_id: wire::<SessionId>(&i.session_id)?,
        turn_id: Some(wire::<TurnId>(&i.turn_id)?),
        kind: WireKind::from_wire(&kind),
        status: status_to_wire(i.status),
        sequence: i.ordinal.get(),
        created_at: i.created_at,
        completed_at: i.completed_at,
        payload: payload(&i.payload)?,
        raw: Some(raw(i)?),
    })
}

/// The kind-independent fallback every item carries: a plain-text rendering
/// (the same one the transcript uses) for clients that cannot render the
/// item's kind or lack the capability for it. A redacted item renders as a
/// redaction marker.
fn raw(i: &Item) -> HandlerResult<RawRepresentation> {
    Ok(RawRepresentation {
        media_type: "text/plain".to_owned(),
        content: super::transcript::entry(i)?.display_text(),
    })
}

// ---- offset paging --------------------------------------------------------------------

const CURSOR_PREFIX: &str = "o:";

/// Pages an in-memory list with opaque `o:<offset>` cursors. A malformed
/// cursor or one beyond the end is `-32007 cursor_invalid`.
///
/// # Errors
///
/// `cursor_invalid` for an unusable cursor.
pub fn offset_page<T>(items: Vec<T>, page: &PageRequest) -> HandlerResult<(Vec<T>, PageInfo)> {
    let bad = |reason: &str| {
        HandlerError::Rpc(cursor_invalid_error(&CursorInvalidDetails {
            reason: reason.to_owned(),
            head_sequence: None,
        }))
    };
    let start = match &page.cursor {
        None => 0,
        Some(c) => c
            .strip_prefix(CURSOR_PREFIX)
            .and_then(|n| n.parse::<usize>().ok())
            .ok_or_else(|| bad("malformed page cursor"))?,
    };
    if start > items.len() {
        return Err(bad("page cursor is beyond the end of the list"));
    }
    let limit = page.effective_limit() as usize;
    let end = start.saturating_add(limit).min(items.len());
    let next = (end < items.len()).then(|| format!("{CURSOR_PREFIX}{end}"));
    let out: Vec<T> = items.into_iter().skip(start).take(end - start).collect();
    Ok((out, PageInfo { next_cursor: next }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_paging() {
        let req = |c: Option<&str>, l| PageRequest {
            cursor: c.map(str::to_owned),
            limit: Some(l),
        };
        let (a, info) = offset_page((0..5).collect(), &req(None, 2)).unwrap();
        assert_eq!(a, vec![0, 1]);
        let (b, info2) =
            offset_page((0..5).collect(), &req(info.next_cursor.as_deref(), 2)).unwrap();
        assert_eq!(b, vec![2, 3]);
        let (c, last) =
            offset_page((0..5).collect(), &req(info2.next_cursor.as_deref(), 2)).unwrap();
        assert_eq!(c, vec![4]);
        assert!(last.next_cursor.is_none());
        assert!(offset_page(vec![1], &req(Some("garbage"), 2)).is_err());
        assert!(offset_page(vec![1], &req(Some("o:9"), 2)).is_err());
    }
}
