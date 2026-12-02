//! Memory surfaces in the dispatcher: `/memory` (instruction files and
//! agentic memory), `/remember`, the memory body editor and the change feed
//! that keeps the list live.
//!
//! Like the rest of the dispatcher this is pure: handlers check UI-level
//! preconditions (a session is open, the server lists the method) and emit
//! requests; the daemon decides everything else (scopes, access, limits,
//! secrets) and its refusals come back as typed failures, matched on the
//! JSON-RPC code and `details`, never on message text.
//!
//! The change feed is read with `memory.changes` from the cursor the list
//! established ([`MemoryCache::set_entries`]): after a memory event of the
//! open session, and every [`MEMORY_POLL_SECS`] while `/memory` is shown
//! (writes of other sessions and clients carry no event here). A cursor the
//! daemon no longer serves (`cursor_expired`, `cursor_invalid`) re-lists and
//! continues from the `resync_from` the refusal names.
//!
//! [`MemoryCache::set_entries`]: crate::state::memory::MemoryCache::set_entries

use chrono::Duration;
use craft_protocol::dto::{Memory, MemoryStatus};
use craft_protocol::error::ErrorCode;
use craft_protocol::ids::{MemoryId, SessionId};

use super::Cx;
use crate::actions::{AppCommand, ClientAction, Effect, MemoryEdit, NavAction};
use crate::client::{ClientRequest, ResponseData};
use crate::events::TuiFailure;
use crate::navigation::routes;
use crate::state::memory::{
    INSTRUCTIONS_LOADED, MEMORY_POLL_SECS, NearDuplicate, RememberUi, is_memory_write, one_line,
};
use crate::state::{NOT_AVAILABLE, NoticeLevel};

/// True for the requests this module answers.
pub(super) const fn is_memory(request: &ClientRequest) -> bool {
    matches!(
        request,
        ClientRequest::ResolveInstructions { .. }
            | ClientRequest::ListMemories { .. }
            | ClientRequest::GetMemory { .. }
            | ClientRequest::MemoryRevisions { .. }
            | ClientRequest::MemoryChanges { .. }
            | ClientRequest::SaveMemory { .. }
            | ClientRequest::UpdateMemory { .. }
            | ClientRequest::DeleteMemory { .. }
            | ClientRequest::RestoreMemory { .. }
    )
}

/// True for the application commands this module handles.
pub(super) const fn is_memory_command(command: &AppCommand) -> bool {
    matches!(
        command,
        AppCommand::SaveMemory(_)
            | AppCommand::UpdateMemory { .. }
            | AppCommand::DeleteMemory { .. }
            | AppCommand::RestoreMemory { .. }
            | AppCommand::EditMemory(_)
    )
}

fn scope_label(memory: &Memory) -> &'static str {
    memory.summary.scope.kind.as_str()
}

fn name(memory: &Memory) -> String {
    one_line(&memory.summary.name, 64)
}

