//! The execution-plane side of replay (PRD 04 §11, ADR 0019).
//!
//! The control plane (`craft_application::services::ReplayService`) owns
//! manifests, replay sessions, comparison and timelines. It hands a replay's
//! turn to the normal scheduler; the worker host runs it through
//! [`ReplayTurnRunner`], which recognises the replay execution, fetches its
//! [`ReplayPlan`](craft_application::ports::ReplayPlan) and runs the real
//! agent loop with:
//!
//! * [`RecordedProvider`]: recorded normalized responses in order, no network,
//!   no credentials;
//! * [`RecordedToolHost`]: recorded tool results; re-execution only where the
//!   mode and the tool's replay policy allow it, approval-gated re-execution
//!   through the normal approval path;
//! * [`ReplayConversationSource`]: the source conversation prefix plus the
//!   replay session.
//!
//! [`ReplayCapability`] tells the control plane which modes can execute;
//! [`RedactingSanitizer`] is the export sanitizer built on the shared secret
//! redactor.

pub mod provider;
pub mod runner;
pub mod sanitize;
pub mod script;
pub mod source;
pub mod tools;

pub use provider::{EXHAUSTED, RecordedProvider, stream_events};
pub use runner::{ReplayCapability, ReplayRunnerParts, ReplayTurnRunner};
pub use sanitize::RedactingSanitizer;
pub use script::{RecordedResponse, RecordedTool, Script, build_script};
pub use source::ReplayConversationSource;
pub use tools::{
    APPROVAL_GATE_BACKEND, NO_RECORDED_RESULT, RECORDED_BACKEND, RecordedToolHost,
    RecordedToolHostParts, ToolDecision, decide, definitions_for,
};
