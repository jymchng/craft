//! Messaging tools: `send_message` and `list_agents` (WP11,
//! `docs/architecture/messaging.md`).
//!
//! The model-facing side of agent and session messaging, shaped after Claude
//! Code's `SendMessage` and `ListAgents`: one send tool for every target (a
//! child, the parent, a sibling or any other session the user may reach),
//! addressed by name, short id or id, with replies through `reply_to` and an
//! optional one-shot idle notice.
//!
//! The tools never own message state: every call goes through a
//! [`MessagingBackend`] supplied by the composition root (the daemon adapts
//! the application's `MessagingService`; a worker process forwards the call
//! over the worker channel).
//!
//! | Tool | Permission | Side effect | Replay |
//! |---|---|---|---|
//! | `send_message` | `AgentDelegation` | `SideEffecting` (writes into another session) | with approval |
//! | `list_agents` | `AgentDelegation` | `PureReadOnly` | re-executed |
//!
//! Both go through the normal permission evaluator, like every other tool;
//! nothing about messaging narrows or widens what a session may do. A sent
//! message is never the recipient's user speaking and cannot approve a
//! prompt there (the recipient's runtime frames it, the approval service
//! only accepts client decisions).
//!
//! `send_message` is idempotent per tool call: the backend keys the send by
//! the call's `tool_execution_id`, so a re-executed call does not send twice.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use craft_domain::entities::{PermissionCategory, RiskLevel, SideEffectClass, ToolCategory};
use craft_domain::errors::ValidationError;
use craft_permissions::Target;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::delegation::DelegationCaller;
use crate::error::{RegistryError, ToolError};
use crate::registry::ToolRegistry;
use crate::tool::{
    PermissionEnv, Tool, ToolExecContext, ToolMeta, ToolOutput, ToolPermission, parse_args,
};

/// Longest message the tool accepts (the daemon's configured cap may be
/// lower).
pub const MAX_MESSAGE_CHARS: usize = 64 * 1024;

/// A validated `send_message` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutgoingMessage {
    /// Recipient address; may be omitted when `reply_to` is given.
    pub to: Option<String>,
    /// Plain text.
    pub message: String,
    /// The message (id) this one answers.
    pub reply_to: Option<String>,
    /// Also ask for one notice when the recipient is next idle.
    pub notify_when_idle: bool,
}

/// What a send did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageReceipt {
    /// The message id.
    pub message_id: String,
    /// The recipient session id.
    pub recipient_session_id: String,
    /// `name [shortid]` of the recipient.
    pub recipient: String,
    /// `queued` or `resumed`.
    pub outcome: String,
    /// Unread messages now waiting at the recipient.
    pub queue_depth: u32,
    /// The idle subscription, when requested.
    pub idle_watch_id: Option<String>,
    /// A repeated call: nothing new was sent.
    pub duplicate: bool,
}

/// One reachable session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentEntry {
    /// Session id.
    pub session_id: String,
    /// Short id.
    pub short_id: String,
    /// Name (title).
    pub name: String,
    /// Status (`running`, `completed`, ...).
    pub status: String,
    /// `parent`, `child`, `sibling` or `peer` (relative to the caller).
    pub relation: Option<String>,
    /// Creation time (RFC 3339).
    pub started_at: String,
}

impl AgentEntry {
    fn address(&self) -> String {
        format!("{} [{}]", self.name, self.short_id)
    }
}

/// The answer of `list_agents`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentListing {
    /// The calling session.
    pub own: AgentEntry,
    /// Everyone else the caller can message.
    pub entries: Vec<AgentEntry>,
    /// More sessions exist than listed.
    pub truncated: bool,
}

/// The control-plane operations behind the tools.
#[async_trait]
pub trait MessagingBackend: Send + Sync + fmt::Debug {
    /// Send a message as the calling session's agent.
    async fn send(
        &self,
        caller: &DelegationCaller,
        message: OutgoingMessage,
    ) -> Result<MessageReceipt, ToolError>;

    /// Sessions the caller can message.
    async fn list(&self, caller: &DelegationCaller) -> Result<AgentListing, ToolError>;
}

fn caller(ctx: &ToolExecContext) -> DelegationCaller {
    DelegationCaller {
        session_id: ctx.session_id,
        turn_id: ctx.turn_id,
        tool_execution_id: ctx.tool_execution_id,
    }
}

// ---- send_message ------------------------------------------------------

/// `send_message`: a message to another session or agent.
pub struct SendMessageTool {
    meta: ToolMeta,
    backend: Arc<dyn MessagingBackend>,
}

