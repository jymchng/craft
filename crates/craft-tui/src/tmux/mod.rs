//! Optional tmux integration (PRD 07 §8).
//!
//! tmux is a convenience for the person using Craft: a place for interactive
//! shells, logs and long-running processes they want to watch. It is **not**
//! Craft's runtime. Agent tool execution stays in the daemon's executors,
//! and nothing here is needed for Craft to work: without tmux every entry
//! point degrades to "standalone" with a clear, non-fatal status.
//!
//! This module is self-contained. It depends on no other module of the
//! crate and on no craft crate; the rest of the TUI talks to it through
//! [`TmuxService`].
//!
//! # Layers
//!
//! | Module | Responsibility |
//! |---|---|
//! | [`exec`] | Controlled process execution: argument vectors only, timeout, cancellation, bounded output, typed errors |
//! | [`detect`] | Is tmux installed, which version, which features, are we inside tmux |
//! | [`command`] | Pure construction of every tmux argument vector |
//! | [`format`] | `-F` format strings and the delimiter-safe parser |
//! | [`client`] | The typed client: inspect and create; mutation is restricted |
//! | [`registry`] | The local record of what Craft created |
//! | [`ownership`] | Proof of ownership, confirmations, the only path to destructive commands |
//! | [`workspace`] | One Craft workspace mapped to one managed tmux session |
//! | [`config`] | Opt-in options for the managed session, with plan and revert |
//! | [`slash`] | The `/tmux` command: typed model, table and parser (pure) |
//! | [`service`] | The facade the TUI uses |
//!
//! # Vocabulary
//!
//! A *tmux session* (`$3`) is a group of windows inside a tmux server. It is
//! unrelated to a Craft *conversation session*, which lives in the daemon. A
//! Craft *workspace* ([`WorkspaceId`]) may own one managed tmux session.
//! The three identifiers are different types and are never converted into
//! one another.
//!
//! See `docs/tui/tmux.md` for the operating modes, the ownership rules, the
//! managed configuration and the integrator's wiring checklist.

pub mod client;
pub mod command;
pub mod config;
pub mod detect;
pub mod error;
pub mod exec;
pub mod format;
pub mod ids;
pub mod ownership;
pub mod registry;
pub mod service;
pub mod slash;
pub mod workspace;

#[cfg(test)]
pub(crate) mod fixtures;

pub use client::{
    AttachCommand, AttachMode, CapturedPane, ClientConfig, LineBreaks, Location, RunPlacement,
    RunSpec, SendText, TmuxClient,
};
pub use command::{
    Capture, CaptureRange, Direction, FocusPolicy, Key, LayoutPreset, NewSession, NewWindow,
    OptionName, OptionScope, PaneCommand, PaneScope, Resize, SplitDirection, SplitPane, SplitSize,
};
pub use config::{ConfigOptIn, ConfigPlan, ConfigReport, ManagedConfig, ManagedOption, PlanAction};
pub use detect::{
    Availability, Detection, EnvSource, MapEnv, ProcessEnv, StandaloneReason, TmuxCapabilities,
    TmuxEnvironment, TmuxVersion, detect,
};
pub use error::TmuxError;
pub use exec::{ProcessTmuxExec, SocketSelector, TmuxExec, TmuxInvocation, TmuxOutput};
pub use format::{
    Created, PaneInfo, ServerIdentity, ServerSnapshot, SessionInfo, Tags, WindowInfo,
};
pub use ids::{ObjectId, PaneId, SessionId, WindowId, WorkspaceId};
pub use ownership::{
    Authority, CleanupReport, CleanupScope, ConfirmScope, Confirmation, ExplicitRequest, LeftAlone,
    NotOwned, OperatingMode, Ownership, OwnershipProof, Reconciliation, SharedRegistry, Survey,
    TmuxGuard,
};
pub use registry::{LoadOutcome, OwnerToken, Registry};
pub use service::{
    ConfirmationRequest, CurrentLocation, ManagedState, ManagedSummary, ShutdownSummary, TmuxEvent,
    TmuxOutcome, TmuxReply, TmuxService, TmuxServiceConfig, TmuxStatus,
};
pub use slash::{
    CloseTarget, CommandSpec, Requirement, SendInput, ServerScope, TmuxCommand, command_specs,
    parse_command,
};
pub use workspace::{
    ManagedWorkspace, PaneView, RunIn, SessionView, SplitPreset, WindowKind, WindowView,
    WorkspaceConfig, WorkspaceHandle, managed_session_name, managed_socket_name,
};
