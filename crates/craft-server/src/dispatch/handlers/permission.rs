//! `permission.*` handlers (`update_policy` is answered by the dispatcher as
//! not yet implemented).
//!
//! `permission.approve` with a scope other than `once` asks the service to
//! remember the approval as a grant; the scope must be one the approval
//! offers. `permission.list_policies` is a read-only view of the rules in
//! effect for a session.
//!
//! Decisions are atomic in the service: of N concurrent deciders exactly one
//! decision is applied and the others get `session_conflict`. A repeat of the
//! *same* decision by the *same* user is the documented exception: it is a
//! success with `applied: false`.

use craft_application::services::{ErrorKind, GrantRequest};
use craft_domain::authz::Operation;
use craft_domain::entities::{ApprovalRequest, DecisionKind};
use craft_domain::ids::{ApprovalId, SessionId};
use craft_domain::state::ApprovalStatus;
use craft_protocol::dto::ApprovalScope;
use craft_protocol::methods::{
    PermissionDecisionResult, PermissionListPoliciesResult, PermissionListResult, PermissionResult,
    Request, Response,
};

use super::Call;
use crate::error_map::{not_implemented, validation_error};
use crate::mapping::item::offset_page;
use crate::mapping::permission::{
    approval_request, effective_policy, grant_result, scope_to_domain,
};
use crate::mapping::{HandlerResult, dom, enum_to_domain, enum_to_wire};

fn is_repeat(a: &ApprovalRequest, user: craft_domain::ids::UserId, decision: DecisionKind) -> bool {
    let status_matches = matches!(
        (decision, a.status),
        (DecisionKind::Approve, ApprovalStatus::Approved)
            | (DecisionKind::Reject, ApprovalStatus::Rejected)
    );
    status_matches
        && a.decisions
            .iter()
            .any(|d| d.decided_by == user && d.decision == decision)
}

async fn decide(
    call: &Call<'_>,
    approval_id: &craft_protocol::ids::ApprovalId,
    decision: DecisionKind,
    comment: Option<String>,
    grant: Option<GrantRequest>,
) -> HandlerResult<Response> {
    let id: ApprovalId = dom(approval_id.as_str(), "approval_id")?;
    // Visibility first: an approval of an invisible session is `not_found`.
    let current = call.svc.approvals.get(&call.principal, &id).await?;
    let result = call
        .svc
        .approvals
        .decide_with_grant(
            &call.principal,
            &current.session_id,
            &id,
            decision,
            comment,
            grant,
        )
        .await;
    let (approval, applied, grant) = match result {
        Ok(r) => (r.approval, true, r.grant),
        Err(e) if e.kind() == ErrorKind::SessionConflict => {
            let latest = call.svc.approvals.get(&call.principal, &id).await?;
            if is_repeat(&latest, call.principal.user_id, decision) {
                (latest, false, None)
            } else {
                return Err(e.into());
            }
        }
        Err(e) => return Err(e.into()),
    };
    let body = PermissionDecisionResult {
        approval: approval_request(&approval)?,
        applied,
        grant: grant.as_ref().map(grant_result).transpose()?,
    };
    Ok(match decision {
        DecisionKind::Approve => Response::PermissionApprove(body),
        DecisionKind::Reject => Response::PermissionReject(body),
    })
}

/// `permission.list` without `session_id`: approvals of every session the
/// caller can observe (default status `pending`), `(created_at, id)`
/// ascending, keyset-paginated. Needs the agent-hub store (the daemon always
/// has one); without it the call is a validation error as before.
async fn list_all(
    call: &Call<'_>,
    p: &craft_protocol::methods::PermissionListParams,
) -> HandlerResult<Response> {
    if !call.svc.overview.is_enabled() {
        return Err(validation_error("session_id", "approvals are listed per session").into());
    }
    let mut wanted = p
        .status
        .iter()
        .map(|s| enum_to_domain(s, "status"))
        .collect::<HandlerResult<Vec<ApprovalStatus>>>()?;
    if wanted.is_empty() {
        wanted.push(ApprovalStatus::Pending);
    }
    let after = p.page.cursor.as_deref().map(decode_cursor).transpose()?;
    let page = call
        .svc
        .overview
        .list_approvals(&call.principal, &wanted, after, p.page.effective_limit())
        .await?;
    Ok(Response::PermissionList(PermissionListResult {
        items: page
            .items
            .iter()
            .map(approval_request)
            .collect::<HandlerResult<_>>()?,
        page: craft_protocol::pagination::PageInfo {
            next_cursor: page.next.map(|(at, id)| encode_cursor(at, id)),
        },
    }))
}

