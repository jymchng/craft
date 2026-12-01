//! `provider_invocation.*` and `tool_invocation.*` handlers.
//!
//! The repositories list provider invocations and tool executions only by
//! execution or turn, so session-wide listings gather every record of the
//! session first (bounded by [`MAX_SCAN`] records) and page over that snapshot
//! with an `o<offset>` cursor. The snapshot is ordered by start time then id.
//! Neither entity records agent attribution for providers, so an `agent_id`
//! filter on `provider_invocation.list` selects nothing; for tools it compares
//! the stored agent name.
//!
//! Raw payload references and inline tool inputs are only returned to
//! principals holding `raw_payload.read` (see the mapping documentation).

use craft_application::ports::PageRequest as RepoPage;
use craft_domain::authz::Operation;
use craft_domain::entities::{ProviderInvocation, ToolExecution};
use craft_domain::ids::{ExecutionId, ProviderInvocationId, SessionId, ToolExecutionId, TurnId};
use craft_protocol::dto::{self as w};
use craft_protocol::methods::{
    ProviderInvocationGetResult, ProviderInvocationListResult, Request, Response,
    ToolInvocationGetResult, ToolInvocationListResult,
};

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::execution::{agent_to_domain, offset_page, rewire, unwire};
use crate::mapping::invocation as map;
use crate::mapping::{HandlerResult, dom, enum_to_wire, wire};

/// Upper bound on records gathered for one session-wide listing.
const MAX_SCAN: usize = 5000;
const SCAN_PAGE: u32 = 500;

async fn visible(call: &Call<'_>, sid: &SessionId) -> HandlerResult<()> {
    call.svc
        .ctx
        .authorize_session(&call.principal, sid, Operation::Get)
        .await?;
    Ok(())
}

async fn executions_of(call: &Call<'_>, sid: &SessionId) -> HandlerResult<Vec<ExecutionId>> {
    let mut out = Vec::new();
    let mut page = RepoPage::first(SCAN_PAGE);
    loop {
        let p = call
            .svc
            .ctx
            .ports
            .executions
            .list_by_session(sid, &page)
            .await?;
        out.extend(p.items.iter().map(|e| e.value.id));
        match p.next_cursor {
            Some(c) if out.len() < MAX_SCAN => page = RepoPage::after(c, SCAN_PAGE),
            _ => return Ok(out),
        }
    }
}

async fn provider_invocations(
    call: &Call<'_>,
    sid: &SessionId,
    execution: Option<ExecutionId>,
    turn: Option<TurnId>,
) -> HandlerResult<Vec<ProviderInvocation>> {
    let repo = &call.svc.ctx.ports.provider_invocations;
    let mut out = Vec::new();
    if let Some(t) = turn {
        out.extend(repo.list_by_turn(&t).await?);
    } else {
        let executions = match execution {
            Some(e) => vec![e],
            None => executions_of(call, sid).await?,
        };
        for e in executions {
            let mut page = RepoPage::first(SCAN_PAGE);
            loop {
                let p = repo.list_by_execution(&e, &page).await?;
                out.extend(p.items);
                match p.next_cursor {
                    Some(c) if out.len() < MAX_SCAN => page = RepoPage::after(c, SCAN_PAGE),
                    _ => break,
                }
            }
        }
    }
    out.retain(|i| i.session_id == *sid && execution.is_none_or(|e| i.execution_id == e));
    out.sort_by_key(|i| (i.started_at, i.id.to_string()));
    Ok(out)
}

async fn tool_executions(call: &Call<'_>, sid: &SessionId) -> HandlerResult<Vec<ToolExecution>> {
    let mut out = Vec::new();
    let mut page = RepoPage::first(SCAN_PAGE);
    let mut turns = Vec::new();
    loop {
        let p = call.svc.turns.list(&call.principal, sid, &page).await?;
        turns.extend(p.items.iter().map(|t| t.value.id));
        match p.next_cursor {
            Some(c) if turns.len() < MAX_SCAN => page = RepoPage::after(c, SCAN_PAGE),
            _ => break,
        }
    }
    for t in turns {
        out.extend(call.svc.ctx.ports.tool_executions.list_by_turn(&t).await?);
        if out.len() >= MAX_SCAN {
            break;
        }
    }
    // Tool executions are also reachable through the session's executions
    // (a record may carry an execution id but belong to no listed turn).
    for e in executions_of(call, sid).await? {
        let mut epage = RepoPage::first(SCAN_PAGE);
        loop {
            let p = call
                .svc
                .ctx
                .ports
                .tool_executions
                .list_by_execution(&e, &epage)
                .await?;
            out.extend(p.items);
            match p.next_cursor {
                Some(c) if out.len() < MAX_SCAN => epage = RepoPage::after(c, SCAN_PAGE),
                _ => break,
            }
        }
    }
    out.retain(|t| t.session_id == *sid);
    out.sort_by_key(|t| (t.requested_at, t.id.to_string()));
    out.dedup_by_key(|t| t.id);
    Ok(out)
}

