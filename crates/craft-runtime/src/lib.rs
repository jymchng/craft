//! Agent runtime (PRD 01 §7, §11, §14).
//!
//! The runtime lives in the **execution plane**: it never owns durable session
//! state. Everything it persists goes through the fenced
//! [`craft_application::ports::WorkerGateway`].
//!
//! Two halves meet at the [`seam`] module:
//!
//! * [`agent`] + [`context`] — the provider-agnostic, tool-agnostic agent loop
//!   (`TurnRunner` implementation) and the context engine.
//! * [`supervisor`] + [`worker`] — worker registration, leases/heartbeats,
//!   scheduling, runtime supervision and the in-process worker host that drives
//!   a `TurnRunner`.
#![warn(missing_docs)]

pub mod agent;
pub mod context;
pub mod seam;
pub mod spans;
pub mod supervisor;
pub mod worker;
