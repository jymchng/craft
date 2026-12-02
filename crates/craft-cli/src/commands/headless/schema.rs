//! The stable output schema of `craft -p` (`--output-format json` and
//! `stream-json`), documented in `docs/getting-started/headless.md`.
//!
//! These types are the CLI's own contract. They are built from protocol DTOs
//! and events but never expose them directly: a field here changes only by
//! addition, and [`SCHEMA_VERSION`] is bumped if a meaning ever changes.
//! The shapes follow Claude Code's print mode where the concepts match
//! (`type` / `subtype`, `result`, `is_error`, `num_turns`, `usage`).

use serde::Serialize;
use serde_json::Value;

/// Version of the `craft -p` output schema.
pub const SCHEMA_VERSION: u32 = 1;

/// One line of `--output-format stream-json`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamLine {
    /// Run-level information (init, status, connection).
    System(SystemLine),
    /// The user message that started a turn.
    User(UserLine),
    /// A final assistant message.
    Assistant(AssistantLine),
    /// The model called a tool.
    ToolUse(ToolUseLine),
    /// A tool returned.
    ToolResult(ToolResultLine),
    /// An approval request and its decision.
    Permission(PermissionLine),
    /// A partial text fragment (`--include-partial-messages` only).
    StreamEvent(StreamEventLine),
    /// The end of a turn; identical to the `--output-format json` object.
    Result(ResultLine),
}

/// `type: "system"` lines.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
pub enum SystemLine {
    /// First line of a run: the session the turns go to.
    Init {
        /// Output schema version ([`SCHEMA_VERSION`]).
        schema_version: u32,
        /// `craft` version.
        craft_version: String,
        /// Session id (`ses_...`).
        session_id: String,
        /// True for `--continue` / `--resume`.
        resumed: bool,
        /// Workspace id, when the session has one.
        #[serde(skip_serializing_if = "Option::is_none")]
        workspace_id: Option<String>,
        /// Project id, when the session has one.
        #[serde(skip_serializing_if = "Option::is_none")]
        project_id: Option<String>,
        /// Working directory of the workspace (as the daemon sees it).
        #[serde(skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        /// Configured model (absent: the daemon's default).
        #[serde(skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// Configured provider (absent: the daemon's default).
        #[serde(skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
        /// How approval requests are answered (`--permission-mode`).
        permission_mode: String,
        /// Tools approved without asking (`--allowedTools`, craft ids).
        allowed_tools: Vec<String>,
    },
    /// The turn changed state (`queued`, `running`, `waiting_for_approval`, ...).
    Status {
        /// Session id.
        session_id: String,
        /// Turn id.
        turn_id: String,
        /// The new turn status (protocol `TurnStatus` name).
        status: String,
        /// Durable event sequence this line was derived from.
        event_sequence: u64,
    },
    /// The connection to the daemon dropped, came back or was resynced.
    Connection {
        /// Session id.
        session_id: String,
        /// `reconnecting`, `reconnected` or `resynced`.
        state: String,
        /// Human-readable detail.
        detail: String,
    },
}

/// `type: "user"`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UserLine {
    /// Session id.
    pub session_id: String,
    /// Turn id.
    pub turn_id: String,
    /// The user-message item (`itm_...`).
    pub item_id: String,
    /// The message text.
    pub text: String,
}

/// `type: "assistant"`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AssistantLine {
    /// Session id.
    pub session_id: String,
    /// Turn id.
    pub turn_id: String,
    /// The assistant-message item.
    pub item_id: String,
    /// Final text of the message.
    pub text: String,
    /// Model that produced it, when reported.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Durable event sequence this line was derived from.
    pub event_sequence: u64,
}

/// `type: "tool_use"`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolUseLine {
    /// Session id.
    pub session_id: String,
    /// Turn id.
    pub turn_id: String,
    /// The tool-call item.
    pub item_id: String,
    /// Provider-assigned call id (matches `tool_result.tool_call_id`).
    pub tool_call_id: String,
    /// Tool id (`fs_read`, `shell_run`, ...).
    pub tool_name: String,
    /// Arguments as the model sent them (untrusted model output).
    pub input: Value,
    /// Durable event sequence this line was derived from.
    pub event_sequence: u64,
}

/// `type: "tool_result"`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolResultLine {
    /// Session id.
    pub session_id: String,
    /// Turn id.
    pub turn_id: String,
    /// The tool-result item.
    pub item_id: String,
    /// The call this answers.
    pub tool_call_id: String,
    /// Whether the tool reported failure.
    pub is_error: bool,
    /// Redacted, possibly truncated output (untrusted tool output).
    pub output: String,
    /// True when `output` was truncated.
    pub truncated: bool,
    /// Durable event sequence this line was derived from.
    pub event_sequence: u64,
}

