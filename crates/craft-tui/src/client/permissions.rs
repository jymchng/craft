//! Protocol calls of permission modes, rules and skills:
//! `session.set_permission_mode`, `permission.list_policies`,
//! `permission.update_policy` (revoking one grant) and `skill.list`.
//!
//! Called by the [runner](super::runner) for the matching
//! [`ClientRequest`] variants; like every other call it runs on a task owned
//! by the runner and answers through the bounded event channel.

use craft_client::{Client, ClientError};
use craft_protocol::methods::{
    CatalogScopeParams, PermissionListPoliciesParams, PermissionListPoliciesResult,
    PermissionUpdatePolicyParams, SessionSetPermissionModeParams,
};
use craft_protocol::pagination::PageRequest;

use super::request::{ClientRequest, ResponseData};
use crate::state::permissions::{MAX_POLICY_PAGES, POLICY_PAGE};

/// Executes a permission or skill request.
pub(super) async fn perform(
    client: &Client,
    request: ClientRequest,
) -> Result<ResponseData, ClientError> {
    match request {
        ClientRequest::SetPermissionMode { session_id, mode } => client
            .sessions()
            .set_permission_mode(SessionSetPermissionModeParams {
                session_id,
                permission_mode: mode,
                reason: Some("changed in the terminal client".to_owned()),
            })
            .await
            .map(|result| ResponseData::PermissionModeSet(Box::new(result.session))),
        ClientRequest::ListPolicies { session_id } => list_policies(client, session_id).await,
        ClientRequest::RevokePolicy {
            scope,
            scope_id,
            policy_id,
            ..
        } => client
            .permissions()
            .update_policy(PermissionUpdatePolicyParams {
                scope,
                scope_id,
                upsert: Vec::new(),
                remove: vec![policy_id],
            })
            .await
            .map(|_| ResponseData::Revoked),
        ClientRequest::ListSkills { session_id } => client
            .skills()
            .list(CatalogScopeParams {
                project_id: None,
                workspace_id: None,
                session_id,
            })
            .await
            .map(|result| ResponseData::Skills(Box::new(result))),
        other => Err(ClientError::Config(format!(
            "`{}` is not a permission request",
            other.label()
        ))),
    }
}

async fn list_policies(
    client: &Client,
    session_id: craft_protocol::ids::SessionId,
) -> Result<ResponseData, ClientError> {
    let mut all: Option<PermissionListPoliciesResult> = None;
    let mut cursor = None;
    for _ in 0..MAX_POLICY_PAGES {
        let page = client
            .permissions()
            .list_policies(PermissionListPoliciesParams {
                session_id: session_id.clone(),
                include_expired: false,
                page: PageRequest {
                    cursor: cursor.take(),
                    limit: Some(POLICY_PAGE),
                },
            })
            .await?;
        cursor = page.page.next_cursor.clone();
        match all.as_mut() {
            Some(all) => all.items.extend(page.items),
            None => all = Some(page),
        }
        if cursor.is_none() {
            break;
        }
    }
    let Some(mut result) = all else {
        return Err(ClientError::Config("no page of rules was read".to_owned()));
    };
    result.page.next_cursor = None;
    Ok(ResponseData::Policies {
        result: Box::new(result),
        truncated: cursor.is_some(),
    })
}