async fn approval_refs(call: &Call<'_>, t: &ToolExecution) -> HandlerResult<Vec<w::ApprovalRef>> {
    let Some(id) = &t.approval_id else {
        return Ok(Vec::new());
    };
    let Ok(a) = call.svc.ctx.ports.approvals.get(id).await else {
        return Ok(Vec::new());
    };
    let last = a.decisions.last();
    Ok(vec![w::ApprovalRef {
        approval_id: wire(&a.id)?,
        status: enum_to_wire(&a.status)?,
        decision: last.map(|d| enum_to_wire(&d.decision)).transpose()?,
        decided_by: last.map(|d| wire(&d.decided_by)).transpose()?,
        decided_at: last.map(|d| d.decided_at),
    }])
}

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let raw = call.principal.can_read_raw_payload();
    Ok(match request {
        Request::ProviderInvocationList(p) => {
            let sid: SessionId = dom(p.session_id.as_str(), "session_id")?;
            visible(call, &sid).await?;
            let execution = p
                .execution_id
                .as_ref()
                .map(|e| dom(e.as_str(), "execution_id"))
                .transpose()?;
            let turn = p
                .turn_id
                .as_ref()
                .map(|t| dom(t.as_str(), "turn_id"))
                .transpose()?;
            let mut all = provider_invocations(call, &sid, execution, turn).await?;
            all.retain(|i| {
                p.agent_id.is_none()
                    && p.provider
                        .as_deref()
                        .is_none_or(|x| i.provider_id.to_string() == x)
                    && p.model
                        .as_deref()
                        .is_none_or(|x| i.model_id.to_string() == x)
                    && (p.statuses.is_empty()
                        || p.statuses.contains(&map::provider_status(i.status)))
                    && (!p.first_attempts_only || i.attempt == 1)
            });
            let (page, next) =
                offset_page(all, p.page.cursor.as_deref(), p.page.effective_limit())?;
            Response::ProviderInvocationList(ProviderInvocationListResult {
                items: page
                    .iter()
                    .map(|i| map::provider_invocation(i, raw))
                    .collect::<HandlerResult<Vec<_>>>()?,
                page: craft_protocol::pagination::PageInfo { next_cursor: next },
            })
        }
        Request::ProviderInvocationGet(p) => {
            let id: ProviderInvocationId = dom(p.invocation_id.as_str(), "invocation_id")?;
            let inv = call.svc.ctx.ports.provider_invocations.get(&id).await?;
            visible(call, &inv.session_id).await?;
            let chain = call
                .svc
                .ctx
                .ports
                .provider_invocations
                .attempt_chain(&id)
                .await?;
            Response::ProviderInvocationGet(ProviderInvocationGetResult {
                invocation: map::provider_invocation(&inv, raw)?,
                attempts: chain
                    .iter()
                    .filter(|a| a.session_id == inv.session_id)
                    .map(map::attempt)
                    .collect::<HandlerResult<Vec<_>>>()?,
            })
        }
        Request::ToolInvocationList(p) => {
            let sid: SessionId = dom(p.session_id.as_str(), "session_id")?;
            visible(call, &sid).await?;
            let execution: Option<ExecutionId> = p
                .execution_id
                .as_ref()
                .map(|e| dom(e.as_str(), "execution_id"))
                .transpose()?;
            let turn: Option<TurnId> = p
                .turn_id
                .as_ref()
                .map(|t| dom(t.as_str(), "turn_id"))
                .transpose()?;
            let agent = p.agent_id.as_ref().map(agent_to_domain).transpose()?;
            let parent: Option<ToolExecutionId> = p
                .parent_invocation_id
                .as_ref()
                .map(|i| unwire(i.as_str(), "tex", "parent_invocation_id"))
                .transpose()?;
            let side = p.side_effect_class.and_then(map::side_effect_to_domain);
            let mut all = tool_executions(call, &sid).await?;
            all.retain(|t| {
                turn.is_none_or(|x| t.turn_id == x)
                    && execution.is_none_or(|x| t.execution_id == Some(x))
                    && agent
                        .as_ref()
                        .is_none_or(|a| t.agent_id.as_ref() == Some(a))
                    && p.tool_name
                        .as_deref()
                        .is_none_or(|n| t.tool_id.to_string() == n)
                    && (p.statuses.is_empty() || p.statuses.contains(&map::tool_status(t.status)))
                    && p.side_effect_class
                        .is_none_or(|_| side == Some(t.side_effect_class))
                    && parent.is_none_or(|x| t.parent_invocation_id == Some(x))
            });
            let (page, next) =
                offset_page(all, p.page.cursor.as_deref(), p.page.effective_limit())?;
            let mut items = Vec::with_capacity(page.len());
            for t in &page {
                items.push(map::tool_invocation(t, raw, approval_refs(call, t).await?)?);
            }
            Response::ToolInvocationList(ToolInvocationListResult {
                items,
                page: craft_protocol::pagination::PageInfo { next_cursor: next },
            })
        }
        Request::ToolInvocationGet(p) => {
            let id: ToolExecutionId = unwire(p.invocation_id.as_str(), "tex", "invocation_id")?;
            let t = call.svc.ctx.ports.tool_executions.get(&id).await?;
            visible(call, &t.session_id).await?;
            let children = call
                .svc
                .ctx
                .ports
                .tool_executions
                .list_by_turn(&t.turn_id)
                .await?
                .iter()
                .filter(|c| c.parent_invocation_id == Some(id))
                .map(|c| rewire(&c.id, "tli"))
                .collect::<HandlerResult<Vec<_>>>()?;
            Response::ToolInvocationGet(ToolInvocationGetResult {
                invocation: map::tool_invocation(&t, raw, approval_refs(call, &t).await?)?,
                child_invocation_ids: children,
            })
        }
        other => {
            return Err(
                not_implemented(other.method().as_str(), "not an invocation method").into(),
            );
        }
    })
}
