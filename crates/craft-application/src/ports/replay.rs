//! Replay and debugging seams (PRD 04 §11, §12, §14).
//!
//! * [`ReplayRuntime`]: what the execution plane can replay. The control plane
//!   (`ReplayService`) creates the replay session, execution and turn and hands
//!   the turn to the normal scheduler; the worker's turn runner recognises the
//!   replay execution and runs the agent loop with recorded providers/tools.
//!   If no such runner is installed, executing modes must be refused, because
//!   the ordinary runner would call live providers and tools. That is what
//!   this port answers: a composition that installs the replay-aware runner
//!   also installs a `ReplayRuntime` that says so.
//! * [`PayloadSanitizer`]: redaction applied to everything a diagnostic
//!   export writes. The daemon wires the shared secret redactor; the built-in
//!   [`KeyNameSanitizer`] removes values of sensitive-looking keys.

use std::fmt;

use async_trait::async_trait;
use craft_domain::entities::{
    Execution, Item, ProviderInvocation, ReplayManifest, ReplayMode, ToolExecution,
};
use craft_domain::ids::{ExecutionId, ToolExecutionId};
use serde_json::Value;

use super::error::PortResult;

/// Which replay modes the execution plane can run.
pub trait ReplayRuntime: Send + Sync + fmt::Debug {
    /// Whether the worker path runs `mode` with the protections the mode
    /// promises (recorded provider, recorded tool results, policy-gated tool
    /// re-execution). Modes that execute nothing (`Inspection`,
    /// `Comparative`) never reach the runtime.
    fn supports(&self, mode: ReplayMode) -> bool;
}

/// The default: nothing can be executed (only inspection and comparison).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoReplayRuntime;

impl ReplayRuntime for NoReplayRuntime {
    fn supports(&self, _mode: ReplayMode) -> bool {
        false
    }
}

/// Everything the execution plane needs to run one replay execution: the
/// manifest, the conversation prefix the replay starts from and the recorded
/// records of the source execution (provider attempts, tool invocations and
/// transcript items). Read-only; produced by the control plane. Serializable:
/// a worker process receives it over the worker channel.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ReplayPlan {
    /// The replay.
    pub manifest: ReplayManifest,
    /// The replayed (source) execution.
    pub source_execution: Execution,
    /// Source items **before** the replayed turn, ordinal order: the
    /// conversation the replay continues.
    pub prefix: Vec<Item>,
    /// Items of the replayed turn(s), ordinal order (recorded responses and
    /// tool results are reconstructed from them when payloads were not
    /// captured).
    pub source_items: Vec<Item>,
    /// Provider attempts of the source execution, start order.
    pub source_invocations: Vec<ProviderInvocation>,
    /// Tool invocations of the source execution, request order.
    pub source_tools: Vec<ToolExecution>,
}

/// The control plane's read side for replay executions, consumed by the
/// replay-aware turn runner (it never reads repositories itself).
#[async_trait]
pub trait ReplayRecords: Send + Sync + fmt::Debug {
    /// The plan of the replay that owns `execution`; `None` when `execution`
    /// is not a replay execution (the runner then runs the turn normally).
    async fn plan_for_execution(&self, execution: &ExecutionId) -> PortResult<Option<ReplayPlan>>;

    /// A tool invocation record of a replay execution (approval-gated
    /// re-execution reads its gate record on resume). `None` when absent.
    async fn tool_execution(&self, id: &ToolExecutionId) -> PortResult<Option<ToolExecution>>;
}

/// Redaction for exported diagnostic data.
pub trait PayloadSanitizer: Send + Sync + fmt::Debug {
    /// Redact a value. Returns the redacted copy and the number of values
    /// that were replaced.
    fn sanitize_value(&self, value: &Value) -> (Value, u64);

    /// Redact free text. Returns the redacted text and the number of
    /// replacements.
    fn sanitize_text(&self, text: &str) -> (String, u64) {
        match self.sanitize_value(&Value::String(text.to_owned())) {
            (Value::String(s), n) => (s, n),
            (_, n) => (String::new(), n.max(1)),
        }
    }
}

/// Marker written in place of a redacted value.
pub const REDACTED_MARKER: &str = "[REDACTED]";

/// Built-in sanitizer: replaces the value of every object key that looks
/// like a credential (`api_key`, `authorization`, `token`, `secret`,
/// `password`, `cookie`, `private_key`, ...). It does not scan free text;
/// production composes a pattern-based redactor on top.
#[derive(Debug, Clone, Copy, Default)]
pub struct KeyNameSanitizer;

/// Whether an object key names a credential-like value.
#[must_use]
pub fn is_sensitive_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase().replace('-', "_");
    // Whole names or `_`-separated suffixes, so `access_token` and
    // `client_secret` match while `input_tokens` and `token_count` do not.
    const NAMES: &[&str] = &[
        "api_key",
        "apikey",
        "authorization",
        "proxy_authorization",
        "token",
        "secret",
        "password",
        "passwd",
        "cookie",
        "set_cookie",
        "private_key",
        "credential",
        "credentials",
    ];
    NAMES
        .iter()
        .any(|n| k == *n || k.ends_with(&format!("_{n}")))
}

fn scrub(value: &Value, count: &mut u64) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    if is_sensitive_key(k) && !v.is_null() {
                        *count += 1;
                        (k.clone(), Value::String(REDACTED_MARKER.to_owned()))
                    } else {
                        (k.clone(), scrub(v, count))
                    }
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(|v| scrub(v, count)).collect()),
        other => other.clone(),
    }
}

impl PayloadSanitizer for KeyNameSanitizer {
    fn sanitize_value(&self, value: &Value) -> (Value, u64) {
        let mut n = 0;
        let out = scrub(value, &mut n);
        (out, n)
    }

    fn sanitize_text(&self, text: &str) -> (String, u64) {
        (text.to_owned(), 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn key_name_sanitizer_redacts_credential_keys_only() {
        let (v, n) = KeyNameSanitizer.sanitize_value(&json!({
            "model": "m",
            "headers": {"Authorization": "Bearer abc", "x-api-key": "k"},
            "nested": [{"client_secret": "s", "count": 3}],
            "token_count": 7
        }));
        assert_eq!(v["model"], "m");
        assert_eq!(v["headers"]["Authorization"], REDACTED_MARKER);
        assert_eq!(v["headers"]["x-api-key"], REDACTED_MARKER);
        assert_eq!(v["nested"][0]["client_secret"], REDACTED_MARKER);
        assert_eq!(v["nested"][0]["count"], 3);
        assert_eq!(v["token_count"], 7);
        assert_eq!(n, 3);
        assert!(!NoReplayRuntime.supports(ReplayMode::DeterministicSimulation));
    }
}
