//! Live output of long-running tools: coalesced, redacted
//! `tool.execution.output` events.
//!
//! These events are `EphemeralStream`: delivered live only, never written to
//! the event log (ADR 0015). The publisher hands them to the live sink, and
//! the caller's fencing token goes with them so a superseded worker cannot
//! stream into a session it no longer owns. This module still never emits
//! one event per chunk: output is buffered per stream and flushed by size or
//! interval, with a hard cap on events per call. The authoritative result is
//! always the final [`ToolOutcome`](craft_application::ports::ToolOutcome).

use craft_application::ports::{AppendOptions, ToolInvocationContext};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{OutputStream, ToolExecutionOutputPayload};
use craft_domain::ids::ToolExecutionId;
use craft_execution::{OutputChunk, StreamKind};

use super::ToolRuntime;
use super::outcome::truncate_utf8;

/// Largest text of one output event.
const MAX_EVENT_TEXT: usize = 64 * 1024;

pub(crate) struct OutputPublisher<'a> {
    rt: &'a ToolRuntime,
    ctx: &'a ToolInvocationContext,
    id: ToolExecutionId,
    enabled: bool,
    stdout: String,
    stderr: String,
    index: u64,
    dropped_bytes: u64,
}

impl<'a> OutputPublisher<'a> {
    pub(crate) fn new(
        rt: &'a ToolRuntime,
        ctx: &'a ToolInvocationContext,
        id: ToolExecutionId,
        enabled: bool,
    ) -> Self {
        Self {
            rt,
            ctx,
            id,
            enabled: enabled && rt.events.is_some(),
            stdout: String::new(),
            stderr: String::new(),
            index: 0,
            dropped_bytes: 0,
        }
    }

    pub(crate) fn push(&mut self, chunk: &OutputChunk) {
        if !self.enabled {
            return;
        }
        let text = String::from_utf8_lossy(&chunk.data);
        match chunk.stream {
            StreamKind::Stdout => self.stdout.push_str(&text),
            StreamKind::Stderr => self.stderr.push_str(&text),
        }
    }

    pub(crate) fn buffered(&self) -> usize {
        self.stdout.len() + self.stderr.len()
    }

    pub(crate) fn should_flush(&self) -> bool {
        self.buffered() >= self.rt.config.output_flush_bytes
    }

    /// Publish what is buffered. Failures are logged and dropped: live output
    /// is best effort and never decides the call's result.
    pub(crate) async fn flush(&mut self) {
        if !self.enabled || self.buffered() == 0 {
            return;
        }
        for (stream, text) in [
            (OutputStream::Stdout, std::mem::take(&mut self.stdout)),
            (OutputStream::Stderr, std::mem::take(&mut self.stderr)),
        ] {
            if text.is_empty() {
                continue;
            }
            if self.index >= self.rt.config.max_output_events {
                self.dropped_bytes += text.len() as u64;
                continue;
            }
            let redacted = self.rt.redactor.redact_str(&text);
            let bounded = truncate_utf8(&redacted, MAX_EVENT_TEXT).to_owned();
            self.index += 1;
            let payload = EventPayload::ToolExecutionOutput(ToolExecutionOutputPayload {
                tool_execution_id: self.id,
                stream,
                chunk_index: self.index,
                text: bounded,
            });
            let (Some(publisher), Ok(event)) = (&self.rt.events, self.rt.event(self.ctx, payload))
            else {
                continue;
            };
            if let Err(e) = publisher
                .publish(
                    &self.ctx.session_id,
                    vec![event],
                    AppendOptions {
                        fencing: self.ctx.principal.fencing,
                        ..AppendOptions::default()
                    },
                )
                .await
            {
                tracing::debug!(error = %e, "dropping live tool output chunk");
            }
        }
    }

    pub(crate) fn dropped_bytes(&self) -> u64 {
        self.dropped_bytes
    }
}
