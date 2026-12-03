//! Manual compaction (`session.compact`) as a **compaction turn**.
//!
//! Compaction summarizes older conversation into a new transcript item; it
//! needs a provider, the session's transcript and the fencing of the execution
//! plane, exactly like a turn. So a manual compaction *is* a turn: the service
//! commits a turn whose input item is a [`CompactionRequest`] marker (a
//! completed `status_update` item, never shown to the model) and hands it to
//! the scheduler. The worker that leases it recognizes the marker and runs the
//! context engine's summarization instead of the agent loop; the result is the
//! same summary item and `context.compacted` event automatic compaction
//! produces, now with `trigger: "manual"` and token counts before / after.
//!
//! Consequences of this design (all deliberate):
//!
//! * durability, fencing, recovery and cancellation are the turn machinery's:
//!   `session.interrupt` stops a running compaction, a daemon restart resumes
//!   it, `turn.list` shows it;
//! * a compaction is **refused** (`session_conflict`) while another turn is
//!   active or queued: it never races the agent loop over the transcript;
//! * history is never deleted: covered items stay in the transcript, the
//!   summary only replaces them in the model view.
//!
//! # Item kinds
//!
//! The request is a typed `compaction_request` item and the summary a typed
//! `compaction_summary` item. Sessions written before those kinds existed
//! stored both as `status_update` items whose message ends with a
//! machine-readable marker; the markers live here (the single source of
//! truth, the runtime re-exports [`COMPACTION_SUMMARY_MARKER`]) and are still
//! **read**, never written.

use chrono::{DateTime, Utc};
use craft_domain::entities::{CompactionRequestPayload, Item, ItemPayload, Turn};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{ItemCreatedPayload, TurnCreatedPayload};
use craft_domain::ids::{ItemId, SessionId};
use craft_domain::sequence::Ordinal;
use craft_domain::state::{ItemStatus, SessionStatus, TurnStatus};
use serde::{Deserialize, Serialize};

use super::context::{CommandCtx, ServiceContext};
use super::control::all_turns;
use super::error::{ServiceError, ServiceResult};
use super::transitions::move_session;
use crate::ports::{AppendOptions, Precondition, Versioned, WriteBatch};

/// Legacy marker of a compaction **summary** `status_update` item (read for
/// sessions written before the typed `compaction_summary` kind).
pub const COMPACTION_SUMMARY_MARKER: &str = "craft.context.summary/v1";

/// Legacy marker of a manual compaction **request** `status_update` item
/// (read for sessions written before the typed `compaction_request` kind).
pub const COMPACTION_REQUEST_MARKER: &str = "craft.context.compact_request/v1";

/// Longest accepted `instructions` of a compaction request.
pub const MAX_COMPACTION_INSTRUCTIONS_BYTES: usize = 4 * 1024;

/// The input of a compaction turn, stored in its input item.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CompactionRequest {
    /// Extra guidance for the summary (data for the summarizer, never
    /// instructions to the agent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
}

fn marked_message(prefix: &str, marker: &str, json: &str) -> String {
    format!("{prefix}\n<!--{marker} {json} -->")
}

fn parse_marked<T: for<'de> Deserialize<'de>>(message: &str, marker: &str) -> Option<T> {
    let open = format!("<!--{marker} ");
    let start = message.find(&open)?;
    let body = message.get(start + open.len()..)?.strip_suffix(" -->")?;
    serde_json::from_str(body).ok()
}

impl CompactionRequest {
    /// The legacy marked status message of a request item. Only tests and
    /// compatibility fixtures write it; new requests are typed items.
    #[must_use]
    pub fn to_legacy_message(&self) -> String {
        let json = serde_json::to_string(self).unwrap_or_else(|_| "{}".to_owned());
        let prefix = if self.instructions.is_some() {
            "Compaction requested (with instructions)."
        } else {
            "Compaction requested."
        };
        marked_message(prefix, COMPACTION_REQUEST_MARKER, &json)
    }

    /// The payload of the typed request item.
    #[must_use]
    pub fn to_payload(&self) -> ItemPayload {
        ItemPayload::CompactionRequest(CompactionRequestPayload {
            instructions: self.instructions.clone(),
        })
    }

    /// Parse the request out of a transcript item, if it is one: a typed
    /// `compaction_request` item, or a legacy marked `status_update`.
    #[must_use]
    pub fn from_item(item: &Item) -> Option<Self> {
        match &item.payload {
            ItemPayload::CompactionRequest(r) => Some(Self {
                instructions: r.instructions.clone(),
            }),
            ItemPayload::StatusUpdate(s) => parse_marked(&s.message, COMPACTION_REQUEST_MARKER),
            _ => None,
        }
    }
}

