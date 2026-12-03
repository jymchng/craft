//! Managed long-running processes: dev servers, watchers, anything that
//! outlives a single tool call.
//!
//! * [`ProcessManager`] owns the processes and their supervisors.
//! * [`LogBuffer`] is the bounded per-process output ring.
//! * [`LogFileWriter`] / [`read_log`] are the durable per-process output log
//!   (when [`ManagerConfig::spill_dir`] is set): framed JSON-lines segments
//!   under `<spill_dir>/<process-id>/`, bounded to about
//!   [`ManagerConfig::spill_max_bytes`] by a two-segment ring, readable by
//!   byte offset after the manager forgot the process or the daemon
//!   restarted. Retention is the daemon's job: it calls [`sweep_logs`] at
//!   startup. See [`log_file`](self::log_file) for the format and bounds.
//! * [`ProcessEvent`] / [`ProcessEventSink`] hand lifecycle and output events
//!   to the application layer, which persists them (the execution plane does
//!   not own durable state).

mod event;
mod log;
pub mod log_file;
mod manager;

pub use event::{
    ChannelProcessEventSink, MemoryProcessEventSink, NullProcessEventSink, ProcessEvent,
    ProcessEventSink,
};
pub use log::{LineAssembler, LogBuffer, LogChunk, LogSlice};
pub use log_file::{
    LogFileWriter, LogRead, process_log_dir, read_log, remove_log, sweep_logs, tail_log,
};
pub use manager::{
    ManagerConfig, OnShutdown, ProcessManager, Reconciled, ShutdownReport, StartRequest,
};
