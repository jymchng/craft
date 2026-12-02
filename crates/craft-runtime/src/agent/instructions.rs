//! On-demand instruction activation inside the loop (WP12 T2).
//!
//! A successful tool call reports the workspace files it touched
//! ([`ToolOutcome::touched_paths`](craft_application::ports::ToolOutcome)).
//! After the batch's results are in the transcript, the loop asks the
//! context engine's activator which nested instruction files and
//! path-scoped rules that makes active, and records them **durably**
//! through the fenced gateway together with one `instructions.loaded` event
//! per file. The next request (and every later one, also after compaction,
//! restart and resume) includes them, because the instruction contributor
//! reads the session's activations back on every build.
//!
//! Activation never fails a turn: a gateway without an activation store
//! (`unsupported`) or a transient store error is logged and the files are
//! simply not activated; only a fence (a stale runtime) stops the turn.

use craft_application::ports::InstructionActivation;
use serde_json::json;

use super::stop::{Flow, Stop};
use super::turn::TurnRun;

/// One file a tool call touched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Touched {
    /// Workspace-relative path.
    pub(crate) path: String,
    /// Tool that touched it.
    pub(crate) tool: String,
    /// Ordinal of the tool result item.
    pub(crate) ordinal: u64,
}

/// Event type of an on-demand activation.
pub(crate) const INSTRUCTIONS_LOADED: &str = "instructions.loaded";

impl TurnRun<'_> {
    /// Activate the instruction files the last tool batch made relevant.
    pub(crate) async fn activate_instructions(&mut self) -> Flow<()> {
        let touched = std::mem::take(&mut self.touched);
        if touched.is_empty() {
            return Ok(());
        }
        let paths: Vec<String> = touched.iter().map(|t| t.path.clone()).collect();
        let ctx = self.contribution_context();
        let found = self.r.context.activate_instructions(&ctx, &paths).await;
        if found.is_empty() {
            return Ok(());
        }
        let now = self.io.now();
        let mut records = Vec::with_capacity(found.len());
        let mut events = Vec::with_capacity(found.len());
        for a in found {
            let cause = touched.iter().find(|t| t.path == a.trigger);
            let record = InstructionActivation {
                session_id: self.io.session_id,
                path: a.path,
                kind: a.kind,
                sha256: a.sha256,
                trigger: a.trigger,
                tool_name: cause.map(|t| t.tool.clone()),
                turn_id: Some(self.io.turn_id),
                activated_at_item: cause.map(|t| t.ordinal),
                activated_at: now,
            };
            events.push(self.io.custom_event(
                INSTRUCTIONS_LOADED,
                json!({
                    "path": record.path,
                    "kind": record.kind.as_str(),
                    "trigger": record.trigger,
                    "tool_name": record.tool_name,
                    "sha256": record.sha256,
                    "activated_at_item": record.activated_at_item,
                }),
            )?);
            records.push(record);
        }
        match self
            .io
            .record_instruction_activations(records, events)
            .await
        {
            Ok(()) => Ok(()),
            Err(Stop::Fenced) => Err(Stop::Fenced),
            Err(e) => {
                tracing::warn!(error = ?e, "instruction activations not recorded");
                Ok(())
            }
        }
    }
}
