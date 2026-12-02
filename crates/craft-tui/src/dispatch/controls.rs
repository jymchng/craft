//! Session controls in the dispatcher: model change, compaction, context
//! and usage accounting, `@` file listing and the workspace diff.
//!
//! Like the rest of the dispatcher this is pure: handlers check UI-level
//! preconditions (a session is open, the server lists the method) and emit
//! requests; the server decides everything else and its refusals come back
//! as typed failures, matched on the JSON-RPC code and `details`, never on
//! message text.
//!
//! The `@` completion asks the daemon for the files below the directory
//! part of what is typed (`@src/ma` lists `src/`), debounced by
//! [`FILE_DEBOUNCE_MS`] on the state clock, and follows further pages only
//! while the popup has fewer matches than it can show.

use chrono::Duration;
use craft_protocol::ids::SessionId;

use super::Cx;
use crate::actions::{ClientAction, ModelChange, NavAction};
use crate::client::{ClientRequest, ResponseData};
use crate::events::{FailureKind, TuiFailure};
use crate::navigation::routes;
use crate::screens::conversation::completion::MAX_ROWS;
use crate::state::controls::{
    CONTEXT_COMPACTED, FILE_DEBOUNCE_MS, MAX_FILE_PAGES, PendingListing, listing_prefix,
};
use crate::state::{NOT_AVAILABLE, NoticeLevel};

/// `-32005`: the session is busy (a turn is active or queued).
const SESSION_CONFLICT: i64 = -32005;
/// `-32601`: the server does not implement the method.
const METHOD_NOT_FOUND: i64 = -32601;
/// Event types after which the context accounting is asked for again.
const CONTEXT_EVENTS: [&str; 4] = [
    "turn.completed",
    "turn.failed",
    "session.updated",
    CONTEXT_COMPACTED,
];

/// True for the requests this module answers.
pub(super) const fn is_control(request: &ClientRequest) -> bool {
    matches!(
        request,
        ClientRequest::ListModels
            | ClientRequest::SetModel { .. }
            | ClientRequest::Compact { .. }
            | ClientRequest::SessionContext { .. }
            | ClientRequest::SessionUsage { .. }
            | ClientRequest::ListFiles { .. }
            | ClientRequest::WorkspaceStatus { .. }
            | ClientRequest::WorkspaceDiff { .. }
    )
}

