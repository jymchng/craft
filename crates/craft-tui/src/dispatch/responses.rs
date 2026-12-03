//! Reduction of server-originated events into the application and client
//! state layers: answers to client requests (correlated by request id) and
//! the session event stream.
//!
//! This is the only code that writes the application cache. Everything it
//! writes comes from the server, which is what keeps the cache a projection.

use craft_protocol::dto::{
    ApprovalRequest, ApprovalScope, ApprovalStatus, Session, SessionSnapshot, SessionStatus,
    TurnStatus,
};
use craft_protocol::events::event_types as et;
use craft_protocol::ids::SessionId;

use super::Cx;
use crate::actions::{AppCommand, ClientAction, NavAction, NavTarget, TuiAction, UiAction};
use crate::client::{ClientRequest, ClientResponse, Opened, ResponseData, SessionOp};
use crate::events::{AppEvent, ErrorClass, FailureKind, StreamEvent, TuiFailure};
use crate::navigation::routes;
use crate::state::{
    Dialog, FailedRequest, MAX_APPROVALS, MAX_SESSIONS, MAX_WORKSPACES, NOT_AVAILABLE, NoticeLevel,
    SessionNotice, SessionView, StreamLink, SubscriptionState,
};

pub(super) fn on_app_event(cx: &mut Cx<'_>, event: AppEvent) {
    match event {
        AppEvent::Session { session_id, event } => on_stream(cx, &session_id, event),
        // Presence is informational; the foundation does not present it yet.
        AppEvent::Presence(_) => {}
        AppEvent::Feed(event) => cx.on_feed_event(event),
    }
}

fn on_stream(cx: &mut Cx<'_>, session_id: &SessionId, event: StreamEvent) {
    if cx.state.session_id() != Some(session_id) {
        // An event of a session that is no longer open: nothing to project.
        return;
    }
    let live = matches!(cx.state.client.link(), Some(StreamLink::Live));
    let (Some(view), Some(subscription)) = (
        cx.state.app.open.as_mut(),
        cx.state.client.subscription.as_mut(),
    ) else {
        return;
    };
    let mut refresh = false;
    match event {
        StreamEvent::Event(envelope) => {
            cx.state.client.stats.session_events += 1;
            let undecodable = view.undecodable_events;
            let notices = view.apply_event(&envelope);
            // A known event whose payload this version cannot decode left the
            // projection behind the server: reload it from the snapshot. So
            // does a session that waits for an approval this client has not
            // seen (`permission.requested` is only sent to clients that
            // declare `interactive_approval`).
            refresh = view.undecodable_events > undecodable
                || (envelope.event_type == et::SESSION_STATUS_CHANGED
                    && view.session.status == SessionStatus::WaitingForApproval
                    && view.pending_approvals.is_empty());
            // A state change of an item or a tool is emphasised for a moment:
            // keep animation frames coming for that long.
            let kind = envelope.event_type.as_str();
            let transition = (kind.starts_with("item.") || kind.starts_with("tool.execution."))
                && !et::is_partial_content(kind);
            if transition && live {
                let animation = &mut cx.state.ui.animation;
                let hold = animation.specs.flash.failure + animation.specs.tick;
                animation.hold(hold);
            }
            // Replayed history is not news: only live events raise toasts.
            if live {
                for notice in notices {
                    session_notice(cx, notice);
                }
            }
            super::controls::after_event(cx, &envelope.event_type, live);
            super::permissions::after_event(cx, &envelope.event_type, live);
            super::subagents::after_event(cx, &envelope.event_type, live);
        }
        StreamEvent::Delta(delta) => {
            view.apply_live_delta(&delta.item_id, &delta.field, delta.offset, &delta.delta);
        }
        StreamEvent::Live { .. } => subscription.link = StreamLink::Live,
        StreamEvent::Reconnecting { attempt, cause } => {
            subscription.link = StreamLink::Reconnecting { attempt, cause };
        }
        StreamEvent::Reconnected { .. } => {
            subscription.link = StreamLink::Replaying;
            subscription.reconnects += 1;
        }
        StreamEvent::Resynced(snapshot) => {
            view.rebuild(*snapshot);
            subscription.link = StreamLink::Replaying;
            subscription.resyncs += 1;
            cx.notify(
                NoticeLevel::Info,
                "Too much was missed to replay; the session was reloaded from a snapshot",
            );
        }
        StreamEvent::Ended(reason) => {
            let reason = reason.unwrap_or_else(|| "the stream was closed".to_owned());
            subscription.link = StreamLink::Ended {
                reason: reason.clone(),
            };
            cx.notify(NoticeLevel::Warn, format!("Live updates stopped: {reason}"));
        }
    }
    if refresh {
        refresh_snapshot(cx, session_id.clone());
    }
}

