//! `session.*` handlers.
//!
//! `session.subscribe` / `session.unsubscribe` are served by the subscription
//! bridge ([`crate::connection::subscriptions`]); everything else maps onto
//! `SessionService` and `AttachmentService`.

use std::collections::HashMap;

use craft_application::ports::{PageRequest as RepoPage, Revision, Versioned};
use craft_application::services::{AttachRequest, ErrorKind, ServiceError, StopOutcome};
use craft_domain::authz::AccessLevel;
use craft_domain::entities::{Runtime, Session};
use craft_domain::ids::{AttachmentId, SessionId, TurnId};
use craft_domain::state::TurnStatus;
use craft_protocol::dto::{SessionSummary, SessionTreeNode};
use craft_protocol::methods::{
    DeleteResult, Request, Response, SessionAttachResult, SessionCancelResult, SessionDetachResult,
    SessionForkResult, SessionInterruptResult, SessionListResult, SessionResult,
    SessionResumeResult, SessionTerminateResult, SessionTreeResult,
};

use super::Call;
use crate::connection::subscriptions;
use crate::error_map::{not_implemented, validation_error};
use crate::mapping::session as map;
use crate::mapping::{HandlerResult, dom, enum_to_domain, page_info, wire};

async fn attached(call: &Call<'_>, id: &SessionId) -> HandlerResult<u32> {
    let list = call
        .svc
        .ctx
        .ports
        .attachments
        .list_by_session(id, true)
        .await?;
    Ok(u32::try_from(list.len()).unwrap_or(u32::MAX))
}

async fn dto_of(
    call: &Call<'_>,
    v: &Versioned<Session>,
) -> HandlerResult<craft_protocol::dto::Session> {
    let n = attached(call, &v.value.id).await?;
    let mut dto = map::session(v, n)?;
    map::apply_scratch(&mut dto, &v.value.id, call.svc.ctx.scratch.as_ref());
    Ok(dto)
}

async fn runtime_of(
    call: &Call<'_>,
    id: &SessionId,
) -> HandlerResult<Option<craft_protocol::dto::Runtime>> {
    let rt: Option<Runtime> = call.svc.ctx.ports.runtimes.current_for_session(id).await?;
    rt.as_ref().map(map::runtime).transpose()
}

async fn all_turns(
    call: &Call<'_>,
    id: &SessionId,
) -> HandlerResult<Vec<Versioned<craft_domain::entities::Turn>>> {
    let mut out = Vec::new();
    let mut page = RepoPage::first(500);
    loop {
        let p = call.svc.turns.list(&call.principal, id, &page).await?;
        out.extend(p.items);
        match p.next_cursor {
            Some(c) => page = RepoPage::after(c, 500),
            None => return Ok(out),
        }
    }
}

