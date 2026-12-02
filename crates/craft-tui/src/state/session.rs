//! The per-session view model: a pure projection of server state.
//!
//! A [`SessionView`] is built from a `SessionSnapshot` and advanced by durable
//! events ([`SessionView::apply_event`]). It never invents state: every field
//! is either copied from the server or derived from it, so two TUIs fed the
//! same snapshot and events hold the same model (AC-003), and replaying the
//! event stream yields the same model as "snapshot plus tail"
//! ([`SessionView::projection`] is what the property tests compare).
//!
//! Consumption is idempotent: an event whose sequence is not newer than
//! [`SessionView::last_sequence`] is ignored, which makes at-least-once
//! delivery safe. Unknown event types and item kinds are tolerated: they are
//! recorded in the activity timeline under their raw type name.
//!
//! Every collection is bounded (see the `MAX_*` constants).

use chrono::{DateTime, Utc};
use craft_protocol::dto::{
    AgentDelegation, ApprovalRequest, ApprovalStatus, Attachment, DelegationStatus, Item, ItemKind,
    ItemStatus, LogChunk, Process, ProcessStatus, Runtime, RuntimeStatus, Session, SessionSnapshot,
    SessionStatus, TranscriptEntry, Turn, TurnStatus,
};
use craft_protocol::events::streaming::{ApplyOutcome, TextAccumulator};
use craft_protocol::events::{
    AgentEventPayload, EventEnvelope, ExecutionModeChangedPayload, ItemDeltaPayload,
    ItemEventPayload, PermissionEventPayload, ProcessEventPayload, ProcessOutputPayload,
    RuntimeEventPayload, SessionAttachmentPayload, SessionEventPayload,
    SessionStatusChangedPayload, ToolExecutionPayload, ToolOutputPayload, TurnEventPayload,
    event_types as et,
};
use craft_protocol::ids::{ApprovalId, DelegationId, ItemId, RuntimeId, TurnId};

use super::ring::RingBuffer;

/// Items kept per session; older ones are evicted (reload with `/history`).
pub const MAX_ITEMS: usize = 2_000;
/// Older transcript entries kept per session.
pub const MAX_HISTORY: usize = 2_000;
/// Turns kept per session.
pub const MAX_TURNS: usize = 1_000;
/// Activity timeline entries kept per session.
pub const MAX_ACTIVITY: usize = 500;
/// Pending approvals, delegations and processes kept per session (each).
pub const MAX_ENTITIES: usize = 256;
/// Output streams (processes, tool executions) with retained lines.
pub const MAX_LOG_STREAMS: usize = 32;
/// Lines kept per output stream.
pub const MAX_LOG_LINES: usize = 2_000;
/// Characters kept per log line.
pub const MAX_LOG_LINE_CHARS: usize = 4_096;
/// Streamed text kept per item while it is still streaming (bytes).
pub const MAX_STREAM_BYTES: usize = 1024 * 1024;

/// State of the event stream feeding a view. It is *client* state (kept in
/// [`ClientState`](super::ClientState)), not part of the projection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamLink {
    /// Snapshot loaded, subscription not yet confirmed.
    Connecting,
    /// Catching up on missed events.
    Replaying,
    /// Caught up; events arrive live.
    Live,
    /// The connection was lost and the SDK is reconnecting.
    Reconnecting {
        /// Attempt number.
        attempt: u32,
        /// Why the connection ended.
        cause: String,
    },
    /// The stream ended and will not resume (reopen the session).
    Ended {
        /// Why.
        reason: String,
    },
    /// Live updates are not available (capability not negotiated).
    Unavailable,
}

/// Progress of an item's streamed text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextPhase {
    /// The text comes from the item payload only.
    Static,
    /// Deltas are arriving.
    Streaming,
    /// A delta skipped bytes; the final text arrives with `item.completed`.
    NeedsRefetch,
    /// The local cap was reached; the final text arrives with `item.completed`.
    Capped,
}

/// One conversation item plus its streamed text.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemView {
    /// The item as last reported by the server.
    pub item: Item,
    /// Streaming progress.
    pub phase: TextPhase,
    stream: TextAccumulator,
    revision: u64,
}

impl ItemView {
    fn new(item: Item) -> Self {
        let mut stream = TextAccumulator::default();
        if let Some(text) = item.payload.get("text").and_then(|t| t.as_str()) {
            stream.finish_with(text);
        }
        Self {
            item,
            phase: TextPhase::Static,
            stream,
            revision: 0,
        }
    }