/// Asks for a fresh `event.snapshot` of the open session. At most one is in
/// flight (identical reads are not repeated); a refresh wanted meanwhile is
/// issued when that one answers.
fn refresh_snapshot(cx: &mut Cx<'_>, session_id: SessionId) {
    if cx
        .request(ClientRequest::RefreshSnapshot { session_id })
        .is_none()
        && let Some(subscription) = cx.state.client.subscription.as_mut()
    {
        subscription.refresh_again = true;
    }
}

/// Applies the answer of [`refresh_snapshot`]. A snapshot older than what
/// the stream already delivered is not applied (it would lose those events);
/// another one is asked for instead.
fn refreshed(cx: &mut Cx<'_>, session_id: SessionId, snapshot: SessionSnapshot) {
    let Some(view) = cx.state.app.open.as_mut() else {
        return;
    };
    if view.session.id != session_id {
        return;
    }
    let mut again = snapshot.last_event_sequence < view.last_sequence;
    if !again {
        view.refresh(snapshot);
    }
    if let Some(subscription) = cx.state.client.subscription.as_mut() {
        subscription.refreshes += 1;
        again |= std::mem::take(&mut subscription.refresh_again);
    }
    if again {
        refresh_snapshot(cx, session_id);
    }
}

fn session_notice(cx: &mut Cx<'_>, notice: SessionNotice) {
    match notice {
        SessionNotice::TurnFinished { status, error, .. } => match status {
            TurnStatus::Completed => cx.notify(NoticeLevel::Success, "Turn completed"),
            TurnStatus::Failed => {
                let detail = error.unwrap_or_else(|| "no details".to_owned());
                cx.notify(NoticeLevel::Error, format!("Turn failed: {detail}"));
            }
            TurnStatus::Interrupted => cx.notify(NoticeLevel::Info, "Turn interrupted"),
            TurnStatus::Cancelled => cx.notify(NoticeLevel::Info, "Turn cancelled"),
            _ => {}
        },
        SessionNotice::ApprovalRequested(approval) => {
            cx.notify(
                NoticeLevel::Warn,
                format!("Approval requested: {}", approval.action_description),
            );
        }
        SessionNotice::ApprovalResolved {
            approval_id,
            status,
            decided_by,
        } => {
            // This client's own decision is reported by its response.
            let own = cx.state.client.is_pending(|request| {
                matches!(request, ClientRequest::DecideApproval { approval_id: id, .. } if id == &approval_id)
            });
            if !own {
                let text = match (status, decided_by) {
                    (ApprovalStatus::Expired, _) => {
                        "Approval expired: nobody decided in time".to_owned()
                    }
                    (status, Some(who)) => format!("Approval {status} by {who}"),
                    (status, None) => format!("Approval {status} (decided elsewhere)"),
                };
                cx.notify(NoticeLevel::Info, text);
            }
        }
        SessionNotice::ChildFinished { success, task, .. } => {
            if success {
                cx.notify(
                    NoticeLevel::Success,
                    format!("Child agent finished: {task}"),
                );
            } else {
                cx.notify(NoticeLevel::Error, format!("Child agent failed: {task}"));
            }
        }
        SessionNotice::RuntimeRecovering => {
            cx.notify(NoticeLevel::Warn, "The runtime is recovering");
        }
        SessionNotice::RuntimeRecovered => cx.notify(NoticeLevel::Success, "The runtime recovered"),
        SessionNotice::SessionFinished { failed: true } => {
            cx.notify(NoticeLevel::Error, "Session failed");
        }
        SessionNotice::SessionFinished { failed: false } => {
            cx.notify(NoticeLevel::Success, "Session completed");
        }
    }
}