impl Cx<'_> {
    /// The reads of the memory surfaces.
    pub(super) fn memory_read(&mut self, action: ClientAction) {
        let caps = self.state.client.caps.memory;
        let Some(session_id) = self.open_id() else {
            return;
        };
        match action {
            ClientAction::LoadInstructions => {
                if caps.instructions {
                    self.request(ClientRequest::ResolveInstructions { session_id });
                }
            }
            ClientAction::LoadMemories => {
                if caps.list {
                    self.request(ClientRequest::ListMemories { session_id });
                }
            }
            ClientAction::LoadMemory {
                memory_id,
                revision,
            } => {
                if !caps.get {
                    self.notify(
                        NoticeLevel::Info,
                        format!("Reading a memory is {NOT_AVAILABLE}"),
                    );
                    return;
                }
                if revision.is_none() && caps.revisions {
                    self.request(ClientRequest::MemoryRevisions {
                        session_id: session_id.clone(),
                        memory_id: memory_id.clone(),
                    });
                }
                self.request(ClientRequest::GetMemory {
                    session_id,
                    memory_id,
                    revision,
                });
            }
            ClientAction::PollMemory => {
                let memory = &self.state.app.memory;
                let Some(since) = memory.cursor.filter(|_| memory.entries.is_some()) else {
                    return;
                };
                let in_flight = self
                    .state
                    .client
                    .is_pending(|r| matches!(r, ClientRequest::MemoryChanges { .. }));
                if !caps.changes || in_flight {
                    return;
                }
                self.state.app.memory.last_poll = Some(self.state.now);
                self.request(ClientRequest::MemoryChanges { session_id, since });
            }
            _ => {}
        }
    }

    /// The memory writes of the open session.
    pub(super) fn memory_command(&mut self, session_id: SessionId, command: AppCommand) {
        let caps = self.state.client.caps.memory;
        match command {
            AppCommand::SaveMemory(draft) => {
                if !caps.save {
                    self.notify(
                        NoticeLevel::Warn,
                        format!("Saving a memory is {NOT_AVAILABLE}"),
                    );
                    return;
                }
                let pending = self
                    .state
                    .client
                    .is_pending(|r| matches!(r, ClientRequest::SaveMemory { .. }));
                if pending {
                    self.notify(NoticeLevel::Info, "A memory is already being saved");
                    return;
                }
                self.state.ui.remember.saving = true;
                self.state.ui.remember.duplicates.clear();
                let key = self.state.client.mint_key();
                self.request(ClientRequest::SaveMemory {
                    session_id,
                    key,
                    draft,
                });
            }
            AppCommand::UpdateMemory {
                memory_id,
                expected_revision,
                description,
                body,
            } => {
                if !caps.update {
                    self.notify(
                        NoticeLevel::Warn,
                        format!("Editing a memory is {NOT_AVAILABLE}"),
                    );
                    return;
                }
                self.request(ClientRequest::UpdateMemory {
                    session_id,
                    memory_id,
                    expected_revision,
                    description,
                    body,
                });
            }
            AppCommand::DeleteMemory {
                memory_id,
                expected_revision,
            } => {
                if !caps.delete {
                    self.notify(
                        NoticeLevel::Warn,
                        format!("Deleting a memory is {NOT_AVAILABLE}"),
                    );
                    return;
                }
                self.request(ClientRequest::DeleteMemory {
                    session_id,
                    memory_id,
                    expected_revision,
                });
            }
            AppCommand::RestoreMemory {
                memory_id,
                from_revision,
                expected_revision,
            } => {
                if !caps.restore {
                    self.notify(
                        NoticeLevel::Warn,
                        format!("Restoring a memory is {NOT_AVAILABLE}"),
                    );
                    return;
                }
                self.request(ClientRequest::RestoreMemory {
                    session_id,
                    memory_id,
                    from_revision,
                    expected_revision,
                });
            }
            AppCommand::EditMemory(memory_id) => self.edit_memory(session_id, memory_id),
            _ => {}
        }
    }

    /// Hands the current body of `memory_id` to the external editor, after
    /// fetching it when it is not loaded.
    fn edit_memory(&mut self, session_id: SessionId, memory_id: MemoryId) {
        let caps = self.state.client.caps.memory;
        if !(caps.update && caps.get) {
            self.notify(
                NoticeLevel::Warn,
                format!("Editing a memory is {NOT_AVAILABLE}"),
            );
            return;
        }
        let memory = &self.state.app.memory;
        let current = memory
            .entry(&memory_id)
            .map(|e| e.revision)
            .or_else(|| memory.revisions.as_ref()?.last().map(|r| r.revision));
        let loaded = memory.detail.as_ref().filter(|d| {
            d.summary.memory_id == memory_id && current.is_none_or(|c| c == d.summary.revision)
        });
        match loaded {
            Some(detail) if detail.summary.status == MemoryStatus::Deleted => {
                self.notify(
                    NoticeLevel::Info,
                    "This memory is deleted: restore a revision first (r)",
                );
            }
            Some(detail) => {
                let edit = MemoryEdit {
                    memory_id,
                    name: detail.summary.name.clone(),
                    revision: detail.summary.revision,
                    body: detail.body.clone(),
                };
                self.fx.push(Effect::EditMemory(edit));
            }
            None => {
                self.state.app.memory.pending_edit = Some(memory_id.clone());
                self.request(ClientRequest::GetMemory {
                    session_id,
                    memory_id,
                    revision: None,
                });
            }
        }
    }

    /// A memory body came back from the external editor.
    pub(super) fn memory_edited(&mut self, edit: MemoryEdit, result: Result<String, String>) {
        match result {
            Ok(text) if text.trim_end() == edit.body.trim_end() => {
                self.notify(
                    NoticeLevel::Info,
                    format!("Memory {} unchanged", one_line(&edit.name, 64)),
                );
            }
            Ok(text) => self.push(AppCommand::UpdateMemory {
                memory_id: edit.memory_id,
                expected_revision: edit.revision,
                description: None,
                body: Some(text),
            }),
            Err(problem) => self.notify(NoticeLevel::Warn, format!("External editor: {problem}")),
        }
    }

    /// The external editor closed on an instruction file.
    pub(super) fn file_edited(&mut self, path: &str, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.notify(
                    NoticeLevel::Info,
                    format!(
                        "Closed {}; the next model request reads it again",
                        one_line(path, 120)
                    ),
                );
                self.push(ClientAction::LoadInstructions);
            }
            Err(problem) => self.notify(NoticeLevel::Warn, format!("External editor: {problem}")),
        }
    }
}