    /// Changes whenever the item or its streamed text changes. Renderers use
    /// it to know that a cached presentation is stale; it is local
    /// bookkeeping, not server state.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// The best available text: streamed deltas while in progress, the payload
    /// text otherwise. `None` for items without a `text` field.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        let has_text = self.item.payload.get("text").is_some_and(|t| t.is_string());
        (has_text || !self.stream.text().is_empty()).then(|| self.stream.text())
    }

    /// True while the item is still being produced.
    #[must_use]
    pub fn in_progress(&self) -> bool {
        !self.item.status.is_final()
    }

    fn replace(&mut self, item: Item) {
        self.revision = self.revision.wrapping_add(1);
        let final_now = item.status.is_final();
        let payload_text = item.payload.get("text").and_then(|t| t.as_str());
        match payload_text {
            // A final payload is authoritative. While streaming, a payload that
            // is longer than what was streamed is also newer.
            Some(text) if final_now || text.len() > self.stream.text().len() => {
                self.stream.finish_with(text);
            }
            _ => {}
        }
        if final_now {
            self.phase = TextPhase::Static;
        }
        self.item = item;
    }

    fn apply_delta(&mut self, offset: u64, delta: &str) {
        if self.item.status.is_final() {
            return;
        }
        self.revision = self.revision.wrapping_add(1);
        if self.stream.text().len() + delta.len() > MAX_STREAM_BYTES {
            self.phase = TextPhase::Capped;
            return;
        }
        match self.stream.apply(offset, delta) {
            ApplyOutcome::Applied => {
                if self.phase != TextPhase::NeedsRefetch {
                    self.phase = TextPhase::Streaming;
                }
            }
            ApplyOutcome::Duplicate => {}
            ApplyOutcome::Gap { .. } => self.phase = TextPhase::NeedsRefetch,
        }
    }
}

/// One line of the activity timeline (PRD §27.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityEntry {
    /// Event sequence.
    pub sequence: u64,
    /// When it happened.
    pub at: DateTime<Utc>,
    /// Raw event type name.
    pub event_type: String,
    /// Human-readable summary.
    pub summary: String,
    /// False when the event type is not part of the known catalog.
    pub known: bool,
}

/// What an output stream belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LogKey {
    /// A managed process.
    Process(String),
    /// A tool execution.
    Tool(String),
}

/// Bounded line buffer of one output stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogBuffer {
    /// Owner of the output.
    pub key: LogKey,
    /// Retained lines.
    pub lines: RingBuffer<String>,
    /// Byte offset expected next (deduplicates fetched and live chunks).
    pub next_offset: u64,
    open_line: bool,
}

impl LogBuffer {
    fn new(key: LogKey) -> Self {
        Self {
            key,
            lines: RingBuffer::new(MAX_LOG_LINES),
            next_offset: 0,
            open_line: false,
        }
    }

    /// Appends a chunk, skipping what was already seen. Returns true when
    /// lines changed.
    pub fn append(&mut self, chunk: &LogChunk) -> bool {
        let end = chunk.offset.saturating_add(chunk.text.len() as u64);
        if chunk.text.is_empty() || end <= self.next_offset {
            return false;
        }
        let mut text = chunk.text.as_str();
        if chunk.offset > self.next_offset && self.next_offset > 0 {
            self.push_line("[... output gap ...]".to_owned());
        } else if chunk.offset < self.next_offset {
            let skip = usize::try_from(self.next_offset - chunk.offset).unwrap_or(usize::MAX);
            text = text.get(skip..).unwrap_or("");
        }
        self.next_offset = end;
        if text.is_empty() {
            return false;
        }
        let segments: Vec<&str> = text.split('\n').collect();
        for (index, segment) in segments.iter().enumerate() {
            let last = index + 1 == segments.len();
            if last && segment.is_empty() {
                break;
            }
            let clean: String = segment
                .chars()
                .filter(|c| !c.is_control() || *c == '\t')
                .take(MAX_LOG_LINE_CHARS)
                .collect();
            if index == 0 && self.open_line {
                if let Some(mut line) = self.lines.pop_back() {
                    let room = MAX_LOG_LINE_CHARS.saturating_sub(line.chars().count());
                    line.extend(clean.chars().take(room));
                    self.lines.push(line);
                } else {
                    self.lines.push(clean);
                }
            } else {
                self.lines.push(clean);
            }
        }
        self.open_line = !text.ends_with('\n');
        true
    }

    fn push_line(&mut self, line: String) {
        self.lines.push(line);
        self.open_line = false;
    }
}

/// Something worth telling the user about, produced while applying an event.
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    /// A turn reached a terminal state.
    TurnFinished {
        /// The turn.
        turn_id: TurnId,
        /// Its final status.
        status: TurnStatus,
        /// Error message of a failed turn.
        error: Option<String>,
    },
    /// An approval is waiting for a decision.
    ApprovalRequested(Box<ApprovalRequest>),
    /// An approval was decided or expired (possibly by another client).
    ApprovalResolved {
        /// The approval.
        approval_id: ApprovalId,
        /// Its final status.
        status: ApprovalStatus,
        /// Who decided (user id, else client id), when the server said so.
        decided_by: Option<String>,
    },
    /// A child agent finished.
    ChildFinished {
        /// The delegation.
        delegation_id: DelegationId,
        /// Whether it succeeded.
        success: bool,
        /// What it was asked to do.
        task: String,
    },
    /// The runtime is recovering (worker lost, restart).
    RuntimeRecovering,
    /// The runtime is running again after a recovery.
    RuntimeRecovered,
    /// The session completed or failed.
    SessionFinished {
        /// True for `failed`.
        failed: bool,
    },
}