pub(super) fn on_response(cx: &mut Cx<'_>, response: ClientResponse) {
    // A response without a pending entry belongs to a request that was
    // cancelled locally: it is ignored.
    let Some(pending) = cx.state.client.finish(response.id) else {
        return;
    };
    // The feed subscription answers by generation (its request id).
    if matches!(pending.request, ClientRequest::FeedSubscribe { .. }) {
        cx.hub_feed_answered(response.id, &pending.request, response.result);
        return;
    }
    match response.result {
        Ok(data) => on_success(cx, pending.request, data),
        Err(failure) => on_failure(cx, pending.request, failure),
    }
}

fn on_failure(cx: &mut Cx<'_>, request: ClientRequest, failure: TuiFailure) {
    cx.state.client.stats.failures += 1;
    let label = request.label();
    let level = NoticeLevel::from(failure.class);
    let message = if failure.is_unsupported() {
        format!("{label}: {NOT_AVAILABLE}")
    } else {
        format!("{label} failed: {}", failure.message)
    };
    let mut retryable = true;
    match &request {
        ClientRequest::FeedReplay { .. } => {
            retryable = false;
            cx.hub_feed_page_failed(&failure);
        }
        ClientRequest::GetHubPreferences | ClientRequest::SetHubPreferences { .. } => {
            retryable = false;
            cx.hub_prefs_failed(&request, &failure);
        }
        ClientRequest::MarkSeen { .. } => {
            // The marker is a convenience: the next open sets it again.
            retryable = false;
            let now = cx.state.now;
            cx.state.ui.notifications.log_only(level, message, now);
        }
        ClientRequest::ListSessionApprovals { .. } => {
            retryable = false;
            let now = cx.state.now;
            cx.state.ui.notifications.log_only(level, message, now);
        }
        ClientRequest::PeekTranscript { session_id } => {
            retryable = false;
            let reason = if failure.is_unsupported() {
                format!("the transcript is {NOT_AVAILABLE}")
            } else {
                failure.message.clone()
            };
            cx.hub_peek_failed(session_id, reason);
            let now = cx.state.now;
            cx.state.ui.notifications.log_only(level, message, now);
        }
        ClientRequest::DispatchSession { text, .. } => {
            retryable = false;
            let input = &mut cx.state.ui.hub.input;
            if input.is_empty() {
                input.set_text(text);
            }
            cx.notify(
                level,
                format!("{message}. Your text was kept; press Enter to try again"),
            );
        }
        ClientRequest::DispatchTurn {
            session_id, text, ..
        } => {
            retryable = false;
            let detail = failure.message.clone();
            cx.hub_dispatch_turn_failed(session_id, text, &detail);
            cx.hub_after_action();
        }
        ClientRequest::RenameSession { .. } if failure.kind == FailureKind::Conflict => {
            retryable = false;
            cx.notify(
                NoticeLevel::Warn,
                "The session changed elsewhere; the list was refreshed, rename it again",
            );
            cx.hub_after_action();
        }
        ClientRequest::ListSessions | ClientRequest::ListApprovals => {
            if matches!(request, ClientRequest::ListSessions) && cx.hub_visible() {
                let hub = &mut cx.state.ui.hub;
                hub.poll_failures = hub.poll_failures.saturating_add(1);
            }
            // Periodic refreshes fail repeatedly while the connection is
            // down: the connection banner covers that. The failure is still
            // recorded, and shown once if nothing was ever loaded.
            let now = cx.state.now;
            let first_load =
                matches!(request, ClientRequest::ListSessions) && !cx.state.app.sessions_loaded;
            if first_load && failure.class != ErrorClass::Connection {
                cx.notify(level, message);
            } else if !failure.is_unsupported() {
                cx.state.ui.notifications.log_only(level, message, now);
            }
        }
        ClientRequest::StartTurn {
            key, text, skills, ..
        } => {
            // The text goes back to the user: nothing typed is ever lost, and
            // submitting it again reuses nothing but the text (a new key).
            retryable = false;
            let conversation = &mut cx.state.ui.conversation;
            if conversation.sending.as_ref().is_some_and(|s| &s.key == key) {
                conversation.sending = None;
            }
            if conversation.composer.is_empty() {
                conversation.composer.set_text(text);
            } else {
                conversation.queue.push_front(crate::state::QueuedInput {
                    key: key.clone(),
                    text: text.clone(),
                    skills: skills.clone(),
                    mark: crate::state::QueuedInput::AT_TURN_END,
                });
                conversation.queue_paused = true;
            }
            cx.notify(
                level,
                format!("{message}. Your text was kept; submit it again"),
            );
        }
        ClientRequest::Steer { text, .. } => {
            // The turn may have ended in the meantime. The text goes to the
            // head of the queue and is sent when no turn is active.
            retryable = false;
            cx.requeue_unsent(text.clone());
            cx.notify(
                level,
                format!("{message}. Your text was kept in the queue"),
            );
        }
        ClientRequest::DecideApproval { .. } if failure.kind == FailureKind::Conflict => {
            retryable = false;
            cx.notify(NoticeLevel::Warn, "That approval was already decided");
            cx.push(ClientAction::Refresh);
        }
        ClientRequest::GetWorkspace(id) => {
            // The header and status line simply do without the workspace.
            retryable = false;
            if !cx.state.app.unknown_workspaces.contains(id) {
                cx.state.app.unknown_workspaces.push(id.clone());
                cx.state.app.unknown_workspaces.truncate(MAX_WORKSPACES);
            }
            let now = cx.state.now;
            cx.state.ui.notifications.log_only(level, message, now);
        }
        ClientRequest::ListWorkspaces
        | ClientRequest::ListProcesses { .. }
        | ClientRequest::SessionTree { .. } => {
            retryable = false;
            if failure.is_unsupported() {
                cx.notify(
                    NoticeLevel::Info,
                    format!("{message}; showing what the event stream reported"),
                );
            } else {
                cx.notify(level, message);
            }
        }
        ClientRequest::ListCheckpoints { .. } => {
            // The picker cannot show anything: close it instead of loading forever.
            if matches!(cx.state.ui.overlays.dialog, Some(Dialog::Rewind(_))) {
                cx.state.ui.overlays.dialog = None;
            }
            retryable = false;
            cx.notify(level, message);
        }
        request if super::controls::is_control(request) => {
            retryable = super::controls::on_failure(cx, request, &failure, level, message);
        }
        request if super::permissions::is_permission(request) => {
            retryable = super::permissions::on_failure(cx, request, &failure, level, message);
        }
        ClientRequest::Subagent(inner) => {
            retryable = super::subagents::on_failure(cx, inner, &failure, level, message);
        }
        ClientRequest::CreateSession(_) => {
            // The first message typed into the form is not lost.
            let conversation = &mut cx.state.ui.conversation;
            if let Some(text) = conversation.pending_initial.take()
                && conversation.composer.is_empty()
            {
                conversation.composer.set_text(&text);
            }
            cx.notify(level, message);
        }
        _ => cx.notify(level, message),
    }
    if retryable && failure.kind != FailureKind::Cancelled {
        cx.state.client.last_failure = Some(FailedRequest {
            request,
            failure,
            at: cx.state.now,
        });
    }
}