/// A clock tick: poll the change feed while `/memory` is shown.
pub(super) fn on_tick(cx: &mut Cx<'_>, now: chrono::DateTime<chrono::Utc>) {
    if cx.state.ui.navigation.current().as_str() != routes::MEMORY {
        return;
    }
    let memory = &cx.state.app.memory;
    let due = memory
        .last_poll
        .is_none_or(|last| now - last >= Duration::seconds(MEMORY_POLL_SECS));
    if due && memory.entries.is_some() && cx.state.client.caps.memory.changes {
        cx.push(ClientAction::PollMemory);
    }
}

/// A session event was applied: refresh what depends on it.
pub(super) fn after_event(cx: &mut Cx<'_>, event_type: &str, live: bool) {
    if !live {
        return;
    }
    if is_memory_write(event_type) && cx.state.app.memory.entries.is_some() {
        cx.push(ClientAction::PollMemory);
    }
    if event_type == INSTRUCTIONS_LOADED && cx.state.app.memory.instructions.is_some() {
        cx.push(ClientAction::LoadInstructions);
    }
}

/// A session was opened (or closed with `None`): answers about the previous
/// one are dropped.
pub(super) fn session_changed(cx: &mut Cx<'_>, session: Option<SessionId>) {
    cx.state.app.memory.reset_session(session);
    cx.state.ui.memory.detail = None;
    let remember = &mut cx.state.ui.remember;
    remember.duplicates.clear();
    remember.saving = false;
}

fn same_session(cx: &Cx<'_>, session: &SessionId) -> bool {
    cx.state.session_id() == Some(session)
}

/// The open entry's id, if `/memory` shows one.
fn open_detail(cx: &Cx<'_>) -> Option<MemoryId> {
    cx.state
        .ui
        .memory
        .detail
        .as_ref()
        .map(|d| d.memory_id.clone())
}

/// After a write: the entry goes into the list and, when it is open, the
/// detail and its history are read again.
fn written(cx: &mut Cx<'_>, memory: &Memory) {
    cx.state.app.memory.upsert(&memory.summary);
    if open_detail(cx).as_ref() == Some(&memory.summary.memory_id) {
        cx.state.app.memory.detail = Some(memory.clone());
        if let Some(view) = cx.state.ui.memory.detail.as_mut() {
            view.revision = 0;
        }
        cx.push(ClientAction::LoadMemory {
            memory_id: memory.summary.memory_id.clone(),
            revision: None,
        });
    }
    cx.push(ClientAction::PollMemory);
}

fn leave_remember(cx: &mut Cx<'_>) {
    cx.state.ui.remember = RememberUi::default();
    if cx.state.ui.navigation.current().as_str() == routes::REMEMBER {
        cx.push(NavAction::Back);
    }
}

