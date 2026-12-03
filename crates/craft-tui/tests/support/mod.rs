//! A small scripted fake of the craft server for TUI tests, built on the
//! SDK's public in-memory transport.
//!
//! This is NOT the real server. It speaks just enough of the protocol for a
//! client: hello/negotiation, session list/create/attach, snapshots,
//! subscribe with replay then live, replay, ack, turns, approvals, plus
//! failure injection (errors, unanswered requests, dropped connections,
//! compacted history). It keeps a tiny authoritative model per session so
//! that snapshots and events agree.
//!
//! Opt-in agent-hub mode ([`FakeServer::enable_hub`]): a daemon-wide feed
//! (`feed.subscribe` / `feed.unsubscribe` / `feed.replay`, `feed.notify`)
//! projected from the session events, per-session attention and seen markers
//! (`session.mark_seen`) for the single principal `usr_owner`, and shared hub
//! preferences (`hub.preferences.get` / `hub.preferences.set`). With the hub
//! off the fake behaves exactly as before: those methods answer
//! `method_not_found` and session objects carry no hub fields.

#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::missing_panics_doc
)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use craft_client::transport::{MemoryAcceptor, MemoryConnector, memory_pair};
use craft_client::{Client, ConnectOptions, Endpoint, Jitter, ReconnectPolicy, RetryPolicy};
use craft_protocol::capabilities::CapabilitySet;
use craft_protocol::error::ErrorKind;
use craft_protocol::jsonrpc::RpcError;
use craft_tui::{App, TuiOptions, recommended_capabilities};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

pub const TS: &str = "2026-12-01T10:00:00Z";

/// Every capability the TUI can use.
pub fn all_features() -> Vec<String> {
    recommended_capabilities()
        .iter()
        .map(ToString::to_string)
        .collect()
}

enum Cmd {
    Send(String),
    Drop,
}

struct Conn {
    tx: mpsc::UnboundedSender<Cmd>,
    /// `(subscription id, session id)`.
    subs: Vec<(String, String)>,
    /// Daemon-wide feed subscriptions of this connection (hub mode).
    feed_subs: Vec<FeedSub>,
}

/// A `feed.subscribe` subscription: connection-scoped, gone with the
/// connection.
struct FeedSub {
    id: String,
    filter: FeedFilter,
    /// The `through_feed_sequence` of the last batch sent.
    cursor: u64,
}

/// A parsed `FeedFilter` (`workspace_path_prefix` normalised).
#[derive(Default)]
struct FeedFilter {
    prefix: Option<String>,
    kinds: Vec<String>,
    session_ids: Vec<String>,
}

impl FeedFilter {
    fn parse(filter: &Value) -> Result<Self, RpcError> {
        let strings = |field: &str| -> Vec<String> {
            filter[field]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        };
        let prefix = match filter["workspace_path_prefix"].as_str() {
            None => None,
            Some("") => {
                return Err(RpcError::from_kind(
                    ErrorKind::Validation,
                    "filter.workspace_path_prefix must not be empty",
                ));
            }
            Some(p) => {
                let trimmed = p.trim_end_matches('/');
                Some(if trimmed.is_empty() { "/" } else { trimmed }.to_owned())
            }
        };
        Ok(Self {
            prefix,
            kinds: strings("kinds"),
            session_ids: strings("session_ids"),
        })
    }
}

