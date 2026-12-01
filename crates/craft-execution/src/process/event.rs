//! Process lifecycle events and the sink they are delivered to.
//!
//! The execution plane does not own durable state (ADR 0004). The manager
//! therefore emits [`ProcessEvent`]s to a [`ProcessEventSink`]; the
//! application layer persists them through the fenced gateway and turns them
//! into `process.*` protocol events.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use craft_domain::entities::ProcessRecord;
use craft_domain::ids::ProcessId;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::executor::StreamKind;

/// Something that happened to a managed process.
///
/// Lifecycle events carry a full [`ProcessRecord`] snapshot (status, pid,
/// timestamps, exit information) so a consumer can persist the record from the
/// event alone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProcessEvent {
    /// The process was spawned (`Running`).
    Started {
        /// Record snapshot.
        record: ProcessRecord,
    },
    /// Output arrived. `text` is redacted. Offsets are contiguous per process.
    Output {
        /// Process.
        process_id: ProcessId,
        /// Offset of the first byte of `text`.
        offset: u64,
        /// Source stream.
        stream: StreamKind,
        /// Redacted text.
        text: String,
    },
    /// The process exited on its own (`Exited`).
    Exited {
        /// Record snapshot.
        record: ProcessRecord,
    },
    /// The process ended after a stop request or by an external signal
    /// (`Terminated`).
    Terminated {
        /// Record snapshot.
        record: ProcessRecord,
    },
    /// The process could not be started or supervised (`Failed`), or the
    /// supervisor lost track of it (`Lost`, for example after a restart).
    Failed {
        /// Record snapshot.
        record: ProcessRecord,
        /// Human-readable reason (redacted).
        reason: String,
    },
}

impl ProcessEvent {
    /// The process this event concerns.
    #[must_use]
    pub fn process_id(&self) -> ProcessId {
        match self {
            Self::Output { process_id, .. } => *process_id,
            Self::Started { record }
            | Self::Exited { record }
            | Self::Terminated { record }
            | Self::Failed { record, .. } => record.id,
        }
    }

    /// Whether this is a lifecycle event (not output).
    #[must_use]
    pub const fn is_lifecycle(&self) -> bool {
        !matches!(self, Self::Output { .. })
    }
}

/// Receives process events. Must not block: it is called from supervisor
/// tasks. Implementations that forward events should drop and count on
/// overflow instead of blocking.
pub trait ProcessEventSink: Send + Sync + std::fmt::Debug {
    /// Deliver `event`.
    fn emit(&self, event: ProcessEvent);
}

/// Discards events.
#[derive(Debug, Clone, Copy, Default)]
pub struct NullProcessEventSink;

impl ProcessEventSink for NullProcessEventSink {
    fn emit(&self, _event: ProcessEvent) {}
}

/// Forwards events over a bounded channel (`try_send`; overflow is dropped and
/// counted, separately for output and lifecycle events so the application can
/// alarm on lost lifecycle events).
#[derive(Debug, Clone)]
pub struct ChannelProcessEventSink {
    tx: mpsc::Sender<ProcessEvent>,
    dropped_output: Arc<AtomicU64>,
    dropped_lifecycle: Arc<AtomicU64>,
}

impl ChannelProcessEventSink {
    /// Create a sink and its receiver (`capacity` clamped to at least 1).
    #[must_use]
    pub fn new(capacity: usize) -> (Self, mpsc::Receiver<ProcessEvent>) {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        (
            Self {
                tx,
                dropped_output: Arc::new(AtomicU64::new(0)),
                dropped_lifecycle: Arc::new(AtomicU64::new(0)),
            },
            rx,
        )
    }

    /// Output events dropped on overflow.
    #[must_use]
    pub fn dropped_output(&self) -> u64 {
        self.dropped_output.load(Ordering::Relaxed)
    }

    /// Lifecycle events dropped on overflow (should stay 0).
    #[must_use]
    pub fn dropped_lifecycle(&self) -> u64 {
        self.dropped_lifecycle.load(Ordering::Relaxed)
    }
}

impl ProcessEventSink for ChannelProcessEventSink {
    fn emit(&self, event: ProcessEvent) {
        let lifecycle = event.is_lifecycle();
        if self.tx.try_send(event).is_err() {
            let counter = if lifecycle {
                &self.dropped_lifecycle
            } else {
                &self.dropped_output
            };
            counter.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Retains events in memory (bounded; oldest dropped). For tests and
/// diagnostics.
#[derive(Debug)]
pub struct MemoryProcessEventSink {
    capacity: usize,
    events: Mutex<VecDeque<ProcessEvent>>,
}

impl MemoryProcessEventSink {
    /// Create a sink retaining at most `capacity` events.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            events: Mutex::new(VecDeque::new()),
        }
    }

    /// Snapshot of retained events, oldest first.
    #[must_use]
    pub fn events(&self) -> Vec<ProcessEvent> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }

    /// Lifecycle events only.
    #[must_use]
    pub fn lifecycle(&self) -> Vec<ProcessEvent> {
        self.events()
            .into_iter()
            .filter(ProcessEvent::is_lifecycle)
            .collect()
    }
}

impl ProcessEventSink for MemoryProcessEventSink {
    fn emit(&self, event: ProcessEvent) {
        let mut guard = self.events.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.len() >= self.capacity {
            guard.pop_front();
        }
        guard.push_back(event);
    }
}
