//! Protocol calls of the child-agent surfaces: `agent.list`,
//! `agent.inspect`, `agent.cancel`, and messaging a child through
//! `turn.steer` / `turn.start` on the child session or a follow-up
//! `agent.delegate`.
//!
//! Called by the [runner](super::runner) for
//! [`ClientRequest::Subagent`](super::ClientRequest::Subagent); like every
//! other call it runs on a task owned by the runner and answers through the
//! bounded event channel.

use craft_client::{Client, ClientError};
use craft_protocol::dto::{AgentNode, DelegationStatus};
use craft_protocol::ids::{DelegationId, IdempotencyKey, SessionId, TurnId};
use craft_protocol::methods::{
    AgentDefinitionsListParams, AgentDefinitionsListResult, AgentDelegateParams, AgentGetParams,
    AgentInspectResult, AgentListParams, TurnInput, TurnStartParams, TurnSteerParams,
};
use craft_protocol::pagination::PageRequest;

use super::request::ResponseData;

/// Delegations asked for per `agent.list` page.
const LIST_PAGE: u32 = 200;
/// Pages of `agent.list` followed at most (the cache keeps
/// `state::subagents::MAX_NODES`).
const LIST_PAGES: usize = 3;

/// How a message reaches a child (chosen by the dispatcher from the child's
/// state; the server has no single "message child" method, gap G4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageRoute {
    /// `turn.steer` on the child's running turn: read at its next tool
    /// round.
    Steer(TurnId),
    /// `turn.start { queue_if_busy }` on the child session: the child has no
    /// running turn yet (pending) or between turns while still delegated.
    Queue,
    /// `agent.delegate { child_session_id, resume_parent }`: a finished child
    /// continues with its history and reports to its parent again.
    Resume,
}

/// A request of the child-agent surfaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentRequest {
    /// `agent.list { session_id, recursive: true }`, every page (bounded).
    List {
        /// The panel session.
        session_id: SessionId,
    },
    /// `agent.inspect`.
    Inspect {
        /// The delegation.
        delegation_id: DelegationId,
    },
    /// `agent.cancel`.
    Cancel {
        /// The delegation.
        delegation_id: DelegationId,
    },
    /// `agent.definitions.list`: the agent types a child can be delegated
    /// to (built-in, user and, with a session, its workspace's project
    /// definitions).
    Definitions {
        /// The session whose workspace is asked about.
        session_id: Option<SessionId>,
    },
    /// Deliver `text` to a child.
    Message {
        /// The parent (panel) session.
        parent_session_id: SessionId,
        /// The child session.
        child_session_id: SessionId,
        /// The delegation the message concerns.
        delegation_id: DelegationId,
        /// How.
        route: MessageRoute,
        /// Idempotency key (stable across retries of the same message).
        key: String,
        /// The message.
        text: String,
    },
}

impl SubagentRequest {
    /// Short description for loading indicators and error messages.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::List { .. } => "agents",
            Self::Inspect { .. } => "agent details",
            Self::Cancel { .. } => "stop agent",
            Self::Definitions { .. } => "agent types",
            Self::Message { .. } => "message to agent",
        }
    }

    /// True for reads.
    #[must_use]
    pub const fn is_read(&self) -> bool {
        matches!(
            self,
            Self::List { .. } | Self::Inspect { .. } | Self::Definitions { .. }
        )
    }
}

/// What a message to a child did (Claude Code's two `SendMessage`
/// outcomes, B15).
#[derive(Debug, Clone, PartialEq)]
pub enum MessageOutcome {
    /// The working child reads it at its next tool round.
    Queued,
    /// The finished child continues with it as a new delegation.
    Resumed(Box<AgentNode>),
}

/// The answer to a [`SubagentRequest`].
#[derive(Debug, Clone, PartialEq)]
pub enum SubagentResponse {
    /// `List`.
    Listed {
        /// The delegations.
        nodes: Vec<AgentNode>,
        /// More pages exist than were followed.
        truncated: bool,
    },
    /// `Inspect`.
    Inspected(Box<AgentInspectResult>),
    /// `Cancel`: the delegation after the request.
    Cancelled(Box<AgentNode>),
    /// `Definitions`.
    Definitions(Box<AgentDefinitionsListResult>),
    /// `Message`.
    Messaged(MessageOutcome),
}

