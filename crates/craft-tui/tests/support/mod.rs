//! A small scripted fake of the craft server for TUI tests, built on the
//! SDK's public in-memory transport.
//!
//! This is NOT the real server. It speaks just enough of the protocol for a
//! client: hello/negotiation, session list/create/attach, snapshots,
//! subscribe with replay then live, replay, ack, turns, approvals, plus
//! failure injection (errors, unanswered requests, dropped connections,
//! compacted history). It keeps a tiny authoritative model per session so
//! that snapshots and events agree.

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
    /// Permission rules of `permission.list_policies` (grants are added by
    /// approvals with a wider scope).
    policies: Vec<Value>,
    /// Whether the operator enabled `bypass`.
    bypass: bool,
    /// Modes `session.set_permission_mode` refuses with `authorization`.
    denied_modes: Vec<String>,
    /// Refuse every grant with this reason (the approval still goes through).
    refuse_grants: Option<String>,
    /// `skill.list` (an empty catalog by default).
    skills: Option<Value>,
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
            "session": model.session,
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
                    "methods": state.methods,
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
                .map(|id| state.sessions[id].session.clone())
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
            Ok(json!({"session": state.sessions[&id].session}))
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
                "session": state.sessions[&session].session,
                "head_sequence": state.head(&session),
            }))
        }
        "session.detach" => Ok(json!({"detached": true})),
        "process.list" => Ok(json!({
            "items": state.sessions[&session].processes, "page": {}
        })),
        "session.tree" => {
            let summary = |state: &State, id: &str| {
                let s = &state.sessions[id].session;
                json!({
                    "id": s["id"], "title": s["title"], "status": s["status"],
                    "execution_mode": s["execution_mode"], "updated_at": s["updated_at"],
                    "parent_session_id": s["parent_session_id"],
                })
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
            Ok(json!({"session": state.sessions[&session].session}))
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
            Ok(json!({"session": state.sessions[&session].session}))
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
            Ok(json!({"session": model.session}))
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
            let updated = entry.session.clone();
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
            let result = json!({"session": state.sessions[session].session, "turn": turn});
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
