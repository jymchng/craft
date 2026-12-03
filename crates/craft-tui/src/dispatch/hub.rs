//! The dispatcher's agent-hub handlers (`docs/tui/agent-hub-research.md`
//! §10, phase 0).
//!
//! * **Leaving and returning.** `Left` twice on an empty composer detaches
//!   from the open session (`session.detach`, subscription closed with its
//!   final acknowledgement), parks the draft, scroll and expansions in
//!   `ConversationUi::drafts`, and shows the hub. Opening a row uses the
//!   ordinary open path, which restores what was parked.
//! * **Live data, only while the hub is visible.** The daemon-wide feed
//!   (`dispatch::hub_feed`) keeps the rows current without polling. Against
//!   a transport that cannot push, `feed.replay` is pulled on the hub
//!   cadence (2 s by default, 10 s unfocused, doubling up to 30 s after
//!   failures); against a server without the feed the phase 0 polling stays:
//!   `session.list`, then `permission.list` for each waiting session, then
//!   the peeked transcript when its sequence moved. Nothing is polled and no
//!   feed runs while the hub is hidden or the terminal is below the minimum
//!   size.
//! * **Actions.** Dispatch (`session.create` then `turn.start`), rename
//!   (`session.update`), stop (`session.interrupt`), archive (existing).
//!   Every answer is followed by an immediate poll so the row reflects it.

use chrono::{DateTime, Duration, Utc};
use craft_protocol::dto::{ApprovalStatus, ExecutionMode, Session, SessionStatus};
use craft_protocol::ids::SessionId;
use craft_protocol::methods::SessionCreateParams;
use crossterm::event::KeyCode;
use ratatui::layout::Rect;

use super::Cx;
use crate::actions::{ClientAction, UiAction};
use crate::client::{ClientRequest, HistoryPage, SessionOp};
use crate::commands::CommandId;
use crate::commands::is_command_line;
use crate::commands::keybindings::{KeyChord, KeyScope};
use crate::layouts;
use crate::navigation::routes;
use crate::screens::agents::layout as hub_layout;
use crate::screens::conversation::composer::PREFIX_SCOPE;
use crate::screens::{Presentation, RenderContext};
use crate::state::hub::{
    self, FeedMode, HubKey, HubOrigin, LEFT_WINDOW_MS, MAX_APPROVAL_LISTS, MAX_PEEK_ENTRIES,
    MIN_DISPATCH_CHARS,
};
use crate::state::{Dialog, MAX_APPROVALS, NOT_AVAILABLE, NoticeLevel};

/// Text of the `Left` confirmation hint.
pub const LEFT_HINT: &str = "Press \u{2190} again for the agent list (the session keeps running)";
/// Longest title derived from a dispatch text.
const DISPATCH_TITLE_CHARS: usize = 60;

/// A session title from the first line of a dispatch text.
#[must_use]
pub fn dispatch_title(text: &str) -> String {
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    if line.chars().count() <= DISPATCH_TITLE_CHARS {
        return line.to_owned();
    }
    let mut title: String = line.chars().take(DISPATCH_TITLE_CHARS - 1).collect();
    title.push('\u{2026}');
    title
}