/// Component-wise path prefix, like the server: `/a/b` matches `/a/b` and
/// `/a/b/c`, never `/a/bc`.
fn path_has_prefix(path: &str, prefix: &str) -> bool {
    if prefix == "/" {
        return path.starts_with('/');
    }
    let path = path.trim_end_matches('/');
    path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Whether `entry` passes `filter` (the server's `FeedFilter::matches`).
///
/// The workspace of a session is resolved when the filter is applied, not
/// when the entry was appended, so a test may call
/// [`FakeServer::set_workspace`] after [`FakeServer::add_session`].
fn feed_matches(
    sessions: &BTreeMap<String, SessionModel>,
    workspaces: &[Value],
    filter: &FeedFilter,
    entry: &Value,
) -> bool {
    let kind = entry["kind"].as_str().unwrap_or_default();
    let session = entry["session_id"].as_str();
    if !filter.kinds.is_empty() && !filter.kinds.iter().any(|k| k == kind) {
        return false;
    }
    if !filter.session_ids.is_empty()
        && !session.is_some_and(|s| filter.session_ids.iter().any(|w| w == s))
    {
        return false;
    }
    let (Some(prefix), Some(session)) = (&filter.prefix, session) else {
        // No prefix filter, or a principal entry (preferences): passes.
        return true;
    };
    let path = sessions
        .get(session)
        .and_then(|m| m.session["workspace_id"].as_str())
        .and_then(|w| workspaces.iter().find(|ws| ws["id"] == w))
        .and_then(|ws| ws["working_directory"].as_str());
    path.is_some_and(|path| path_has_prefix(path, prefix))
}

#[derive(Default)]
struct SessionModel {
    session: Value,
    events: Vec<Value>,
    turns: Vec<Value>,
    items: Vec<Value>,
    approvals: Vec<Value>,
    /// Lowest sequence still available for replay.
    earliest: u64,
    processes: Vec<Value>,
    /// `(child session id, delegation)`.
    children: Vec<(String, Value)>,
    /// Hub: the principal's seen marker (`session.mark_seen`).
    seen: u64,
    /// Hub: sequence of the `session.status.changed` that set the status.
    status_sequence: u64,
    /// Hub: `title_source`; `None` reads as `"user"`.
    title_source: Option<String>,
    /// Hub: the daemon-kept activity line (`SessionActivity`).
    activity: Option<Value>,
    /// Hub: the token and cost aggregate (`SessionUsageSummary`).
    usage: Option<Value>,
}

#[derive(Default)]
struct State {
    features: Vec<String>,
    sessions: BTreeMap<String, SessionModel>,
    order: Vec<String>,
    conns: Vec<Conn>,
    requests: Vec<(String, Value)>,
    failures: HashMap<String, RpcError>,
    held: HashSet<String>,
    turn_keys: HashMap<String, Value>,
    counter: u64,
    connections: usize,
    workspaces: Vec<Value>,
    /// Who the server says decided the next approval (another client).
    decider: Option<String>,
    /// Methods announced at the handshake (`ServerCapabilities::methods`).
    methods: Vec<String>,
    /// `model.list`.
    models: Vec<Value>,
    /// `session.context` (the `session_id` is filled in per call).
    context: Value,
    /// `session.usage`.
    usage: Value,
    /// Workspace entries for `workspace.list_files`, sorted by path.
    files: Vec<Value>,
    /// `workspace.status` and `workspace.diff`; `None`: not a git repository.
    git: Option<(Value, Value)>,
    /// Agent-hub mode ([`FakeServer::enable_hub`]).
    hub: bool,
    /// `feed.subscribe` answers `unsupported_capability` (an HTTP-only
    /// transport); `feed.replay` keeps working.
    refuse_feed_subscribe: bool,
    /// Every feed entry ever appended; `feed[n - 1]` has `feed_sequence` `n`.
    feed: Vec<Value>,
    /// Lowest retained feed sequence: older entries are gone.
    feed_floor: u64,
    /// Shared hub preferences of `usr_owner`; `None` until first set.
    prefs: Option<Value>,
    prefs_revision: u64,
    /// Permission rules of `permission.list_policies` (grants are added by
    /// approvals with a wider scope).
    policies: Vec<Value>,
    /// Whether the operator enabled `bypass`.
    bypass: bool,
    /// Modes `session.set_permission_mode` refuses with `authorization`.
    denied_modes: Vec<String>,
    /// Refuse every grant with this reason (the approval still goes through).
    refuse_grants: Option<String>,
    /// `agent.definitions.list`; `None`: the method is unknown (an older
    /// server).
    agent_definitions: Option<Value>,
    /// `skill.list` (an empty catalog by default).
    skills: Option<Value>,
}

/// The agent-hub methods this fake implements (announced only in hub mode).
pub const HUB_METHODS: [&str; 6] = [
    "feed.subscribe",
    "feed.unsubscribe",
    "feed.replay",
    "session.mark_seen",
    "hub.preferences.get",
    "hub.preferences.set",
];

fn default_prefs() -> Value {
    json!({"pinned": [], "order": [], "group_mode": "status", "collapsed_groups": []})
}

/// The permission and skill methods this fake implements.
pub const PERMISSION_METHODS: [&str; 4] = [
    "session.set_permission_mode",
    "permission.list_policies",
    "permission.update_policy",
    "skill.list",
];

/// The session-control methods this fake implements.
pub const CONTROL_METHODS: [&str; 8] = [
    "model.list",
    "session.set_model",
    "session.compact",
    "session.context",
    "session.usage",
    "workspace.list_files",
    "workspace.status",
    "workspace.diff",
];

impl State {
    fn next(&mut self) -> u64 {
        self.counter += 1;
        self.counter
    }

    fn head(&self, session: &str) -> u64 {
        self.sessions[session].events.len() as u64
    }

    fn snapshot(&self, session: &str) -> Value {
        let model = &self.sessions[session];
        json!({
            "session": self.session_json(session),
            "last_event_sequence": model.events.len(),
            "turns": model.turns,
            "items": model.items,
            "pending_approvals": model.approvals,
            "generated_at": TS,
        })
    }

    /// Appends a durable event and pushes it live to every subscriber.
    fn emit(&mut self, session: &str, event_type: &str, payload: Value) -> u64 {
        let model = &self.sessions[session];
        let sequence = model.events.len() as u64 + 1;
        let envelope = json!({
            "event_id": format!("evt_{session}_{sequence}"),
            "event_type": event_type,
            "sequence": sequence,
            "session_id": session,
            "timestamp": TS,
            "correlation_id": "cor-test",
            "payload": payload,
        });
        self.push_event(session, envelope);
        sequence
    }

    /// Appends `envelope` and pushes it live to every subscriber.
    fn push_event(&mut self, session: &str, envelope: Value) {
        let model = self.sessions.get_mut(session).unwrap();
        let sequence = envelope["sequence"].as_u64().unwrap();
        model.events.push(envelope.clone());
        model.session["last_event_sequence"] = json!(sequence);
        if envelope["event_type"] == "session.status.changed" {
            model.status_sequence = sequence;
        }
        for conn in &self.conns {
            for (subscription, subscribed) in &conn.subs {
                if subscribed == session {
                    let batch = json!({
                        "jsonrpc": "2.0",
                        "method": "event.notify",
                        "params": {
                            "subscription_id": subscription,
                            "session_id": session,
                            "phase": "live",
                            "after_sequence": sequence - 1,
                            "through_sequence": sequence,
                            "events": [envelope],
                        }
                    });
                    let _ = conn.tx.send(Cmd::Send(batch.to_string()));
                }
            }
        }
        if self.hub {
            self.project(session, &envelope);
        }
    }

    /// [`Self::emit`] with the envelope's `turn_id` set.
    fn emit_in_turn(&mut self, session: &str, event_type: &str, payload: Value, turn: &Value) {
        let model = self.sessions.get_mut(session).unwrap();
        let sequence = model.events.len() as u64 + 1;
        let envelope = json!({
            "event_id": format!("evt_{session}_{sequence}"),
            "event_type": event_type,
            "sequence": sequence,
            "session_id": session,
            "turn_id": turn,
            "timestamp": TS,
            "correlation_id": "cor-test",
            "payload": payload,
        });
        self.push_event(session, envelope);
    }

    // ----- hub ---------------------------------------------------------------------------

    /// The session resource as the server returns it. With the hub on it is
    /// decorated with the principal's `attention`, `seen_sequence` (when
    /// non-zero), `title_source`, `activity` and `usage`; with the hub off it
    /// is the stored resource unchanged.
    fn session_json(&self, session: &str) -> Value {
        let model = &self.sessions[session];
        let mut json = model.session.clone();
        if self.hub {
            json["attention"] = json!(self.attention(session));
            if model.seen > 0 {
                json["seen_sequence"] = json!(model.seen);
            }
            json["title_source"] = json!(model.title_source.as_deref().unwrap_or("user"));
            if let Some(activity) = &model.activity {
                json["activity"] = activity.clone();
            }
            if let Some(usage) = &model.usage {
                json["usage"] = usage.clone();
            }
        }
        json
    }

    /// Attention of `session` for the single principal `usr_owner`.
    fn attention(&self, session: &str) -> &'static str {
        let model = &self.sessions[session];
        let status = model.session["status"].as_str().unwrap_or_default();
        let unseen = model.seen < model.status_sequence;
        if !model.approvals.is_empty() || status == "waiting_for_approval" {
            "needs_approval"
        } else if status == "waiting_for_input" {
            "needs_input"
        } else if matches!(status, "failed" | "interrupted") && unseen {
            "failed"
        } else if status == "completed" && unseen {
            "completed_unseen"
        } else {
            "none"
        }
    }

    fn feed_head(&self) -> u64 {
        self.feed.len() as u64
    }

    /// A feed entry about `session`, without `feed_sequence`.
    fn session_entry(&self, session: &str, kind: &str) -> Value {
        json!({
            "kind": kind,
            "session_id": session,
            "occurred_at": TS,
            "attention": self.attention(session),
        })
    }

    /// Summarises a session event into the feed (hub mode).
    fn project(&mut self, session: &str, envelope: &Value) {
        let payload = &envelope["payload"];
        let event_type = envelope["event_type"].as_str().unwrap_or_default();
        let turn_id = if payload["turn"]["id"].is_string() {
            payload["turn"]["id"].clone()
        } else {
            envelope["turn_id"].clone()
        };
        let mut entry = match event_type {
            "session.status.changed" => {
                let mut entry = self.session_entry(session, "session_status");
                entry["status"] = payload["to"].clone();
                if payload["from"].is_string() {
                    entry["from_status"] = payload["from"].clone();
                }
                entry
            }
            "turn.started" => self.session_entry(session, "turn_started"),
            "turn.completed" | "turn.failed" | "turn.interrupted" => {
                let mut entry = self.session_entry(session, "turn_ended");
                entry["outcome"] = json!(event_type.trim_start_matches("turn."));
                if let Some(usage) = &self.sessions[session].usage {
                    entry["usage"] = usage.clone();
                }
                entry
            }
            "permission.requested" => {
                let mut entry = self.session_entry(session, "permission_requested");
                entry["approval_id"] = payload["approval"]["id"].clone();
                entry
            }
            "permission.approved" | "permission.rejected" | "permission.expired" => {
                let mut entry = self.session_entry(session, "permission_decided");
                entry["approval_id"] = payload["approval"]["id"].clone();
                entry["outcome"] = json!(event_type.trim_start_matches("permission."));
                entry
            }
            "session.updated" => {
                let mut entry = self.session_entry(session, "session_updated");
                let title = &payload["session"]["title"];
                entry["title"] = if title.is_string() {
                    title.clone()
                } else {
                    self.sessions[session].session["title"].clone()
                };
                entry
            }
            _ => return,
        };
        if event_type.starts_with("turn.") && turn_id.is_string() {
            entry["turn_id"] = turn_id;
        }
        entry["event_sequence"] = envelope["sequence"].clone();
        self.append_feed(entry);
    }

    /// Appends `entry` to the feed and pushes it live to every feed
    /// subscriber whose filter matches. Returns its `feed_sequence`.
    fn append_feed(&mut self, mut entry: Value) -> u64 {
        let sequence = self.feed_head() + 1;
        entry["feed_sequence"] = json!(sequence);
        self.feed.push(entry.clone());
        let (sessions, workspaces) = (&self.sessions, &self.workspaces);
        for conn in &mut self.conns {
            for sub in &mut conn.feed_subs {
                if !feed_matches(sessions, workspaces, &sub.filter, &entry) {
                    continue;
                }
                let batch = json!({
                    "jsonrpc": "2.0",
                    "method": "feed.notify",
                    "params": {
                        "subscription_id": sub.id,
                        "phase": "live",
                        "after_feed_sequence": sub.cursor,
                        "through_feed_sequence": sequence,
                        "entries": [entry],
                    }
                });
                sub.cursor = sequence;
                let _ = conn.tx.send(Cmd::Send(batch.to_string()));
            }
        }
        sequence
    }

    /// The `session_created` entry (`session.created` is not an event here).
    fn feed_session_created(&mut self, session: &str) {
        let mut entry = self.session_entry(session, "session_created");
        let model = &self.sessions[session];
        entry["title"] = model.session["title"].clone();
        entry["status"] = model.session["status"].clone();
        let last = model.session["last_event_sequence"].as_u64().unwrap_or(0);
        if last > 0 {
            entry["event_sequence"] = json!(last);
        }
        self.append_feed(entry);
    }

    /// Validates a feed cursor like the server: ahead of the head is
    /// `cursor_invalid`; one whose successor is below the retained floor is
    /// `cursor_expired`. An absent cursor is always valid.
    fn check_feed_cursor(&self, after: Option<u64>) -> Result<(), RpcError> {
        let Some(after) = after else {
            return Ok(());
        };
        let head = self.feed_head();
        if after > head {
            return Err(RpcError::from_kind(
                ErrorKind::CursorInvalid,
                "feed cursor is ahead of the feed head",
            )
            .with_details(json!({"head_feed_sequence": head})));
        }
        if after + 1 < self.feed_floor {
            return Err(RpcError::from_kind(
                ErrorKind::CursorExpired,
                "feed history before the requested cursor is no longer retained",
            )
            .with_details(json!({
                "requested_after_feed_sequence": after,
                "earliest_available_feed_sequence": self.feed_floor,
                "head_feed_sequence": head,
            })));
        }
        Ok(())
    }

    /// Retained entries after `after` that pass `filter`, in order.
    fn feed_after<'a>(
        &'a self,
        after: u64,
        filter: &'a FeedFilter,
    ) -> impl Iterator<Item = &'a Value> + 'a {
        let start = usize::try_from(after.max(self.feed_floor.saturating_sub(1))).unwrap();
        self.feed
            .get(start..)
            .unwrap_or_default()
            .iter()
            .filter(move |e| feed_matches(&self.sessions, &self.workspaces, filter, e))
    }

    /// Stores new preferences, bumps the revision and announces it with a
    /// `preferences` entry. Returns the new revision.
    fn store_prefs(&mut self, prefs: Value) -> u64 {
        self.prefs = Some(prefs);
        self.prefs_revision += 1;
        let revision = self.prefs_revision;
        self.append_feed(json!({"kind": "preferences", "revision": revision, "occurred_at": TS}));
        revision
    }

    fn set_status(&mut self, session: &str, status: &str) {
        let model = self.sessions.get_mut(session).unwrap();
        let from = model.session["status"].clone();
        if from == status {
            return;
        }
        model.session["status"] = json!(status);
        self.emit(
            session,
            "session.status.changed",
            json!({"from": from, "to": status}),
        );
    }

    fn upsert_item(&mut self, session: &str, item: &Value) {
        let items = &mut self.sessions.get_mut(session).unwrap().items;
        match items.iter_mut().find(|i| i["id"] == item["id"]) {
            Some(slot) => *slot = item.clone(),
            None => items.push(item.clone()),
        }
    }

    fn new_item(&mut self, session: &str, kind: &str, status: &str, payload: Value) -> Value {
        let n = self.next();
        let model = &self.sessions[session];
        let turn = model
            .turns
            .last()
            .map(|t| t["id"].clone())
            .unwrap_or(Value::Null);
        let mut item = json!({
            "id": format!("itm_{n}"),
            "session_id": session,
            "kind": kind,
            "status": status,
            "sequence": model.items.len() + 1,
            "created_at": TS,
            "payload": payload,
        });
        if !turn.is_null() {
            item["turn_id"] = turn;
        }
        self.upsert_item(session, &item);
        self.emit(session, "item.created", json!({"item": item}));
        item
    }
}

