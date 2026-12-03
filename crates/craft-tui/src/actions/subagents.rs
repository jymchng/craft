//! Actions of the child-agent surfaces (panel, tasks dialog, detail view,
//! messaging a child). Reads are [`SubagentRead`] (client-request
//! category); everything that changes server state is a [`SubagentCommand`]
//! (application-command category), so an extension's grant decides about
//! them like about any other action.

use craft_protocol::ids::DelegationId;

/// Reads behind the child-agent surfaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentRead {
    /// `agent.list { recursive }` of the panel session.
    List,
    /// `agent.inspect` of one delegation (the detail view).
    Inspect(DelegationId),
    /// Everything the tasks dialog shows: processes, the session tree and
    /// the delegations.
    Tasks,
    /// `agent.definitions.list` with the open session's workspace (`/agents`).
    Definitions,
}

/// Commands on child agents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentCommand {
    /// Ask before stopping a child (`x`).
    ConfirmStop(DelegationId),
    /// Stop a child (`agent.cancel`); dispatched by the confirmation.
    Stop(DelegationId),
    /// Show the child's transcript in the main view; the composer then
    /// messages that child.
    View(DelegationId),
    /// Move a background child to the foreground: its session's execution
    /// mode becomes `foreground` and its transcript is shown (`f`).
    Foreground(DelegationId),
    /// Send a message to the child being viewed: queued for its next tool
    /// round while it works, a resume when it finished.
    Message(String),
}