impl Cx<'_> {
    /// The hub is the screen the user sees: current, or the primary screen
    /// under an overlay.
    pub(super) fn hub_visible(&self) -> bool {
        let current = self.state.ui.navigation.current();
        if current.as_str() == routes::AGENTS {
            return true;
        }
        let overlay = self
            .current_screen()
            .is_some_and(|screen| screen.presentation() == Presentation::Overlay);
        overlay
            && layouts::base_route(self.state, self.reg)
                .is_some_and(|r| r.as_str() == routes::AGENTS)
    }

    // ----- leaving the conversation -------------------------------------------------------

    /// `Left` in the composer: a cursor movement, or the double press that
    /// leaves to the hub on an empty composer.
    pub(super) fn leave_left(&mut self) {
        let now = self.state.now;
        let conversation = &self.state.ui.conversation;
        let dialog_ok = match &self.state.ui.overlays.dialog {
            None => true,
            Some(Dialog::Approval(_)) => !conversation.prompt.commenting,
            // The rewind picker uses Left / Right itself.
            Some(Dialog::Confirm { .. } | Dialog::Rewind(_)) => false,
        };
        let empty = conversation.composer.is_empty()
            && conversation.search.is_none()
            && conversation.focus.is_none()
            && !self.popup_open();
        if !self.state.ui.prefs.left_opens_hub || !empty || !dialog_ok {
            self.disarm_left();
            self.push(UiAction::Input(KeyChord::plain(KeyCode::Left)));
            return;
        }
        let queued = conversation.queue.len();
        if queued > 0 {
            // Claude Code backgrounds the session with its queue when the
            // queue can move, and otherwise stays put with a notice (spec
            // cell K8). craft's queue lives in this client and would be
            // dropped on leaving, so Left stays put and says what to do.
            self.disarm_left();
            let hint = self.queue_exit_hint();
            self.notify(
                NoticeLevel::Info,
                format!("{queued} queued input(s) would be dropped on leaving: {hint}"),
            );
            return;
        }
        if self
            .state
            .ui
            .hub
            .left_armed
            .is_some_and(|until| now <= until)
        {
            self.disarm_left();
            self.push(ClientAction::LeaveToHub);
            return;
        }
        let window = Duration::milliseconds(LEFT_WINDOW_MS);
        self.state.ui.hub.left_armed = Some(now + window);
        self.state
            .ui
            .notifications
            .push_hint(LEFT_HINT, now, window);
    }

    /// How to empty the queue before leaving, with the keys in effect.
    fn queue_exit_hint(&self) -> String {
        let keys = &self.reg.keys;
        let composer = [KeyScope::component("composer")];
        let send_now = keys
            .chord_for(&CommandId::from("composer.prefix"), &composer)
            .zip(keys.chord_for(
                &CommandId::from("composer.steer"),
                &[KeyScope::component(PREFIX_SCOPE)],
            ))
            .map(|(prefix, second)| format!("{} {}", prefix.hint(), second.hint()))
            .or_else(|| {
                keys.chord_for(&CommandId::from("composer.steer"), &composer)
                    .map(|chord| chord.hint())
            });
        let take_back = keys
            .chord_for(&CommandId::from("composer.up"), &composer)
            .map_or_else(|| "up".to_owned(), |chord| chord.hint());
        match send_now {
            Some(send_now) => {
                format!(
                    "{send_now} sends them now, {take_back} takes them back, /unqueue drops them"
                )
            }
            None => format!("{take_back} takes them back, /unqueue drops them"),
        }
    }

    /// Forgets a first `Left` press and its hint (any other key cancels it).
    pub(super) fn disarm_left(&mut self) {
        if self.state.ui.hub.left_armed.take().is_some() {
            self.state
                .ui
                .notifications
                .toasts
                .retain(|toast| toast.text != LEFT_HINT);
        }
    }

    /// Detaches from the open session (it keeps running), parks its
    /// presentation state and shows the hub with its row selected.
    pub(super) fn leave_to_hub(&mut self) {
        if self.state.ui.navigation.current().as_str() == routes::AGENTS {
            return;
        }
        let left = self.state.view().map(|view| view.session.clone());
        if let Some(session) = &left {
            let attached = self
                .state
                .client
                .subscription
                .as_ref()
                .is_some_and(|s| s.attachment.is_some());
            if attached {
                self.request(ClientRequest::SessionOp {
                    session_id: session.id.clone(),
                    op: SessionOp::Detach,
                });
            }
            self.hub_mark_seen(&session.id, session.last_event_sequence);
            let hub = &mut self.state.ui.hub;
            hub.workspace.clone_from(&session.workspace_id);
            hub.project.clone_from(&session.project_id);
            self.state.app.upsert_session(session.clone());
        }
        // Parks draft, cursor, scroll and expansions; closes the stream.
        self.close_session();
        let hub = &mut self.state.ui.hub;
        hub.origin = HubOrigin::Conversation;
        hub.came_from = left.map(|session| session.id);
        hub.selected = hub.came_from.clone().map(HubKey::Row);
        hub.peek = false;
        self.state.ui.navigation.go(routes::AGENTS.into());
        self.entered();
    }

    // ----- polling ----------------------------------------------------------------------------

    /// One refresh, by the mode the server allows: with the feed nothing is
    /// polled (a missing subscription is opened); pulling reads the next
    /// `feed.replay` page; legacy polling reads the session list (the
    /// approvals of waiting sessions follow its answer). The peeked
    /// transcript is refreshed when it moved.
    pub(super) fn hub_poll(&mut self) {
        let (width, height) = self.state.ui.terminal.size;
        if layouts::too_small(Rect::new(0, 0, width, height)) {
            return;
        }
        match self.state.ui.hub.feed.mode {
            FeedMode::Unknown | FeedMode::Push => {
                if !self.state.ui.hub.feed.subscribed() && self.hub_feed_wanted() {
                    self.hub_subscribe();
                }
            }
            FeedMode::Pull => self.hub_pull(),
            FeedMode::Legacy => {
                self.state.ui.hub.last_poll = Some(self.state.now);
                self.request(ClientRequest::ListSessions);
            }
        }
        self.refresh_peek(false);
    }

    /// Polls when the hub is visible and the interval has passed. With a
    /// live feed nothing is due: only a subscription that failed is retried
    /// on this cadence.
    pub(super) fn hub_tick(&mut self, now: DateTime<Utc>) {
        if !self.hub_visible() {
            return;
        }
        let feed = &self.state.ui.hub.feed;
        if matches!(feed.mode, FeedMode::Unknown | FeedMode::Push) && feed.subscribed() {
            return;
        }
        let hub = &self.state.ui.hub;
        let base = self.state.ui.prefs.hub_refresh_secs;
        let interval = hub.poll_interval_secs(base, self.state.ui.terminal.focused);
        let due = hub
            .last_poll
            .is_none_or(|last| now - last >= Duration::seconds(interval));
        let closed = matches!(
            self.state.client.connection,
            crate::events::ConnectionStatus::Closed { .. }
        );
        if due && !closed {
            self.hub_poll();
        }
    }

    /// Whether an age shown in the visible hub changes between `before` and
    /// `now` (the coalesced ticker deadline: one redraw per changed label).
    pub(super) fn hub_ages_changed(&self, before: DateTime<Utc>, now: DateTime<Utc>) -> bool {
        if self.state.ui.navigation.current().as_str() != routes::AGENTS {
            return false;
        }
        let rows = hub::rows(self.state);
        let (lines, _, window) =
            hub_layout::list_view(&self.state.ui, &rows, hub_layout::body(self.state));
        lines
            .get(window)
            .unwrap_or_default()
            .iter()
            .filter_map(|line| match line {
                hub::HubLine::Row(index) => rows.get(*index),
                _ => None,
            })
            .any(|row| {
                hub::age_label(row, now).is_some_and(|label| {
                    label.ticking && Some(label) != hub::age_label(row, before)
                })
            })
    }

    /// Asks for the peeked session's transcript when it changed since it
    /// was fetched (`force`: always).
    pub(super) fn refresh_peek(&mut self, force: bool) {
        if !self.state.ui.hub.peek {
            return;
        }
        let Some(session_id) = self.state.ui.hub.selected_session().cloned() else {
            return;
        };
        let sequence = self
            .state
            .app
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .map(|s| s.last_event_sequence);
        let peek = &self.state.app.hub_peek;
        let same = peek.session_id.as_ref() == Some(&session_id);
        let stale = !same || force || sequence.is_some_and(|s| peek.fetched_at_sequence < Some(s));
        if !stale {
            return;
        }
        if !same {
            self.state.app.hub_peek = hub::HubPeekData {
                session_id: Some(session_id.clone()),
                ..hub::HubPeekData::default()
            };
        }
        if let Some(sequence) = sequence {
            self.state.ui.hub.mark_seen(&session_id, sequence);
        }
        if !self.state.client.caps.transcript_read {
            self.state.app.hub_peek.unavailable = Some(format!(
                "the transcript is {NOT_AVAILABLE} (transcript.read)"
            ));
            return;
        }
        self.request(ClientRequest::PeekTranscript {
            session_id: session_id.clone(),
        });
        let children = self
            .state
            .app
            .sessions
            .iter()
            .any(|s| s.parent_session_id.as_ref() == Some(&session_id));
        if children && (!same || force) {
            self.request(ClientRequest::SessionTree { session_id });
        }
    }

    /// `ClientAction::PeekSession`: the peek panel moved to `session`.
    pub(super) fn peek_session(&mut self, session: SessionId) {
        self.state.ui.hub.selected = Some(HubKey::Row(session));
        self.state.ui.hub.peek = true;
        self.refresh_peek(true);
    }

    // ----- answers ----------------------------------------------------------------------------

    /// Before a fresh session list replaces the cache: the first list is the
    /// "seen" baseline (old failures are not news); sessions that left
    /// `created` are no longer "starting".
    pub(super) fn hub_sessions_listed(&mut self, sessions: &[Session]) {
        let hub = &mut self.state.ui.hub;
        if !hub.baseline {
            hub.baseline = true;
            for session in sessions {
                hub.mark_seen(&session.id, session.last_event_sequence);
            }
        }
        hub.starting.retain(|id| {
            sessions
                .iter()
                .find(|s| &s.id == id)
                .is_some_and(|s| s.status == SessionStatus::Created && s.current_turn_id.is_none())
        });
        // (`responses` keeps a dispatched session the list does not know yet;
        // it is in `sessions` here, so it stays "starting".)
        if hub.feed.mode == FeedMode::Legacy {
            hub.poll_failures = 0;
        }
        // With the feed, approvals come from the cross-session list and
        // decisions from the feed: nothing to poll per session.
        if !self.hub_visible() || self.state.ui.hub.feed.mode != FeedMode::Legacy {
            return;
        }
        // Approvals of sessions that stopped waiting were decided (here or
        // elsewhere): the list is the authority while the hub polls.
        let open = self.state.session_id().cloned();
        self.state.app.approvals.retain(|approval| {
            open.as_ref() == Some(&approval.session_id)
                || sessions.iter().any(|s| {
                    s.id == approval.session_id && s.status == SessionStatus::WaitingForApproval
                })
        });
        let waiting: Vec<SessionId> = sessions
            .iter()
            .filter(|s| s.status == SessionStatus::WaitingForApproval)
            .filter(|s| open.as_ref() != Some(&s.id))
            .take(MAX_APPROVAL_LISTS)
            .map(|s| s.id.clone())
            .collect();
        for session_id in waiting {
            self.request(ClientRequest::ListSessionApprovals { session_id });
        }
    }

    /// The pending approvals of one session replace what was known of it.
    pub(super) fn hub_session_approvals(
        &mut self,
        session_id: &SessionId,
        mut approvals: Vec<craft_protocol::dto::ApprovalRequest>,
    ) {
        approvals.retain(|a| a.status == ApprovalStatus::Pending && &a.session_id == session_id);
        let before: Vec<_> = self
            .state
            .app
            .approvals
            .iter()
            .filter(|a| &a.session_id == session_id)
            .cloned()
            .collect();
        if before == approvals {
            self.unchanged = true;
            return;
        }
        let cache = &mut self.state.app.approvals;
        cache.retain(|a| &a.session_id != session_id);
        cache.extend(approvals);
        cache.truncate(MAX_APPROVALS);
    }

    /// The peeked transcript arrived.
    pub(super) fn hub_peek_loaded(&mut self, session_id: &SessionId, page: HistoryPage) {
        if self.state.app.hub_peek.session_id.as_ref() != Some(session_id) {
            return;
        }
        let sequence = self
            .state
            .app
            .sessions
            .iter()
            .find(|s| &s.id == session_id)
            .map(|s| s.last_event_sequence);
        let peek = &mut self.state.app.hub_peek;
        let mut entries = page.entries;
        let skip = entries.len().saturating_sub(MAX_PEEK_ENTRIES);
        entries.drain(..skip);
        peek.entries = entries;
        peek.fetched_at_sequence = sequence;
        peek.unavailable = None;
    }

    /// The peeked transcript could not be read.
    pub(super) fn hub_peek_failed(&mut self, session_id: &SessionId, reason: String) {
        let peek = &mut self.state.app.hub_peek;
        if peek.session_id.as_ref() == Some(session_id) {
            peek.unavailable = Some(reason);
        }
    }

    // ----- commands ---------------------------------------------------------------------------

    /// `AppCommand::Dispatch`.
    pub(super) fn hub_dispatch(&mut self, text: String) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        if is_command_line(trimmed) {
            self.run_slash(trimmed);
            return;
        }
        let restore = |cx: &mut Self, text: &str| {
            let input = &mut cx.state.ui.hub.input;
            if input.is_empty() {
                input.set_text(text);
            }
        };
        if trimmed.chars().count() < MIN_DISPATCH_CHARS {
            restore(self, &text);
            self.notify(
                NoticeLevel::Info,
                format!("Too short: describe the task in at least {MIN_DISPATCH_CHARS} characters"),
            );
            return;
        }
        if !self.state.client.caps.create {
            restore(self, &text);
            self.notify(
                NoticeLevel::Warn,
                format!("Creating sessions is {NOT_AVAILABLE}"),
            );
            return;
        }
        let hub = &self.state.ui.hub;
        let params = SessionCreateParams {
            title: Some(dispatch_title(trimmed)),
            workspace_id: hub.workspace.clone(),
            project_id: hub.project.clone(),
            execution_mode: Some(ExecutionMode::Background),
            ..SessionCreateParams::default()
        };
        let key = self.state.client.mint_key();
        self.state.ui.hub.input.remember(&text);
        let sent = self.request(ClientRequest::DispatchSession {
            params: Box::new(params),
            text: text.clone(),
            key,
        });
        if sent.is_none() {
            restore(self, &text);
            self.notify(
                NoticeLevel::Error,
                "Too many requests are pending; try again",
            );
        }
    }

    /// The dispatched session exists: show its row and start its turn.
    pub(super) fn hub_dispatched(&mut self, session: Session, text: String, key: String) {
        let id = session.id.clone();
        self.state.app.upsert_session(session);
        let hub = &mut self.state.ui.hub;
        hub.starting.insert(id.clone());
        hub.mark_seen(&id, 0);
        hub.selected = Some(HubKey::Row(id.clone()));
        self.request(ClientRequest::DispatchTurn {
            session_id: id,
            key,
            text,
        });
    }

    /// The dispatched session's first turn could not start: the row stays
    /// idle and the text goes back to the input.
    pub(super) fn hub_dispatch_turn_failed(
        &mut self,
        session_id: &SessionId,
        text: &str,
        message: &str,
    ) {
        self.state.ui.hub.starting.remove(session_id);
        let input = &mut self.state.ui.hub.input;
        if input.is_empty() {
            input.set_text(text);
        }
        self.notify(
            NoticeLevel::Error,
            format!(
                "The session was created but its first message did not start: {message}. \
                 The text is back in the input"
            ),
        );
    }

    /// `AppCommand::RenameSession`.
    pub(super) fn hub_rename(&mut self, session_id: SessionId, title: String) {
        let title = title.trim().to_owned();
        if title.is_empty() {
            self.notify(
                NoticeLevel::Info,
                "A title cannot be empty; nothing was renamed",
            );
            return;
        }
        let revision = self
            .state
            .app
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .map(|s| s.revision)
            .filter(|revision| *revision > 0);
        self.request(ClientRequest::RenameSession {
            session_id,
            title,
            expected_revision: revision,
        });
    }

    /// `AppCommand::Stop`: interrupts the active turn of any session.
    pub(super) fn hub_stop(&mut self, session_id: SessionId) {
        self.request(ClientRequest::SessionOp {
            session_id,
            op: SessionOp::Interrupt,
        });
    }

    /// After an action of this client: poll now so the row reflects it
    /// (with a live feed the change arrives by itself).
    pub(super) fn hub_after_action(&mut self) {
        if self.hub_visible() && !self.state.ui.hub.feed.keeps_current() {
            self.hub_poll();
        } else if self.hub_visible() && self.state.ui.hub.feed.mode == FeedMode::Pull {
            self.hub_pull();
        }
    }

    // ----- approvals from the hub ----------------------------------------------------------

    /// Whether the approval prompt shows its whole subject in the hub at the
    /// current size. Approving from the hub is refused when it does not
    /// (never approve what you cannot read; rejecting stays possible).
    pub(super) fn hub_prompt_fits(&self) -> bool {
        if self.state.ui.navigation.current().as_str() != routes::AGENTS {
            return true;
        }
        let (theme, glyphs) = layouts::appearance(self.state, self.reg);
        let ctx = RenderContext {
            state: self.state,
            theme: &theme,
            glyphs,
            depth: layouts::color_depth(self.state),
            commands: &self.reg.commands,
            keys: &self.reg.keys,
            navigation: &self.reg.navigation,
        };
        let areas = hub_layout::current(&self.state.ui, hub_layout::body(self.state));
        crate::screens::agents::prompt_fits(&ctx, areas.peek)
    }
}
