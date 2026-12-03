//! The agent hub's live data: the daemon-wide feed, seen markers and the
//! principal's hub preferences (ADR 0022; `docs/tui/design.md` §15.5).
//!
//! * **Feed, only while the hub is visible.** `settle` compares what the
//!   user sees with what runs: showing the hub sends one `feed.subscribe`
//!   (replay after the kept cursor, then live), hiding it stops the
//!   subscription (`Effect::StopFeed`) and keeps the cursor, so showing it
//!   again resumes where it left off. Without a cursor the subscription
//!   starts live at the head and the hub then loads `session.list` and the
//!   cross-session `permission.list {}` once. An expired cursor
//!   (`cursor_expired`) or a server-side `resync_required` reload or resume
//!   explicitly; nothing is polled while the feed is live.
//! * **Fallbacks.** A transport that cannot push answers `feed.subscribe`
//!   with `unsupported`: the hub then pulls `feed.replay` with the same
//!   cursor on the hub cadence. A server without the feed keeps the phase 0
//!   polling (`dispatch::hub`).
//! * **Seen markers.** Opening or leaving a session calls
//!   `session.mark_seen`, which clears `failed` / `completed_unseen` for the
//!   principal in every client.
//! * **Preferences.** Pins, manual order and folded groups are edited
//!   locally and saved with `hub.preferences.set` (compare-and-set on the
//!   revision). A conflict re-reads them and replays the local edits on top;
//!   a `preferences` feed entry from another client re-reads them.

use craft_protocol::ErrorCode;
use craft_protocol::dto::Attention;
use craft_protocol::events::SubscriptionPhase;
use craft_protocol::ids::SessionId;
use craft_protocol::methods::{FeedReplayResult, HubPreferencesResult, SessionMarkSeenResult};
use ratatui::layout::Rect;

use super::Cx;
use crate::actions::Effect;
use crate::client::{ClientRequest, RequestId, ResponseData};
use crate::events::{ConnectionStatus, FeedEvent, TuiFailure};
use crate::layouts;
use crate::state::NoticeLevel;
use crate::state::hub::feed::{self as hub_feed, FeedFollowUp, MAX_PREF_RETRIES, PULL_LIMIT};
use crate::state::hub::{FeedMode, HubPrefs};