impl Cx<'_> {
    /// The reads of the session controls.
    pub(super) fn control_read(&mut self, action: ClientAction) {
        let caps = self.state.client.caps.controls;
        let session = self.open_id();
        match action {
            ClientAction::LoadModels => {
                if caps.model_list {
                    self.request(ClientRequest::ListModels);
                } else {
                    self.notify(
                        NoticeLevel::Info,
                        format!("The model list is {NOT_AVAILABLE}"),
                    );
                }
            }
            ClientAction::LoadContext => {
                if let (true, Some(session_id)) = (caps.context, session) {
                    self.request(ClientRequest::SessionContext { session_id });
                }
            }
            ClientAction::LoadUsage => {
                if let (true, Some(session_id)) = (caps.usage, session) {
                    self.request(ClientRequest::SessionUsage { session_id });
                }
            }
            ClientAction::LoadWorkspaceDiff => {
                let Some(session_id) = session else {
                    return;
                };
                if !(caps.workspace_status && caps.workspace_diff) {
                    self.notify(
                        NoticeLevel::Info,
                        format!("The workspace diff is {NOT_AVAILABLE}"),
                    );
                    return;
                }
                // Answers of an earlier load are stale: drop them, so that a
                // late failure cannot overwrite the fresh view.
                let stale: Vec<_> = self
                    .state
                    .client
                    .pending
                    .iter()
                    .filter(|p| {
                        matches!(
                            p.request,
                            ClientRequest::WorkspaceStatus { .. }
                                | ClientRequest::WorkspaceDiff { .. }
                        )
                    })
                    .map(|p| p.id)
                    .collect();
                for id in stale {
                    self.state.client.finish(id);
                    self.fx.push(crate::actions::Effect::Cancel(id));
                }
                let controls = &mut self.state.app.controls;
                controls.diff_error = None;
                controls.status = None;
                controls.diff = None;
                controls.file_diffs.clear();
                self.request(ClientRequest::WorkspaceStatus {
                    session_id: session_id.clone(),
                });
                self.request(ClientRequest::WorkspaceDiff {
                    session_id,
                    paths: Vec::new(),
                });
            }
            ClientAction::LoadFileDiff(path) => {
                if let (true, Some(session_id)) = (caps.workspace_diff, session) {
                    self.request(ClientRequest::WorkspaceDiff {
                        session_id,
                        paths: vec![path],
                    });
                }
            }
            _ => {}
        }
    }

    /// `session.set_model` for the open session.
    pub(super) fn set_model(&mut self, session_id: SessionId, change: ModelChange) {
        if !self.state.client.caps.controls.set_model {
            self.notify(
                NoticeLevel::Warn,
                format!("Changing the model is {NOT_AVAILABLE}"),
            );
            return;
        }
        if change.is_empty() {
            let current = crate::layouts::status::model(self.state)
                .unwrap_or_else(|| "the default".to_owned());
            self.notify(NoticeLevel::Info, format!("Kept model as {current}"));
            if self.state.ui.navigation.current().as_str() == routes::MODEL {
                self.push(NavAction::Back);
            }
            return;
        }
        let pending = self
            .state
            .client
            .is_pending(|r| matches!(r, ClientRequest::SetModel { .. }));
        if pending {
            self.notify(NoticeLevel::Info, "A model change is already on its way");
            return;
        }
        self.request(ClientRequest::SetModel {
            session_id,
            provider: change.provider,
            model: change.model,
            effort: change.effort,
        });
    }

    /// `session.compact` for the open session.
    pub(super) fn compact(&mut self, session_id: SessionId, instructions: Option<String>) {
        if !self.state.client.caps.controls.compact {
            self.notify(
                NoticeLevel::Warn,
                format!("Compaction on request is {NOT_AVAILABLE}"),
            );
            return;
        }
        let pending = self
            .state
            .client
            .is_pending(|r| matches!(r, ClientRequest::Compact { .. }));
        if pending {
            self.notify(
                NoticeLevel::Info,
                "A compaction request is already on its way",
            );
            return;
        }
        let key = self.state.client.mint_key();
        self.request(ClientRequest::Compact {
            session_id,
            key,
            instructions,
        });
    }

    /// Keeps the `@` listing in step with the composer: schedules a debounced
    /// request for a directory that is not listed yet, sends it once the
    /// debounce passed, and follows the next page while the popup has fewer
    /// matches than rows.
    pub(super) fn settle_listing(&mut self) {
        let Some(prefix) = self.wanted_listing() else {
            self.state.ui.controls.listing = None;
            return;
        };
        let Some(session_id) = self.open_id() else {
            return;
        };
        let in_flight = |cx: &Self| {
            cx.state.client.is_pending(
                |r| matches!(r, ClientRequest::ListFiles { prefix: p, .. } if p == &prefix),
            )
        };
        if let Some(listing) = self.state.app.controls.listing(&prefix) {
            self.state.ui.controls.listing = None;
            let more = listing
                .next_cursor
                .clone()
                .filter(|_| listing.pages < MAX_FILE_PAGES);
            let Some(cursor) = more else {
                return;
            };
            let shown = self.completion().map_or(0, |c| c.items.len());
            if shown < MAX_ROWS && !in_flight(self) {
                self.request(ClientRequest::ListFiles {
                    session_id,
                    prefix,
                    cursor: Some(cursor),
                });
            }
            return;
        }
        if in_flight(self) {
            return;
        }
        let now = self.state.now;
        match &self.state.ui.controls.listing {
            Some(pending) if pending.prefix == prefix => {
                if now >= pending.due {
                    self.state.ui.controls.listing = None;
                    self.request(ClientRequest::ListFiles {
                        session_id,
                        prefix,
                        cursor: None,
                    });
                }
            }
            _ => {
                self.state.ui.controls.listing = Some(PendingListing {
                    prefix,
                    due: now + Duration::milliseconds(FILE_DEBOUNCE_MS),
                });
            }
        }
    }

    /// The directory the `@` completion needs listed right now, if any.
    fn wanted_listing(&self) -> Option<String> {
        let controls = &self.state.app.controls;
        if !self.state.client.caps.controls.list_files
            || controls.listing_error.is_some()
            || self.state.view().is_none()
            || !self.on_conversation()
            || self.state.ui.overlays.dialog.is_some()
        {
            return None;
        }
        let composer = &self.state.ui.conversation.composer;
        let (_, token) = composer.token_before_cursor();
        let query = token.strip_prefix('@')?;
        if self.state.ui.conversation.completion.dismissed.as_deref()
            == Some(composer.text().as_str())
        {
            return None;
        }
        Some(listing_prefix(query).to_owned())
    }

    /// After a model change: the picker closes and the context accounting
    /// (window, model) is asked for again.
    pub(super) fn after_model_set(&mut self) {
        if self.state.ui.navigation.current().as_str() == routes::MODEL {
            self.push(NavAction::Back);
        }
        self.push(ClientAction::LoadContext);
    }
}