fn error_value(error: &RpcError) -> Value {
    serde_json::to_value(error).unwrap()
}

fn reply(id: &Value, outcome: Result<Value, RpcError>) -> String {
    match outcome {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
        Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error_value(&error)}).to_string(),
    }
}

fn not_found(what: &str) -> RpcError {
    RpcError::from_kind(ErrorKind::NotFound, format!("{what} not found"))
}

/// The scripted fake server.
pub struct FakeServer {
    state: Arc<Mutex<State>>,
    connector: MemoryConnector,
    tasks: JoinSet<()>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl FakeServer {
    /// Starts a server offering `features`.
    pub fn start(features: Vec<String>) -> Self {
        let (connector, acceptor) = memory_pair();
        let state = Arc::new(Mutex::new(State {
            features,
            methods: CONTROL_METHODS
                .iter()
                .chain(PERMISSION_METHODS.iter())
                .map(ToString::to_string)
                .collect(),
            context: json!({"compaction_strategy": "summarize", "summary_active": false}),
            usage: json!({"tokens": {"input_tokens": 0, "output_tokens": 0}, "cost_micros": 0, "requests": 0}),
            feed_floor: 1,
            ..State::default()
        }));
        let mut tasks = JoinSet::new();
        tasks.spawn(accept_loop(acceptor, state.clone()));
        Self {
            state,
            connector,
            tasks,
        }
    }

    /// A server with every capability the TUI can use.
    pub fn full() -> Self {
        Self::start(all_features())
    }

    pub fn endpoint(&self) -> Endpoint {
        Endpoint::Memory(self.connector.clone())
    }

    /// Connects an SDK client with fast reconnects, declaring `capabilities`.
    pub async fn client_with(&self, capabilities: CapabilitySet) -> Client {
        let options = ConnectOptions::new(self.endpoint())
            .with_capabilities(capabilities)
            .with_request_timeout(Duration::from_secs(5))
            .with_reconnect(ReconnectPolicy {
                initial_backoff: Duration::from_millis(5),
                max_backoff: Duration::from_millis(40),
                jitter: Jitter::None,
                ..ReconnectPolicy::default()
            })
            .with_retry(RetryPolicy {
                max_attempts: 2,
                initial_backoff: Duration::from_millis(5),
                max_backoff: Duration::from_millis(20),
                jitter: Jitter::None,
                ..RetryPolicy::default()
            });
        Client::connect(options)
            .await
            .expect("fake server accepts the client")
    }

    /// Connects a client declaring everything the TUI recommends.
    pub async fn client(&self) -> Client {
        self.client_with(recommended_capabilities()).await
    }

    /// A headless TUI instance connected to this server.
    pub async fn app(&self, instance: &str) -> App {
        let options = TuiOptions::default()
            .with_instance(instance)
            .with_capabilities(craft_tui::TerminalCapabilities::MODERN);
        App::new(self.client().await, options)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    // ----- scripting: model --------------------------------------------------------------

    pub fn add_session(&self, title: &str, status: &str) -> String {
        let mut state = self.state();
        add_session(&mut state, title, status)
    }

    pub fn emit(&self, session: &str, event_type: &str, payload: Value) -> u64 {
        self.state().emit(session, event_type, payload)
    }

    pub fn head(&self, session: &str) -> u64 {
        self.state().head(session)
    }

    pub fn set_status(&self, session: &str, status: &str) {
        self.state().set_status(session, status);
    }

    /// Starts an assistant message (in progress, empty text).
    pub fn begin_assistant(&self, session: &str) -> String {
        let item = self.state().new_item(
            session,
            "assistant_message",
            "in_progress",
            json!({"text": ""}),
        );
        item["id"].as_str().unwrap().to_owned()
    }

    /// Streams `text` as an `item.delta` at the current end of the item.
    pub fn delta(&self, session: &str, item_id: &str, text: &str) {
        let mut state = self.state();
        let model = state.sessions.get_mut(session).unwrap();
        let item = model.items.iter_mut().find(|i| i["id"] == item_id).unwrap();
        let current = item["payload"]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        item["payload"]["text"] = json!(format!("{current}{text}"));
        state.emit(
            session,
            "item.delta",
            json!({"item_id": item_id, "field": "text", "offset": current.len(), "delta": text}),
        );
    }

    /// Completes an item (`item.completed`), optionally replacing its payload.
    pub fn complete_item(&self, session: &str, item_id: &str, payload: Option<Value>) {
        let mut state = self.state();
        let model = state.sessions.get_mut(session).unwrap();
        let item = model.items.iter_mut().find(|i| i["id"] == item_id).unwrap();
        item["status"] = json!("completed");
        if let Some(payload) = payload {
            item["payload"] = payload;
        }
        let item = item.clone();
        state.emit(session, "item.completed", json!({"item": item}));
    }

    /// Starts a tool call (in progress).
    pub fn tool_call(&self, session: &str, tool: &str, arguments: Value) -> String {
        let mut state = self.state();
        let n = state.next();
        let payload = json!({
            "tool_call_id": format!("call_{n}"),
            "tool_name": tool,
            "arguments": arguments,
            "tool_execution_id": format!("tex_{n}"),
        });
        let item = state.new_item(session, "tool_call", "in_progress", payload);
        item["id"].as_str().unwrap().to_owned()
    }

    /// Adds a completed tool result.
    pub fn tool_result(&self, session: &str, output: &str) -> String {
        let payload = json!({"tool_call_id": "call_x", "output": output});
        let item = self
            .state()
            .new_item(session, "tool_result", "completed", payload);
        item["id"].as_str().unwrap().to_owned()
    }

    /// Adds an item of an arbitrary kind (for unknown-kind tolerance).
    pub fn raw_item(&self, session: &str, kind: &str, payload: Value) -> String {
        let item = self.state().new_item(session, kind, "completed", payload);
        item["id"].as_str().unwrap().to_owned()
    }

    /// Requests an approval and moves the session to `waiting_for_approval`.
    pub fn request_approval(&self, session: &str, action: &str, summary: Option<Value>) -> String {
        let mut state = self.state();
        let n = state.next();
        let mut approval = json!({
            "id": format!("apr_{n}"),
            "session_id": session,
            "action_description": action,
            "risk_level": "high",
            "requested_permissions": ["shell_execution"],
            "status": "pending",
            "created_at": TS,
        });
        if let Some(summary) = summary {
            approval["request_payload_summary"] = summary;
        }
        state
            .sessions
            .get_mut(session)
            .unwrap()
            .approvals
            .push(approval.clone());
        state.emit(
            session,
            "permission.requested",
            json!({"approval": approval}),
        );
        state.set_status(session, "waiting_for_approval");
        format!("apr_{n}")
    }

    /// Requests an approval with the given risk, offered scopes and payload
    /// summary, and moves the session to `waiting_for_approval`.
    pub fn request_scoped_approval(
        &self,
        session: &str,
        action: &str,
        risk: &str,
        scopes: &[&str],
        summary: Value,
    ) -> String {
        let mut state = self.state();
        let n = state.next();
        let approval = json!({
            "id": format!("apr_{n}"),
            "session_id": session,
            "action_description": action,
            "risk_level": risk,
            "requested_permissions": ["shell_execution"],
            "status": "pending",
            "created_at": TS,
            "offered_scopes": scopes,
            "request_payload_summary": summary,
        });
        state
            .sessions
            .get_mut(session)
            .unwrap()
            .approvals
            .push(approval.clone());
        state.emit(
            session,
            "permission.requested",
            json!({"approval": approval}),
        );
        state.set_status(session, "waiting_for_approval");
        format!("apr_{n}")
    }

    // ----- scripting: permissions and skills ---------------------------------------------

    /// Lists a permission rule (`EffectivePolicyRule` fields).
    pub fn add_policy(&self, rule: Value) {
        self.state().policies.push(rule);
    }

    /// Enables or disables the `bypass` mode.
    pub fn set_bypass(&self, enabled: bool) {
        self.state().bypass = enabled;
    }

    /// Refuses `session.set_permission_mode` to `mode` with `authorization`.
    pub fn deny_mode(&self, mode: &str) {
        self.state().denied_modes.push(mode.to_owned());
    }

    /// Answer `agent.definitions.list` with `result` (by default the method
    /// is unknown, like an older server).
    pub fn set_agent_definitions(&self, result: Value) {
        self.state().agent_definitions = Some(result);
    }

    /// Refuses every grant with `reason`.
    pub fn refuse_grants(&self, reason: &str) {
        self.state().refuse_grants = Some(reason.to_owned());
    }

    /// What `skill.list` answers.
    pub fn set_skills(&self, skills: Value) {
        self.state().skills = Some(skills);
    }

    /// The session's permission mode as the server stores it.
    pub fn permission_mode(&self, session: &str) -> Value {
        self.state().sessions[session].session["permission_mode"].clone()
    }

    /// Registers a workspace and returns its id.
    pub fn add_workspace(&self, name: &str, directory: &str, branch: Option<&str>) -> String {
        let mut state = self.state();
        let n = state.next();
        let id = format!("wks_{n}");
        let mut workspace = json!({
            "id": id, "project_id": "prj_1", "name": name, "kind": "local_directory",
            "working_directory": directory, "created_at": TS, "updated_at": TS,
        });
        if let Some(branch) = branch {
            workspace["git_branch"] = json!(branch);
        }
        state.workspaces.push(workspace);
        id
    }

    /// Puts `session` into `workspace`.
    pub fn set_workspace(&self, session: &str, workspace: &str) {
        let mut state = self.state();
        let model = state.sessions.get_mut(session).unwrap();
        model.session["workspace_id"] = json!(workspace);
        model.session["project_id"] = json!("prj_1");
    }

    /// Sets a field of the session resource (model, execution mode, ...).
    pub fn set_session_field(&self, session: &str, pointer: &str, value: Value) {
        let mut state = self.state();
        let model = state.sessions.get_mut(session).unwrap();
        if let Some(slot) = model.session.pointer_mut(pointer) {
            *slot = value;
        } else if let Some((parent, key)) = pointer.rsplit_once('/') {
            let parent = if parent.is_empty() {
                Some(&mut model.session)
            } else {
                model.session.pointer_mut(parent)
            };
            if let Some(Value::Object(map)) = parent {
                map.insert(key.to_owned(), value);
            }
        }
    }

    /// Adds a managed process to `session` (listed by `process.list`).
    pub fn add_process(&self, session: &str, command: &str, status: &str) -> String {
        let mut state = self.state();
        let n = state.next();
        let id = format!("prc_{n}");
        state
            .sessions
            .get_mut(session)
            .unwrap()
            .processes
            .push(json!({
                "id": id, "session_id": session, "command": command, "status": status,
            }));
        id
    }

    /// Creates a child session of `parent` with a running delegation and
    /// returns the child's id.
    pub fn add_child(&self, parent: &str, task: &str) -> String {
        let mut state = self.state();
        let child = add_session(&mut state, task, "running");
        let n = state.next();
        state.sessions.get_mut(&child).unwrap().session["parent_session_id"] = json!(parent);
        let delegation = json!({
            "id": format!("dlg_{n}"), "parent_session_id": parent, "child_session_id": child,
            "task_description": task, "status": "running", "created_at": TS,
        });
        state
            .sessions
            .get_mut(parent)
            .unwrap()
            .children
            .push((child.clone(), delegation));
        child
    }

    /// Sets members of the delegation of `child` (status, activity, ...).
    pub fn set_delegation(&self, child: &str, patch: Value) {
        let mut state = self.state();
        for model in state.sessions.values_mut() {
            for (id, delegation) in &mut model.children {
                if id == child
                    && let (Some(target), Some(patch)) =
                        (delegation.as_object_mut(), patch.as_object())
                {
                    for (key, value) in patch {
                        target.insert(key.clone(), value.clone());
                    }
                }
            }
        }
    }

    /// Makes the server attribute the next approval decision to `who`.
    pub fn decided_by(&self, who: &str) {
        self.state().decider = Some(who.to_owned());
    }

    /// Decides the oldest pending approval of `session` as another client
    /// would, attributed to `who`.
    pub fn decide_elsewhere(&self, session: &str, approve: bool, who: &str) {
        let mut state = self.state();
        let model = state.sessions.get_mut(session).unwrap();
        if model.approvals.is_empty() {
            return;
        }
        let mut approval = model.approvals.remove(0);
        approval["status"] = json!(if approve { "approved" } else { "rejected" });
        approval["decision"] = json!({
            "decision": if approve { "approve" } else { "reject" },
            "scope": "once", "decided_by": who, "decided_at": TS,
        });
        let event = if approve {
            "permission.approved"
        } else {
            "permission.rejected"
        };
        state.emit(session, event, json!({"approval": approval}));
        state.set_status(session, "running");
    }

    /// Expires the oldest pending approval of `session`.
    pub fn expire_approval(&self, session: &str) {
        let mut state = self.state();
        let model = state.sessions.get_mut(session).unwrap();
        if model.approvals.is_empty() {
            return;
        }
        let mut approval = model.approvals.remove(0);
        approval["status"] = json!("expired");
        state.emit(session, "permission.expired", json!({"approval": approval}));
    }

    /// Completes the newest turn and the session.
    pub fn complete_turn(&self, session: &str) {
        let mut state = self.state();
        let model = state.sessions.get_mut(session).unwrap();
        let Some(turn) = model.turns.last_mut() else {
            return;
        };
        turn["status"] = json!("completed");
        let turn = turn.clone();
        model.session["current_turn_id"] = Value::Null;
        model
            .session
            .as_object_mut()
            .unwrap()
            .remove("current_turn_id");
        state.emit(session, "turn.completed", json!({"turn": turn}));
        state.set_status(session, "completed");
    }

    /// Discards replayable history: cursors older than the head are expired.
    pub fn compact(&self, session: &str) {
        let mut state = self.state();
        let head = state.head(session);
        state.sessions.get_mut(session).unwrap().earliest = head + 1;
    }

    // ----- scripting: session controls ---------------------------------------------------

    /// Announces only `methods` at the next handshake (and refuses the
    /// other session-control methods).
    pub fn set_methods(&self, methods: &[&str]) {
        self.state().methods = methods.iter().map(ToString::to_string).collect();
    }

    /// Lists a model: `(provider, id, context window, capabilities)`.
    pub fn add_model(&self, provider: &str, id: &str, window: u64, capabilities: &[&str]) {
        self.state().models.push(json!({
            "id": id, "provider_id": provider, "name": id,
            "context_window": window, "capabilities": capabilities,
        }));
    }

    /// What `session.context` answers (merged over the defaults).
    pub fn set_context(&self, context: Value) {
        let mut state = self.state();
        for (key, value) in context.as_object().cloned().unwrap_or_default() {
            state.context[key] = value;
        }
    }

    /// What `session.usage` answers.
    pub fn set_usage(&self, usage: Value) {
        self.state().usage = usage;
    }

    /// Adds workspace files (directories are derived).
    pub fn add_files(&self, paths: &[&str]) {
        let mut state = self.state();
        for path in paths {
            state.files.push(json!({"path": path, "kind": "file"}));
        }
        state
            .files
            .sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    }

    /// Makes the workspace a git repository with this status and diff.
    pub fn set_git(&self, status: Value, diff: Value) {
        self.state().git = Some((status, diff));
    }

    /// Finishes the queued compaction turn: a summary item, the
    /// `context.compacted` event and `turn.completed`.
    pub fn finish_compaction(&self, session: &str, before: u64, after: u64) {
        let mut state = self.state();
        let turn = state.sessions[session].turns.last().cloned().unwrap();
        let summary = json!({
            "covers_from": 1, "covers_through": 4, "covered_items": 4, "summary": "s",
            "trigger": "manual", "tokens_before": before, "tokens_after": after,
        });
        let message = format!(
            "Earlier conversation compacted (items 1-4).\n<!--craft.context.summary/v1 {summary} -->"
        );
        let item = state.new_item(
            session,
            "status_update",
            "completed",
            json!({"message": message}),
        );
        let payload = json!({
            "item_id": item["id"], "trigger": "manual", "covered_items": 4,
            "tokens_before": before, "tokens_after": after,
        });
        state.emit_in_turn(session, "context.compacted", payload, &turn["id"]);
        let mut done = turn;
        done["status"] = json!("completed");
        let model = state.sessions.get_mut(session).unwrap();
        *model.turns.last_mut().unwrap() = done.clone();
        state.emit(session, "turn.completed", json!({"turn": done}));
    }

    /// Ends the queued compaction turn with `context.compaction_skipped`.
    pub fn skip_compaction(&self, session: &str) {
        let mut state = self.state();
        let turn = state.sessions[session].turns.last().cloned().unwrap();
        state.emit_in_turn(
            session,
            "context.compaction_skipped",
            json!({"trigger": "manual", "reason": "nothing_to_compact",
                   "message": "the conversation is too short to compact", "tokens": 120}),
            &turn["id"],
        );
        let mut done = turn;
        done["status"] = json!("completed");
        *state
            .sessions
            .get_mut(session)
            .unwrap()
            .turns
            .last_mut()
            .unwrap() = done.clone();
        state.emit(session, "turn.completed", json!({"turn": done}));
    }

    // ----- scripting: agent hub ----------------------------------------------------------

    /// Turns on agent-hub mode: the [`HUB_METHODS`] are announced at the next
    /// handshake and answered, session events are projected into the
    /// daemon-wide feed, and session objects carry `attention`,
    /// `seen_sequence`, `title_source`, `activity` and `usage`. Call it before
    /// adding sessions so their `session_created` entries are in the feed.
    pub fn enable_hub(&self) {
        self.state().hub = true;
    }

    /// [`Self::full`] with [`Self::enable_hub`].
    pub fn with_hub() -> Self {
        let server = Self::full();
        server.enable_hub();
        server
    }

    /// Makes `feed.subscribe` answer `unsupported_capability` ("this transport
    /// cannot push"), like an HTTP-only transport; `feed.replay` keeps working.
    pub fn refuse_feed_subscribe(&self) {
        self.state().refuse_feed_subscribe = true;
    }

    /// Prunes the whole feed: the floor becomes `head + 1`, so every cursor
    /// below the head is `cursor_expired` (the head itself stays valid).
    pub fn expire_feed(&self) {
        let mut state = self.state();
        state.feed_floor = state.feed_head() + 1;
    }

    /// The newest `feed_sequence` (0: empty feed).
    pub fn feed_head(&self) -> u64 {
        self.state().feed_head()
    }

    /// Every feed entry appended so far (including pruned ones), in order.
    pub fn feed_entries(&self) -> Vec<Value> {
        self.state().feed.clone()
    }

    /// Live feed subscriptions across every connection.
    pub fn feed_subscribers(&self) -> usize {
        self.state().conns.iter().map(|c| c.feed_subs.len()).sum()
    }

    /// Tells every feed subscriber to resync, like the server does for a
    /// subscriber that fell behind: a `system.notice` with
    /// `{"kind":"resync_required","subscription_id","feed":true,
    /// "after_feed_sequence": <its cursor>,"reason"}`, after which the
    /// subscription ends.
    pub fn resync_feed_subscribers(&self) {
        let mut state = self.state();
        for conn in &mut state.conns {
            for sub in conn.feed_subs.drain(..) {
                let notice = json!({
                    "jsonrpc": "2.0",
                    "method": "system.notice",
                    "params": {
                        "kind": "resync_required",
                        "subscription_id": sub.id,
                        "feed": true,
                        "after_feed_sequence": sub.cursor,
                        "reason": "feed subscriber lagged",
                    }
                });
                let _ = conn.tx.send(Cmd::Send(notice.to_string()));
            }
        }
    }

    /// Sets the hub preferences as another client of the same principal
    /// would: stores `prefs`, bumps the revision and appends (and pushes) a
    /// `preferences` feed entry. `prefs` is a `HubPreferences` object
    /// (missing fields default). Returns the new revision.
    pub fn set_prefs_elsewhere(&self, prefs: Value) -> u64 {
        let prefs: craft_protocol::dto::HubPreferences =
            serde_json::from_value(prefs).expect("valid HubPreferences");
        self.state()
            .store_prefs(serde_json::to_value(prefs).unwrap())
    }

    /// The stored hub preferences and their revision (defaults and 0 when
    /// never set).
    pub fn prefs(&self) -> (Value, u64) {
        let state = self.state();
        (
            state.prefs.clone().unwrap_or_else(default_prefs),
            state.prefs_revision,
        )
    }

    /// The principal's seen marker of `session` (0: never marked).
    pub fn seen(&self, session: &str) -> u64 {
        self.state().sessions[session].seen
    }

    /// The attention of `session` as the server would report it.
    pub fn attention(&self, session: &str) -> String {
        self.state().attention(session).to_owned()
    }

    /// Sets the activity line of `session` (`kind` is an `ActivityKind` wire
    /// name) and appends (and pushes) an `activity` feed entry carrying it.
    pub fn set_activity(&self, session: &str, kind: &str, text: &str) {
        let mut state = self.state();
        let activity = json!({"kind": kind, "text": text, "at": TS});
        state.sessions.get_mut(session).unwrap().activity = Some(activity.clone());
        let mut entry = state.session_entry(session, "activity");
        entry["activity"] = activity;
        state.append_feed(entry);
    }

    /// Sets the usage aggregate of `session` (a `SessionUsageSummary`),
    /// returned on the session and carried by later `turn_ended` entries.
    pub fn set_session_usage(&self, session: &str, usage: Value) {
        self.state().sessions.get_mut(session).unwrap().usage = Some(usage);
    }

    /// Sets the `title_source` of `session` (`user`, `placeholder`,
    /// `suggested`).
    pub fn set_title_source(&self, session: &str, source: &str) {
        self.state().sessions.get_mut(session).unwrap().title_source = Some(source.to_owned());
    }

    /// The daemon suggests `title` for `session`: sets the title with
    /// `title_source = "suggested"` and emits `session.updated`
    /// (`changed_fields: ["title"]`), which the hub projects into a
    /// `session_updated` entry.
    pub fn suggest_title(&self, session: &str, title: &str) {
        let mut state = self.state();
        let model = state.sessions.get_mut(session).unwrap();
        model.session["title"] = json!(title);
        model.title_source = Some("suggested".to_owned());
        let updated = state.session_json(session);
        state.emit(
            session,
            "session.updated",
            json!({"session": updated, "changed_fields": ["title"]}),
        );
    }

    /// Moves `session` to `failed` (a `session.status.changed` event).
    pub fn fail_session(&self, session: &str) {
        self.set_status(session, "failed");
    }

    /// Moves `session` to `waiting_for_input`.
    pub fn wait_for_input(&self, session: &str) {
        self.set_status(session, "waiting_for_input");
    }

    // ----- scripting: faults and inspection ------------------------------------------------

    /// Closes every connection (the SDK reconnects).
    pub fn drop_connections(&self) {
        let mut state = self.state();
        for conn in state.conns.drain(..) {
            let _ = conn.tx.send(Cmd::Drop);
        }
    }

    pub fn connections(&self) -> usize {
        self.state().connections
    }

    /// Makes `method` fail with `kind` until [`Self::clear_failure`].
    pub fn fail(&self, method: &str, kind: ErrorKind, message: &str) {
        self.state()
            .failures
            .insert(method.to_owned(), RpcError::from_kind(kind, message));
    }

    pub fn clear_failure(&self, method: &str) {
        self.state().failures.remove(method);
    }

    /// Makes the server swallow requests of `method` (never answer).
    pub fn hold(&self, method: &str) {
        self.state().held.insert(method.to_owned());
    }

    /// The whole request objects (`method`, `params`, `meta`) seen for `method`.
    pub fn requests(&self, method: &str) -> Vec<Value> {
        self.state()
            .requests
            .iter()
            .filter(|(m, _)| m == method)
            .map(|(_, v)| v.clone())
            .collect()
    }

    pub fn subscribers(&self, session: &str) -> usize {
        self.state()
            .conns
            .iter()
            .map(|c| c.subs.iter().filter(|(_, s)| s == session).count())
            .sum()
    }

    /// Polls until `condition` holds or two seconds passed.
    pub async fn eventually(&self, mut condition: impl FnMut(&Self) -> bool) -> bool {
        for _ in 0..400 {
            if condition(self) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        condition(self)
    }
}

fn add_session(state: &mut State, title: &str, status: &str) -> String {
    let id = format!("ses_{}", state.next());
    let session = json!({
        "id": id,
        "owner_id": "usr_owner",
        "title": title,
        "status": status,
        "execution_mode": "foreground",
        "created_at": TS,
        "updated_at": TS,
        "last_event_sequence": 0,
    });
    state.sessions.insert(
        id.clone(),
        SessionModel {
            session,
            earliest: 1,
            ..SessionModel::default()
        },
    );
    state.order.insert(0, id.clone());
    if state.hub {
        state.feed_session_created(&id);
    }
    id
}

async fn accept_loop(mut acceptor: MemoryAcceptor, state: Arc<Mutex<State>>) {
    let mut conns = JoinSet::new();
    while let Some(mut peer) = acceptor.accept().await {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let index = {
            let mut guard = lock(&state);
            guard.connections += 1;
            guard.conns.push(Conn {
                tx: tx.clone(),
                subs: Vec::new(),
                feed_subs: Vec::new(),
            });
            guard.connections
        };
        let state = state.clone();
        conns.spawn(async move {
            loop {
                tokio::select! {
                    command = rx.recv() => match command {
                        Some(Cmd::Send(text)) => {
                            if peer.send_text(text).await.is_err() {
                                break;
                            }
                        }
                        Some(Cmd::Drop) | None => break,
                    },
                    text = peer.recv_text() => match text {
                        Some(text) => handle(&state, &tx, index, &text),
                        None => break,
                    },
                }
            }
            lock(&state).conns.retain(|c| !c.tx.same_channel(&tx));
        });
    }
}

fn handle(state: &Mutex<State>, tx: &mpsc::UnboundedSender<Cmd>, connection: usize, text: &str) {
    let Ok(message) = serde_json::from_str::<Value>(text) else {
        return;
    };
    let Some(method) = message["method"].as_str().map(str::to_owned) else {
        return;
    };
    let id = message["id"].clone();
    let params = message.get("params").cloned().unwrap_or(json!({}));
    let mut state = lock(state);
    state.requests.push((method.clone(), message.clone()));
    if id.is_null() {
        return; // notification ($/cancelRequest, event.ack as notification)
    }
    if state.held.contains(&method) {
        return;
    }
    if let Some(error) = state.failures.get(&method) {
        let _ = tx.send(Cmd::Send(reply(&id, Err(error.clone()))));
        return;
    }
    let mut frames = Vec::new();
    let outcome = respond(
        &mut state,
        tx,
        connection,
        &method,
        &params,
        &message,
        &id,
        &mut frames,
    );
    if let Some(outcome) = outcome {
        frames.insert(0, reply(&id, outcome));
    }
    for frame in frames {
        let _ = tx.send(Cmd::Send(frame));
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn respond(
    state: &mut State,
    tx: &mpsc::UnboundedSender<Cmd>,
    connection: usize,
    method: &str,
    params: &Value,
    message: &Value,
    id: &Value,
    frames: &mut Vec<String>,
) -> Option<Result<Value, RpcError>> {
    let session = params["session_id"].as_str().unwrap_or_default().to_owned();
    let known = |state: &State| state.sessions.contains_key(&session);
    Some(match method {
        "client.hello" => {
            let mut announced = state.methods.clone();
            if state.hub {
                announced.extend(HUB_METHODS.iter().map(ToString::to_string));
            }
            let offered = CapabilitySet::try_from_names(state.features.clone()).unwrap();
            let declared: CapabilitySet =
                serde_json::from_value(params["capabilities"].clone()).unwrap_or_default();
            Ok(json!({
                "client_id": format!("cli_fake{connection}"),
                "connection_id": format!("con_{connection}"),
                "protocol_version": params["protocol"]["max"],
                "capabilities": declared.intersection(&offered),
                "server": {
                    "protocol": params["protocol"],
                    "server_version": "fake-0",
                    "features": offered,
                    "methods": announced,
                    "limits": {"max_page_size": 500, "max_event_batch": 500, "max_frame_bytes": 4194304}
                },
                "auth": {"required": false, "credential_types": []}
            }))
        }
        "auth.authenticate" => {
            Ok(json!({"principal": {"user_id": "usr_owner"}, "session_token": "sess-1"}))
        }
        "client.bye" => Ok(json!({})),
        "session.list" => {
            let items: Vec<Value> = state
                .order
                .iter()
                .map(|id| state.session_json(id))
                .filter(|s| s["status"] != "archived")
                .collect();
            Ok(json!({"items": items, "page": {}}))
        }
        "session.create" => {
            let title = params["title"].as_str().unwrap_or("Untitled").to_owned();
            let id = add_session(state, &title, "created");
            let model = state.sessions.get_mut(&id).unwrap();
            for field in ["workspace_id", "project_id", "execution_mode"] {
                if !params[field].is_null() {
                    model.session[field] = params[field].clone();
                }
            }
            Ok(json!({"session": state.session_json(&id)}))
        }
        "workspace.list" => Ok(json!({"items": state.workspaces, "page": {}})),
        "workspace.get" => state
            .workspaces
            .iter()
            .find(|w| w["id"] == params["workspace_id"])
            .map(|workspace| json!({"workspace": workspace}))
            .ok_or_else(|| not_found("workspace")),
        _ if !session.is_empty() && !known(state) => Err(not_found("session")),
        "session.attach" => {
            let n = state.next();
            Ok(json!({
                "attachment": {
                    "id": format!("att_{n}"), "session_id": session, "client_id": "cli_fake",
                    "access_level": "owner", "last_acknowledged_sequence": 0,
                    "connected_at": TS, "last_seen_at": TS
                },
                "session": state.session_json(&session),
                "head_sequence": state.head(&session),
            }))
        }
        "session.detach" => Ok(json!({"detached": true})),
        "process.list" => Ok(json!({
            "items": state.sessions[&session].processes, "page": {}
        })),
        "session.tree" => {
            let summary = |state: &State, id: &str| {
                let s = state.session_json(id);
                let mut summary = json!({
                    "id": s["id"], "title": s["title"], "status": s["status"],
                    "execution_mode": s["execution_mode"], "updated_at": s["updated_at"],
                    "parent_session_id": s["parent_session_id"],
                });
                // Hub fields of `SessionSummary` (absent with the hub off).
                for field in ["attention", "activity", "usage"] {
                    if let Some(value) = s.get(field) {
                        summary[field] = value.clone();
                    }
                }
                summary
            };
            let children: Vec<Value> = state.sessions[&session]
                .children
                .iter()
                .map(|(child, delegation)| {
                    json!({"session": summary(state, child), "delegation": delegation})
                })
                .collect();
            Ok(json!({"root": {"session": summary(state, &session), "children": children}}))
        }
        "session.archive" => {
            state.sessions.get_mut(&session).unwrap().session["status"] = json!("archived");
            Ok(json!({"session": state.session_json(&session)}))
        }
        "session.interrupt" => {
            let model = state.sessions.get_mut(&session).unwrap();
            let turn = model
                .turns
                .last_mut()
                .filter(|t| t["status"] == "running")
                .map(|turn| {
                    turn["status"] = json!("interrupted");
                    turn.clone()
                });
            if let Some(turn) = turn {
                state.emit(&session, "turn.interrupted", json!({"turn": turn}));
                state.set_status(&session, "interrupted");
            }
            Ok(json!({"session": state.session_json(&session)}))
        }
        "event.snapshot" => Ok(json!({"snapshot": state.snapshot(&session)})),
        "session.subscribe" => {
            let head = state.head(&session);
            let after = params["after_sequence"].as_u64().unwrap_or(head);
            let earliest = state.sessions[&session].earliest;
            if after > head {
                return Some(Err(RpcError::from_kind(
                    ErrorKind::CursorInvalid,
                    "cursor beyond head",
                )));
            }
            if after + 1 < earliest {
                return Some(Err(RpcError::from_kind(
                    ErrorKind::CursorExpired,
                    "history compacted",
                )));
            }
            let n = state.next();
            let subscription = format!("sub_{n}");
            frames.push(reply(
                id,
                Ok(json!({
                    "subscription_id": subscription, "session_id": session,
                    "after_sequence": after, "replayed_through": head, "snapshot_recommended": false
                })),
            ));
            let events = &state.sessions[&session].events[after as usize..];
            let notify = |phase: &str, from: u64, events: &[Value]| {
                json!({"jsonrpc": "2.0", "method": "event.notify", "params": {
                    "subscription_id": subscription, "session_id": session, "phase": phase,
                    "after_sequence": from, "through_sequence": head, "events": events,
                }})
                .to_string()
            };
            if !events.is_empty() {
                frames.push(notify("replay", after, events));
            }
            frames.push(notify("live", head, &[]));
            // Registered in the same critical section as reading the head:
            // nothing can be lost between replay and live.
            if let Some(conn) = state.conns.iter_mut().find(|c| c.tx.same_channel(tx)) {
                conn.subs.push((subscription, session));
            }
            return None;
        }
        "session.unsubscribe" => {
            if let Some(conn) = state.conns.iter_mut().find(|c| c.tx.same_channel(tx)) {
                conn.subs.retain(|(_, s)| s != &session);
            }
            Ok(json!({"unsubscribed": true}))
        }
        "event.replay" => {
            let head = state.head(&session);
            let after = params["after_sequence"].as_u64().unwrap_or(0);
            if after + 1 < state.sessions[&session].earliest {
                return Some(Err(RpcError::from_kind(
                    ErrorKind::CursorExpired,
                    "history compacted",
                )));
            }
            let events = &state.sessions[&session].events[(after.min(head)) as usize..];
            Ok(json!({
                "session_id": session, "after_sequence": after, "through_sequence": head,
                "events": events, "head_sequence": head, "has_more": false
            }))
        }
        "event.ack" => Ok(json!({
            "session_id": session, "last_acknowledged_sequence": params["sequence"]
        })),
        "turn.start" => {
            let key = message["meta"]["idempotency_key"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            if let Some(previous) = state.turn_keys.get(&key) {
                return Some(Ok(previous.clone()));
            }
            let n = state.next();
            let model = state.sessions.get_mut(&session).unwrap();
            let turn = json!({
                "id": format!("trn_{n}"), "session_id": session,
                "sequence": model.turns.len() + 1, "status": "running", "created_at": TS,
            });
            model.turns.push(turn.clone());
            model.session["current_turn_id"] = turn["id"].clone();
            state.emit(&session, "turn.started", json!({"turn": turn}));
            state.set_status(&session, "running");
            let text = params["input"]["text"].clone();
            let item = state.new_item(&session, "user_message", "completed", json!({"text": text}));
            let result = json!({"turn": turn, "input_item": item});
            if !key.is_empty() {
                state.turn_keys.insert(key, result.clone());
            }
            Ok(result)
        }
        "turn.steer" => {
            let session = state
                .sessions
                .iter()
                .find(|(_, m)| m.turns.iter().any(|t| t["id"] == params["turn_id"]))
                .map(|(id, _)| id.clone());
            match session {
                Some(session) => {
                    let text = params["text"].clone();
                    let item = state.new_item(
                        &session,
                        "user_message",
                        "completed",
                        json!({"text": text}),
                    );
                    let turn = state.sessions[&session].turns.last().cloned().unwrap();
                    Ok(json!({"turn": turn, "item": item}))
                }
                None => Err(not_found("turn")),
            }
        }
        "permission.list" => {
            // Like the server: one session when a session id is given.
            let wanted = params["session_id"].as_str();
            let items: Vec<Value> = state
                .sessions
                .iter()
                .filter(|(id, _)| wanted.is_none_or(|w| w == id.as_str()))
                .flat_map(|(_, m)| m.approvals.iter().cloned())
                .collect();
            Ok(json!({"items": items, "page": {}}))
        }
        "session.update" => {
            let model = state.sessions.get_mut(&session).unwrap();
            let revision = model.session["revision"].as_u64().unwrap_or(0);
            if let Some(expected) = params["expected_revision"].as_u64()
                && expected != revision
            {
                return Some(Err(RpcError::from_kind(
                    ErrorKind::SessionConflict,
                    "revision mismatch",
                )));
            }
            if let Some(title) = params["title"].as_str() {
                model.session["title"] = json!(title);
            }
            model.session["revision"] = json!(revision + 1);
            Ok(json!({"session": state.session_json(&session)}))
        }
        "permission.approve" | "permission.reject" => {
            let found = state.sessions.iter().find_map(|(id, m)| {
                m.approvals
                    .iter()
                    .position(|a| a["id"] == params["approval_id"])
                    .map(|index| (id.clone(), index))
            });
            match found {
                None => Err(RpcError::from_kind(
                    ErrorKind::SessionConflict,
                    "approval already decided",
                )),
                Some((session, index)) => {
                    let mut approval = state
                        .sessions
                        .get_mut(&session)
                        .unwrap()
                        .approvals
                        .remove(index);
                    let approved = method == "permission.approve";
                    approval["status"] = json!(if approved { "approved" } else { "rejected" });
                    if let Some(who) = state.decider.take() {
                        approval["decision"] = json!({
                            "decision": if approved { "approve" } else { "reject" },
                            "scope": params["scope"].as_str().unwrap_or("once"),
                            "decided_by": who, "decided_at": TS,
                        });
                    }
                    let event = if approved {
                        "permission.approved"
                    } else {
                        "permission.rejected"
                    };
                    state.emit(&session, event, json!({"approval": approval}));
                    state.set_status(&session, "running");
                    let scope = params["scope"].as_str().unwrap_or("once").to_owned();
                    let mut result = json!({"approval": approval, "applied": true});
                    if approved && scope != "once" {
                        result["grant"] = grant(state, &session, &scope, &approval);
                    }
                    Ok(result)
                }
            }
        }
        method if state.hub && HUB_METHODS.contains(&method) => {
            return hub(state, tx, method, &session, params, id, frames);
        }
        method if PERMISSION_METHODS.contains(&method) => {
            if !state.methods.iter().any(|m| m == method) {
                return Some(Err(RpcError::method_not_found(method)));
            }
            permissions(state, method, &session, params)
        }
        method if CONTROL_METHODS.contains(&method) => {
            if !state.methods.iter().any(|m| m == method) {
                return Some(Err(RpcError::method_not_found(method)));
            }
            controls(state, method, &session, params, message)
        }
        "agent.definitions.list" => match state.agent_definitions.clone() {
            Some(result) => Ok(result),
            None => Err(RpcError::method_not_found(method)),
        },
        "agent.list" => {
            // Recursive: the delegations of the session and of its
            // descendants, each with its child session summary.
            let mut items = Vec::new();
            let mut frontier = vec![session.clone()];
            while let Some(parent) = frontier.pop() {
                let Some(model) = state.sessions.get(&parent) else {
                    continue;
                };
                for (child, delegation) in &model.children {
                    items.push(agent_node(state, child, delegation));
                    if params["recursive"].as_bool().unwrap_or(false) {
                        frontier.push(child.clone());
                    }
                }
            }
            Ok(json!({"items": items, "page": {}}))
        }
        "agent.inspect" | "agent.cancel" => {
            let wanted = params["delegation_id"].clone();
            let found = state.sessions.iter().find_map(|(_, m)| {
                m.children
                    .iter()
                    .find(|(_, d)| d["id"] == wanted)
                    .map(|(child, _)| child.clone())
            });
            let Some(child) = found else {
                return Some(Err(not_found("delegation")));
            };
            if method == "agent.cancel" {
                for model in state.sessions.values_mut() {
                    for (id, delegation) in &mut model.children {
                        if *id == child {
                            if delegation["status"] == "completed"
                                || delegation["status"] == "cancelled"
                            {
                                return Some(Err(RpcError::from_kind(
                                    ErrorKind::SessionConflict,
                                    "delegation already finished",
                                )));
                            }
                            delegation["status"] = json!("cancelled");
                            delegation["completed_at"] = json!(TS);
                        }
                    }
                }
            }
            let delegation = state
                .sessions
                .values()
                .flat_map(|m| m.children.iter())
                .find(|(id, _)| *id == child)
                .map(|(_, d)| d.clone())
                .unwrap();
            let node = agent_node(state, &child, &delegation);
            if method == "agent.cancel" {
                Ok(json!({"agent": node}))
            } else {
                let items: Vec<Value> = state.sessions[&child]
                    .items
                    .iter()
                    .rev()
                    .take(20)
                    .rev()
                    .cloned()
                    .collect();
                Ok(
                    json!({"agent": node, "recent_items": items, "recent_events": [], "pending_approvals": []}),
                )
            }
        }
        "agent.delegate" => {
            let parent = params["parent_session_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let Some(child) = params["child_session_id"].as_str().map(str::to_owned) else {
                return Some(Err(RpcError::from_kind(
                    ErrorKind::Validation,
                    "fake: child required",
                )));
            };
            let n = state.next();
            let Some(model) = state.sessions.get_mut(&parent) else {
                return Some(Err(not_found("session")));
            };
            if model
                .children
                .iter()
                .any(|(c, d)| *c == child && (d["status"] == "running" || d["status"] == "pending"))
            {
                return Some(Err(RpcError::from_kind(
                    ErrorKind::SessionConflict,
                    "child busy",
                )));
            }
            let delegation = json!({
                "id": format!("dlg_{n}"), "parent_session_id": parent, "child_session_id": child,
                "task_description": params["task_description"], "status": "running",
                "created_at": TS, "delivery": "wake_parent",
            });
            model.children.retain(|(c, _)| *c != child);
            model.children.push((child.clone(), delegation.clone()));
            Ok(json!({"agent": agent_node(state, &child, &delegation)}))
        }
        "transcript.get" => Ok(json!({
            "entries": [], "head_event_sequence": state.head(&session),
            "has_more_before": false, "has_more_after": false, "page": {}
        })),
        other => Err(RpcError::method_not_found(other)),
    })
}

/// The grant an approval with a wider `scope` creates (or why not).
fn grant(state: &mut State, session: &str, scope: &str, approval: &Value) -> Value {
    if let Some(reason) = state.refuse_grants.clone() {
        return json!({"scope": scope, "created": false,
                      "refused_code": "grant.not_grantable", "refused_reason": reason});
    }
    let n = state.next();
    let id = format!("pol_{n}");
    let (source, scope_id) = if scope == "session" {
        ("session", session.to_owned())
    } else {
        ("grant", format!("wks_{scope}"))
    };
    state.policies.push(json!({
        "id": id, "scope": scope, "scope_id": scope_id, "effect": "allow", "source": source,
        "category": "shell_execution",
        "command": approval["request_payload_summary"]["command"],
        "created_at": TS, "reason": format!("granted via approval {}", approval["id"].as_str().unwrap_or_default()),
    }));
    json!({"scope": scope, "created": true, "policy_ids": [id]})
}

/// The permission and skill methods of the fake.
fn permissions(
    state: &mut State,
    method: &str,
    session: &str,
    params: &Value,
) -> Result<Value, RpcError> {
    match method {
        "session.set_permission_mode" => {
            let mode = params["permission_mode"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            if state.denied_modes.contains(&mode) {
                return Err(RpcError::from_kind(
                    ErrorKind::Authorization,
                    format!("not allowed to switch to {mode}"),
                ));
            }
            if mode == "bypass" && !state.bypass {
                return Err(RpcError::from_kind(
                    ErrorKind::UnsupportedCapability,
                    "bypass mode is disabled",
                ));
            }
            let entry = state
                .sessions
                .get_mut(session)
                .ok_or_else(|| not_found("session"))?;
            let from = entry.session["permission_mode"]
                .as_str()
                .unwrap_or("default")
                .to_owned();
            if from == mode {
                return Ok(json!({"session": entry.session}));
            }
            entry.session["permission_mode"] = json!(mode);
            let revision = entry.session["revision"].as_u64().unwrap_or(0) + 1;
            entry.session["revision"] = json!(revision);
            let result = json!({"session": entry.session});
            state.emit(
                session,
                "session.permission_mode.changed",
                json!({"from": from, "to": mode, "changed_by": "usr_owner"}),
            );
            Ok(result)
        }
        "permission.list_policies" => {
            let mode = state
                .sessions
                .get(session)
                .and_then(|m| m.session["permission_mode"].as_str().map(str::to_owned))
                .unwrap_or_else(|| "default".to_owned());
            Ok(json!({
                "permission_mode": mode, "bypass_mode_enabled": state.bypass,
                "items": state.policies, "page": {}
            }))
        }
        "permission.update_policy" => {
            let remove: Vec<Value> = params["remove"].as_array().cloned().unwrap_or_default();
            let before = state.policies.len();
            state.policies.retain(|p| !remove.contains(&p["id"]));
            if before == state.policies.len() && !remove.is_empty() {
                return Err(not_found("policy"));
            }
            Ok(json!({"rules": []}))
        }
        "skill.list" => Ok(state.skills.clone().unwrap_or_else(|| json!({"items": []}))),
        other => Err(RpcError::method_not_found(other)),
    }
}

/// An `AgentNode` of the fake: the delegation, the child's summary and
/// the delegation's `activity` member (moved out of the delegation).
fn agent_node(state: &State, child: &str, delegation: &Value) -> Value {
    let s = &state.sessions[child].session;
    let mut delegation = delegation.clone();
    let activity = delegation
        .as_object_mut()
        .and_then(|d| d.remove("activity"))
        .unwrap_or_else(|| json!({}));
    json!({
        "delegation": delegation,
        "session": {
            "id": s["id"], "title": s["title"], "status": s["status"],
            "execution_mode": s["execution_mode"], "updated_at": s["updated_at"],
            "parent_session_id": s["parent_session_id"],
            "current_turn_id": s["current_turn_id"],
        },
        "activity": activity,
    })
}

/// The session-control methods of the fake.
fn controls(
    state: &mut State,
    method: &str,
    session: &str,
    params: &Value,
    message: &Value,
) -> Result<Value, RpcError> {
    match method {
        "model.list" => Ok(json!({"items": state.models, "page": {}})),
        "session.set_model" => {
            let model_id = params["model"].clone();
            let known = model_id.is_null() || state.models.iter().any(|m| m["id"] == model_id);
            if !known {
                return Err(RpcError::from_kind(
                    ErrorKind::Validation,
                    format!("unknown model {model_id}"),
                )
                .with_details(json!({"code": "unknown_model", "field": "model"})));
            }
            let entry = state
                .sessions
                .get_mut(session)
                .ok_or_else(|| not_found("session"))?;
            if entry.session.get("configuration").is_none() {
                entry.session["configuration"] = json!({});
            }
            for field in ["provider", "model", "reasoning_effort"] {
                if let Some(value) = params.get(field) {
                    entry.session["configuration"][field] = value.clone();
                }
            }
            let revision = entry.session["revision"].as_u64().unwrap_or(0) + 1;
            entry.session["revision"] = json!(revision);
            let updated = state.session_json(session);
            state.emit(
                session,
                "session.updated",
                json!({"session": updated, "changed_fields": ["config.model"]}),
            );
            Ok(json!({"session": updated}))
        }
        "session.compact" => {
            let key = message["meta"]["idempotency_key"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            if let Some(previous) = state.turn_keys.get(&key) {
                return Ok(previous.clone());
            }
            let busy = state.sessions[session]
                .turns
                .iter()
                .any(|t| matches!(t["status"].as_str(), Some("running" | "queued")));
            if busy {
                return Err(RpcError::from_kind(
                    ErrorKind::SessionConflict,
                    "a turn is active or queued",
                ));
            }
            let n = state.next();
            let model = state.sessions.get_mut(session).unwrap();
            let turn = json!({
                "id": format!("trn_{n}"), "session_id": session,
                "sequence": model.turns.len() + 1, "status": "queued", "created_at": TS,
            });
            model.turns.push(turn.clone());
            let request = json!({"instructions": params["instructions"]});
            let prefix = if params["instructions"].is_null() {
                "Compaction requested."
            } else {
                "Compaction requested (with instructions)."
            };
            state.emit(session, "turn.created", json!({"turn": turn}));
            let text = format!("{prefix}\n<!--craft.context.compact_request/v1 {request} -->");
            state.new_item(
                session,
                "status_update",
                "completed",
                json!({"message": text}),
            );
            let result = json!({"session": state.session_json(session), "turn": turn});
            if !key.is_empty() {
                state.turn_keys.insert(key, result.clone());
            }
            Ok(result)
        }
        "session.context" => {
            let mut context = state.context.clone();
            context["session_id"] = json!(session);
            Ok(context)
        }
        "session.usage" => {
            let mut usage = state.usage.clone();
            usage["session_id"] = json!(session);
            Ok(usage)
        }
        "workspace.list_files" => {
            let prefix = params["prefix"].as_str().unwrap_or_default();
            let limit = usize::try_from(params["limit"].as_u64().unwrap_or(200)).unwrap();
            let start: usize = params["cursor"]
                .as_str()
                .and_then(|c| c.parse().ok())
                .unwrap_or(0);
            let mut entries: Vec<Value> = state.files.clone();
            if params["include_directories"].as_bool().unwrap_or(false) {
                let mut dirs: Vec<String> = Vec::new();
                for file in &state.files {
                    let path = file["path"].as_str().unwrap_or_default();
                    for (at, _) in path.match_indices('/') {
                        let dir = path[..at].to_owned();
                        if !dirs.contains(&dir) {
                            dirs.push(dir);
                        }
                    }
                }
                entries.extend(
                    dirs.into_iter()
                        .map(|d| json!({"path": d, "kind": "directory"})),
                );
                entries.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
            }
            let matching: Vec<Value> = entries
                .into_iter()
                .filter(|e| e["path"].as_str().unwrap_or_default().starts_with(prefix))
                .collect();
            let page: Vec<Value> = matching.iter().skip(start).take(limit).cloned().collect();
            let next = (start + limit < matching.len()).then(|| (start + limit).to_string());
            Ok(json!({"items": page, "next_cursor": next, "source": "git"}))
        }
        "workspace.status" | "workspace.diff" => match &state.git {
            None => Err(RpcError::from_kind(
                ErrorKind::UnsupportedCapability,
                "not a git repository",
            )
            .with_details(json!({"reason": "the workspace is not a git repository"}))),
            Some((status, _)) if method == "workspace.status" => Ok(status.clone()),
            Some((_, diff)) => {
                let paths: Vec<&str> = params["paths"]
                    .as_array()
                    .map(|p| p.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                if paths.is_empty() {
                    return Ok(diff.clone());
                }
                let mut one = diff.clone();
                let files: Vec<Value> = diff["files"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|f| paths.contains(&f["path"].as_str().unwrap_or_default()))
                    .map(|mut f| {
                        // Fetched alone, the file fits the budget.
                        if f["diff"].is_null() && f["binary"] != json!(true) {
                            f["diff"] = json!("@@ -1 +1 @@\n-old\n+fetched alone");
                            f["truncated"] = json!(false);
                        }
                        f
                    })
                    .collect();
                one["files"] = json!(files);
                Ok(one)
            }
        },
        other => Err(RpcError::method_not_found(other)),
    }
}

/// The agent-hub methods of the fake (hub mode only; `session.mark_seen`
/// reaches here only for a known session).
#[allow(clippy::too_many_lines)]
fn hub(
    state: &mut State,
    tx: &mpsc::UnboundedSender<Cmd>,
    method: &str,
    session: &str,
    params: &Value,
    id: &Value,
    frames: &mut Vec<String>,
) -> Option<Result<Value, RpcError>> {
    let filter = || FeedFilter::parse(&params["filter"]);
    Some(match method {
        "feed.subscribe" => {
            if state.refuse_feed_subscribe {
                // What the server answers on a transport that cannot push.
                let reason = "this transport cannot push; poll feed.replay with a cursor";
                return Some(Err(RpcError::from_kind(
                    ErrorKind::UnsupportedCapability,
                    format!("`feed.subscribe` is not implemented by this server: {reason}"),
                )
                .with_details(json!({
                    "method": "feed.subscribe", "reason": reason, "not_implemented": true,
                }))));
            }
            let filter = match filter() {
                Ok(filter) => filter,
                Err(error) => return Some(Err(error)),
            };
            let head = state.feed_head();
            // Absent cursor: live only, from the current head.
            let after = params["after_feed_sequence"].as_u64().unwrap_or(head);
            if let Err(error) = state.check_feed_cursor(Some(after)) {
                return Some(Err(error));
            }
            let subscription = format!("sub_{}", state.next());
            frames.push(reply(
                id,
                Ok(json!({
                    "subscription_id": subscription,
                    "after_feed_sequence": after,
                    "replayed_through": head,
                })),
            ));
            let notify = |phase: &str, from: u64, entries: &[Value]| {
                json!({"jsonrpc": "2.0", "method": "feed.notify", "params": {
                    "subscription_id": subscription, "phase": phase,
                    "after_feed_sequence": from, "through_feed_sequence": head,
                    "entries": entries,
                }})
                .to_string()
            };
            if after < head {
                // Covers `(after, head]`, also when every entry is filtered
                // out (the cursor advances over invisible entries).
                let entries: Vec<Value> = state.feed_after(after, &filter).cloned().collect();
                frames.push(notify("replay", after, &entries));
            }
            frames.push(notify("live", head, &[]));
            // Registered in the same critical section as reading the head:
            // nothing can be lost between replay and live.
            if let Some(conn) = state.conns.iter_mut().find(|c| c.tx.same_channel(tx)) {
                conn.feed_subs.push(FeedSub {
                    id: subscription,
                    filter,
                    cursor: head,
                });
            }
            return None;
        }
        "feed.unsubscribe" => {
            let wanted = params["subscription_id"].as_str().unwrap_or_default();
            let mut unsubscribed = false;
            if let Some(conn) = state.conns.iter_mut().find(|c| c.tx.same_channel(tx)) {
                let before = conn.feed_subs.len();
                conn.feed_subs.retain(|s| s.id != wanted);
                unsubscribed = conn.feed_subs.len() != before;
            }
            Ok(json!({"unsubscribed": unsubscribed}))
        }
        "feed.replay" => {
            let filter = match filter() {
                Ok(filter) => filter,
                Err(error) => return Some(Err(error)),
            };
            let after = params["after_feed_sequence"].as_u64();
            if let Err(error) = state.check_feed_cursor(after) {
                return Some(Err(error));
            }
            let limit =
                usize::try_from(params["limit"].as_u64().unwrap_or(100).clamp(1, 500)).unwrap();
            let head = state.feed_head();
            let entries: Vec<Value> = state
                .feed_after(after.unwrap_or(0), &filter)
                .take(limit)
                .cloned()
                .collect();
            // A full page stops at its last entry; otherwise the cursor
            // advances over the invisible rest, up to the head.
            let through = if entries.len() == limit {
                entries
                    .last()
                    .and_then(|e| e["feed_sequence"].as_u64())
                    .unwrap_or(head)
            } else {
                head
            };
            Ok(json!({
                "entries": entries,
                "through_feed_sequence": through,
                "head_feed_sequence": head,
                "has_more": through < head,
            }))
        }
        "session.mark_seen" => {
            let head = state.head(session);
            let target = match params["sequence"].as_u64() {
                Some(s) if s > head => {
                    return Some(Err(RpcError::from_kind(
                        ErrorKind::Validation,
                        format!("sequence is ahead of the session head {head}"),
                    )
                    .with_details(json!({"field": "sequence"}))));
                }
                Some(s) => s,
                None => head,
            };
            if head == 0 {
                // Like the server: nothing to mark seen yet.
                return Some(Err(RpcError::from_kind(
                    ErrorKind::Validation,
                    "the session has no events to mark seen",
                )
                .with_details(json!({"field": "session_id"}))));
            }
            let model = state.sessions.get_mut(session).unwrap();
            // Markers never move back.
            model.seen = model.seen.max(target);
            let seen = model.seen;
            let status = model.session["status"].clone();
            let attention = state.attention(session);
            state.append_feed(json!({
                "kind": "attention", "session_id": session, "seen_sequence": seen,
                "attention": attention, "status": status, "occurred_at": TS,
            }));
            Ok(json!({"session_id": session, "seen_sequence": seen, "attention": attention}))
        }
        "hub.preferences.get" => Ok(json!({
            "preferences": state.prefs.clone().unwrap_or_else(default_prefs),
            "revision": state.prefs_revision,
        })),
        "hub.preferences.set" => {
            if let Some(expected) = params["expected_revision"].as_u64()
                && expected != state.prefs_revision
            {
                return Some(Err(RpcError::from_kind(
                    ErrorKind::SessionConflict,
                    "hub preferences changed since they were read",
                )
                .with_details(json!({"current_revision": state.prefs_revision}))));
            }
            // Normalised through the wire type: missing fields default.
            let prefs = match serde_json::from_value::<craft_protocol::dto::HubPreferences>(
                params["preferences"].clone(),
            ) {
                Ok(prefs) => serde_json::to_value(prefs).unwrap(),
                Err(error) => {
                    return Some(Err(RpcError::from_kind(
                        ErrorKind::Validation,
                        format!("invalid preferences: {error}"),
                    )));
                }
            };
            let revision = state.store_prefs(prefs.clone());
            Ok(json!({"preferences": prefs, "revision": revision}))
        }
        other => Err(RpcError::method_not_found(other)),
    })
}
