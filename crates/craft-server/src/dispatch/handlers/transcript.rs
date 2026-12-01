//! `transcript.*` handlers over the transcript store.
//!
//! The store anchors on item *ordinals*; the wire anchors on sequences, so the
//! ordinal is used as the sequence (see [`crate::mapping::transcript`]).
//! Opaque cursors: `a<n>` continues after ordinal `n`, `b<n>` ends before it;
//! anything else is `-32007`. Unsupported selectors answer a validation error
//! instead of silently returning the wrong data: `agent_id` (items carry no
//! agent attribution) and `around_event_id` (no event to item lookup).
//! `kinds` filters the mapped page, so a filtered page can be short.

use craft_application::ports::{TranscriptAnchor, TranscriptFilter};
use craft_domain::authz::Operation;
use craft_domain::ids::{ItemId, SessionId};
use craft_domain::sequence::{Ordinal, Sequence};
use craft_protocol::events::{CursorInvalidDetails, cursor_invalid_error};
use craft_protocol::methods::{
    Request, Response, TranscriptAnchor as WireAnchor, TranscriptGetMessageResult,
    TranscriptGetParams, TranscriptGetResult,
};
use craft_protocol::pagination::{PageInfo, SortDirection};

use super::Call;
use crate::error_map::{not_implemented, validation_error};
use crate::mapping::execution::unwire;
use crate::mapping::transcript::entry;
use crate::mapping::{HandlerError, HandlerResult, dom};

/// Items fetched to serve a "from the beginning" page (the store has no
/// forward-from-start anchor).
const START_SCAN: u32 = 500;
const MAX_WINDOW: u32 = 500;

fn ordinal(n: u64) -> HandlerResult<Ordinal> {
    Ordinal::new(n).map_err(|e| HandlerError::Rpc(validation_error("sequence", &e.message)))
}

fn bad_cursor(reason: &str) -> HandlerError {
    HandlerError::Rpc(cursor_invalid_error(&CursorInvalidDetails {
        reason: reason.to_owned(),
        head_sequence: None,
    }))
}

enum Position {
    /// Everything after this ordinal (0 = from the beginning).
    After(u64),
    Before(u64),
    Latest,
    Around(ItemId),
}