fn announce_session_changes(cx: &mut Cx<'_>, fresh: &[Session]) {
    if !cx.state.app.sessions_loaded {
        return;
    }
    let open = cx.state.session_id().cloned();
    let mut news = Vec::new();
    for session in fresh {
        if open.as_ref() == Some(&session.id) {
            continue; // the open session reports through its event stream
        }
        let before = cx.state.app.sessions.iter().find(|s| s.id == session.id);
        if before.is_none_or(|b| b.status == session.status) {
            continue;
        }
        match session.status {
            SessionStatus::Completed => {
                news.push((
                    NoticeLevel::Success,
                    format!("\"{}\" completed", session.title),
                ));
            }
            SessionStatus::Failed => {
                news.push((NoticeLevel::Error, format!("\"{}\" failed", session.title)));
            }
            SessionStatus::WaitingForInput => {
                news.push((
                    NoticeLevel::Warn,
                    format!("\"{}\" is waiting for input", session.title),
                ));
            }
            SessionStatus::Recovering => {
                news.push((
                    NoticeLevel::Warn,
                    format!("\"{}\" is recovering", session.title),
                ));
            }
            _ => {}
        }
    }
    for (level, text) in news.into_iter().take(3) {
        cx.notify(level, text);
    }
}

fn announce_new_approvals(cx: &mut Cx<'_>, fresh: &[ApprovalRequest]) {
    let open = cx.state.session_id().cloned();
    let new = fresh
        .iter()
        .filter(|a| open.as_ref() != Some(&a.session_id))
        .filter(|a| !cx.state.app.approvals.iter().any(|known| known.id == a.id))
        .count();
    if new > 0 {
        cx.notify(
            NoticeLevel::Warn,
            format!("{new} approval(s) waiting in other sessions (Alt+A)"),
        );
    }
}