fn require_confirm(confirm: bool, what: &str) -> HandlerResult<()> {
    if confirm {
        Ok(())
    } else {
        Err(validation_error("confirm", &format!("{what} requires confirm: true")).into())
    }
}

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let sessions = &call.svc.sessions;
    let principal = &call.principal;
    Ok(match request {
        Request::SessionSubscribe(p) => return subscriptions::subscribe(call, p).await,
        Request::SessionUnsubscribe(p) => return Ok(subscriptions::unsubscribe(call, &p)),
        Request::SessionCreate(p) => {
            let created = sessions.create(principal, map::create(&p)?).await?;
            Response::SessionCreate(SessionResult {
                session: dto_of(call, &created).await?,
            })
        }
        Request::SessionGet(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let s = sessions.get(principal, &id).await?;
            let mut session = dto_of(call, &s).await?;
            let overview = call
                .svc
                .overview
                .annotate(principal, std::slice::from_ref(&s.value))
                .await?;
            map::apply_overview(&mut session, overview.get(&id))?;
            Response::SessionGet(SessionResult { session })
        }
        Request::SessionList(p) => {
            let page = sessions.list(principal, map::query(&p)?).await?;
            let values: Vec<Session> = page.items.iter().map(|v| v.value.clone()).collect();
            // One batched read for attention, activity and usage of the page.
            let overview = call.svc.overview.annotate(principal, &values).await?;
            let mut items = Vec::with_capacity(page.items.len());
            for v in &page.items {
                let mut dto = dto_of(call, v).await?;
                map::apply_overview(&mut dto, overview.get(&v.value.id))?;
                items.push(dto);
            }
            Response::SessionList(SessionListResult {
                items,
                page: page_info(&page),
            })
        }
        Request::SessionUpdate(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let patch = map::patch(&p)?;
            if let Some(expected) = p.expected_revision {
                let current = sessions.get(principal, &id).await?.revision;
                if current != Revision::from_raw(expected) {
                    return Err(ServiceError::conflict(format!(
                        "session changed: expected revision {expected}, found {}",
                        current.get()
                    ))
                    .with_detail("current_revision", current.get())
                    .into());
                }
            }
            if let Some(next) = &patch.config {
                let current = sessions.get(principal, &id).await?;
                call.svc
                    .controls
                    .check_config_change(&current.value.config, next)
                    .await?;
            }
            let updated = sessions.update(principal, &id, patch).await?;
            Response::SessionUpdate(SessionResult {
                session: dto_of(call, &updated).await?,
            })
        }
        Request::SessionArchive(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let s = sessions.archive(principal, &id).await?;
            Response::SessionArchive(SessionResult {
                session: dto_of(call, &s).await?,
            })
        }
        Request::SessionUnarchive(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let s = sessions.unarchive(principal, &id).await?;
            Response::SessionUnarchive(SessionResult {
                session: dto_of(call, &s).await?,
            })
        }
        Request::SessionDelete(p) => {
            require_confirm(p.confirm, "deleting a session")?;
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let deleted = match sessions.delete(principal, &id, true).await {
                Ok(()) => true,
                Err(e) if e.kind() == ErrorKind::NotFound => false,
                Err(e) => return Err(e.into()),
            };
            Response::SessionDelete(DeleteResult { deleted })
        }
        Request::SessionFork(p) => {
            let source: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let forked = sessions.fork(principal, &source, map::fork(&p)?).await?;
            Response::SessionFork(SessionForkResult {
                session: dto_of(call, &forked).await?,
                source_session_id: p.session_id,
            })
        }
        Request::SessionClone(p) => {
            if p.include_history {
                return Err(ServiceError::unsupported(
                    "include_history is not supported by session.clone yet; use session.fork",
                )
                .into());
            }
            if map::optional_config(&p.configuration)?.is_some() {
                return Err(ServiceError::unsupported(
                    "session.clone keeps the source configuration; update it afterwards",
                )
                .into());
            }
            let source: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let cloned = sessions.clone_session(principal, &source, p.title).await?;
            Response::SessionClone(SessionResult {
                session: dto_of(call, &cloned).await?,
            })
        }
        Request::SessionAttach(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let client = principal.client_id.ok_or_else(|| {
                validation_error("client", "send client.hello before attaching to a session")
            })?;
            let level: Option<AccessLevel> = p
                .access_level
                .map(|l| enum_to_domain(&l, "access_level"))
                .transpose()?;
            let attached_to = call
                .svc
                .attachments
                .attach(
                    principal,
                    AttachRequest {
                        session_id: id,
                        client_id: client,
                        requested_access: level,
                        resume_from: None,
                    },
                )
                .await?;
            call.shared
                .registry
                .note_attached(call.conn.id(), p.session_id.as_str());
            let session = sessions.get(principal, &id).await?;
            let head = call.svc.events.head(principal, &id).await?;
            Response::SessionAttach(SessionAttachResult {
                attachment: map::attachment(&attached_to.attachment)?,
                session: dto_of(call, &session).await?,
                head_sequence: head.map_or(0, craft_domain::sequence::Sequence::get),
            })
        }
        Request::SessionDetach(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let attachment: Option<AttachmentId> = match &p.attachment_id {
                Some(a) => Some(dom(a.as_str(), "attachment_id")?),
                None => match principal.client_id {
                    Some(client) => call
                        .svc
                        .ctx
                        .ports
                        .attachments
                        .find_connected(&id, &client)
                        .await?
                        .map(|a| a.id),
                    None => None,
                },
            };
            let detached = match attachment {
                Some(a) => call.svc.attachments.detach(principal, &a, None).await?,
                None => false,
            };
            call.shared
                .registry
                .note_detached(call.conn.id(), p.session_id.as_str());
            Response::SessionDetach(SessionDetachResult { detached })
        }
        Request::SessionResume(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            sessions.resume(principal, &id).await?;
            let s = sessions.get(principal, &id).await?;
            Response::SessionResume(SessionResumeResult {
                session: dto_of(call, &s).await?,
                runtime: runtime_of(call, &id).await?,
            })
        }
        Request::SessionInterrupt(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let before = sessions.get(principal, &id).await?;
            let outcome = sessions
                .interrupt(principal, &id, p.reason.as_deref())
                .await?;
            let after = sessions.get(principal, &id).await?;
            let interrupted = match outcome {
                StopOutcome::NothingToDo => None,
                _ => before
                    .value
                    .current_turn_id
                    .as_ref()
                    .map(wire)
                    .transpose()?,
            };
            Response::SessionInterrupt(SessionInterruptResult {
                session: dto_of(call, &after).await?,
                interrupted_turn_id: interrupted,
            })
        }
        Request::SessionCancel(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let before = all_turns(call, &id).await?;
            let pending: Vec<TurnId> = before
                .iter()
                .filter(|t| !is_terminal(t.value.status))
                .map(|t| t.value.id)
                .collect();
            if p.turn_ids.is_empty() {
                sessions.cancel(principal, &id, p.reason.as_deref()).await?;
            } else {
                for t in &p.turn_ids {
                    let tid: TurnId = dom(t.as_str(), "turn_ids")?;
                    if !before.iter().any(|b| b.value.id == tid) {
                        return Err(ServiceError::not_found("turn", tid).into());
                    }
                    call.svc
                        .turns
                        .cancel(principal, &tid, p.reason.as_deref())
                        .await?;
                }
            }
            let after = all_turns(call, &id).await?;
            let cancelled: Vec<_> = after
                .iter()
                .filter(|t| {
                    t.value.status == TurnStatus::Cancelled && pending.contains(&t.value.id)
                })
                .map(|t| wire(&t.value.id))
                .collect::<HandlerResult<_>>()?;
            let s = sessions.get(principal, &id).await?;
            Response::SessionCancel(SessionCancelResult {
                session: dto_of(call, &s).await?,
                cancelled_turn_ids: cancelled,
            })
        }
        Request::SessionTerminate(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let reason = if p.force {
                Some("forced termination")
            } else {
                None
            };
            sessions.terminate(principal, &id, reason).await?;
            let s = sessions.get(principal, &id).await?;
            Response::SessionTerminate(SessionTerminateResult {
                session: dto_of(call, &s).await?,
                runtime: runtime_of(call, &id).await?,
            })
        }
        Request::SessionSetExecutionMode(p) => {
            if p.schedule.is_some() {
                return Err(
                    ServiceError::unsupported("scheduled execution is not supported yet").into(),
                );
            }
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let mode = enum_to_domain(&p.execution_mode, "execution_mode")?;
            let s = sessions.set_execution_mode(principal, &id, mode).await?;
            Response::SessionSetExecutionMode(SessionResult {
                session: dto_of(call, &s).await?,
            })
        }
        Request::SessionSetPermissionMode(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let mode = enum_to_domain(&p.permission_mode, "permission_mode")?;
            let s = call
                .svc
                .permissions
                .set_permission_mode(principal, &id, mode, p.reason)
                .await?;
            Response::SessionSetPermissionMode(SessionResult {
                session: dto_of(call, &s).await?,
            })
        }
        Request::SessionTree(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let root = sessions.get(principal, &id).await?;
            let descendants = sessions.descendants(principal, &id, p.max_depth).await?;
            Response::SessionTree(SessionTreeResult {
                root: build_tree(call, &root.value, &descendants).await?,
            })
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "not a session method").into());
        }
    })
}