/// A session event was applied: refresh what depends on it.
pub(super) fn after_event(cx: &mut Cx<'_>, event_type: &str, live: bool) {
    if !live {
        return;
    }
    if CONTEXT_EVENTS.contains(&event_type) {
        cx.push(ClientAction::LoadContext);
    }
    let usage_shown = cx.state.app.controls.usage.is_some()
        || cx.state.ui.navigation.current().as_str() == routes::USAGE;
    if event_type == "turn.completed" && usage_shown {
        cx.push(ClientAction::LoadUsage);
    }
}

/// A session was opened (or closed with `None`): answers about the previous
/// one are dropped and the context accounting is asked for.
pub(super) fn session_changed(cx: &mut Cx<'_>, session: Option<SessionId>) {
    let opened = session.is_some();
    cx.state.app.controls.reset_session(session);
    cx.state.ui.controls.listing = None;
    cx.state.ui.controls.diff = crate::state::controls::DiffUi::default();
    if opened {
        cx.push(ClientAction::LoadContext);
    }
}

fn same_session(cx: &Cx<'_>, session: &SessionId) -> bool {
    cx.state.session_id() == Some(session)
}

fn model_name(session: &craft_protocol::dto::Session) -> String {
    let config = &session.configuration;
    match (&config.provider, &config.model) {
        (Some(provider), Some(model)) => format!("{provider}/{model}"),
        (None, Some(model)) => model.clone(),
        _ => "the default model".to_owned(),
    }
}

/// Reduces a successful answer. Returns the pair when it is not a session
/// control.
pub(super) fn on_success(
    cx: &mut Cx<'_>,
    request: ClientRequest,
    data: ResponseData,
) -> Option<(ClientRequest, ResponseData)> {
    match (request, data) {
        (ClientRequest::ListModels, ResponseData::Models { items, truncated }) => {
            let controls = &mut cx.state.app.controls;
            controls.models = Some(items);
            controls.models_truncated = truncated;
            let current = crate::screens::model::current_index(&cx.state.app);
            let picker = &mut cx.state.ui.controls.model;
            picker.placed = current.is_some();
            picker.selected = current.unwrap_or(0);
        }
        (ClientRequest::SetModel { session_id, .. }, ResponseData::ModelSet(result)) => {
            let session = result.session;
            let name = model_name(&session);
            if let Some(view) = cx.state.app.open.as_mut()
                && view.session.id == session.id
                && view.session.revision <= session.revision
            {
                view.session = session.clone();
                view.touch();
            }
            cx.state.app.upsert_session(session);
            let effort = cx
                .state
                .app
                .sessions
                .iter()
                .find(|s| s.id == session_id)
                .and_then(|s| s.configuration.reasoning_effort.clone())
                .map(|effort| format!(" with {effort} effort"))
                .unwrap_or_default();
            cx.notify(
                NoticeLevel::Success,
                format!("Set model to {name}{effort}; it applies from the next turn"),
            );
            cx.after_model_set();
        }
        (ClientRequest::Compact { session_id, .. }, ResponseData::Compaction(result)) => {
            if let Some(view) = cx.state.app.open.as_mut()
                && view.session.id == session_id
            {
                view.note_turn(result.turn);
            }
            cx.notify(NoticeLevel::Info, "Compacting conversation...");
        }
        (ClientRequest::SessionContext { session_id }, ResponseData::Context(context)) => {
            if same_session(cx, &session_id) {
                cx.state.app.controls.context = Some(*context);
            }
        }
        (ClientRequest::SessionUsage { session_id }, ResponseData::Usage(usage)) => {
            if same_session(cx, &session_id) {
                cx.state.app.controls.usage = Some(*usage);
            }
        }
        (
            ClientRequest::ListFiles {
                session_id,
                prefix,
                cursor,
            },
            ResponseData::Files(result),
        ) => {
            if same_session(cx, &session_id) {
                cx.state.app.controls.add_page(
                    &prefix,
                    cursor.is_none(),
                    result.items,
                    result.page.next_cursor,
                    result.source,
                    result.truncated,
                );
            }
        }
        (ClientRequest::WorkspaceStatus { session_id }, ResponseData::GitStatus(status)) => {
            if same_session(cx, &session_id) {
                cx.state.app.controls.status = Some(*status);
            }
        }
        (ClientRequest::WorkspaceDiff { session_id, paths }, ResponseData::Diff(diff)) => {
            if same_session(cx, &session_id) {
                let controls = &mut cx.state.app.controls;
                if paths.is_empty() {
                    controls.diff = Some(*diff);
                } else {
                    for file in diff.files {
                        controls.add_file_diff(file);
                    }
                }
            }
        }
        (request, data) => return Some((request, data)),
    }
    None
}