/// `type: "permission"`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PermissionLine {
    /// `requested`, `approved`, `rejected` or `expired`.
    pub subtype: String,
    /// Session id.
    pub session_id: String,
    /// Turn id.
    pub turn_id: String,
    /// Approval id (`apr_...`).
    pub approval_id: String,
    /// What the agent wants to do.
    pub action: String,
    /// Risk level (`low`, `medium`, `high`, `critical`).
    pub risk_level: String,
    /// Permission categories requested (`shell_execution`, ...).
    pub permissions: Vec<String>,
    /// The tool asking, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// Who decided, for decisions: `craft -p` when this run decided.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    /// Why, for decisions this run made.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Durable event sequence this line was derived from.
    pub event_sequence: u64,
}

/// `type: "stream_event"` (live only, never replayed).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StreamEventLine {
    /// `text_delta`.
    pub event: String,
    /// Session id.
    pub session_id: String,
    /// Turn id.
    pub turn_id: String,
    /// The item being streamed.
    pub item_id: String,
    /// Byte offset of `text` in the accumulated text.
    pub offset: u64,
    /// The fragment.
    pub text: String,
}

/// Token accounting of a turn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Usage {
    /// Prompt tokens.
    pub input_tokens: u64,
    /// Completion tokens.
    pub output_tokens: u64,
    /// Tokens served from a provider cache, when reported.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u64>,
    /// Reasoning tokens, when reported.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
}

/// Monetary cost of a turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Cost {
    /// ISO 4217 code.
    pub currency: String,
    /// Millionths of the currency unit.
    pub micros: u64,
}

/// An approval this run rejected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PermissionDenial {
    /// Approval id.
    pub approval_id: String,
    /// The tool, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// What was asked.
    pub action: String,
}

/// Failure details of a result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResultError {
    /// Server error kind for a failed turn, or the CLI's exit-code name.
    pub kind: String,
    /// Human-readable message.
    pub message: String,
}