const fn is_terminal(s: TurnStatus) -> bool {
    matches!(
        s,
        TurnStatus::Completed
            | TurnStatus::Failed
            | TurnStatus::Cancelled
            | TurnStatus::Interrupted
    )
}

async fn build_tree(
    call: &Call<'_>,
    root: &Session,
    descendants: &[Session],
) -> HandlerResult<SessionTreeNode> {
    let mut children: HashMap<SessionId, Vec<&Session>> = HashMap::new();
    for s in descendants {
        if let Some(parent) = s.parent_session_id {
            children.entry(parent).or_default().push(s);
        }
    }
    // Delegations by child session, so each node shows what created it.
    let mut delegations = HashMap::new();
    for parent in std::iter::once(root).chain(descendants.iter()) {
        for d in call
            .svc
            .ctx
            .ports
            .delegations
            .list_by_parent(&parent.id)
            .await?
        {
            delegations.insert(d.child_session_id, d);
        }
    }
    fn node(
        s: &Session,
        children: &HashMap<SessionId, Vec<&Session>>,
        delegations: &HashMap<SessionId, craft_domain::entities::AgentDelegation>,
    ) -> HandlerResult<SessionTreeNode> {
        let kids = children
            .get(&s.id)
            .map(|v| {
                v.iter()
                    .map(|c| node(c, children, delegations))
                    .collect::<HandlerResult<Vec<_>>>()
            })
            .transpose()?
            .unwrap_or_default();
        let mut summary: SessionSummary = map::summary(s)?;
        if let Some(c) = children.get(&s.id) {
            summary.child_count = u32::try_from(c.len()).ok();
            summary.active_children = u32::try_from(
                c.iter()
                    .filter(|c| {
                        craft_application::services::orchestration::activity::is_live(c.status)
                    })
                    .count(),
            )
            .ok();
        } else {
            summary.child_count = Some(0);
            summary.active_children = Some(0);
        }
        Ok(SessionTreeNode {
            session: summary,
            delegation: delegations
                .get(&s.id)
                .map(crate::mapping::event_api::delegation)
                .transpose()?,
            children: kids,
            has_more_children: false,
        })
    }
    node(root, &children, &delegations)
}
