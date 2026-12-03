//! `event.*` handlers: replay, query, acknowledgement and snapshots over the
//! durable per-session log.

use craft_application::services::{EventPage, ServiceError};
use craft_domain::ids::SessionId;
use craft_domain::sequence::Sequence;
use craft_protocol::events::{
    AckResult, CursorInvalidDetails, EventEnvelope, ReplayResult, cursor_invalid_error,
};
use craft_protocol::methods::{EventListResult, EventSnapshotResult, Request, Response};
use craft_protocol::pagination::{PageInfo, SortDirection};

use super::Call;
use crate::error_map::{not_implemented, validation_error};
use crate::mapping::event_api::{ReadFilter, read_filter, snapshot};
use crate::mapping::event_payload;
use crate::mapping::session as session_map;
use crate::mapping::{HandlerError, HandlerResult, dom};

const DEFAULT_REPLAY_LIMIT: u32 = 100;
const MAX_REPLAY_LIMIT: u32 = 500;
const CURSOR_PREFIX: &str = "s:";

fn sequence(n: u64, field: &str) -> HandlerResult<Option<Sequence>> {
    if n == 0 {
        return Ok(None);
    }
    Sequence::new(n)
        .map(Some)
        .map_err(|_| validation_error(field, "not a valid sequence").into())
}

/// Maps a page of stored events to wire envelopes, dropping the types the
/// caller excluded or its negotiated capabilities cannot use. Coverage stays
/// contiguous: the page's range is reported by the caller.
///
/// The type filter runs first, so withheld events cost no mapping and no
/// record read; the rest is mapped as one batch
/// ([`event_payload::envelopes`]).
async fn envelopes(
    call: &Call<'_>,
    page: &EventPage,
    filter: &ReadFilter,
) -> HandlerResult<Vec<EventEnvelope>> {
    let caps = call.conn.capabilities();
    let wanted = page.events.iter().filter(|ev| {
        let event_type = ev.envelope.event_type.as_str();
        caps.accepts_event_type(event_type) && !filter.exclude_types.iter().any(|x| x == event_type)
    });
    event_payload::envelopes_strict(&call.svc.ctx.ports, wanted).await
}

fn bad_cursor(reason: &str) -> HandlerError {
    HandlerError::Rpc(cursor_invalid_error(&CursorInvalidDetails {
        reason: reason.to_owned(),
        head_sequence: None,
    }))
}

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let events = &call.svc.events;
    let principal = &call.principal;
    Ok(match request {
        Request::EventReplay(p) => {
            let session: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let after = sequence(p.after_sequence, "after_sequence")?;
            let limit = p
                .limit
                .unwrap_or(DEFAULT_REPLAY_LIMIT)
                .clamp(1, MAX_REPLAY_LIMIT);
            let filter = read_filter(p.filter.as_ref())?;
            let page = events
                .read_range(principal, &session, after, limit, &filter.store)
                .await?;
            Response::EventReplay(ReplayResult {
                session_id: p.session_id,
                after_sequence: p.after_sequence,
                through_sequence: page.next_after.map_or(p.after_sequence, Sequence::get),
                events: envelopes(call, &page, &filter).await?,
                head_sequence: page.head.map_or(0, Sequence::get),
                has_more: page.has_more,
            })
        }
        Request::EventList(p) => {
            if p.order == Some(SortDirection::Desc) {
                return Err(ServiceError::unsupported(
                    "event.list returns oldest first; order=desc is not supported yet",
                )
                .into());
            }
            let session: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let after = match &p.page.cursor {
                None => None,
                Some(c) => {
                    let n = c
                        .strip_prefix(CURSOR_PREFIX)
                        .and_then(|n| n.parse::<u64>().ok())
                        .ok_or_else(|| bad_cursor("malformed event cursor"))?;
                    sequence(n, "cursor").map_err(|_| bad_cursor("malformed event cursor"))?
                }
            };
            let filter = read_filter(p.filter.as_ref())?;
            let page = events
                .read_range(
                    principal,
                    &session,
                    after,
                    p.page.effective_limit(),
                    &filter.store,
                )
                .await?;
            let mut wire_events = envelopes(call, &page, &filter).await?;
            wire_events.retain(|e| {
                p.since.is_none_or(|t| e.recorded_at() >= t)
                    && p.until.is_none_or(|t| e.recorded_at() < t)
            });
            let next = page
                .has_more
                .then(|| {
                    page.next_after
                        .map(|s| format!("{CURSOR_PREFIX}{}", s.get()))
                })
                .flatten();
            Response::EventList(EventListResult {
                events: wire_events,
                page: PageInfo { next_cursor: next },
            })
        }
        Request::EventAck(p) => {
            let session: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let Some(seq) = sequence(p.sequence, "sequence")? else {
                return Err(validation_error("sequence", "must be at least 1").into());
            };
            let client = principal.client_id.ok_or_else(|| {
                validation_error(
                    "client",
                    "send client.hello and session.attach before acknowledging events",
                )
            })?;
            let attachment = call
                .svc
                .ctx
                .ports
                .attachments
                .find_connected(&session, &client)
                .await?
                .ok_or_else(|| {
                    validation_error(
                        "session_id",
                        "this client is not attached: call session.attach first",
                    )
                })?;
            let (updated, _advanced) = call
                .svc
                .attachments
                .acknowledge(principal, &attachment.id, seq)
                .await?;
            Response::EventAck(AckResult {
                session_id: p.session_id,
                last_acknowledged_sequence: updated
                    .last_acknowledged_sequence
                    .map_or(p.sequence, Sequence::get),
            })
        }
        Request::EventSnapshot(p) => {
            let session: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let view = events.snapshot(principal, &session).await?;
            let stored = call.svc.sessions.get(principal, &session).await?;
            let connected = call
                .svc
                .ctx
                .ports
                .attachments
                .list_by_session(&session, true)
                .await?;
            let attachments = connected
                .iter()
                .map(session_map::attachment)
                .collect::<HandlerResult<Vec<_>>>()?;
            let mut session_dto =
                session_map::session(&stored, u32::try_from(connected.len()).unwrap_or(u32::MAX))?;
            session_map::apply_scratch(
                &mut session_dto,
                &stored.value.id,
                call.svc.ctx.scratch.as_ref(),
            );
            Response::EventSnapshot(EventSnapshotResult {
                snapshot: snapshot(&view, session_dto, attachments, p.max_turns, p.max_items)?,
            })
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "not an event method").into());
        }
    })
}