fn encode_cursor(at: chrono::DateTime<chrono::Utc>, id: ApprovalId) -> String {
    format!("{}~{id}", at.timestamp_nanos_opt().unwrap_or(i64::MAX))
}

fn decode_cursor(c: &str) -> HandlerResult<(chrono::DateTime<chrono::Utc>, ApprovalId)> {
    let bad = || validation_error("cursor", "malformed page cursor");
    let (ns, id) = c.split_once('~').ok_or_else(bad)?;
    let ns: i64 = ns.parse().map_err(|_| bad())?;
    let id: ApprovalId = dom(id, "cursor")?;
    Ok((chrono::DateTime::from_timestamp_nanos(ns), id))
}

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    Ok(match request {
        Request::PermissionList(p) => {
            let Some(session) = &p.session_id else {
                return list_all(call, &p).await;
            };
            let session: SessionId = dom(session.as_str(), "session_id")?;
            call.svc
                .ctx
                .authorize_session(&call.principal, &session, Operation::Get)
                .await?;
            let wanted = p
                .status
                .iter()
                .map(|s| enum_to_domain(s, "status"))
                .collect::<HandlerResult<Vec<ApprovalStatus>>>()?;
            let mut all: Vec<ApprovalRequest> = call
                .svc
                .ctx
                .ports
                .approvals
                .list_by_session(&session)
                .await?
                .into_iter()
                .filter(|a| wanted.is_empty() || wanted.contains(&a.status))
                .collect();
            all.sort_by_key(|a| (a.created_at, a.id.to_string()));
            let (items, info) = offset_page(all, &p.page)?;
            Response::PermissionList(PermissionListResult {
                items: items
                    .iter()
                    .map(approval_request)
                    .collect::<HandlerResult<_>>()?,
                page: info,
            })
        }
        Request::PermissionGet(p) => {
            let id: ApprovalId = dom(p.approval_id.as_str(), "approval_id")?;
            let a = call.svc.approvals.get(&call.principal, &id).await?;
            Response::PermissionGet(PermissionResult {
                approval: approval_request(&a)?,
            })
        }
        Request::PermissionApprove(p) => {
            let grant = match p.scope.unwrap_or(ApprovalScope::Once) {
                ApprovalScope::Once => {
                    if p.expires_at.is_some() {
                        return Err(validation_error(
                            "expires_at",
                            "only grants (scope other than `once`) can expire",
                        )
                        .into());
                    }
                    None
                }
                other => Some(GrantRequest {
                    scope: scope_to_domain(other)
                        .ok_or_else(|| validation_error("scope", "unsupported value"))?,
                    expires_at: p.expires_at,
                }),
            };
            return decide(
                call,
                &p.approval_id,
                DecisionKind::Approve,
                p.comment,
                grant,
            )
            .await;
        }
        Request::PermissionReject(p) => {
            return decide(call, &p.approval_id, DecisionKind::Reject, p.comment, None).await;
        }
        Request::PermissionListPolicies(p) => {
            let session: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let listing = call
                .svc
                .permissions
                .list_policies(&call.principal, &session)
                .await?;
            let now = call.svc.ctx.now();
            let rules = listing
                .policies
                .iter()
                .filter(|r| p.include_expired || r.expires_at.is_none_or(|e| e > now))
                .collect::<Vec<_>>();
            let (items, info) = offset_page(rules, &p.page)?;
            Response::PermissionListPolicies(PermissionListPoliciesResult {
                permission_mode: enum_to_wire(&listing.permission_mode)?,
                bypass_mode_enabled: listing.bypass_mode_enabled,
                items: items
                    .into_iter()
                    .map(|r| effective_policy(r, now))
                    .collect::<HandlerResult<_>>()?,
                page: info,
            })
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "not a permission method").into());
        }
    })
}
