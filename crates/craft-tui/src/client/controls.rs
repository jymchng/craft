//! Protocol calls of the session controls: `model.list`,
//! `session.set_model`, `session.compact`, `session.context`,
//! `session.usage`, `workspace.list_files`, `workspace.status` and
//! `workspace.diff`.
//!
//! Called by the [runner](super::runner) for the matching
//! [`ClientRequest`] variants; like every other call it runs on a task owned
//! by the runner and answers through the bounded event channel.

use craft_client::{Client, ClientError};
use craft_protocol::ids::IdempotencyKey;
use craft_protocol::methods::{
    ModelListParams, SessionCompactParams, SessionIdParams, SessionSetModelParams,
    SessionUsageParams, WorkspaceDiffParams, WorkspaceListFilesParams, WorkspaceStatusParams,
};
use craft_protocol::pagination::PageRequest;

use super::request::{ClientRequest, ResponseData};
use crate::state::controls::{FILE_PAGE, MAX_MODELS};

/// Pages of `model.list` followed at most.
const MODEL_PAGES: usize = 10;
/// Models asked for per page.
const MODEL_PAGE: u32 = 200;

/// Executes a session-control request.
pub(super) async fn perform(
    client: &Client,
    request: ClientRequest,
) -> Result<ResponseData, ClientError> {
    match request {
        ClientRequest::ListModels => list_models(client).await,
        ClientRequest::SetModel {
            session_id,
            provider,
            model,
            effort,
        } => client
            .sessions()
            .set_model(SessionSetModelParams {
                session_id,
                expected_revision: None,
                provider,
                model,
                reasoning_effort: effort,
            })
            .await
            .map(|result| ResponseData::ModelSet(Box::new(result))),
        ClientRequest::Compact {
            session_id,
            key,
            instructions,
        } => compact(client, session_id, &key, instructions).await,
        ClientRequest::SessionContext { session_id } => client
            .sessions()
            .context(SessionIdParams { session_id })
            .await
            .map(|result| ResponseData::Context(Box::new(result))),
        ClientRequest::SessionUsage { session_id } => client
            .sessions()
            .usage(SessionUsageParams {
                session_id,
                include_children: false,
            })
            .await
            .map(|result| ResponseData::Usage(Box::new(result))),
        ClientRequest::ListFiles {
            session_id,
            prefix,
            cursor,
        } => client
            .workspaces()
            .list_files(WorkspaceListFilesParams {
                session_id,
                prefix: (!prefix.is_empty()).then_some(prefix),
                glob: None,
                case_insensitive: false,
                include_directories: true,
                page: PageRequest {
                    cursor,
                    limit: Some(FILE_PAGE),
                },
            })
            .await
            .map(|result| ResponseData::Files(Box::new(result))),
        ClientRequest::WorkspaceStatus { session_id } => client
            .workspaces()
            .status(WorkspaceStatusParams { session_id })
            .await
            .map(|result| ResponseData::GitStatus(Box::new(result))),
        ClientRequest::WorkspaceDiff { session_id, paths } => client
            .workspaces()
            .diff(WorkspaceDiffParams {
                session_id,
                paths,
                include_untracked: true,
                max_bytes_per_file: None,
            })
            .await
            .map(|result| ResponseData::Diff(Box::new(result))),
        other => Err(ClientError::Config(format!(
            "`{}` is not a session control",
            other.label()
        ))),
    }
}

async fn list_models(client: &Client) -> Result<ResponseData, ClientError> {
    let mut items = Vec::new();
    let mut cursor = None;
    for _ in 0..MODEL_PAGES {
        let result = client
            .models()
            .list(ModelListParams {
                provider_id: None,
                page: PageRequest {
                    cursor: cursor.take(),
                    limit: Some(MODEL_PAGE),
                },
            })
            .await?;
        items.extend(result.items);
        cursor = result.page.next_cursor;
        if cursor.is_none() || items.len() >= MAX_MODELS {
            break;
        }
    }
    let truncated = cursor.is_some() || items.len() > MAX_MODELS;
    items.truncate(MAX_MODELS);
    Ok(ResponseData::Models { items, truncated })
}

async fn compact(
    client: &Client,
    session_id: craft_protocol::ids::SessionId,
    key: &str,
    instructions: Option<String>,
) -> Result<ResponseData, ClientError> {
    let key = IdempotencyKey::new(key).map_err(|e| ClientError::Config(e.to_string()))?;
    let result = client
        .sessions()
        .compact(SessionCompactParams {
            session_id,
            instructions,
        })
        .idempotency_key(key)
        .await?;
    Ok(ResponseData::Compaction(Box::new(result)))
}