/// Reduces a successful answer. Returns the pair when it is not a memory
/// request.
#[allow(clippy::too_many_lines)]
pub(super) fn on_success(
    cx: &mut Cx<'_>,
    request: ClientRequest,
    data: ResponseData,
) -> Option<(ClientRequest, ResponseData)> {
    match (request, data) {
        (ClientRequest::ResolveInstructions { session_id }, ResponseData::Instructions(result)) => {
            if same_session(cx, &session_id) {
                let ui = &mut cx.state.ui.memory;
                ui.instruction = ui.instruction.min(result.entries.len().saturating_sub(1));
                let memory = &mut cx.state.app.memory;
                memory.instructions = Some(*result);
                memory.instructions_error = None;
            }
        }
        (
            ClientRequest::ListMemories { session_id },
            ResponseData::Memories { items, truncated },
        ) => {
            if same_session(cx, &session_id) {
                cx.state.app.memory.set_entries(items, truncated);
                let visible = cx.state.ui.memory.visible(&cx.state.app.memory).len();
                let ui = &mut cx.state.ui.memory;
                ui.selected = ui.selected.min(visible.saturating_sub(1));
            }
        }
        (
            ClientRequest::GetMemory {
                session_id,
                memory_id,
                revision,
            },
            ResponseData::Memory(memory),
        ) => {
            if !same_session(cx, &session_id) {
                return None;
            }
            if revision.is_none() {
                cx.state.app.memory.upsert(&memory.summary);
            }
            let wanted = open_detail(cx).as_ref() == Some(&memory_id);
            let edit =
                revision.is_none() && cx.state.app.memory.pending_edit.as_ref() == Some(&memory_id);
            if edit {
                cx.state.app.memory.pending_edit = None;
                if memory.summary.status == MemoryStatus::Deleted {
                    cx.notify(
                        NoticeLevel::Info,
                        "This memory is deleted: restore a revision first (r)",
                    );
                } else {
                    cx.fx.push(Effect::EditMemory(MemoryEdit {
                        memory_id: memory_id.clone(),
                        name: memory.summary.name.clone(),
                        revision: memory.summary.revision,
                        body: memory.body.clone(),
                    }));
                }
            }
            if wanted || edit {
                cx.state.app.memory.detail = Some(*memory);
            }
        }
        (
            ClientRequest::MemoryRevisions {
                session_id,
                memory_id,
            },
            ResponseData::MemoryRevisions(items),
        ) => {
            if same_session(cx, &session_id) && open_detail(cx).as_ref() == Some(&memory_id) {
                cx.state.app.memory.revisions = Some(items);
            }
        }
        (ClientRequest::MemoryChanges { session_id, since }, ResponseData::MemoryChanges(page)) => {
            // An answer for an older cursor (a resync happened meanwhile)
            // is not applied.
            if !same_session(cx, &session_id) || cx.state.app.memory.cursor != Some(since) {
                return None;
            }
            let mut relist = false;
            let mut refresh = false;
            for change in &page.changes {
                let follow = cx.state.app.memory.apply_change(change);
                relist |= follow.relist;
                refresh |= follow.refresh_detail;
            }
            cx.state.app.memory.cursor = Some(page.next_since.max(since));
            if relist {
                cx.push(ClientAction::LoadMemories);
            }
            if refresh && let Some(memory_id) = open_detail(cx) {
                cx.push(ClientAction::LoadMemory {
                    memory_id,
                    revision: None,
                });
            }
            if page.has_more && page.next_since > since {
                cx.push(ClientAction::PollMemory);
            }
        }
        (ClientRequest::SaveMemory { .. }, ResponseData::MemorySaved(result)) => {
            let memory = &result.memory;
            cx.notify(
                NoticeLevel::Success,
                format!("Saved memory: {} ({})", name(memory), scope_label(memory)),
            );
            if let Some(guidance) = &result.index_guidance {
                cx.notify(NoticeLevel::Info, one_line(guidance, 300));
            }
            leave_remember(cx);
            written(cx, memory);
        }
        (ClientRequest::UpdateMemory { .. }, ResponseData::Memory(memory)) => {
            cx.notify(
                NoticeLevel::Success,
                format!(
                    "Updated memory: {} ({}), now revision {}",
                    name(&memory),
                    scope_label(&memory),
                    memory.summary.revision
                ),
            );
            if cx.state.ui.navigation.current().as_str() == routes::REMEMBER {
                leave_remember(cx);
            }
            written(cx, &memory);
        }
        (ClientRequest::DeleteMemory { .. }, ResponseData::Memory(memory)) => {
            cx.notify(
                NoticeLevel::Success,
                format!(
                    "Deleted memory: {}. Its history is kept: restore it from /memory",
                    name(&memory)
                ),
            );
            cx.state.app.memory.set_status(
                &memory.summary.memory_id,
                MemoryStatus::Deleted,
                memory.summary.revision,
            );
            written(cx, &memory);
        }
        (ClientRequest::RestoreMemory { from_revision, .. }, ResponseData::Memory(memory)) => {
            cx.notify(
                NoticeLevel::Success,
                format!(
                    "Restored memory: {} to revision {from_revision} (now revision {})",
                    name(&memory),
                    memory.summary.revision
                ),
            );
            written(cx, &memory);
        }
        (request, data) => return Some((request, data)),
    }
    None
}

fn missing(failure: &TuiFailure) -> bool {
    failure.rpc_code == Some(ErrorCode::MethodNotFound.as_i64())
        || (failure.is_unsupported() && failure.rpc_code.is_none())
}

fn conflict_reason<'f>(failure: &'f TuiFailure) -> Option<&'f str> {
    (failure.rpc_code == Some(ErrorCode::SessionConflict.as_i64()))
        .then(|| failure.detail("reason"))
        .flatten()
}

