//! Structured-field conventions (PRD 22.1) and span builders.
//!
//! Every log line and span that concerns a session, turn, runtime or worker
//! should carry the same field names so logs can be joined across components.

use tracing::Span;

/// Field: logical component emitting the record (`runtime`, `server`, ...).
pub const COMPONENT: &str = "component";
/// Field: session identifier.
pub const SESSION_ID: &str = "session_id";
/// Field: turn identifier.
pub const TURN_ID: &str = "turn_id";
/// Field: runtime identifier.
pub const RUNTIME_ID: &str = "runtime_id";
/// Field: worker identifier.
pub const WORKER_ID: &str = "worker_id";
/// Field: correlation identifier tying a client command to its effects.
pub const CORRELATION_ID: &str = "correlation_id";
/// Field: operation name (`submit_turn`, `lease_renew`, ...).
pub const OPERATION: &str = "operation";

/// All conventional fields, in documentation order.
pub const CONVENTIONAL_FIELDS: [&str; 7] = [
    COMPONENT,
    SESSION_ID,
    TURN_ID,
    RUNTIME_ID,
    WORKER_ID,
    CORRELATION_ID,
    OPERATION,
];

/// Context attached to a span so every event inside inherits the fields.
///
/// Identifiers are carried as strings so this crate does not depend on the
/// domain model. Unset fields are simply absent from the output.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogContext {
    /// Component name.
    pub component: Option<String>,
    /// Session id.
    pub session_id: Option<String>,
    /// Turn id.
    pub turn_id: Option<String>,
    /// Runtime id.
    pub runtime_id: Option<String>,
    /// Worker id.
    pub worker_id: Option<String>,
    /// Correlation id.
    pub correlation_id: Option<String>,
    /// Operation name.
    pub operation: Option<String>,
}

/// Builds an `INFO` span with a static `name` and the conventional fields
/// from a [`LogContext`].
///
/// ```
/// use craft_observability::{craft_span, LogContext};
/// let ctx = LogContext::for_component("runtime").session("s-1").operation("submit_turn");
/// let span = craft_span!("submit_turn", ctx);
/// let _guard = span.enter();
/// ```
#[macro_export]
macro_rules! craft_span {
    ($name:literal, $ctx:expr) => {{
        let ctx: &$crate::LogContext = &$ctx;
        ::tracing::info_span!(
            $name,
            component = ctx.component.as_deref(),
            session_id = ctx.session_id.as_deref(),
            turn_id = ctx.turn_id.as_deref(),
            runtime_id = ctx.runtime_id.as_deref(),
            worker_id = ctx.worker_id.as_deref(),
            correlation_id = ctx.correlation_id.as_deref(),
            operation = ctx.operation.as_deref(),
        )
    }};
}

impl LogContext {
    /// A context for `component`.
    pub fn for_component(component: impl Into<String>) -> Self {
        Self {
            component: Some(component.into()),
            ..Self::default()
        }
    }

    /// Sets the session id.
    #[must_use]
    pub fn session(mut self, id: impl ToString) -> Self {
        self.session_id = Some(id.to_string());
        self
    }
    /// Sets the turn id.
    #[must_use]
    pub fn turn(mut self, id: impl ToString) -> Self {
        self.turn_id = Some(id.to_string());
        self
    }
    /// Sets the runtime id.
    #[must_use]
    pub fn runtime(mut self, id: impl ToString) -> Self {
        self.runtime_id = Some(id.to_string());
        self
    }
    /// Sets the worker id.
    #[must_use]
    pub fn worker(mut self, id: impl ToString) -> Self {
        self.worker_id = Some(id.to_string());
        self
    }
    /// Sets the correlation id.
    #[must_use]
    pub fn correlation(mut self, id: impl ToString) -> Self {
        self.correlation_id = Some(id.to_string());
        self
    }
    /// Sets the operation.
    #[must_use]
    pub fn operation(mut self, op: impl Into<String>) -> Self {
        self.operation = Some(op.into());
        self
    }

    /// Builds an `INFO` span named `craft` carrying the conventional fields.
    /// Use [`craft_span!`] when a specific span name is wanted.
    pub fn span(&self) -> Span {
        craft_span!("craft", self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_sets_fields() {
        let c = LogContext::for_component("runtime")
            .session("s")
            .turn(7)
            .runtime("r")
            .worker("w")
            .correlation("c")
            .operation("op");
        assert_eq!(c.component.as_deref(), Some("runtime"));
        assert_eq!(c.turn_id.as_deref(), Some("7"));
        assert_eq!(c.operation.as_deref(), Some("op"));
    }
}