/// The comparable essence of a [`SessionView`]: what must be identical in two
/// clients observing the same session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Projection {
    /// Last applied event sequence.
    pub last_sequence: u64,
    /// Session status.
    pub status: SessionStatus,
    /// Execution mode (wire name).
    pub execution_mode: String,
    /// Session title.
    pub title: String,
    /// Active turn pointer.
    pub current_turn: Option<TurnId>,
    /// `(turn, status)` in order.
    pub turns: Vec<(TurnId, TurnStatus)>,
    /// `(item, kind, status, text)` in order.
    pub items: Vec<(ItemId, String, ItemStatus, String)>,
    /// Pending approval ids, sorted.
    pub pending_approvals: Vec<String>,
    /// `(runtime, status, generation)`.
    pub runtime: Option<(RuntimeId, RuntimeStatus, u64)>,
    /// Ids of processes that are starting or running, sorted.
    pub active_processes: Vec<String>,
    /// Ids of pending or running delegations, sorted.
    pub active_agents: Vec<String>,
}

/// The view model of one session.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionView {
    /// The session resource.
    pub session: Session,
    /// Sequence of the last applied event.
    pub last_sequence: u64,
    /// Turns, oldest first.
    pub turns: Vec<Turn>,
    /// Conversation items, in item sequence order.
    pub items: Vec<ItemView>,
    /// Older transcript entries loaded on demand (`transcript.get`), oldest first.
    pub history: Vec<TranscriptEntry>,
    /// True when the server holds history older than what is loaded.
    pub history_truncated: bool,
    /// Cursor for the next older transcript page.
    pub history_cursor: Option<String>,
    /// The session's runtime, if any.
    pub runtime: Option<Runtime>,
    /// Approvals waiting for a decision.
    pub pending_approvals: Vec<ApprovalRequest>,
    /// Child agent delegations seen so far.
    pub agents: Vec<AgentDelegation>,
    /// Managed processes seen so far.
    pub processes: Vec<Process>,
    /// Clients attached to the session.
    pub attachments: Vec<Attachment>,
    /// Activity timeline.
    pub activity: RingBuffer<ActivityEntry>,
    /// Output of processes and tool executions.
    pub logs: Vec<LogBuffer>,
    /// Events whose type is not in the known catalog.
    pub unknown_events: u64,
    /// Events whose payload could not be decoded.
    pub undecodable_events: u64,
    /// Items evicted locally because of [`MAX_ITEMS`].
    pub evicted_items: u64,
    /// `context.compacted` / `context.compaction_skipped` events seen while
    /// the view was open, oldest first (bounded).
    pub compactions: Vec<super::controls::CompactionNote>,
    /// `instructions.loaded` and `memory.*` lines seen while the view was
    /// open, oldest first (bounded; never a body).
    pub notes: Vec<super::memory::TranscriptNote>,
    revision: u64,
}

fn is_active_process(status: ProcessStatus) -> bool {
    matches!(status, ProcessStatus::Starting | ProcessStatus::Running)
}

fn is_active_delegation(status: DelegationStatus) -> bool {
    matches!(
        status,
        DelegationStatus::Pending | DelegationStatus::Running
    )
}

fn upsert_capped<T>(list: &mut Vec<T>, value: T, same: impl Fn(&T, &T) -> bool) {
    if let Some(slot) = list
        .iter_mut()
        .rev()
        .find(|existing| same(existing, &value))
    {
        *slot = value;
        return;
    }
    if list.len() >= MAX_ENTITIES {
        list.remove(0);
    }
    list.push(value);
}

impl SessionView {
    /// Builds the model from a snapshot.
    #[must_use]
    pub fn from_snapshot(snapshot: SessionSnapshot) -> Self {
        let mut view = Self {
            session: snapshot.session.clone(),
            last_sequence: 0,
            turns: Vec::new(),
            items: Vec::new(),
            history: Vec::new(),
            history_truncated: false,
            history_cursor: None,
            runtime: None,
            pending_approvals: Vec::new(),
            agents: Vec::new(),
            processes: Vec::new(),
            attachments: Vec::new(),
            activity: RingBuffer::new(MAX_ACTIVITY),
            logs: Vec::new(),
            unknown_events: 0,
            undecodable_events: 0,
            evicted_items: 0,
            compactions: Vec::new(),
            notes: Vec::new(),
            revision: 0,
        };
        view.load(snapshot);
        view
    }

