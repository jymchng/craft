//! The client integration layer (PRD 06 §2.3.5).
//!
//! This module is the only place in the crate that talks to `craft-client`.
//! Everything above it speaks the plain-data vocabulary of [`request`]:
//! the dispatcher emits [`ClientRequest`]s and receives [`ClientResponse`]s
//! and typed events; [`runner::ClientRunner`] performs the protocol calls and
//! owns the session subscription. An architecture test enforces that no
//! other module names the SDK.

mod controls;
pub mod intake;
mod permissions;
mod request;
pub mod runner;
pub mod subagents;

pub use request::{
    ClientRequest, ClientResponse, HistoryPage, Opened, RequestId, ResponseData, SessionOp,
};
pub use subagents::{MessageOutcome, MessageRoute, SubagentRequest, SubagentResponse};