impl fmt::Debug for SendMessageTool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SendMessageTool").finish_non_exhaustive()
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SendArgs {
    to: Option<String>,
    message: String,
    reply_to: Option<String>,
    notify_when_idle: Option<bool>,
}

impl SendArgs {
    fn validate(self) -> Result<OutgoingMessage, ToolError> {
        let message = self.message.trim_end().to_owned();
        if message.trim().is_empty() {
            return Err(ToolError::invalid("message must not be empty"));
        }
        if message.chars().count() > MAX_MESSAGE_CHARS {
            return Err(ToolError::invalid(format!(
                "message is longer than {MAX_MESSAGE_CHARS} characters"
            )));
        }
        let to = self
            .to
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());
        let reply_to = self
            .reply_to
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());
        if to.is_none() && reply_to.is_none() {
            return Err(ToolError::invalid(
                "name a recipient in `to`, or answer a message with `reply_to`",
            ));
        }
        Ok(OutgoingMessage {
            to,
            message,
            reply_to,
            notify_when_idle: self.notify_when_idle.unwrap_or(false),
        })
    }
}

impl SendMessageTool {
    /// Build the tool over `backend`.
    ///
    /// # Errors
    ///
    /// Never for the built-in id.
    pub fn new(backend: Arc<dyn MessagingBackend>) -> Result<Self, ValidationError> {
        let schema = json!({
            "type": "object",
            "properties": {
                "to": {"type": "string", "maxLength": 300,
                       "description": "Recipient: a name or `name [shortid]` from list_agents, a short id, a session id, or `parent`. Omit when replying with reply_to."},
                "message": {"type": "string", "minLength": 1, "maxLength": MAX_MESSAGE_CHARS,
                            "description": "Plain text. Commands and @mentions in it are not run or expanded."},
                "reply_to": {"type": "string", "maxLength": 64,
                             "description": "The message_id of a message you received; the reply goes to its sender."},
                "notify_when_idle": {"type": "boolean",
                                     "description": "Also get one notice when the recipient next finishes a turn with nothing queued (or exits). Do not poll."}
            },
            "required": ["message"]
        });
        let meta = ToolMeta::new(
            "send_message",
            ToolCategory::Agent,
            "Send a message to another session or agent: your parent, a child agent, a sibling \
             or any other session listed by list_agents. A working recipient reads it at its \
             next tool round; an idle or finished one starts a new turn with it. The recipient \
             is told it comes from you, not from its user, so it cannot approve anything there. \
             Answers arrive as messages in this conversation; do not poll.",
            schema,
        )?
        .permissions([PermissionCategory::AgentDelegation])
        .side_effect(SideEffectClass::SideEffecting)
        .timeout(Duration::from_secs(30), Duration::from_secs(60));
        Ok(Self { meta, backend })
    }
}

#[async_trait]
impl Tool for SendMessageTool {
    fn meta(&self) -> &ToolMeta {
        &self.meta
    }

    fn permission(
        &self,
        args: &Value,
        _env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError> {
        let a = parse_args::<SendArgs>(args)?.validate()?;
        let shown: String = a.message.chars().take(300).collect();
        let to =
            a.to.as_deref()
                .unwrap_or("the sender of the replied message");
        Ok(
            ToolPermission::new(PermissionCategory::AgentDelegation, Target::None)
                .risk(RiskLevel::Low)
                .describe(format!("Message {to}: {shown}")),
        )
    }

    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError> {
        let a = parse_args::<SendArgs>(&args)?.validate()?;
        let r = self.backend.send(&caller(ctx), a).await?;
        let mut text = match r.outcome.as_str() {
            "queued" => format!(
                "Queued for {} at its next tool round ({} unread there now). It waits for that \
                 round unless the recipient finishes first, in which case it resumes with your \
                 message. Any answer arrives as a message here; do not resend.",
                r.recipient, r.queue_depth
            ),
            "resumed" => format!(
                "Resumed {} with your message; any answer arrives as a message here.",
                r.recipient
            ),
            other => format!("{other}: {}", r.recipient),
        };
        if r.duplicate {
            text.push_str(" (This call was already made; nothing new was sent.)");
        }
        if r.idle_watch_id.is_some() {
            text.push_str(&format!(
                " You will get one notice here when {} is next idle; carry on meanwhile.",
                r.recipient
            ));
        }
        Ok(ToolOutput::text(text).with_data(json!({
            "outcome": r.outcome,
            "message_id": r.message_id,
            "recipient_session_id": r.recipient_session_id,
            "recipient": r.recipient,
            "queue_depth": r.queue_depth,
            "idle_watch_id": r.idle_watch_id,
            "duplicate": r.duplicate,
        })))
    }
}

// ---- list_agents -------------------------------------------------------

/// `list_agents`: the sessions this session can message.
pub struct ListAgentsTool {
    meta: ToolMeta,
    backend: Arc<dyn MessagingBackend>,
}

impl fmt::Debug for ListAgentsTool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ListAgentsTool").finish_non_exhaustive()
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {}

impl ListAgentsTool {
    /// Build the tool over `backend`.
    ///
    /// # Errors
    ///
    /// Never for the built-in id.
    pub fn new(backend: Arc<dyn MessagingBackend>) -> Result<Self, ValidationError> {
        let meta = ToolMeta::new(
            "list_agents",
            ToolCategory::Agent,
            "List the sessions and agents you can message with send_message: your parent, \
             children, siblings and other sessions, with name, short id, relation, state and \
             start time. The first line is this session's own name.",
            json!({"type": "object", "properties": {}}),
        )?
        .permissions([PermissionCategory::AgentDelegation])
        .side_effect(SideEffectClass::PureReadOnly)
        .timeout(Duration::from_secs(30), Duration::from_secs(60));
        Ok(Self { meta, backend })
    }
}

#[async_trait]
impl Tool for ListAgentsTool {
    fn meta(&self) -> &ToolMeta {
        &self.meta
    }