    /// Replaces the durable part of the model with a fresh snapshot
    /// (`Resynced`). The event log and output buffers are kept.
    pub fn rebuild(&mut self, snapshot: SessionSnapshot) {
        self.history.clear();
        self.history_cursor = None;
        self.load(snapshot);
    }

    /// Replaces the durable part of the model with a fresh snapshot of the
    /// same session, keeping what was streamed live: an item the snapshot
    /// still has keeps its streamed text unless the snapshot's is final or
    /// longer (the same rule as a durable item update), so live deltas
    /// continue where they were.
    ///
    /// Used when the stream delivered an event this version could not
    /// decode: the snapshot is the server's authoritative state.
    pub fn refresh(&mut self, snapshot: SessionSnapshot) {
        let previous = std::mem::take(&mut self.items);
        self.rebuild(snapshot);
        for view in &mut self.items {
            if let Some(old) = previous.iter().find(|old| old.item.id == view.item.id) {
                let mut merged = old.clone();
                merged.replace(view.item.clone());
                *view = merged;
            }
        }
        // Items still streaming that the server has not recorded yet stay.
        let streaming: Vec<ItemView> = previous
            .into_iter()
            .filter(|old| !old.item.status.is_final())
            .filter(|old| !self.items.iter().any(|v| v.item.id == old.item.id))
            .collect();
        self.items.extend(streaming);
        self.trim_items();
    }

