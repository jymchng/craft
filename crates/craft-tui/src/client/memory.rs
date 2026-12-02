//! Protocol calls of the memory surfaces: `instructions.resolve` and
//! `memory.list`, `get`, `revisions`, `changes`, `save`, `update`,
//! `delete`, `restore`.
//!
//! Every memory call names the open session as its context, so the daemon
//! decides which scopes it reaches (the user's own, the session's project
//! and workspace, the session and its ancestors) exactly as for any other
//! session. Called by the [runner](super::runner); like every other call it
//! runs on a task owned by the runner and answers through the bounded event
//! channel.

use craft_client::{Client, ClientError};
use craft_protocol::ids::{IdempotencyKey, MemoryId, SessionId};
use craft_protocol::methods::{
    InstructionsResolveParams, MemoryChangesParams, MemoryContextParams, MemoryDeleteParams,
    MemoryGetParams, MemoryListParams, MemoryRestoreParams, MemoryRevisionsParams,
    MemorySaveParams, MemoryStatusFilter, MemoryTargetParams, MemoryUpdateParams,
};
use craft_protocol::pagination::PageRequest;

use super::request::{ClientRequest, MemoryDraft, ResponseData};
use crate::state::memory::{CHANGES_PAGE, MAX_MEMORIES, MAX_MEMORY_PAGES, MEMORY_PAGE};

fn context(session_id: SessionId) -> MemoryContextParams {
    MemoryContextParams {
        session_id: Some(session_id),
        ..MemoryContextParams::default()
    }
}

fn target(memory_id: MemoryId) -> MemoryTargetParams {
    MemoryTargetParams {
        memory_id: Some(memory_id),
        ..MemoryTargetParams::default()
    }
}

/// Executes a memory or instruction request.
pub(super) async fn perform(
    client: &Client,
    request: ClientRequest,
) -> Result<ResponseData, ClientError> {
    match request {
        ClientRequest::ResolveInstructions { session_id } => client
            .instructions()
            .resolve(InstructionsResolveParams {
                session_id,
                include_content: false,
            })
            .await
            .map(|result| ResponseData::Instructions(Box::new(result))),
        ClientRequest::ListMemories { session_id } => list(client, session_id).await,
        ClientRequest::GetMemory {
            session_id,
            memory_id,
            revision,
        } => client
            .memory()
            .get(MemoryGetParams {
                context: context(session_id),
                target: target(memory_id),
                revision,
            })
            .await
            .map(|result| ResponseData::Memory(Box::new(result.memory))),
        ClientRequest::MemoryRevisions {
            session_id,
            memory_id,
        } => client
            .memory()
            .revisions(MemoryRevisionsParams {
                context: context(session_id),
                target: target(memory_id),
            })
            .await
            .map(|result| ResponseData::MemoryRevisions(result.items)),
        ClientRequest::MemoryChanges { session_id, since } => client
            .memory()
            .changes(MemoryChangesParams {
                context: context(session_id),
                since,
                limit: CHANGES_PAGE,
            })
            .await
            .map(|result| ResponseData::MemoryChanges(Box::new(result))),
        ClientRequest::SaveMemory {
            session_id,
            key,
            draft,
        } => save(client, session_id, &key, *draft).await,
        ClientRequest::UpdateMemory {
            session_id,
            memory_id,
            expected_revision,
            description,
            body,
        } => client
            .memory()
            .update(MemoryUpdateParams {
                context: context(session_id),
                target: target(memory_id),
                expected_revision: Some(expected_revision),
                new_name: None,
                description,
                body,
                str_replace: None,
                insert: None,
            })
            .await
            .map(|result| ResponseData::Memory(Box::new(result.memory))),
        ClientRequest::DeleteMemory {
            session_id,
            memory_id,
            expected_revision,
        } => client
            .memory()
            .delete(MemoryDeleteParams {
                context: context(session_id),
                target: target(memory_id),
                expected_revision: Some(expected_revision),
                reason: Some("deleted in the TUI".to_owned()),
            })
            .await
            .map(|result| ResponseData::Memory(Box::new(result.memory))),
        ClientRequest::RestoreMemory {
            session_id,
            memory_id,
            from_revision,
            expected_revision,
        } => client
            .memory()
            .restore(MemoryRestoreParams {
                context: context(session_id),
                target: target(memory_id),
                from_revision,
                expected_revision: Some(expected_revision),
            })
            .await
            .map(|result| ResponseData::Memory(Box::new(result.memory))),
        other => Err(ClientError::Config(format!(
            "`{}` is not a memory request",
            other.label()
        ))),
    }
}

async fn list(client: &Client, session_id: SessionId) -> Result<ResponseData, ClientError> {
    let mut items = Vec::new();
    let mut cursor = None;
    for _ in 0..MAX_MEMORY_PAGES {
        let result = client
            .memory()
            .list(MemoryListParams {
                context: context(session_id.clone()),
                scopes: Vec::new(),
                types: Vec::new(),
                status: MemoryStatusFilter::Any,
                page: PageRequest {
                    cursor: cursor.take(),
                    limit: Some(MEMORY_PAGE),
                },
            })
            .await?;
        items.extend(result.items);
        cursor = result.page.next_cursor;
        if cursor.is_none() || items.len() >= MAX_MEMORIES {
            break;
        }
    }
    let truncated = cursor.is_some() || items.len() > MAX_MEMORIES;
    items.truncate(MAX_MEMORIES);
    Ok(ResponseData::Memories { items, truncated })
}

async fn save(
    client: &Client,
    session_id: SessionId,
    key: &str,
    draft: MemoryDraft,
) -> Result<ResponseData, ClientError> {
    let key = IdempotencyKey::new(key).map_err(|e| ClientError::Config(e.to_string()))?;
    let result = client
        .memory()
        .save(MemorySaveParams {
            context: context(session_id),
            name: draft.name,
            memory_type: draft.memory_type,
            description: draft.description,
            body: draft.body,
            scope: Some(draft.scope),
            links: Vec::new(),
        })
        .idempotency_key(key)
        .await?;
    Ok(ResponseData::MemorySaved(Box::new(result)))
}