fn key(key: &str) -> Result<IdempotencyKey, ClientError> {
    IdempotencyKey::new(key).map_err(|e| ClientError::Config(e.to_string()))
}

/// Executes a child-agent request.
pub(super) async fn perform(
    client: &Client,
    request: SubagentRequest,
) -> Result<ResponseData, ClientError> {
    let response = match request {
        SubagentRequest::List { session_id } => {
            let mut nodes = Vec::new();
            let mut cursor = None;
            let mut truncated = false;
            for page in 0..LIST_PAGES {
                let params = AgentListParams {
                    session_id: session_id.clone(),
                    status: Vec::new(),
                    recursive: true,
                    page: PageRequest {
                        cursor: cursor.take(),
                        limit: Some(LIST_PAGE),
                    },
                };
                let result = client.agents().list(params).await?;
                nodes.extend(result.items);
                match result.page.next_cursor {
                    Some(next) if page + 1 < LIST_PAGES => cursor = Some(next),
                    Some(_) => truncated = true,
                    None => break,
                }
            }
            SubagentResponse::Listed { nodes, truncated }
        }
        SubagentRequest::Inspect { delegation_id } => SubagentResponse::Inspected(Box::new(
            client
                .agents()
                .inspect(AgentGetParams { delegation_id })
                .await?,
        )),
        SubagentRequest::Definitions { session_id } => SubagentResponse::Definitions(Box::new(
            client
                .agents()
                .definitions(AgentDefinitionsListParams { session_id })
                .await?,
        )),
        SubagentRequest::Cancel { delegation_id } => SubagentResponse::Cancelled(Box::new(
            client
                .agents()
                .cancel(AgentGetParams { delegation_id })
                .await?
                .agent,
        )),
        SubagentRequest::Message {
            parent_session_id,
            child_session_id,
            route,
            key: idempotency,
            text,
            ..
        } => SubagentResponse::Messaged(match route {
            MessageRoute::Steer(turn_id) => {
                client
                    .turns()
                    .steer(TurnSteerParams { turn_id, text })
                    .idempotency_key(key(&idempotency)?)
                    .await?;
                MessageOutcome::Queued
            }
            MessageRoute::Queue => {
                client
                    .turns()
                    .start(TurnStartParams {
                        session_id: child_session_id,
                        input: TurnInput {
                            text,
                            artifact_ids: Vec::new(),
                            references: Vec::new(),
                        },
                        configuration: None,
                        queue_if_busy: true,
                        skills: Vec::new(),
                    })
                    .idempotency_key(key(&idempotency)?)
                    .await?;
                MessageOutcome::Queued
            }
            MessageRoute::Resume => {
                let agent = client
                    .agents()
                    .delegate(AgentDelegateParams {
                        parent_session_id,
                        child_session_id: Some(child_session_id),
                        agent_id: None,
                        task_description: text,
                        input_context: None,
                        output_contract: None,
                        resume_parent: true,
                        timeout_secs: None,
                    })
                    .idempotency_key(key(&idempotency)?)
                    .await?
                    .agent;
                MessageOutcome::Resumed(Box::new(agent))
            }
        }),
    };
    Ok(ResponseData::Subagent(response))
}

/// How to deliver a message to a child in `status` whose session runs
/// `turn` (the running turn, when it has one). `None`: the child was
/// stopped and is not messaged (Claude Code A43).
#[must_use]
pub fn route_for(status: DelegationStatus, turn: Option<TurnId>) -> Option<MessageRoute> {
    match status {
        DelegationStatus::Cancelled => None,
        DelegationStatus::Completed | DelegationStatus::Failed | DelegationStatus::TimedOut => {
            Some(MessageRoute::Resume)
        }
        // Working (or a status a newer server added): steer the running
        // turn, else queue a turn on the child.
        _ => Some(turn.map_or(MessageRoute::Queue, MessageRoute::Steer)),
    }
}