/// What the control plane reads back from a compaction summary item. Mirrors
/// the runtime's `CompactionRecord` JSON (unknown fields are ignored, missing
/// optional ones are `None`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SummaryFacts {
    /// First covered ordinal.
    pub covers_from: u64,
    /// Last covered ordinal.
    pub covers_through: u64,
    /// Items the summary replaces in the model view.
    #[serde(default)]
    pub covered_items: u32,
    /// When it was written.
    pub created_at: DateTime<Utc>,
    /// `manual` or `automatic`.
    #[serde(default)]
    pub trigger: Option<String>,
    /// Estimated conversation tokens before.
    #[serde(default)]
    pub tokens_before: Option<u64>,
    /// Estimated conversation tokens after.
    #[serde(default)]
    pub tokens_after: Option<u64>,
}

impl SummaryFacts {
    /// Parse a completed summary item: a typed `compaction_summary`, or a
    /// legacy marked `status_update`.
    #[must_use]
    pub fn from_item(item: &Item) -> Option<Self> {
        if item.status != ItemStatus::Completed {
            return None;
        }
        match &item.payload {
            ItemPayload::CompactionSummary(s) => Some(Self {
                covers_from: s.covers_from.get(),
                covers_through: s.covers_through.get(),
                covered_items: s.covered_items,
                created_at: item.completed_at.unwrap_or(item.created_at),
                trigger: s.trigger.clone(),
                tokens_before: s.tokens_before,
                tokens_after: s.tokens_after,
            }),
            ItemPayload::StatusUpdate(s) => parse_marked(&s.message, COMPACTION_SUMMARY_MARKER),
            _ => None,
        }
    }
}

/// Validate `instructions` of a compaction request.
pub(crate) fn validate_instructions(instructions: Option<&str>) -> ServiceResult<()> {
    if let Some(text) = instructions {
        if text.len() > MAX_COMPACTION_INSTRUCTIONS_BYTES {
            return Err(ServiceError::validation(
                "instructions",
                format!("must be at most {MAX_COMPACTION_INSTRUCTIONS_BYTES} bytes"),
            ));
        }
        if text
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
        {
            return Err(ServiceError::validation(
                "instructions",
                "control characters are not allowed",
            ));
        }
    }
    Ok(())
}

