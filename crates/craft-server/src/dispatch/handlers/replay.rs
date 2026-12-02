//! `replay.*` handlers over `ReplayService` (PRD 04 section 11).
//!
//! The dispatcher has checked the access level and the negotiated capability
//! (`replay.create`, `replay.run`, `debug.inspect`). `replay.start` refuses a
//! replay that [may cause external side effects] without `confirm_side_effects`
//! (`-32028 replay_not_allowed`): provider re-execution (provider calls, cost,
//! data egress), tool re-execution and branches. Reads reconcile a running
//! replay first, so a finished run is reported as finished.
//!
//! [may cause external side effects]: craft_domain::entities::ReplayManifest::may_cause_external_side_effects

use craft_application::services::debug::TimelineSide;
use craft_application::services::{CreateReplay, ReplayService};
use craft_domain::ids::{CheckpointId, ExecutionId, ReplayId, SessionId};
use craft_domain::sequence::Sequence;
use craft_protocol::error::ErrorKind;
use craft_protocol::jsonrpc::RpcError;
use craft_protocol::methods::{
    ReplayCompareResult, ReplayManifestResult, ReplayTimelineResult, ReplayTimelineSide, Request,
    Response,
};
use serde_json::json;

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::debug as map;
use crate::mapping::execution::unwire;
use crate::mapping::{HandlerResult, dom};

/// Most divergences inlined in `replay.compare` (the rest via the timeline).
const MAX_INLINE_DIVERGENCES: u32 = 100;

fn replay_id(id: &craft_protocol::ids::ReplayId) -> HandlerResult<ReplayId> {
    dom(id.as_str(), "replay_id")
}

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let svc = &call.svc.replay;
    Ok(match request {
        Request::ReplayCreate(p) => {
            p.validate()?;
            let session_id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let source_execution_id: Option<ExecutionId> = p
                .source
                .execution_id
                .as_ref()
                .map(|e| dom(e.as_str(), "source.execution_id"))
                .transpose()?;
            let source_checkpoint_id: Option<CheckpointId> = p
                .source
                .checkpoint_id
                .as_ref()
                .map(|c| unwire(c.as_str(), "ckp", "source.checkpoint_id"))
                .transpose()?;
            let source_event_sequence = p
                .source
                .event_sequence
                .map(|s| {
                    Sequence::new(s).map_err(|_| {
                        crate::mapping::HandlerError::Rpc(crate::error_map::validation_error(
                            "source.event_sequence",
                            "must be >= 1",
                        ))
                    })
                })
                .transpose()?;
            let mode = map::mode_to_domain(p.mode)?;
            let configuration = map::config_to_domain(&p.config)?;
            let m = svc
                .create(
                    &call.principal,
                    CreateReplay {
                        session_id,
                        mode,
                        source_execution_id,
                        source_checkpoint_id,
                        source_event_sequence,
                        configuration,
                        label: p.label.clone(),
                    },
                )
                .await?;
            Response::ReplayCreate(ReplayManifestResult {
                replay: map::manifest(&m)?,
            })
        }
        Request::ReplayGet(p) => {
            let m = svc.get(&call.principal, &replay_id(&p.replay_id)?).await?;
            Response::ReplayGet(ReplayManifestResult {
                replay: map::manifest(&m)?,
            })
        }
        Request::ReplayStart(p) => {
            let id = replay_id(&p.replay_id)?;
            let current = svc.get(&call.principal, &id).await?;
            if ReplayService::requires_confirmation(&current) && !p.confirm_side_effects {
                return Err(RpcError::from_kind(
                    ErrorKind::ReplayNotAllowed,
                    "this replay may cause external side effects (provider calls or tool execution); resend with confirm_side_effects",
                )
                .with_details(json!({
                    "replay_id": p.replay_id,
                    "reason": "side_effects_not_confirmed",
                    "mode": map::manifest(&current)?.mode,
                }))
                .into());
            }
            if !svc.can_execute(current.mode) {
                return Err(not_implemented(
                    "replay.start",
                    "this server has no replay-capable runtime for the mode",
                )
                .into());
            }
            let m = svc
                .start(&call.principal, &id, p.confirm_side_effects)
                .await?;
            Response::ReplayStart(ReplayManifestResult {
                replay: map::manifest(&m)?,
            })
        }
        Request::ReplayCancel(p) => {
            let m = svc
                .cancel(
                    &call.principal,
                    &replay_id(&p.replay_id)?,
                    p.reason.as_deref(),
                )
                .await?;
            Response::ReplayCancel(ReplayManifestResult {
                replay: map::manifest(&m)?,
            })
        }
        Request::ReplayCompare(p) => {
            let baseline: Option<ExecutionId> = p
                .baseline_execution_id
                .as_ref()
                .map(|e| dom(e.as_str(), "baseline_execution_id"))
                .transpose()?;
            let settings = p.policy.as_ref().map(map::settings_to_domain);
            let report = svc
                .compare(
                    &call.principal,
                    &replay_id(&p.replay_id)?,
                    baseline,
                    settings,
                )
                .await?;
            let max = p
                .max_divergences
                .unwrap_or(MAX_INLINE_DIVERGENCES)
                .clamp(1, MAX_INLINE_DIVERGENCES) as usize;
            Response::ReplayCompare(ReplayCompareResult {
                comparison: map::comparison(&report, max)?,
            })
        }
        Request::ReplayTimeline(p) => {
            let side = match p.side.unwrap_or_default() {
                ReplayTimelineSide::Original => TimelineSide::Original,
                ReplayTimelineSide::Replayed => TimelineSide::Replayed,
                ReplayTimelineSide::Both | ReplayTimelineSide::Unknown => TimelineSide::Both,
            };
            let query = map::timeline_query(&p.filter, None, false, &p.page)?;
            let offset = match p.page.cursor.as_deref() {
                None => 0,
                Some(c) => c.parse::<usize>().map_err(|_| {
                    crate::mapping::HandlerError::Rpc(craft_protocol::events::cursor_invalid_error(
                        &craft_protocol::events::CursorInvalidDetails {
                            reason: "malformed replay timeline cursor".to_owned(),
                            head_sequence: None,
                        },
                    ))
                })?,
            };
            let page = svc
                .timeline(
                    &call.principal,
                    &replay_id(&p.replay_id)?,
                    side,
                    &craft_application::services::debug::TimelineQuery {
                        cursor: None,
                        ..query
                    },
                    p.only_divergent,
                    offset,
                    p.page.effective_limit() as usize,
                )
                .await?;
            Response::ReplayTimeline(ReplayTimelineResult {
                entries: page
                    .rows
                    .iter()
                    .map(map::timeline_row)
                    .collect::<HandlerResult<_>>()?,
                total_divergences: page.total_divergences,
                page: craft_protocol::pagination::PageInfo {
                    next_cursor: page.next_cursor,
                },
            })
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "not a replay method").into());
        }
    })
}
