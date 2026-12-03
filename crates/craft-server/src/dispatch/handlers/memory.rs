//! `memory.*` handlers (WP12): thin translation onto
//! `craft_application::services::AgenticMemoryService`, which authorizes
//! every call against the context's scopes, validates, enforces limits and
//! emits the session events. Without a memory service attached the methods
//! answer `unsupported_capability`.

use craft_application::services::{ImportRequest, MemoryListFilter};
use craft_protocol::methods::{
    MemoryChangesResult, MemoryExportResult, MemoryListResult, MemoryResult, MemoryRevisionsResult,
    MemorySaveResult, Request, Response,
};

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::memory as map;
use crate::mapping::{HandlerResult, enum_to_domain, page_info, page_request};

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let Some(memory) = call.shared.memory.as_deref() else {
        return Err(not_implemented(
            request.method().as_str(),
            "no memory store is attached to this server",
        )
        .into());
    };
    let principal = &call.principal;
    Ok(match request {
        Request::MemoryList(p) => {
            let filter = MemoryListFilter {
                scopes: p
                    .scopes
                    .iter()
                    .map(|k| map::scope_kind(*k, "scopes"))
                    .collect::<HandlerResult<_>>()?,
                types: p
                    .types
                    .iter()
                    .map(|t| enum_to_domain(t, "types"))
                    .collect::<HandlerResult<_>>()?,
                status: map::status_filter(p.status),
            };
            let page = memory
                .list_as(
                    principal,
                    &map::context(&p.context)?,
                    filter,
                    &page_request(&p.page),
                )
                .await?;
            Response::MemoryList(MemoryListResult {
                items: page
                    .items
                    .iter()
                    .map(map::summary)
                    .collect::<HandlerResult<_>>()?,
                page: page_info(&page),
            })
        }
        Request::MemoryGet(p) => {
            let view = memory
                .get_as(
                    principal,
                    &map::context(&p.context)?,
                    &map::target(&p.target)?,
                    p.revision,
                )
                .await?;
            Response::MemoryGet(MemoryResult {
                memory: map::memory(&view.entry, &view.claim_checks)?,
            })
        }
        Request::MemorySave(p) => {
            let save = craft_application::ports::MemorySave {
                name: map::name(&p.name, "name")?,
                memory_type: enum_to_domain(&p.memory_type, "type")?,
                description: p.description,
                body: p.body,
                scope: p.scope.map(|k| map::scope_kind(k, "scope")).transpose()?,
                links: p
                    .links
                    .iter()
                    .map(|l| Ok((map::name(&l.to, "links")?, map::relation(l.relation)?)))
                    .collect::<HandlerResult<_>>()?,
            };
            let saved = memory
                .save_as(principal, &map::context(&p.context)?, save)
                .await?;
            Response::MemorySave(MemorySaveResult {
                memory: map::memory(&saved.entry, &[])?,
                index_guidance: saved.index_guidance,
            })
        }
        Request::MemoryUpdate(p) => {
            let entry = memory
                .update_as(principal, &map::context(&p.context)?, map::patch(&p)?)
                .await?;
            Response::MemoryUpdate(MemoryResult {
                memory: map::memory(&entry, &[])?,
            })
        }
        Request::MemoryDelete(p) => {
            let entry = memory
                .delete_as(
                    principal,
                    &map::context(&p.context)?,
                    &map::target(&p.target)?,
                    p.expected_revision,
                    p.reason,
                )
                .await?;
            Response::MemoryDelete(MemoryResult {
                memory: map::memory(&entry, &[])?,
            })
        }
        Request::MemoryRestore(p) => {
            let entry = memory
                .restore_as(
                    principal,
                    &map::context(&p.context)?,
                    &map::target(&p.target)?,
                    p.from_revision,
                    p.expected_revision,
                )
                .await?;
            Response::MemoryRestore(MemoryResult {
                memory: map::memory(&entry, &[])?,
            })
        }
        Request::MemoryRevisions(p) => {
            let revisions = memory
                .revisions_as(
                    principal,
                    &map::context(&p.context)?,
                    &map::target(&p.target)?,
                )
                .await?;
            Response::MemoryRevisions(MemoryRevisionsResult {
                items: revisions
                    .iter()
                    .map(map::revision)
                    .collect::<HandlerResult<_>>()?,
            })
        }
        Request::MemoryLink(p) => {
            let entry = memory
                .link_as(
                    principal,
                    &map::context(&p.context)?,
                    &map::target(&p.target)?,
                    map::name(&p.to, "to")?,
                    map::relation(p.relation)?,
                    !p.remove,
                )
                .await?;
            Response::MemoryLink(MemoryResult {
                memory: map::memory(&entry, &[])?,
            })
        }
        Request::MemoryChanges(p) => {
            let page = memory
                .changes_as(principal, &map::context(&p.context)?, p.since, p.limit)
                .await?;
            Response::MemoryChanges(MemoryChangesResult {
                changes: page
                    .changes
                    .iter()
                    .map(map::change)
                    .collect::<HandlerResult<_>>()?,
                next_since: page.next_since,
                head: page.head,
                has_more: page.has_more,
            })
        }
        Request::MemoryExport(p) => {
            let files = memory
                .export_as(
                    principal,
                    &map::context(&p.context)?,
                    map::scope_kind(p.scope, "scope")?,
                )
                .await?;
            Response::MemoryExport(MemoryExportResult {
                files: map::files(files),
            })
        }
        Request::MemoryImport(p) => {
            let results = memory
                .import_as(
                    principal,
                    &map::context(&p.context)?,
                    ImportRequest {
                        files: map::import_files(&p.files),
                        scope: p.scope.map(|k| map::scope_kind(k, "scope")).transpose()?,
                        on_conflict: map::conflict(p.on_conflict),
                    },
                )
                .await?;
            Response::MemoryImport(map::import_result(&results)?)
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "not a memory method").into());
        }
    })
}