fn position(p: &TranscriptGetParams) -> HandlerResult<(Position, Option<u64>)> {
    if let Some(c) = &p.page.cursor {
        if p.after_sequence.is_some()
            || p.from_sequence.is_some()
            || p.to_sequence.is_some()
            || p.latest
            || p.around_message_id.is_some()
            || p.around_event_id.is_some()
        {
            return Err(HandlerError::Rpc(validation_error(
                "cursor",
                "a cursor cannot be combined with an anchor",
            )));
        }
        let n = c.get(1..).and_then(|n| n.parse::<u64>().ok());
        return match (c.chars().next(), n) {
            (Some('a'), Some(n)) => Ok((Position::After(n), None)),
            (Some('b'), Some(n)) => Ok((Position::Before(n), None)),
            _ => Err(bad_cursor("malformed transcript cursor")),
        };
    }
    if p.around_event_id.is_some() {
        return Err(HandlerError::Rpc(validation_error(
            "around_event_id",
            "anchoring on an event is not supported yet; use around_message_id",
        )));
    }
    let anchor = p
        .anchor()
        .map_err(|e| HandlerError::Rpc(validation_error("anchor", &e.to_string())))?;
    Ok(match anchor {
        WireAnchor::Start => (Position::After(0), None),
        WireAnchor::After(n) => (Position::After(n), None),
        WireAnchor::Range { from, to } => (Position::After(from.saturating_sub(1)), to),
        WireAnchor::AroundMessage(id) => (
            Position::Around(unwire(id.as_str(), "itm", "around_message_id")?),
            None,
        ),
        WireAnchor::Latest => (Position::Latest, None),
        WireAnchor::AroundEvent(_) => {
            return Err(HandlerError::Rpc(validation_error(
                "around_event_id",
                "not supported yet",
            )));
        }
    })
}

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let store = &call.svc.ctx.ports.transcript;
    Ok(match request {
        Request::TranscriptGet(p) => {
            let sid: SessionId = dom(p.session_id.as_str(), "session_id")?;
            call.svc
                .ctx
                .authorize_session(&call.principal, &sid, Operation::Get)
                .await?;
            if p.agent_id.is_some() {
                return Err(validation_error(
                    "agent_id",
                    "per-agent transcripts are not supported yet: items carry no agent attribution",
                )
                .into());
            }
            let (pos, to) = position(&p)?;
            let window = p.window.or(p.page.limit).unwrap_or(25).clamp(1, MAX_WINDOW);
            let filter = TranscriptFilter {
                kinds: Vec::new(),
                execution_id: p
                    .execution_id
                    .as_ref()
                    .map(|e| dom(e.as_str(), "execution_id"))
                    .transpose()?,
                turn_id: p
                    .turn_id
                    .as_ref()
                    .map(|t| dom(t.as_str(), "turn_id"))
                    .transpose()?,
            };
            let mut page = match pos {
                Position::After(0) => {
                    let mut page = store
                        .page(
                            &sid,
                            TranscriptAnchor::Before(ordinal(u64::from(START_SCAN) + 1)?),
                            START_SCAN,
                            &filter,
                        )
                        .await?;
                    page.has_more_after = page.has_more_after || page.items.len() > window as usize;
                    page.items.truncate(window as usize);
                    page
                }
                Position::After(n) => {
                    store
                        .page(&sid, TranscriptAnchor::After(ordinal(n)?), window, &filter)
                        .await?
                }
                Position::Before(n) => {
                    store
                        .page(&sid, TranscriptAnchor::Before(ordinal(n)?), window, &filter)
                        .await?
                }
                Position::Latest => {
                    store
                        .page(&sid, TranscriptAnchor::Latest, window, &filter)
                        .await?
                }
                Position::Around(id) => {
                    store
                        .page(&sid, TranscriptAnchor::AroundItem(id), window, &filter)
                        .await?
                }
            };
            if let Some(to) = to {
                let before = page.items.len();
                page.items.retain(|i| i.ordinal.get() <= to);
                if page.items.len() < before {
                    page.has_more_after = false;
                }
            }
            let first = page.first_ordinal().map(Ordinal::get);
            let last = page.last_ordinal().map(Ordinal::get);
            let mut entries = Vec::with_capacity(page.items.len());
            for item in &page.items {
                let e = entry(item)?;
                if p.kinds.is_empty() || p.kinds.contains(&e.kind) {
                    entries.push(e);
                }
            }
            if matches!(p.order, Some(SortDirection::Desc)) {
                entries.reverse();
            }
            let head = call
                .svc
                .events
                .head(&call.principal, &sid)
                .await?
                .map_or(0, Sequence::get);
            Response::TranscriptGet(TranscriptGetResult {
                entries,
                head_event_sequence: head,
                has_more_before: page.has_more_before,
                has_more_after: page.has_more_after,
                prev_cursor: first
                    .filter(|_| page.has_more_before)
                    .map(|n| format!("b{n}")),
                page: PageInfo {
                    next_cursor: last
                        .filter(|_| page.has_more_after)
                        .map(|n| format!("a{n}")),
                },
            })
        }
        Request::TranscriptGetMessage(p) => {
            let sid: SessionId = dom(p.session_id.as_str(), "session_id")?;
            call.svc
                .ctx
                .authorize_session(&call.principal, &sid, Operation::Get)
                .await?;
            let id: ItemId = unwire(p.message_id.as_str(), "itm", "message_id")?;
            let item = call.svc.ctx.ports.items.get(&id).await?;
            if item.value.session_id != sid {
                return Err(
                    craft_application::services::ServiceError::not_found("message", id).into(),
                );
            }
            Response::TranscriptGetMessage(TranscriptGetMessageResult {
                entry: entry(&item.value)?,
            })
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "not a transcript method").into());
        }
    })
}
