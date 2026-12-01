//! The execution-plane side of supervision: the fenced gateway and the
//! in-process worker host (PRD 01 §7.2, ADR 0004).
//!
//! * [`StoreGateway`] -- the production [`WorkerGateway`](craft_application::ports::WorkerGateway)
//!   over the application ports. Every write is fenced. Ephemeral stream
//!   events are routed to an `EphemeralSink` instead of the event store
//!   ([`EphemeralRouting`], ADR 0015).
//! * [`WorkerHost`] -- registers a worker, heartbeats, runs one supervised task
//!   per turn and maps `TurnEnd` onto durable transitions through the gateway
//!   only.
//! * [`WorkerEndpoint`] / [`HostEvent`] -- the transport-agnostic interface
//!   between the supervisor and a worker; the future out-of-process worker
//!   implements the same interface over the protocol.
//! * [`fenced`] / [`is_fenced`] -- the typed "stop, you lost the lease" error.

mod directory;
mod endpoint;
mod envelope;
mod ephemeral;
mod fenced;
mod gateway;
mod host;
pub mod remote;

pub use directory::{StoreWorkerDirectory, WorkerDirectory, WorkerSpec};
pub use endpoint::{
    AssignError, CancelMode, DeliverError, HostEvent, HostShutdownReport, Settlement, StopResult,
    TurnReport, WorkerEndpoint, is_lease_lost,
};
pub use envelope::EventFactory;
pub use ephemeral::{EphemeralRouteStats, EphemeralRouting};
pub use fenced::{FENCED_ENTITY, fenced, is_fenced};
pub use gateway::{GatewayConfig, StoreGateway};
pub use host::{HostConfig, HostDeps, REQUIRES_INTERVENTION_CODE, RUNNER_PANIC_CODE, WorkerHost};