    /// Changes whenever anything in the view changes. Renderers compare it
    /// to skip work for an unchanged view; it is local bookkeeping and not
    /// part of the [`Projection`].
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Marks the view as changed. Call after mutating a public field
    /// directly.
    pub fn touch(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    /// Replaces the known processes with the answer of `process.list`.
    pub fn set_processes(&mut self, mut processes: Vec<Process>) {
        processes.truncate(MAX_ENTITIES);
        self.processes = processes;
        self.touch();
    }

    /// Applies a live text delta that is not part of the durable event log
    /// (the SDK's unsequenced stream updates). It never advances
    /// [`Self::last_sequence`]; the durable `item.completed` remains
    /// authoritative. An unknown item becomes a provisional in-progress
    /// assistant message. Returns false when `field` is not `text`.
    pub fn apply_live_delta(
        &mut self,
        item_id: &ItemId,
        field: &str,
        offset: u64,
        delta: &str,
    ) -> bool {
        if field != "text" {
            return false;
        }
        if !self.items.iter().any(|i| &i.item.id == item_id) {
            // Text can stream before the durable `item.created` of its item
            // (the live path is shorter, `docs/api/events.md`; the daemon
            // records the item when the model's reply is complete). Show it
            // in a provisional assistant item; the durable item replaces it.
            let Some(provisional) = self.provisional_item(item_id) else {
                return false;
            };
            self.items.push(ItemView::new(provisional));
            self.trim_items();
        }
        let Some(view) = self.items.iter_mut().rev().find(|i| &i.item.id == item_id) else {
            return false;
        };
        view.apply_delta(offset, delta);
        self.touch();
        true
    }

    /// An empty in-progress assistant message with id `item_id`, placed
    /// after everything known.
    fn provisional_item(&self, item_id: &ItemId) -> Option<Item> {
        let next = self
            .items
            .last()
            .map_or(0, |i| i.item.sequence)
            .max(self.last_sequence)
            .saturating_add(1);
        serde_json::from_value(serde_json::json!({
            "id": item_id,
            "session_id": self.session.id,
            "turn_id": self.session.current_turn_id,
            "kind": "assistant_message",
            "status": "in_progress",
            "sequence": next,
            "created_at": self.session.last_activity_at.unwrap_or(self.session.updated_at),
            "payload": {"type": "assistant_message", "text": ""},
        }))
        .ok()
    }

    fn load(&mut self, snapshot: SessionSnapshot) {
        self.touch();
        self.session = snapshot.session;
        self.last_sequence = snapshot.last_event_sequence;
        self.turns = snapshot.turns;
        self.turns.sort_by_key(|t| t.sequence);
        self.trim_turns();
        self.items = snapshot.items.into_iter().map(ItemView::new).collect();
        self.items.sort_by_key(|i| i.item.sequence);
        self.history_truncated = snapshot.history_truncated;
        self.trim_items();
        self.runtime = snapshot.runtime;
        self.pending_approvals = snapshot
            .pending_approvals
            .into_iter()
            .filter(|a| a.status == ApprovalStatus::Pending)
            .take(MAX_ENTITIES)
            .collect();
        self.agents = snapshot
            .active_agents
            .into_iter()
            .map(|node| node.delegation)
            .take(MAX_ENTITIES)
            .collect();
        self.processes = snapshot
            .active_processes
            .into_iter()
            .take(MAX_ENTITIES)
            .collect();
        self.attachments = snapshot.attachments;
        self.attachments.truncate(MAX_ENTITIES);
    }

    fn trim_items(&mut self) {
        if self.items.len() > MAX_ITEMS {
            let excess = self.items.len() - MAX_ITEMS;
            self.items.drain(..excess);
            self.evicted_items = self.evicted_items.saturating_add(excess as u64);
            self.history_truncated = true;
        }
    }

    fn trim_turns(&mut self) {
        if self.turns.len() > MAX_TURNS {
            let excess = self.turns.len() - MAX_TURNS;
            self.turns.drain(..excess);
        }
    }

    /// The turn that is currently in progress, if any.
    #[must_use]
    pub fn active_turn(&self) -> Option<&Turn> {
        self.turns.iter().rev().find(|t| !t.status.is_terminal())
    }

    /// The turn that is running right now (steerable), if any.
    #[must_use]
    pub fn running_turn(&self) -> Option<&Turn> {
        self.turns.iter().rev().find(|t| {
            matches!(
                t.status,
                TurnStatus::Running | TurnStatus::WaitingForApproval | TurnStatus::WaitingForInput
            )
        })
    }

    /// Item by id.
    #[must_use]
    pub fn item(&self, id: &ItemId) -> Option<&ItemView> {
        self.items.iter().rev().find(|i| &i.item.id == id)
    }

    /// Items of kind `file_change`, oldest first.
    pub fn file_changes(&self) -> impl Iterator<Item = &ItemView> {
        self.items
            .iter()
            .filter(|i| i.item.kind == ItemKind::FileChange)
    }

    /// Output buffer of a process or tool execution.
    #[must_use]
    pub fn log(&self, key: &LogKey) -> Option<&LogBuffer> {
        self.logs.iter().find(|l| &l.key == key)
    }

    /// Output buffer of `key`, created on demand (evicting the oldest stream
    /// beyond [`MAX_LOG_STREAMS`]).
    pub fn log_mut(&mut self, key: LogKey) -> &mut LogBuffer {
        if let Some(index) = self.logs.iter().position(|l| l.key == key) {
            return &mut self.logs[index];
        }
        if self.logs.len() >= MAX_LOG_STREAMS {
            self.logs.remove(0);
        }
        self.logs.push(LogBuffer::new(key));
        let last = self.logs.len() - 1;
        &mut self.logs[last]
    }

    /// Prepends older transcript entries (a `transcript.get` page). Entries
    /// already represented by an item or loaded before are skipped.
    pub fn prepend_history(
        &mut self,
        mut entries: Vec<TranscriptEntry>,
        has_more_before: bool,
        cursor: Option<String>,
    ) -> usize {
        self.touch();
        entries.sort_by_key(|e| e.sequence);
        entries.retain(|entry| {
            let as_item = entry
                .item_id
                .as_ref()
                .is_some_and(|id| self.items.iter().any(|i| &i.item.id == id));
            !as_item && !self.history.iter().any(|h| h.id == entry.id)
        });
        let room = MAX_HISTORY.saturating_sub(self.history.len());
        let skip = entries.len().saturating_sub(room);
        let added = entries.len() - skip;
        let mut merged: Vec<TranscriptEntry> = entries.into_iter().skip(skip).collect();
        merged.append(&mut self.history);
        merged.sort_by_key(|e| e.sequence);
        self.history = merged;
        self.history_truncated = has_more_before && room > added;
        self.history_cursor = cursor;
        added
    }

    /// The comparable essence of the model.
    #[must_use]
    pub fn projection(&self) -> Projection {
        let mut pending: Vec<String> = self
            .pending_approvals
            .iter()
            .map(|a| a.id.to_string())
            .collect();
        pending.sort();
        let mut active_processes: Vec<String> = self
            .processes
            .iter()
            .filter(|p| is_active_process(p.status))
            .map(|p| p.id.to_string())
            .collect();
        active_processes.sort();
        let mut active_agents: Vec<String> = self
            .agents
            .iter()
            .filter(|d| is_active_delegation(d.status))
            .map(|d| d.id.to_string())
            .collect();
        active_agents.sort();
        Projection {
            last_sequence: self.last_sequence,
            status: self.session.status,
            execution_mode: self.session.execution_mode.to_string(),
            title: self.session.title.clone(),
            current_turn: self.session.current_turn_id.clone(),
            turns: self
                .turns
                .iter()
                .map(|t| (t.id.clone(), t.status))
                .collect(),
            items: self
                .items
                .iter()
                .map(|i| {
                    (
                        i.item.id.clone(),
                        i.item.kind.to_string(),
                        i.item.status,
                        i.text().unwrap_or_default().to_owned(),
                    )
                })
                .collect(),
            pending_approvals: pending,
            runtime: self
                .runtime
                .as_ref()
                .map(|r| (r.id.clone(), r.status, r.generation)),
            active_processes,
            active_agents,
        }
    }

    /// Applies one durable event. Events at or below
    /// [`SessionView::last_sequence`] are duplicates and are ignored.
    pub fn apply_event(&mut self, event: &EventEnvelope) -> Vec<Notice> {
        if event.sequence <= self.last_sequence {
            return Vec::new();
        }
        self.last_sequence = event.sequence;
        self.session.last_event_sequence = event.sequence;
        self.touch();
        let mut notices = Vec::new();
        let known = event.is_known_type();
        if !known {
            self.unknown_events = self.unknown_events.saturating_add(1);
        }
        let decoded = self.reduce(event, &mut notices);
        if !decoded {
            self.undecodable_events = self.undecodable_events.saturating_add(1);
        }
        if !et::is_partial_content(&event.event_type) && event.event_type != et::RUNTIME_HEARTBEAT {
            self.activity.push(ActivityEntry {
                sequence: event.sequence,
                at: event.occurred_at(),
                event_type: event.event_type.clone(),
                summary: summarize(event),
                known,
            });
        }
        notices
    }

    /// Returns false when the payload of a known event could not be decoded.
    #[allow(clippy::too_many_lines)]
    fn reduce(&mut self, event: &EventEnvelope, notices: &mut Vec<Notice>) -> bool {
        match event.event_type.as_str() {
            et::SESSION_CREATED | et::SESSION_UPDATED | et::SESSION_ARCHIVED => {
                let Ok(payload) = event.payload_as::<SessionEventPayload>() else {
                    return false;
                };
                if payload.session.id == self.session.id {
                    let attached = self.session.attached_clients;
                    self.session = payload.session;
                    self.session.last_event_sequence = event.sequence;
                    if !self.attachments.is_empty() {
                        self.session.attached_clients = attached;
                    }
                }
            }
            et::SESSION_STATUS_CHANGED => {
                let Ok(payload) = event.payload_as::<SessionStatusChangedPayload>() else {
                    return false;
                };
                self.session.status = payload.to;
                match payload.to {
                    SessionStatus::Completed => {
                        notices.push(Notice::SessionFinished { failed: false });
                    }
                    SessionStatus::Failed => notices.push(Notice::SessionFinished { failed: true }),
                    _ => {}
                }
            }
            et::SESSION_EXECUTION_MODE_CHANGED => {
                let Ok(payload) = event.payload_as::<ExecutionModeChangedPayload>() else {
                    return false;
                };
                self.session.execution_mode = payload.to;
            }
            et::SESSION_ATTACHED | et::SESSION_DETACHED => {
                let Ok(payload) = event.payload_as::<SessionAttachmentPayload>() else {
                    return false;
                };
                let id = payload.attachment.id.clone();
                self.attachments.retain(|a| a.id != id);
                if event.event_type == et::SESSION_ATTACHED {
                    upsert_capped(&mut self.attachments, payload.attachment, |a, b| {
                        a.id == b.id
                    });
                }
                self.session.attached_clients =
                    u32::try_from(self.attachments.len()).unwrap_or(u32::MAX);
            }
            et::TURN_CREATED
            | et::TURN_QUEUED
            | et::TURN_STARTED
            | et::TURN_COMPLETED
            | et::TURN_FAILED
            | et::TURN_INTERRUPTED
            | et::TURN_CANCELLED => {
                let Ok(payload) = event.payload_as::<TurnEventPayload>() else {
                    return false;
                };
                self.apply_turn(payload.turn, notices);
            }
            et::ITEM_CREATED
            | et::ITEM_STARTED
            | et::ITEM_UPDATED
            | et::ITEM_COMPLETED
            | et::ITEM_FAILED
            | et::ITEM_CANCELLED => {
                let Ok(payload) = event.payload_as::<ItemEventPayload>() else {
                    return false;
                };
                self.upsert_item(payload.item);
            }
            et::ITEM_DELTA => {
                let Ok(payload) = event.payload_as::<ItemDeltaPayload>() else {
                    return false;
                };
                if payload.field == "text"
                    && let Some(view) = self
                        .items
                        .iter_mut()
                        .rev()
                        .find(|i| i.item.id == payload.item_id)
                {
                    view.apply_delta(payload.offset, &payload.delta);
                }
            }
            et::RUNTIME_CREATED
            | et::RUNTIME_STARTED
            | et::RUNTIME_HEARTBEAT
            | et::RUNTIME_STALLED
            | et::RUNTIME_RECOVERING
            | et::RUNTIME_RESTARTED
            | et::RUNTIME_TERMINATED
            | et::RUNTIME_FAILED => {
                let Ok(payload) = event.payload_as::<RuntimeEventPayload>() else {
                    return false;
                };
                let was_recovering = self
                    .runtime
                    .as_ref()
                    .is_some_and(|r| r.status == RuntimeStatus::Recovering);
                match payload.runtime.status {
                    RuntimeStatus::Recovering if !was_recovering => {
                        notices.push(Notice::RuntimeRecovering);
                    }
                    RuntimeStatus::Running if was_recovering => {
                        notices.push(Notice::RuntimeRecovered);
                    }
                    _ => {}
                }
                self.session.current_runtime_id = Some(payload.runtime.id.clone());
                self.runtime = Some(payload.runtime);
            }
            et::PERMISSION_REQUESTED
            | et::PERMISSION_APPROVED
            | et::PERMISSION_REJECTED
            | et::PERMISSION_EXPIRED => {
                let Ok(payload) = event.payload_as::<PermissionEventPayload>() else {
                    return self.resolve_by_id(event, notices);
                };
                let approval = payload.approval;
                self.pending_approvals.retain(|a| a.id != approval.id);
                if event.event_type == et::PERMISSION_REQUESTED
                    && approval.status == ApprovalStatus::Pending
                {
                    notices.push(Notice::ApprovalRequested(Box::new(approval.clone())));
                    upsert_capped(&mut self.pending_approvals, approval, |a, b| a.id == b.id);
                } else {
                    let decided_by = approval.decision.as_ref().and_then(|decision| {
                        decision
                            .decided_by
                            .as_ref()
                            .map(ToString::to_string)
                            .or_else(|| decision.client_id.as_ref().map(ToString::to_string))
                    });
                    notices.push(Notice::ApprovalResolved {
                        approval_id: approval.id,
                        status: approval.status,
                        decided_by,
                    });
                }
            }
            et::AGENT_SPAWNED
            | et::AGENT_DELEGATED
            | et::AGENT_STARTED
            | et::AGENT_PROGRESS
            | et::AGENT_COMPLETED
            | et::AGENT_FAILED => {
                let Ok(payload) = event.payload_as::<AgentEventPayload>() else {
                    return false;
                };
                let delegation = payload.delegation;
                if matches!(
                    event.event_type.as_str(),
                    et::AGENT_COMPLETED | et::AGENT_FAILED
                ) {
                    notices.push(Notice::ChildFinished {
                        delegation_id: delegation.id.clone(),
                        success: event.event_type == et::AGENT_COMPLETED,
                        task: delegation.task_description.clone(),
                    });
                }
                upsert_capped(&mut self.agents, delegation, |a, b| a.id == b.id);
            }
            et::PROCESS_STARTED
            | et::PROCESS_EXITED
            | et::PROCESS_TERMINATED
            | et::PROCESS_FAILED => {
                let Ok(payload) = event.payload_as::<ProcessEventPayload>() else {
                    return false;
                };
                upsert_capped(&mut self.processes, payload.process, |a, b| a.id == b.id);
            }
            et::PROCESS_OUTPUT => {
                let Ok(payload) = event.payload_as::<ProcessOutputPayload>() else {
                    return false;
                };
                self.log_mut(LogKey::Process(payload.process_id.to_string()))
                    .append(&payload.chunk);
            }
            et::TOOL_EXECUTION_OUTPUT => {
                let Ok(payload) = event.payload_as::<ToolOutputPayload>() else {
                    return false;
                };
                self.log_mut(LogKey::Tool(payload.tool_execution_id.to_string()))
                    .append(&payload.chunk);
            }
            super::controls::CONTEXT_COMPACTED | super::controls::CONTEXT_COMPACTION_SKIPPED => {
                if let Some(note) = super::controls::CompactionNote::from_event(event) {
                    if self.compactions.len() >= super::controls::MAX_COMPACTION_NOTES {
                        self.compactions.remove(0);
                    }
                    self.compactions.push(note);
                }
            }
            event_type
                if event_type == super::memory::INSTRUCTIONS_LOADED
                    || event_type.starts_with("memory.") =>
            {
                let last_item = self.items.last().map(|i| i.item.sequence);
                if let Some(note) = super::memory::TranscriptNote::from_event(event, last_item) {
                    if self.notes.len() >= super::memory::MAX_NOTES {
                        self.notes.remove(0);
                    }
                    self.notes.push(note);
                }
            }
            // Everything else (tool/execution/provider/worker/checkpoint/replay
            // lifecycle, future event types) only feeds the activity timeline.
            _ => {}
        }
        true
    }

    /// The outcome of an approval from a payload that names it only by id:
    /// `{approval_id, decisions: [{decided_by, client_id, ...}]}` for
    /// `permission.approved|rejected`, `{approval_id, expired_at}` for
    /// `permission.expired` (the daemon's own payloads). Enough to close the
    /// request and say who decided. False when even that is missing.
    fn resolve_by_id(&mut self, event: &EventEnvelope, notices: &mut Vec<Notice>) -> bool {
        let status = match event.event_type.as_str() {
            et::PERMISSION_APPROVED => ApprovalStatus::Approved,
            et::PERMISSION_REJECTED => ApprovalStatus::Rejected,
            et::PERMISSION_EXPIRED => ApprovalStatus::Expired,
            _ => return false,
        };
        let Some(approval_id) = event
            .payload
            .get("approval_id")
            .and_then(serde_json::Value::as_str)
            .and_then(|id| id.parse::<ApprovalId>().ok())
        else {
            return false;
        };
        let decided_by = event
            .payload
            .get("decisions")
            .and_then(serde_json::Value::as_array)
            .and_then(|decisions| decisions.last())
            .and_then(|last| last.get("decided_by").or_else(|| last.get("client_id")))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        self.pending_approvals.retain(|a| a.id != approval_id);
        notices.push(Notice::ApprovalResolved {
            approval_id,
            status,
            decided_by,
        });
        true
    }

    fn apply_turn(&mut self, turn: Turn, notices: &mut Vec<Notice>) {
        let terminal = turn.status.is_terminal();
        if terminal {
            if self.session.current_turn_id.as_ref() == Some(&turn.id) {
                self.session.current_turn_id = None;
            }
            notices.push(Notice::TurnFinished {
                turn_id: turn.id.clone(),
                status: turn.status,
                error: turn.error.as_ref().map(|e| e.message.clone()),
            });
        } else if turn.status == TurnStatus::Running {
            self.session.current_turn_id = Some(turn.id.clone());
        }
        if let Some(slot) = self.turns.iter_mut().rev().find(|t| t.id == turn.id) {
            *slot = turn;
        } else {
            let at = self.turns.partition_point(|t| t.sequence <= turn.sequence);
            self.turns.insert(at, turn);
            self.trim_turns();
        }
    }

    /// Records a turn returned by `turn.start` unless the event stream
    /// already delivered it. The response can never regress newer state: an
    /// existing turn is left untouched.
    pub fn note_turn(&mut self, turn: Turn) {
        if self.turns.iter().any(|t| t.id == turn.id) {
            return;
        }
        self.touch();
        let at = self.turns.partition_point(|t| t.sequence <= turn.sequence);
        self.turns.insert(at, turn);
        self.trim_turns();
    }

    fn upsert_item(&mut self, item: Item) {
        if let Some(view) = self.items.iter_mut().rev().find(|i| i.item.id == item.id) {
            view.replace(item);
            return;
        }
        let at = self
            .items
            .partition_point(|i| i.item.sequence <= item.sequence);
        self.items.insert(at, ItemView::new(item));
        self.trim_items();
    }
}

/// One-line description of an event for the activity timeline. Falls back to
/// the raw type name for anything not specifically known.
#[must_use]
pub fn summarize(event: &EventEnvelope) -> String {
    let payload = &event.payload;
    let text = |pointer: &str| {
        payload
            .pointer(pointer)
            .and_then(|v| v.as_str())
            .map(str::to_owned)
    };
    let ty = event.event_type.as_str();
    match ty {
        et::SESSION_STATUS_CHANGED => format!(
            "Session {}",
            text("/to").unwrap_or_default().replace('_', " ")
        ),
        et::SESSION_EXECUTION_MODE_CHANGED => {
            format!("Execution mode: {}", text("/to").unwrap_or_default())
        }
        et::SESSION_ATTACHED => "Client attached".to_owned(),
        et::SESSION_DETACHED => "Client detached".to_owned(),
        et::ITEM_CREATED | et::ITEM_COMPLETED | et::ITEM_FAILED => {
            let kind = text("/item/kind").unwrap_or_default().replace('_', " ");
            let verb = ty.rsplit('.').next().unwrap_or_default();
            let detail = text("/item/payload/tool_name")
                .or_else(|| text("/item/payload/command"))
                .or_else(|| text("/item/payload/path"))
                .map(|d| format!(" {d}"))
                .unwrap_or_default();
            format!("{kind}{detail} {verb}")
        }
        et::PERMISSION_REQUESTED => format!(
            "Approval requested: {}",
            text("/approval/action_description").unwrap_or_default()
        ),
        et::PERMISSION_APPROVED => "Approval granted".to_owned(),
        et::PERMISSION_REJECTED => "Approval rejected".to_owned(),
        et::PERMISSION_EXPIRED => "Approval expired".to_owned(),
        _ => {
            if let Ok(tool) = event.payload_as::<ToolExecutionPayload>() {
                let verb = ty.rsplit('.').next().unwrap_or_default();
                return format!("Tool {} {verb}", tool.tool_name);
            }
            if let Some(task) = text("/delegation/task_description") {
                let verb = ty.rsplit('.').next().unwrap_or_default();
                return format!("Agent {verb}: {task}");
            }
            if let Some(command) = text("/process/command") {
                let verb = ty.rsplit('.').next().unwrap_or_default();
                return format!("Process {command} {verb}");
            }
            let mut words = ty.replace(['.', '_'], " ");
            if let Some(first) = words.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            words
        }
    }
}