/// Reduces a failed memory request. Returns whether "retry" may repeat it.
#[allow(clippy::too_many_lines)]
pub(super) fn on_failure(
    cx: &mut Cx<'_>,
    request: &ClientRequest,
    failure: &TuiFailure,
    level: NoticeLevel,
    message: String,
) -> bool {
    let now = cx.state.now;
    match request {
        ClientRequest::ResolveInstructions { .. } => {
            let reason = if missing(failure) {
                format!("Listing instruction files is {NOT_AVAILABLE}")
            } else {
                format!(
                    "The instruction files could not be resolved: {}",
                    failure.message
                )
            };
            cx.state.app.memory.instructions_error = Some(reason);
            cx.state.ui.notifications.log_only(level, message, now);
            failure.is_retryable()
        }
        ClientRequest::ListMemories { .. } => {
            let reason = if missing(failure) {
                format!("Listing memories is {NOT_AVAILABLE}")
            } else {
                format!("The memories could not be listed: {}", failure.message)
            };
            cx.state.app.memory.list_error = Some(reason);
            cx.state.ui.notifications.log_only(level, message, now);
            failure.is_retryable()
        }
        ClientRequest::GetMemory { memory_id, .. }
        | ClientRequest::MemoryRevisions { memory_id, .. } => {
            if cx.state.app.memory.pending_edit.as_ref() == Some(memory_id) {
                cx.state.app.memory.pending_edit = None;
            }
            cx.notify(level, message);
            failure.is_retryable()
        }
        ClientRequest::MemoryChanges { .. } => {
            let resync = failure.rpc_code == Some(ErrorCode::CursorExpired.as_i64())
                || failure.rpc_code == Some(ErrorCode::CursorInvalid.as_i64());
            let from = failure
                .details
                .as_ref()
                .and_then(|d| d.get("resync_from"))
                .and_then(serde_json::Value::as_u64);
            if resync {
                // Re-list, then continue from the point the daemon named
                // (or, without one, from the newest change the list shows).
                let memory = &mut cx.state.app.memory;
                memory.resyncs = memory.resyncs.saturating_add(1);
                memory.cursor = None;
                memory.resync_from = from;
                cx.state.ui.notifications.log_only(
                    NoticeLevel::Info,
                    "memory change feed resynchronised: the list was loaded again",
                    now,
                );
                cx.push(ClientAction::LoadMemories);
            } else {
                cx.state.ui.notifications.log_only(level, message, now);
            }
            false
        }
        ClientRequest::SaveMemory { draft, .. } => {
            cx.state.ui.remember.saving = false;
            if conflict_reason(failure) == Some("already_exists") {
                let duplicates = NearDuplicate::from_details(failure.details.as_ref());
                let text = if duplicates.is_empty() {
                    format!(
                        "A memory named {} already exists in that scope: change the name",
                        one_line(&draft.name, 64)
                    )
                } else {
                    format!(
                        "A memory named {} already exists in that scope: pick it below to update \
                         it instead, or change the name",
                        one_line(&draft.name, 64)
                    )
                };
                let remember = &mut cx.state.ui.remember;
                if !duplicates.is_empty() {
                    remember.field = crate::screens::remember::FIRST_DUPLICATE;
                }
                remember.duplicates = duplicates;
                cx.notify(NoticeLevel::Warn, text);
                return false;
            }
            let text = if missing(failure) {
                format!("Saving a memory is {NOT_AVAILABLE}")
            } else {
                format!("Memory not saved: {}", failure.message)
            };
            cx.notify(NoticeLevel::Warn, text);
            false
        }
        ClientRequest::UpdateMemory { memory_id, .. }
        | ClientRequest::DeleteMemory { memory_id, .. }
        | ClientRequest::RestoreMemory { memory_id, .. } => {
            let what = match request {
                ClientRequest::UpdateMemory { .. } => "updated",
                ClientRequest::DeleteMemory { .. } => "deleted",
                _ => "restored",
            };
            if conflict_reason(failure) == Some("revision_conflict") {
                cx.notify(
                    NoticeLevel::Warn,
                    format!(
                        "Memory not {what}: it changed since it was loaded. It was reloaded; \
                         try again"
                    ),
                );
                cx.push(ClientAction::LoadMemory {
                    memory_id: memory_id.clone(),
                    revision: None,
                });
                cx.push(ClientAction::PollMemory);
                return false;
            }
            let text = if missing(failure) {
                format!("This memory operation is {NOT_AVAILABLE}")
            } else {
                format!("Memory not {what}: {}", failure.message)
            };
            cx.notify(NoticeLevel::Warn, text);
            false
        }
        _ => {
            cx.notify(level, message);
            true
        }
    }
}

#[cfg(test)]
mod tests;