fn model_refusal(failure: &TuiFailure) -> String {
    match failure.detail("code") {
        Some("unknown_model") => format!("unknown model ({})", failure.message),
        Some("unknown_provider") => format!("unknown provider ({})", failure.message),
        Some("reasoning_unsupported") => {
            "this model does not support a reasoning effort; choose `default`".to_owned()
        }
        _ => failure.message.clone(),
    }
}

/// Reduces a failed session-control request. Returns whether "retry" may
/// repeat it.
pub(super) fn on_failure(
    cx: &mut Cx<'_>,
    request: &ClientRequest,
    failure: &TuiFailure,
    level: NoticeLevel,
    message: String,
) -> bool {
    let missing = failure.rpc_code == Some(METHOD_NOT_FOUND)
        || (failure.is_unsupported() && failure.rpc_code.is_none());
    let now = cx.state.now;
    match request {
        ClientRequest::SetModel { .. } => {
            let text = if missing {
                format!("Changing the model is {NOT_AVAILABLE}")
            } else {
                format!("Model not changed: {}", model_refusal(failure))
            };
            cx.notify(NoticeLevel::Warn, text);
            false
        }
        ClientRequest::Compact { .. } => {
            let busy =
                failure.rpc_code == Some(SESSION_CONFLICT) || failure.kind == FailureKind::Conflict;
            let text = if busy {
                "Cannot compact now: a turn is running or queued. Run /compact after the \
                 current turn"
                    .to_owned()
            } else if missing {
                format!("Compaction on request is {NOT_AVAILABLE}")
            } else {
                format!("Compaction failed: {}", failure.message)
            };
            cx.notify(if busy { NoticeLevel::Warn } else { level }, text);
            !busy && failure.is_retryable()
        }
        ClientRequest::SessionContext { .. } | ClientRequest::SessionUsage { .. } => {
            // Background reads: the status line and the overlay show
            // "unknown" instead; the log keeps the reason.
            cx.state.ui.notifications.log_only(level, message, now);
            false
        }
        ClientRequest::ListFiles { prefix, .. } => {
            // `@` falls back to the paths seen in the session.
            let reason = failure
                .detail("reason")
                .map_or_else(|| failure.message.clone(), str::to_owned);
            cx.state.app.controls.listing_error = Some(reason);
            cx.state.ui.notifications.log_only(
                level,
                format!(
                    "files of `{prefix}` could not be listed: {}",
                    failure.message
                ),
                now,
            );
            false
        }
        ClientRequest::WorkspaceStatus { .. } | ClientRequest::WorkspaceDiff { .. } => {
            let reason = if missing {
                format!("The workspace diff is {NOT_AVAILABLE}")
            } else if failure.is_unsupported() {
                // `-32009`: not a git repository (the reason says why).
                format!(
                    "No diff: {}",
                    failure
                        .detail("reason")
                        .unwrap_or("the workspace is not a git repository")
                )
            } else {
                format!("The diff could not be loaded: {}", failure.message)
            };
            if cx.state.app.controls.diff_error.as_ref() != Some(&reason) {
                cx.notify(NoticeLevel::Info, reason.clone());
            }
            cx.state.app.controls.diff_error = Some(reason);
            failure.is_retryable()
        }
        _ => {
            cx.notify(level, message);
            true
        }
    }
}

#[cfg(test)]
mod tests;