/// The `type: "result"` object: the whole `--output-format json` output and
/// the last line of each turn in `stream-json`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResultLine {
    /// `success`, `error_during_execution`, `error_max_turns`,
    /// `error_approval_required` or `interrupted`.
    pub subtype: String,
    /// False only for `success`.
    pub is_error: bool,
    /// Output schema version ([`SCHEMA_VERSION`]).
    pub schema_version: u32,
    /// Session id (pass it to `--resume`).
    pub session_id: String,
    /// Turn id.
    pub turn_id: String,
    /// Final turn status (protocol `TurnStatus` name).
    pub status: String,
    /// Text of the last assistant message of the turn (may be empty).
    pub result: String,
    /// Model round trips of the turn (completed provider invocations).
    pub num_turns: u32,
    /// Wall-clock time from starting the turn to its end, in milliseconds.
    pub duration_ms: u64,
    /// Token usage reported by the daemon.
    pub usage: Usage,
    /// Cost in US dollars when the daemon reports a USD cost.
    pub total_cost_usd: Option<f64>,
    /// Cost as reported (any currency), when known.
    pub cost: Option<Cost>,
    /// Approval requests this run rejected.
    pub permission_denials: Vec<PermissionDenial>,
    /// Why the run failed (absent on success).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ResultError>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Schema stability: every line type, serialized from fixed values,
    /// must keep exactly these keys and shapes. A failure here means the
    /// documented `craft -p` contract changed.
    #[test]
    fn stream_json_lines_are_stable() {
        let lines = vec![
            StreamLine::System(SystemLine::Init {
                schema_version: SCHEMA_VERSION,
                craft_version: "1.2.3".into(),
                session_id: "ses_1".into(),
                resumed: false,
                workspace_id: Some("wks_1".into()),
                project_id: Some("prj_1".into()),
                cwd: Some("/w".into()),
                model: Some("m".into()),
                provider: None,
                permission_mode: "default".into(),
                allowed_tools: vec!["fs_read".into()],
            }),
            StreamLine::System(SystemLine::Status {
                session_id: "ses_1".into(),
                turn_id: "trn_1".into(),
                status: "running".into(),
                event_sequence: 3,
            }),
            StreamLine::System(SystemLine::Connection {
                session_id: "ses_1".into(),
                state: "reconnecting".into(),
                detail: "eof".into(),
            }),
            StreamLine::User(UserLine {
                session_id: "ses_1".into(),
                turn_id: "trn_1".into(),
                item_id: "itm_1".into(),
                text: "hi".into(),
            }),
            StreamLine::Assistant(AssistantLine {
                session_id: "ses_1".into(),
                turn_id: "trn_1".into(),
                item_id: "itm_2".into(),
                text: "hello".into(),
                model: Some("m".into()),
                event_sequence: 5,
            }),
            StreamLine::ToolUse(ToolUseLine {
                session_id: "ses_1".into(),
                turn_id: "trn_1".into(),
                item_id: "itm_3".into(),
                tool_call_id: "call_1".into(),
                tool_name: "fs_read".into(),
                input: json!({"path": "a"}),
                event_sequence: 6,
            }),
            StreamLine::ToolResult(ToolResultLine {
                session_id: "ses_1".into(),
                turn_id: "trn_1".into(),
                item_id: "itm_4".into(),
                tool_call_id: "call_1".into(),
                is_error: false,
                output: "x".into(),
                truncated: false,
                event_sequence: 7,
            }),
            StreamLine::Permission(PermissionLine {
                subtype: "rejected".into(),
                session_id: "ses_1".into(),
                turn_id: "trn_1".into(),
                approval_id: "apr_1".into(),
                action: "run ls".into(),
                risk_level: "medium".into(),
                permissions: vec!["shell_execution".into()],
                tool_name: Some("shell_run".into()),
                decided_by: Some("craft -p".into()),
                reason: Some("why".into()),
                event_sequence: 8,
            }),
            StreamLine::StreamEvent(StreamEventLine {
                event: "text_delta".into(),
                session_id: "ses_1".into(),
                turn_id: "trn_1".into(),
                item_id: "itm_2".into(),
                offset: 0,
                text: "he".into(),
            }),
            StreamLine::Result(ResultLine {
                subtype: "success".into(),
                is_error: false,
                schema_version: SCHEMA_VERSION,
                session_id: "ses_1".into(),
                turn_id: "trn_1".into(),
                status: "completed".into(),
                result: "hello".into(),
                num_turns: 1,
                duration_ms: 10,
                usage: Usage {
                    input_tokens: 1,
                    output_tokens: 2,
                    cached_tokens: None,
                    reasoning_tokens: None,
                },
                total_cost_usd: Some(0.5),
                cost: Some(Cost {
                    currency: "USD".into(),
                    micros: 500_000,
                }),
                permission_denials: vec![PermissionDenial {
                    approval_id: "apr_1".into(),
                    tool_name: None,
                    action: "run ls".into(),
                }],
                error: None,
            }),
        ];
        let text: Vec<String> = lines
            .iter()
            .map(|l| serde_json::to_string(l).unwrap())
            .collect();
        let expected = [
            r#"{"type":"system","subtype":"init","schema_version":1,"craft_version":"1.2.3","session_id":"ses_1","resumed":false,"workspace_id":"wks_1","project_id":"prj_1","cwd":"/w","model":"m","permission_mode":"default","allowed_tools":["fs_read"]}"#,
            r#"{"type":"system","subtype":"status","session_id":"ses_1","turn_id":"trn_1","status":"running","event_sequence":3}"#,
            r#"{"type":"system","subtype":"connection","session_id":"ses_1","state":"reconnecting","detail":"eof"}"#,
            r#"{"type":"user","session_id":"ses_1","turn_id":"trn_1","item_id":"itm_1","text":"hi"}"#,
            r#"{"type":"assistant","session_id":"ses_1","turn_id":"trn_1","item_id":"itm_2","text":"hello","model":"m","event_sequence":5}"#,
            r#"{"type":"tool_use","session_id":"ses_1","turn_id":"trn_1","item_id":"itm_3","tool_call_id":"call_1","tool_name":"fs_read","input":{"path":"a"},"event_sequence":6}"#,
            r#"{"type":"tool_result","session_id":"ses_1","turn_id":"trn_1","item_id":"itm_4","tool_call_id":"call_1","is_error":false,"output":"x","truncated":false,"event_sequence":7}"#,
            r#"{"type":"permission","subtype":"rejected","session_id":"ses_1","turn_id":"trn_1","approval_id":"apr_1","action":"run ls","risk_level":"medium","permissions":["shell_execution"],"tool_name":"shell_run","decided_by":"craft -p","reason":"why","event_sequence":8}"#,
            r#"{"type":"stream_event","event":"text_delta","session_id":"ses_1","turn_id":"trn_1","item_id":"itm_2","offset":0,"text":"he"}"#,
            r#"{"type":"result","subtype":"success","is_error":false,"schema_version":1,"session_id":"ses_1","turn_id":"trn_1","status":"completed","result":"hello","num_turns":1,"duration_ms":10,"usage":{"input_tokens":1,"output_tokens":2},"total_cost_usd":0.5,"cost":{"currency":"USD","micros":500000},"permission_denials":[{"approval_id":"apr_1","action":"run ls"}]}"#,
        ];
        assert_eq!(text, expected);
    }
}
