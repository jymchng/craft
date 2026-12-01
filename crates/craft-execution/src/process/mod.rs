//! Managed long-running processes: dev servers, watchers, anything that
//! outlives a single tool call.
//!
//! * [`ProcessManager`] owns the processes and their supervisors.
//! * [`LogBuffer`] is the bounded per-process output ring.
//! * [`ProcessEvent`] / [`ProcessEventSink`] hand lifecycle and output events
//!   to the application layer, which persists them (the execution plane does
//!   not own durable state).

mod event;
mod log;
mod manager;

pub use event::{
    ChannelProcessEventSink, MemoryProcessEventSink, NullProcessEventSink, ProcessEvent,
    ProcessEventSink,
};
pub use log::{LineAssembler, LogBuffer, LogChunk, LogSlice};
pub use manager::{
    ManagerConfig, OnShutdown, ProcessManager, Reconciled, ShutdownReport, StartRequest,
};