impl Cx<'_> {
    /// Whether the hub wants live data now: visible, large enough to show
    /// it, and the client not closed for good.
    pub(super) fn hub_feed_wanted(&self) -> bool {
        let (width, height) = self.state.ui.terminal.size;
        self.hub_visible()
            && !layouts::too_small(Rect::new(0, 0, width, height))
            && !matches!(
                self.state.client.connection,
                ConnectionStatus::Closed { .. }
            )
    }

    /// The mode the server's method list allows before anything was tried.
    fn hub_initial_mode(&self) -> FeedMode {
        let caps = self.state.client.caps.hub;
        if caps.feed_subscribe {
            FeedMode::Unknown
        } else if caps.feed_replay {
            FeedMode::Pull
        } else {
            FeedMode::Legacy
        }
    }

    /// Part of `settle`: the feed follows the hub's visibility.
    pub(super) fn hub_feed_follow(&mut self) {
        let wanted = self.hub_feed_wanted();
        if wanted {
            self.state.ui.hub.shown = true;
        }
        if self.state.ui.hub.feed.mode == FeedMode::Unknown
            && self.state.ui.hub.feed.generation.is_none()
        {
            let mode = self.hub_initial_mode();
            self.state.ui.hub.feed.mode = mode;
        }
        let feed = &self.state.ui.hub.feed;
        match (wanted, feed.subscribed()) {
            // A failed subscribe is retried by `hub_tick` on the poll cadence
            // (with back-off), not on every event.
            (true, false)
                if matches!(feed.mode, FeedMode::Unknown | FeedMode::Push)
                    && self.state.ui.hub.poll_failures == 0 =>
            {
                self.hub_subscribe();
            }
            (false, true) => self.hub_feed_stop(),
            _ => {}
        }
        if wanted {
            self.hub_prefs_ensure_loaded();
        }
    }

    /// Opens the feed subscription after the kept cursor (or live from the
    /// head when there is none).
    pub(super) fn hub_subscribe(&mut self) {
        let hub = &self.state.ui.hub;
        let request = ClientRequest::FeedSubscribe {
            after: hub.feed.cursor,
            workspace_prefix: hub.workspace_prefix.clone(),
        };
        self.state.ui.hub.last_poll = Some(self.state.now);
        if let Some(id) = self.request(request) {
            let feed = &mut self.state.ui.hub.feed;
            feed.generation = Some(id);
            feed.live = false;
        }
    }

    /// Ends the feed subscription; the cursor is kept for the next show.
    pub(super) fn hub_feed_stop(&mut self) {
        let feed = &mut self.state.ui.hub.feed;
        if let Some(generation) = feed.generation.take() {
            feed.live = false;
            // An unanswered subscribe is forgotten as well.
            self.state.client.finish(generation);
            self.fx.push(Effect::StopFeed);
        }
    }

    /// Ends the feed and subscribes again from the cursor (reconnect,
    /// `resync_required`, a local lag, a gap in coverage).
    fn hub_feed_restart(&mut self) {
        self.hub_feed_stop();
        self.state.ui.hub.feed.resyncs += 1;
        if self.hub_feed_wanted() {
            self.hub_subscribe();
        }
    }

    /// After a reconnect the server forgot this connection's subscription.
    pub(super) fn hub_feed_reconnected(&mut self) {
        if self.state.ui.hub.feed.subscribed() {
            self.hub_feed_restart();
        }
    }

    /// The session list and the approvals of every session, read once (the
    /// feed keeps them current afterwards).
    fn hub_reload(&mut self) {
        self.hub_list_sessions();
        self.hub_list_approvals();
    }

    /// `session.list`, coalesced: one is in flight at most; a list wanted
    /// meanwhile is read when it answers.
    fn hub_list_sessions(&mut self) {
        if self.request(ClientRequest::ListSessions).is_none() {
            self.state.ui.hub.feed.sessions_again = true;
        }
    }

    /// The cross-session `permission.list {}`, coalesced like the list.
    fn hub_list_approvals(&mut self) {
        if self.request(ClientRequest::ListApprovals).is_none() {
            self.state.ui.hub.feed.approvals_again = true;
        }
    }

    /// After a list answered: read it again if the feed asked meanwhile.
    pub(super) fn hub_lists_answered(&mut self, request: &ClientRequest) {
        let feed = &mut self.state.ui.hub.feed;
        match request {
            ClientRequest::ListSessions if std::mem::take(&mut feed.sessions_again) => {
                self.hub_list_sessions();
            }
            ClientRequest::ListApprovals if std::mem::take(&mut feed.approvals_again) => {
                self.hub_list_approvals();
            }
            _ => {}
        }
    }

    // ----- answers of the feed ----------------------------------------------------------------

    /// `feed.subscribe` answered. Only the current generation counts.
    pub(super) fn hub_feed_answered(
        &mut self,
        id: RequestId,
        request: &ClientRequest,
        result: Result<ResponseData, TuiFailure>,
    ) {
        if self.state.ui.hub.feed.generation != Some(id) {
            return;
        }
        let resumed = matches!(request, ClientRequest::FeedSubscribe { after: Some(_), .. });
        match result {
            Ok(ResponseData::FeedSubscribed { after, .. }) => {
                let hub = &mut self.state.ui.hub;
                hub.feed.mode = FeedMode::Push;
                hub.poll_failures = 0;
                if !resumed {
                    // Live from the head: what happened before is read once.
                    hub.feed.cursor = Some(after);
                    self.hub_reload();
                }
            }
            Ok(_) => {}
            Err(failure) => self.hub_feed_failed(&failure),
        }
    }

    fn cursor_lost(failure: &TuiFailure) -> bool {
        [ErrorCode::CursorExpired, ErrorCode::CursorInvalid]
            .iter()
            .any(|code| failure.rpc_code == Some(code.as_i64()))
    }

    fn hub_feed_failed(&mut self, failure: &TuiFailure) {
        let feed = &mut self.state.ui.hub.feed;
        feed.generation = None;
        feed.live = false;
        if Self::cursor_lost(failure) {
            // Retention passed the cursor: reload everything and follow live.
            feed.cursor = None;
            feed.reloads += 1;
            if self.hub_feed_wanted() {
                self.hub_subscribe();
            }
            return;
        }
        if failure.is_unsupported() {
            // A transport that cannot push, or a server without the hub store.
            let pull = self.state.client.caps.hub.feed_replay;
            self.state.ui.hub.feed.mode = if pull {
                FeedMode::Pull
            } else {
                FeedMode::Legacy
            };
            let now = self.state.now;
            self.state.ui.notifications.log_only(
                NoticeLevel::Info,
                if pull {
                    "agent feed: this connection cannot push; the hub reads feed.replay instead"
                } else {
                    "agent feed: not available; the hub polls the session list"
                },
                now,
            );
            self.state.ui.hub.last_poll = None;
            self.hub_poll();
            return;
        }
        // Anything else (the connection): retried on the poll cadence.
        let hub = &mut self.state.ui.hub;
        hub.poll_failures = hub.poll_failures.saturating_add(1);
        let now = self.state.now;
        self.state.ui.notifications.log_only(
            NoticeLevel::Warn,
            format!("agent feed failed: {}", failure.message),
            now,
        );
    }

    /// An event of the feed subscription task.
    pub(super) fn on_feed_event(&mut self, event: FeedEvent) {
        let current = self.state.ui.hub.feed.generation;
        match event {
            FeedEvent::Batch { generation, batch } if Some(generation) == current => {
                self.hub_feed_batch(&batch);
            }
            FeedEvent::Resync { generation, after } if Some(generation) == current => {
                let feed = &mut self.state.ui.hub.feed;
                if after > 0 {
                    feed.cursor = Some(feed.cursor.map_or(after, |c| c.min(after)));
                }
                // The server already ended it: nothing to unsubscribe.
                feed.generation = None;
                feed.live = false;
                feed.resyncs += 1;
                if self.hub_feed_wanted() {
                    self.hub_subscribe();
                }
            }
            FeedEvent::Lagged { generation } if Some(generation) == current => {
                self.hub_feed_restart();
            }
            FeedEvent::Ended { generation } if Some(generation) == current => {
                let feed = &mut self.state.ui.hub.feed;
                feed.generation = None;
                feed.live = false;
            }
            // A batch of a subscription that was replaced or stopped.
            _ => self.unchanged = true,
        }
    }

    fn hub_feed_batch(&mut self, batch: &craft_protocol::events::FeedBatch) {
        let cursor = self.state.ui.hub.feed.cursor;
        // Coverage is contiguous; a hole means batches were lost: resume
        // from what was applied.
        if let Some(cursor) = cursor
            && batch.after_feed_sequence > cursor
        {
            self.hub_feed_restart();
            return;
        }
        let entries: Vec<_> = batch
            .entries
            .iter()
            .filter(|entry| cursor.is_none_or(|c| entry.feed_sequence > c))
            .cloned()
            .collect();
        let feed = &mut self.state.ui.hub.feed;
        feed.cursor = Some(cursor.map_or(batch.through_feed_sequence, |c| {
            c.max(batch.through_feed_sequence)
        }));
        if batch.phase == SubscriptionPhase::Live {
            feed.live = true;
        }
        let follow = hub_feed::apply_entries(&mut self.state.app, &entries);
        self.hub_follow_up(follow);
    }

    /// What applied entries ask for: a list read, the preferences, the peek.
    fn hub_follow_up(&mut self, follow: FeedFollowUp) {
        if follow.sessions {
            self.hub_list_sessions();
        }
        if follow.approvals {
            self.hub_list_approvals();
        }
        if let Some(revision) = follow.preferences
            && revision > self.state.ui.hub.prefs.revision
        {
            self.state.ui.hub.prefs.stale = true;
            self.hub_prefs_refresh();
        }
        if follow.changed {
            self.refresh_peek(false);
        } else if !follow.sessions && !follow.approvals && follow.preferences.is_none() {
            self.unchanged = true;
        }
    }

    // ----- pulling (transports that cannot push) ------------------------------------------------

    /// One `feed.replay` page after the cursor. Without a cursor the first
    /// page only learns the head; the lists are then read once.
    pub(super) fn hub_pull(&mut self) {
        let hub = &self.state.ui.hub;
        let request = ClientRequest::FeedReplay {
            after: hub.feed.cursor,
            limit: if hub.feed.cursor.is_some() {
                PULL_LIMIT
            } else {
                1
            },
            workspace_prefix: hub.workspace_prefix.clone(),
        };
        self.state.ui.hub.feed.last_pull = Some(self.state.now);
        self.state.ui.hub.last_poll = Some(self.state.now);
        self.request(request);
    }

    /// A `feed.replay` page arrived.
    pub(super) fn hub_feed_page(&mut self, request: &ClientRequest, page: FeedReplayResult) {
        self.state.ui.hub.poll_failures = 0;
        let probing = matches!(request, ClientRequest::FeedReplay { after: None, .. });
        if probing || self.state.ui.hub.feed.cursor.is_none() {
            self.state.ui.hub.feed.cursor = Some(page.head_feed_sequence);
            self.hub_reload();
            return;
        }
        let cursor = self.state.ui.hub.feed.cursor;
        let entries: Vec<_> = page
            .entries
            .iter()
            .filter(|entry| cursor.is_none_or(|c| entry.feed_sequence > c))
            .cloned()
            .collect();
        self.state.ui.hub.feed.cursor = Some(cursor.map_or(page.through_feed_sequence, |c| {
            c.max(page.through_feed_sequence)
        }));
        let follow = hub_feed::apply_entries(&mut self.state.app, &entries);
        self.hub_follow_up(follow);
        if page.has_more && self.hub_feed_wanted() {
            self.hub_pull();
        }
    }

    /// A `feed.replay` page failed.
    pub(super) fn hub_feed_page_failed(&mut self, failure: &TuiFailure) {
        if Self::cursor_lost(failure) {
            let feed = &mut self.state.ui.hub.feed;
            feed.cursor = None;
            feed.reloads += 1;
            self.hub_pull();
            return;
        }
        if failure.is_unsupported() {
            self.state.ui.hub.feed.mode = FeedMode::Legacy;
            self.state.ui.hub.last_poll = None;
            self.hub_poll();
            return;
        }
        let hub = &mut self.state.ui.hub;
        hub.poll_failures = hub.poll_failures.saturating_add(1);
    }

    // ----- seen markers ---------------------------------------------------------------------------

    /// `session.mark_seen` up to `sequence`: the user looked at the session.
    /// The failure or completion it reported is no longer news for the
    /// principal, here at once and in every other client by the feed.
    pub(super) fn hub_mark_seen(&mut self, session_id: &SessionId, sequence: u64) {
        self.state.ui.hub.mark_seen(session_id, sequence);
        if !self.state.client.caps.hub.mark_seen || sequence == 0 {
            return;
        }
        if let Some(session) = self
            .state
            .app
            .sessions
            .iter_mut()
            .find(|s| &s.id == session_id)
        {
            if session.seen_sequence.is_some_and(|seen| seen >= sequence) {
                return;
            }
            if matches!(
                session.attention,
                Some(Attention::Failed | Attention::CompletedUnseen)
            ) {
                session.attention = Some(Attention::None);
            }
        }
        self.request(ClientRequest::MarkSeen {
            session_id: session_id.clone(),
            sequence: Some(sequence),
        });
    }

    /// The server's marker and the principal's attention after it.
    pub(super) fn hub_seen(&mut self, result: &SessionMarkSeenResult) {
        if let Some(session) = self
            .state
            .app
            .sessions
            .iter_mut()
            .find(|s| s.id == result.session_id)
        {
            session.attention = Some(result.attention);
            session.seen_sequence = Some(
                session
                    .seen_sequence
                    .map_or(result.seen_sequence, |s| s.max(result.seen_sequence)),
            );
        }
    }

    // ----- preferences ----------------------------------------------------------------------------

    fn hub_prefs_ensure_loaded(&mut self) {
        let prefs = &self.state.ui.hub.prefs;
        if prefs.loaded || prefs.supported == Some(false) {
            return;
        }
        if !self.state.client.caps.hub.preferences {
            self.state.ui.hub.prefs.supported = Some(false);
            return;
        }
        self.request(ClientRequest::GetHubPreferences);
    }

    /// Reads the preferences again unless a save is in flight (its answer
    /// carries the newest revision, or its conflict reads them).
    fn hub_prefs_refresh(&mut self) {
        let prefs = &self.state.ui.hub.prefs;
        if prefs.saving.is_some() || prefs.supported == Some(false) {
            return;
        }
        self.request(ClientRequest::GetHubPreferences);
    }

    /// `ClientAction::SaveHubPreferences`: sends the local edits.
    pub(super) fn hub_prefs_save(&mut self) {
        let prefs = &self.state.ui.hub.prefs;
        if !prefs.unsaved() || prefs.saving.is_some() || prefs.supported == Some(false) {
            return;
        }
        if !self.state.client.caps.hub.preferences {
            self.state.ui.hub.prefs.supported = Some(false);
            return;
        }
        if !prefs.loaded {
            // The edits are replayed on top of what the server has.
            self.request(ClientRequest::GetHubPreferences);
            return;
        }
        let request = ClientRequest::SetHubPreferences {
            preferences: prefs.current.clone(),
            expected_revision: prefs.revision,
            edits: prefs.edits.len(),
        };
        let edits = prefs.edits.len();
        if self.request(request).is_some() {
            self.state.ui.hub.prefs.saving = Some(edits);
        }
    }

    /// The preferences arrived (`get` or an accepted `set`).
    pub(super) fn hub_prefs_answered(
        &mut self,
        request: &ClientRequest,
        result: HubPreferencesResult,
    ) {
        let accepted = match request {
            ClientRequest::SetHubPreferences { edits, .. } => *edits,
            _ => 0,
        };
        let prefs: &mut HubPrefs = &mut self.state.ui.hub.prefs;
        let saved = matches!(request, ClientRequest::SetHubPreferences { .. });
        let stale = std::mem::take(&mut prefs.stale) && saved;
        prefs.accept(result.preferences, result.revision, accepted);
        if saved {
            prefs.conflicts = 0;
        }
        if prefs.unsaved() {
            self.hub_prefs_save();
        } else if stale {
            self.hub_prefs_refresh();
        }
    }

    /// Reading or saving the preferences failed.
    pub(super) fn hub_prefs_failed(&mut self, request: &ClientRequest, failure: &TuiFailure) {
        let prefs = &mut self.state.ui.hub.prefs;
        prefs.saving = None;
        if failure.is_unsupported() {
            // This server keeps no preferences: they last for this process.
            prefs.supported = Some(false);
            prefs.edits.clear();
            return;
        }
        let conflict = failure.kind == crate::events::FailureKind::Conflict;
        if conflict && matches!(request, ClientRequest::SetHubPreferences { .. }) {
            prefs.conflicts += 1;
            if prefs.conflicts <= MAX_PREF_RETRIES {
                // Another client saved first: read theirs, replay ours.
                self.request(ClientRequest::GetHubPreferences);
                return;
            }
            prefs.conflicts = 0;
            prefs.edits.clear();
            prefs.current = prefs.base.clone();
            self.notify(
                NoticeLevel::Warn,
                "The hub preferences kept changing elsewhere; your last change was not saved",
            );
            self.request(ClientRequest::GetHubPreferences);
            return;
        }
        let now = self.state.now;
        self.state.ui.notifications.log_only(
            NoticeLevel::Warn,
            format!("hub preferences: {}", failure.message),
            now,
        );
    }
}