fn opened(cx: &mut Cx<'_>, session_id: &SessionId, opened: Opened) {
    let Opened {
        snapshot,
        attachment,
        live,
    } = opened;
    let session = snapshot.session.clone();
    let seen = snapshot.last_event_sequence;
    let reload = cx.state.session_id() == Some(session_id);
    if reload {
        if let Some(view) = cx.state.app.open.as_mut() {
            view.rebuild(snapshot);
        }
    } else {
        cx.state.app.open = Some(SessionView::from_snapshot(snapshot));
        cx.state.app.tree = None;
        super::controls::session_changed(cx, Some(session_id.clone()));
        super::permissions::session_changed(cx, Some(session_id.clone()));
        super::subagents::session_changed(cx, session_id);
        cx.state.ui.conversation.unpark(session_id);
        if let Some(text) = cx.state.ui.conversation.pending_initial.take() {
            cx.push(AppCommand::SendMessage(text));
        }
    }
    if let Some(workspace) = &session.workspace_id {
        let app = &cx.state.app;
        let known = app.workspaces.iter().any(|w| &w.id == workspace)
            || app.unknown_workspaces.contains(workspace);
        if !known {
            cx.request(ClientRequest::GetWorkspace(workspace.clone()));
        }
    }
    let previous = cx.state.client.subscription.take().filter(|_| reload);
    cx.state.client.subscription = Some(SubscriptionState {
        session_id: session_id.clone(),
        link: if live {
            StreamLink::Connecting
        } else {
            StreamLink::Unavailable
        },
        resyncs: previous.as_ref().map_or(0, |p| p.resyncs),
        reconnects: previous.as_ref().map_or(0, |p| p.reconnects),
        refreshes: previous.as_ref().map_or(0, |p| p.refreshes),
        refresh_again: false,
        attachment: attachment
            .map(|a| a.id)
            .or_else(|| previous.and_then(|p| p.attachment)),
    });
    cx.state.app.upsert_session(session);
    // Opening (or attaching to) a session is looking at it.
    cx.hub_mark_seen(session_id, seen);
}

fn close_if_open(cx: &mut Cx<'_>, session_id: &SessionId) {
    if cx.state.session_id() == Some(session_id) {
        cx.close_session();
    }
}

#[allow(clippy::too_many_lines)]
fn on_success(cx: &mut Cx<'_>, request: ClientRequest, data: ResponseData) {
    let Some((request, data)) = super::controls::on_success(cx, request, data) else {
        return;
    };
    let Some((request, data)) = super::permissions::on_success(cx, request, data) else {
        return;
    };
    let Some((request, data)) = super::subagents::on_success(cx, request, data) else {
        return;
    };
    if matches!(
        request,
        ClientRequest::ListSessions | ClientRequest::ListApprovals
    ) {
        let again = request.clone();
        on_hub_success(cx, request, data);
        cx.hub_lists_answered(&again);
        return;
    }
    on_hub_success(cx, request, data);
}