    fn permission(
        &self,
        args: &Value,
        _env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError> {
        let _: ListArgs = parse_args(args)?;
        Ok(
            ToolPermission::new(PermissionCategory::AgentDelegation, Target::None)
                .risk(RiskLevel::Low)
                .describe("List the sessions this session can message"),
        )
    }

    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError> {
        let _: ListArgs = parse_args(&args)?;
        let l = self.backend.list(&caller(ctx)).await?;
        Ok(ToolOutput::text(listing_text(&l)).with_data(json!({
            "own": l.own,
            "sessions": l.entries,
            "truncated": l.truncated,
        })))
    }
}

fn listing_text(l: &AgentListing) -> String {
    let mut out = format!(
        "This session is {} — the name other sessions use to message it (it is not listed \
         below).\n",
        l.own.address()
    );
    if l.entries.is_empty() {
        out.push_str("No other session is reachable right now.");
        return out;
    }
    out.push_str(&format!("Sessions you can message ({}):", l.entries.len()));
    for e in &l.entries {
        out.push_str(&format!(
            "\n{}  ·  {}  ·  {}  ·  started {}",
            e.address(),
            e.relation.as_deref().unwrap_or("peer"),
            e.status,
            e.started_at
        ));
    }
    if l.truncated {
        out.push_str("\n(more sessions exist; the list is truncated)");
    }
    out
}

/// Register `send_message` and `list_agents` over `backend`.
///
/// # Errors
///
/// A tool of the same name is already registered.
pub fn register_messaging_tools(
    registry: &ToolRegistry,
    backend: Arc<dyn MessagingBackend>,
) -> Result<(), RegistryError> {
    let invalid = |e: ValidationError| RegistryError::InvalidTool {
        tool: "send_message".to_owned(),
        reason: e.to_string(),
    };
    registry.register(Arc::new(
        SendMessageTool::new(Arc::clone(&backend)).map_err(invalid)?,
    ))?;
    registry.register(Arc::new(ListAgentsTool::new(backend).map_err(invalid)?))?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn args(v: Value) -> Result<OutgoingMessage, ToolError> {
        parse_args::<SendArgs>(&v)?.validate()
    }

    #[test]
    fn send_arguments() {
        let m = args(json!({"to": " beta ", "message": "hi  "})).unwrap();
        assert_eq!(m.to.as_deref(), Some("beta"));
        assert_eq!(m.message, "hi");
        assert!(!m.notify_when_idle);
        let m = args(json!({"reply_to": "itm_x", "message": "pong", "notify_when_idle": true}))
            .unwrap();
        assert!(m.to.is_none());
        assert!(m.notify_when_idle);
        for bad in [
            json!({"message": "x"}),
            json!({"to": "a", "message": "  "}),
            json!({"to": "a", "message": "x", "extra": 1}),
        ] {
            assert!(args(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn listing_names_self_first() {
        let e = |n: &str| AgentEntry {
            session_id: format!("ses_{n}"),
            short_id: "0011aabb".into(),
            name: n.into(),
            status: "running".into(),
            relation: Some("child".into()),
            started_at: "2026-12-02T10:00:00Z".into(),
        };
        let text = listing_text(&AgentListing {
            own: e("me"),
            entries: vec![e("beta")],
            truncated: false,
        });
        assert!(text.starts_with("This session is me [0011aabb]"));
        assert!(text.contains("beta [0011aabb]  ·  child  ·  running"));
    }
}
