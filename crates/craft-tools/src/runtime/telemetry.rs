//! Tool metrics (PRD 04 section 6.3 / PRD 22.2). Labels are tool names from
//! the registry only, never model-supplied text, so cardinality is bounded.
//! Metrics are optional and never affect results.

use craft_application::ports::{ToolOutcome, ToolOutcomeStatus};
use craft_domain::entities::ToolExecution;
use craft_observability::metric_catalog as m;

use super::ToolRuntime;

impl ToolRuntime {
    /// Count an invocation that never produced a record (unknown tool).
    pub(crate) fn count(&self, tool: &str, _what: &str) {
        if let Some(reg) = &self.metrics
            && let Ok(c) = reg.counter(&m::TOOL_INVOCATIONS_TOTAL, &[tool])
        {
            c.inc();
        }
    }

    /// Record the end of a call.
    pub(crate) fn record_terminal_metrics(&self, rec: &ToolExecution, outcome: &ToolOutcome) {
        let Some(reg) = &self.metrics else { return };
        let tool = rec.tool_id.as_str();
        if let Ok(c) = reg.counter(&m::TOOL_INVOCATIONS_TOTAL, &[tool]) {
            c.inc();
        }
        if outcome.duration_ms > 0
            && let Ok(h) = reg.histogram(&m::TOOL_EXECUTION_DURATION_SECONDS, &[tool])
        {
            #[allow(clippy::cast_precision_loss)]
            h.observe(outcome.duration_ms as f64 / 1000.0);
        }
        match outcome.status {
            ToolOutcomeStatus::Failed | ToolOutcomeStatus::TimedOut => {
                if let Ok(c) = reg.counter(&m::TOOL_FAILURES_TOTAL, &[tool]) {
                    c.inc();
                }
            }
            ToolOutcomeStatus::Denied => {
                if let Ok(c) = reg.counter(&m::PERMISSION_DENIALS_TOTAL, &[tool]) {
                    c.inc();
                }
            }
            ToolOutcomeStatus::Succeeded | ToolOutcomeStatus::Cancelled => {}
        }
    }
}