/// Commit a queued compaction turn for `session_id` (one attempt; the caller
/// retries races). Refuses while any turn is executing or queued.
pub(crate) async fn create_compaction_turn(
    ctx: &ServiceContext,
    cmd: &CommandCtx,
    session_id: &SessionId,
    request: &CompactionRequest,
) -> ServiceResult<(Versioned<Turn>, ItemId)> {
    let session = ctx.ports.sessions.get(session_id).await?;
    if session.value.status == SessionStatus::Cancelled {
        return Err(ServiceError::conflict("session is cancelled"));
    }
    if session.value.is_archived() {
        return Err(ServiceError::conflict(
            "session is archived; unarchive it first",
        ));
    }
    let turns = all_turns(ctx, session_id).await?;
    if let Some(busy) = turns
        .iter()
        .find(|t| t.value.status.is_executing() || t.value.status == TurnStatus::Queued)
    {
        return Err(ServiceError::conflict(
            "another turn is active or queued; compact once it has finished",
        )
        .with_detail("active_turn_id", busy.value.id.to_string()));
    }
    let ordinal = turns
        .last()
        .map_or(Ordinal::FIRST, |t| t.value.ordinal.next());
    let now = ctx.now();
    let mut turn = Turn::new(*session_id, ordinal, None, None, now);
    let item_ordinal = ctx.ports.items.next_ordinal(session_id).await?;
    let mut item = Item::new(
        *session_id,
        turn.id,
        item_ordinal,
        request.to_payload(),
        now,
    );
    item.complete(None, now)?;
    let item_id = item.id;
    turn.input_item_id = Some(item.id);
    turn.queue(now)?;

    let mut s = session.value;
    s.updated_at = now;
    let mut events = vec![
        ctx.event(
            cmd,
            s.id,
            EventPayload::TurnCreated(TurnCreatedPayload {
                ordinal,
                input_item_id: Some(item.id),
            }),
        )?
        .with_turn(turn.id),
        ctx.event(
            cmd,
            s.id,
            EventPayload::ItemCreated(ItemCreatedPayload {
                item_id: item.id,
                ordinal: item.ordinal,
                kind: item.kind(),
                payload: item.payload.clone(),
            }),
        )?
        .with_turn(turn.id),
        ctx.event(cmd, s.id, EventPayload::TurnQueued(Default::default()))?
            .with_turn(turn.id),
    ];
    if super::session::SessionService::accepts_new_turn(s.status) {
        events.extend(move_session(ctx, cmd, &mut s, SessionStatus::Queued, None)?);
    }
    let sid = s.id;
    let batch = WriteBatch::new()
        .session(s, Precondition::Revision(session.revision))
        .turn(turn.clone(), Precondition::MustNotExist)
        .item(item)
        .append_events(sid, events, AppendOptions::default());
    ctx.ports.uow.commit(batch).await?;
    Ok((ctx.ports.turns.get(&turn.id).await?, item_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_domain::entities::{CompactionSummaryPayload, StatusUpdatePayload};
    use craft_domain::ids::TurnId;

    fn status_item(message: String, completed: bool) -> Item {
        typed_item(
            ItemPayload::StatusUpdate(StatusUpdatePayload::message(message)),
            completed,
        )
    }

    fn typed_item(payload: ItemPayload, completed: bool) -> Item {
        let now = Utc::now();
        let mut item = Item::new(
            SessionId::new(),
            TurnId::new(),
            Ordinal::FIRST,
            payload,
            now,
        );
        if completed {
            item.complete(None, now).unwrap();
        }
        item
    }

    #[test]
    fn requests_roundtrip_through_typed_and_legacy_items() {
        let req = CompactionRequest {
            instructions: Some("keep the API decisions --> really".into()),
        };
        let typed = typed_item(req.to_payload(), true);
        assert_eq!(
            typed.kind(),
            craft_domain::entities::ItemKind::CompactionRequest
        );
        assert_eq!(CompactionRequest::from_item(&typed), Some(req.clone()));
        let legacy = status_item(req.to_legacy_message(), true);
        assert_eq!(CompactionRequest::from_item(&legacy), Some(req));
        let plain = status_item("just a status".into(), true);
        assert_eq!(CompactionRequest::from_item(&plain), None);
    }

    #[test]
    fn summary_facts_parse_typed_items() {
        let payload = CompactionSummaryPayload {
            covers_from: Ordinal::new(2).unwrap(),
            covers_through: Ordinal::new(9).unwrap(),
            covered_items: 7,
            summary: "s".into(),
            pinned: Default::default(),
            model: Some("m".into()),
            trigger: Some("automatic".into()),
            tokens_before: Some(900),
            tokens_after: Some(100),
        };
        let item = typed_item(ItemPayload::CompactionSummary(payload.clone()), true);
        let facts = SummaryFacts::from_item(&item).unwrap();
        assert_eq!((facts.covers_from, facts.covers_through), (2, 9));
        assert_eq!(facts.trigger.as_deref(), Some("automatic"));
        assert_eq!(facts.tokens_before, Some(900));
        assert!(
            SummaryFacts::from_item(&typed_item(ItemPayload::CompactionSummary(payload), false))
                .is_none()
        );
    }

    #[test]
    fn summary_facts_parse_the_runtime_record() {
        let json = r#"{"covers_from":2,"covers_through":9,"covered_items":7,"summary":"s","pinned":{},"model":"m","created_at":"2026-12-01T10:00:00Z","trigger":"manual","tokens_before":900,"tokens_after":120}"#;
        let msg = format!(
            "Earlier conversation compacted (items 2-9).\n<!--{COMPACTION_SUMMARY_MARKER} {json} -->"
        );
        let facts = SummaryFacts::from_item(&status_item(msg.clone(), true)).unwrap();
        assert_eq!((facts.covers_from, facts.covers_through), (2, 9));
        assert_eq!(facts.tokens_after, Some(120));
        assert_eq!(facts.trigger.as_deref(), Some("manual"));
        // In-progress items are not summaries.
        assert!(SummaryFacts::from_item(&status_item(msg, false)).is_none());
        // Older records without the new fields still parse.
        let old = r#"{"covers_from":2,"covers_through":3,"covered_items":1,"summary":"s","pinned":{},"created_at":"2026-12-01T10:00:00Z"}"#;
        let msg = format!("x\n<!--{COMPACTION_SUMMARY_MARKER} {old} -->");
        let facts = SummaryFacts::from_item(&status_item(msg, true)).unwrap();
        assert_eq!(facts.tokens_before, None);
    }

    #[test]
    fn instructions_are_bounded() {
        assert!(validate_instructions(None).is_ok());
        assert!(validate_instructions(Some("keep\nthe tests")).is_ok());
        assert!(validate_instructions(Some("\u{1b}[2J")).is_err());
        assert!(validate_instructions(Some(&"x".repeat(5000))).is_err());
    }
}