#[allow(clippy::too_many_lines)]
fn on_hub_success(cx: &mut Cx<'_>, request: ClientRequest, data: ResponseData) {
    match (request, data) {
        (request @ ClientRequest::FeedReplay { .. }, ResponseData::FeedPage(page)) => {
            cx.hub_feed_page(&request, *page);
        }
        (ClientRequest::MarkSeen { .. }, ResponseData::Seen(result)) => cx.hub_seen(&result),
        (
            request @ (ClientRequest::GetHubPreferences | ClientRequest::SetHubPreferences { .. }),
            ResponseData::HubPreferences(result),
        ) => cx.hub_prefs_answered(&request, *result),
        (ClientRequest::ListSessions, ResponseData::Sessions(mut sessions)) => {
            sessions.truncate(MAX_SESSIONS);
            // A list asked for before a hub dispatch returned does not know
            // the new session yet: keep its row until a list does.
            let starting = &cx.state.ui.hub.starting;
            let missing: Vec<_> = cx
                .state
                .app
                .sessions
                .iter()
                .filter(|s| starting.contains(&s.id) && !sessions.iter().any(|x| x.id == s.id))
                .cloned()
                .collect();
            sessions.splice(0..0, missing);
            sessions.truncate(MAX_SESSIONS);
            let same = cx.state.app.sessions_loaded && cx.state.app.sessions == sessions;
            announce_session_changes(cx, &sessions);
            let approvals = cx.state.app.approvals.len();
            cx.hub_sessions_listed(&sessions);
            let pruned = cx.state.app.approvals.len() != approvals;
            if same && !pruned {
                cx.unchanged = true;
            } else {
                cx.state.app.sessions = sessions;
            }
            cx.state.app.sessions_loaded = true;
        }
        (
            ClientRequest::ListSessionApprovals { session_id },
            ResponseData::Approvals(approvals),
        ) => cx.hub_session_approvals(&session_id, approvals),
        (ClientRequest::PeekTranscript { session_id }, ResponseData::History(page)) => {
            cx.hub_peek_loaded(&session_id, page);
        }
        (ClientRequest::DispatchSession { text, key, .. }, ResponseData::Session(session)) => {
            let title = session.title.clone();
            cx.hub_dispatched(*session, text, key);
            cx.notify(
                NoticeLevel::Success,
                format!("Started \"{title}\" in the background"),
            );
        }
        (ClientRequest::DispatchTurn { .. }, ResponseData::Turn(_)) => cx.hub_after_action(),
        (ClientRequest::RenameSession { .. }, ResponseData::Session(session)) => {
            let title = session.title.clone();
            cx.state.app.upsert_session(*session);
            cx.notify(NoticeLevel::Success, format!("Renamed to \"{title}\""));
        }
        (ClientRequest::ListApprovals, ResponseData::Approvals(mut approvals)) => {
            approvals.retain(|a| a.status == ApprovalStatus::Pending);
            approvals.truncate(MAX_APPROVALS);
            announce_new_approvals(cx, &approvals);
            cx.state.app.approvals = approvals;
        }
        (ClientRequest::OpenSession { session_id, .. }, ResponseData::Opened(result)) => {
            opened(cx, &session_id, *result);
        }
        (ClientRequest::LoadHistory { .. }, ResponseData::History(page)) => {
            let added = cx.state.app.open.as_mut().map_or(0, |view| {
                view.prepend_history(page.entries, page.has_more_before, page.cursor)
            });
            if added == 0 {
                cx.notify(NoticeLevel::Info, "No older history");
            }
        }
        (ClientRequest::StartTurn { key, .. }, ResponseData::Turn(turn)) => {
            let conversation = &mut cx.state.ui.conversation;
            if conversation.sending.as_ref().is_some_and(|s| s.key == key) {
                conversation.sending = None;
            }
            if let Some(view) = cx.state.app.open.as_mut()
                && view.session.id == turn.session_id
            {
                view.note_turn(*turn);
            }
        }
        (ClientRequest::Steer { .. }, _) => {
            cx.notify(NoticeLevel::Info, "Guidance sent to the running turn");
        }
        (ClientRequest::CreateSession(_), ResponseData::Session(session)) => {
            let id = session.id.clone();
            cx.notify(
                NoticeLevel::Success,
                format!("Created \"{}\"", session.title),
            );
            cx.state.app.upsert_session(*session);
            cx.push(NavAction::To(NavTarget::session(routes::CONVERSATION, id)));
        }
        (ClientRequest::SessionOp { session_id, op }, data) => match (op, data) {
            (SessionOp::Attach, ResponseData::Attached(attachment)) => {
                if let Some(subscription) = cx.state.client.subscription.as_mut() {
                    subscription.attachment = Some(attachment.id);
                }
                cx.notify(NoticeLevel::Info, "Attached");
            }
            (SessionOp::Detach, _) => {
                close_if_open(cx, &session_id);
                // The hub's banner already says so.
                if cx.state.ui.navigation.current().as_str() != routes::AGENTS {
                    cx.notify(NoticeLevel::Info, "Detached; the session keeps running");
                }
            }
            (SessionOp::Fork { .. }, ResponseData::Session(fork)) => {
                let id = fork.id.clone();
                cx.notify(
                    NoticeLevel::Success,
                    format!("Forked into \"{}\"", fork.title),
                );
                cx.state.app.upsert_session(*fork);
                cx.push(NavAction::To(NavTarget::session(routes::CONVERSATION, id)));
            }
            (SessionOp::Rename { .. }, ResponseData::Session(session)) => {
                if let Some(view) = cx.state.app.open.as_mut()
                    && view.session.id == session.id
                {
                    view.session = (*session).clone();
                    view.touch();
                }
                let text = format!("Session renamed to: {}", session.title);
                cx.state.app.upsert_session(*session);
                cx.notify(NoticeLevel::Success, text);
            }
            (SessionOp::Archive, ResponseData::Session(session)) => {
                cx.state.app.sessions.retain(|s| s.id != session.id);
                close_if_open(cx, &session_id);
                cx.notify(
                    NoticeLevel::Success,
                    format!("Archived \"{}\"", session.title),
                );
                cx.hub_after_action();
            }
            (op, ResponseData::Session(session)) => {
                // Without a live stream the response is the only news.
                let live = matches!(
                    cx.state.client.link(),
                    Some(StreamLink::Live | StreamLink::Replaying | StreamLink::Connecting)
                );
                if !live
                    && let Some(view) = cx.state.app.open.as_mut()
                    && view.session.id == session.id
                {
                    view.session = (*session).clone();
                    view.touch();
                }
                cx.state.app.upsert_session(*session);
                cx.notify(
                    NoticeLevel::Info,
                    format!("{} requested", capitalize(op.label())),
                );
                cx.hub_after_action();
            }
            (op, _) => cx.notify(
                NoticeLevel::Info,
                format!("{} done", capitalize(op.label())),
            ),
        },
        (ClientRequest::GetWorkspace(_), ResponseData::Workspace(workspace)) => {
            cx.state.app.upsert_workspace(*workspace);
        }
        (ClientRequest::ListWorkspaces, ResponseData::Workspaces(mut workspaces)) => {
            workspaces.truncate(MAX_WORKSPACES);
            cx.state.app.workspaces = workspaces;
        }
        (ClientRequest::ListProcesses { session_id }, ResponseData::Processes(processes)) => {
            if let Some(view) = cx.state.app.open.as_mut()
                && view.session.id == session_id
            {
                view.set_processes(processes);
            }
        }
        (ClientRequest::RefreshSnapshot { session_id }, ResponseData::Snapshot(snapshot)) => {
            refreshed(cx, session_id, *snapshot);
        }
        (ClientRequest::ListCheckpoints { session_id }, ResponseData::Checkpoints(list)) => {
            if let Some(Dialog::Rewind(picker)) = cx.state.ui.overlays.dialog.as_mut()
                && picker.session_id == session_id
            {
                picker.loaded(list);
            }
        }
        (
            ClientRequest::Rewind {
                to_turn_id, mode, ..
            },
            ResponseData::Rewound(result),
        ) => on_rewound(cx, to_turn_id, mode, *result),
        (ClientRequest::SessionTree { session_id }, ResponseData::Tree(tree)) => {
            if cx.state.session_id() == Some(&session_id) {
                cx.state.app.tree = Some(*tree);
            } else if cx.state.app.hub_peek.session_id.as_ref() == Some(&session_id) {
                cx.state.app.hub_peek.tree = Some(*tree);
            }
        }
        (ClientRequest::DecideApproval { scope, .. }, ResponseData::Approval(approval)) => {
            decided(cx, scope, *approval, None);
        }
        (ClientRequest::DecideApproval { scope, .. }, ResponseData::Decided(result)) => {
            let result = *result;
            decided(cx, scope, result.approval, result.grant);
        }
        (request, _) => {
            // The runner answered with data of another shape: a programming
            // error on our side, reported instead of being swallowed.
            cx.notify(
                NoticeLevel::Error,
                format!("internal error: unexpected response to {}", request.label()),
            );
        }
    }
}

/// After `session.rewind`: report, refill the composer, follow the fork,
/// or ask before overwriting files changed outside Craft.
fn on_rewound(
    cx: &mut Cx<'_>,
    to_turn_id: craft_protocol::ids::TurnId,
    mode: craft_protocol::methods::RewindMode,
    result: craft_protocol::methods::SessionRewindResult,
) {
    use craft_protocol::methods::FileRestoreStatus as S;
    if !result.applied {
        if result.conflicts > 0 {
            let paths: Vec<&str> = result
                .files
                .iter()
                .filter(|f| f.status == S::Conflict)
                .map(|f| f.path.as_str())
                .take(5)
                .collect();
            cx.push(UiAction::Confirm {
                title: "Files changed outside Craft".to_owned(),
                message: format!(
                    "{} file(s) changed since Craft wrote them ({}). Overwrite them with the \
                     earlier content?",
                    result.conflicts,
                    paths.join(", ")
                ),
                action: Box::new(TuiAction::App(AppCommand::Rewind {
                    to_turn_id,
                    mode,
                    force: true,
                })),
            });
        } else {
            cx.notify(NoticeLevel::Info, "Nothing was rewound");
        }
        return;
    }
    let restored = result
        .files
        .iter()
        .filter(|f| f.status == S::Restored)
        .count();
    let skipped = result
        .files
        .iter()
        .filter(|f| matches!(f.status, S::NotRestorable | S::Blocked | S::Failed))
        .count();
    let mut message = match (&result.forked_session_id, restored) {
        (Some(_), 0) => "Conversation rewound into a new session".to_owned(),
        (Some(_), n) => format!("Restored {n} file(s); conversation rewound into a new session"),
        (None, n) => format!("Restored {n} file(s)"),
    };
    if skipped > 0 {
        message.push_str(&format!("; {skipped} could not be restored"));
    }
    if result.shell_caveat {
        message.push_str("; shell changes are not undone");
    }
    let level = if skipped > 0 {
        NoticeLevel::Warn
    } else {
        NoticeLevel::Success
    };
    cx.notify(level, message);
    if let Some(prompt) = &result.prompt
        && cx.state.ui.conversation.composer.is_empty()
    {
        cx.state.ui.conversation.composer.set_text(prompt);
    }
    if let Some(fork) = result.forked_session_id {
        cx.push(NavAction::To(NavTarget::session(
            routes::CONVERSATION,
            fork,
        )));
        cx.push(ClientAction::Refresh);
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// This client's decision was applied: the approval leaves the pending
/// lists and a notice says what was decided and, for a "don't ask again"
/// scope, whether the grant was created or why it was refused.
fn decided(
    cx: &mut Cx<'_>,
    scope: Option<ApprovalScope>,
    approval: ApprovalRequest,
    grant: Option<craft_protocol::dto::GrantResult>,
) {
    if approval.status != ApprovalStatus::Pending {
        cx.state.app.approvals.retain(|a| a.id != approval.id);
        if let Some(view) = cx.state.app.open.as_mut() {
            view.pending_approvals.retain(|a| a.id != approval.id);
            view.touch();
        }
    }
    let feedback = cx.state.ui.permissions.feedback.as_ref() == Some(&approval.id);
    let (level, text) =
        super::permissions::decision_notice(&approval, scope, grant.as_ref(), feedback);
    cx.notify(level, text);
    if grant.as_ref().is_some_and(|g| g.created) {
        super::permissions::after_grant(cx);
    }
    // The hub polls: refresh the row now rather than in 2 s.
    cx.hub_after_action();
}
