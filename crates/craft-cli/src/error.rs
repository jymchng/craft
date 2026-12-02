//! CLI errors and the documented exit codes.
//!
//! Every failure becomes a [`CliError`]: an exit code, a message, the server's
//! structured error `kind` and correlation id when there is one, and an
//! actionable hint. Messages never contain credentials: SDK errors do not embed
//! them, and file paths (not contents) are the only thing reported about tokens.

use craft_client::{ClientError, SubscriptionError, TransportError};
use craft_protocol::error::{ErrorCode, ErrorKind};
use craft_protocol::jsonrpc::RpcError;

/// The hint printed whenever the daemon cannot be reached.
pub const DAEMON_START_HINT: &str = "start the daemon with: craft daemon start";

/// Process exit codes (stable; documented in `docs/api/cli-output.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExitCode {
    /// Success.
    Ok,
    /// Any failure without a more specific code.
    Generic,
    /// Invalid command line, or arguments the server rejected as invalid.
    Usage,
    /// The daemon is not running or the connection failed.
    Connection,
    /// Authentication or authorization failed.
    Auth,
    /// The addressed resource does not exist.
    NotFound,
    /// The request conflicts with the current state.
    Conflict,
    /// The daemon, transport or platform does not support the operation.
    Unsupported,
    /// A deadline elapsed.
    Timeout,
    /// A headless turn (`craft -p`) ended failed, cancelled or interrupted by
    /// someone else.
    TurnFailed,
    /// A headless turn needed an approval that nobody could give.
    ApprovalRequired,
    /// A headless turn reached `--max-turns`.
    MaxTurns,
    /// Interrupted by the user (Ctrl-C).
    Interrupted,
}

impl ExitCode {
    /// Every code, for documentation tests.
    pub const ALL: [ExitCode; 13] = [
        Self::Ok,
        Self::Generic,
        Self::Usage,
        Self::Connection,
        Self::Auth,
        Self::NotFound,
        Self::Conflict,
        Self::Unsupported,
        Self::Timeout,
        Self::TurnFailed,
        Self::ApprovalRequired,
        Self::MaxTurns,
        Self::Interrupted,
    ];

    /// The numeric process exit status.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Ok => 0,
            Self::Generic => 1,
            Self::Usage => 2,
            Self::Connection => 3,
            Self::Auth => 4,
            Self::NotFound => 5,
            Self::Conflict => 6,
            Self::Unsupported => 7,
            Self::Timeout => 8,
            Self::TurnFailed => 10,
            Self::ApprovalRequired => 11,
            Self::MaxTurns => 12,
            Self::Interrupted => 130,
        }
    }

    /// Stable machine name used in `--json` error output.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Generic => "error",
            Self::Usage => "usage",
            Self::Connection => "connection",
            Self::Auth => "auth",
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::Unsupported => "unsupported",
            Self::Timeout => "timeout",
            Self::TurnFailed => "turn_failed",
            Self::ApprovalRequired => "approval_required",
            Self::MaxTurns => "max_turns",
            Self::Interrupted => "interrupted",
        }
    }
}

impl From<ExitCode> for std::process::ExitCode {
    fn from(code: ExitCode) -> Self {
        std::process::ExitCode::from(code.code())
    }
}

/// A failed command.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct CliError {
    /// Exit code.
    pub code: ExitCode,
    /// What went wrong.
    pub message: String,
    /// The server's error taxonomy kind (`not_found`, `session_conflict`, ...).
    pub kind: Option<String>,
    /// Correlation id of the failed request, to find it in the daemon log.
    pub correlation_id: Option<String>,
    /// What the user can do about it.
    pub hint: Option<String>,
    /// The server's structured error details (`error.data.details`,
    /// `docs/api/errors.md`), for example the `near_duplicates` of a memory
    /// name clash. Never credentials: the server builds them for clients.
    /// Boxed to keep `CliError` small (it is the `Err` of every command).
    pub details: Option<Box<serde_json::Value>>,
}

impl CliError {
    /// A failure with `code` and `message`.
    pub fn new(code: ExitCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            kind: None,
            correlation_id: None,
            hint: None,
            details: None,
        }
    }

    /// A generic failure (exit 1).
    pub fn generic(message: impl Into<String>) -> Self {
        Self::new(ExitCode::Generic, message)
    }

    /// Invalid arguments (exit 2).
    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(ExitCode::Usage, message)
    }

    /// The daemon cannot be reached (exit 3), with the start hint.
    pub fn connection(message: impl Into<String>) -> Self {
        Self::new(ExitCode::Connection, message).with_hint(DAEMON_START_HINT)
    }

    /// Not supported (exit 7).
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(ExitCode::Unsupported, message)
    }

    /// Interrupted by the user (exit 130).
    pub fn interrupted() -> Self {
        Self::new(ExitCode::Interrupted, "interrupted")
    }

    /// Adds a hint.
    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// Wraps a local I/O failure on `path`.
    pub fn io(action: &str, path: &std::path::Path, error: &std::io::Error) -> Self {
        Self::generic(format!("cannot {action} {}: {error}", path.display()))
    }
}

/// Maps the server's error taxonomy to an exit code.
#[must_use]
pub fn exit_code_for_rpc(error: &RpcError) -> ExitCode {
    if error.code == ErrorCode::MethodNotFound {
        return ExitCode::Unsupported;
    }
    if error.code == ErrorCode::InvalidParams {
        return ExitCode::Usage;
    }
    match error.kind() {
        ErrorKind::Authentication
        | ErrorKind::Authorization
        | ErrorKind::RawPayloadAccessDenied => ExitCode::Auth,
        ErrorKind::NotFound | ErrorKind::ArtifactUnavailable => ExitCode::NotFound,
        ErrorKind::SessionConflict | ErrorKind::IdempotencyConflict => ExitCode::Conflict,
        ErrorKind::UnsupportedCapability | ErrorKind::UnsupportedProtocolVersion => {
            ExitCode::Unsupported
        }
        ErrorKind::Validation | ErrorKind::CursorInvalid | ErrorKind::CursorExpired => {
            ExitCode::Usage
        }
        ErrorKind::Unavailable => ExitCode::Connection,
        _ => ExitCode::Generic,
    }
}

fn kind_name(kind: ErrorKind) -> Option<String> {
    match serde_json::to_value(kind) {
        Ok(serde_json::Value::String(name)) => Some(name),
        _ => None,
    }
}

fn hint_for_rpc(error: &RpcError, code: ExitCode) -> Option<String> {
    if error.code == ErrorCode::MethodNotFound {
        return Some("this daemon does not implement the method; upgrade the daemon".into());
    }
    let hint = match error.kind() {
        ErrorKind::Authentication => {
            "check the token (--token-file or CRAFT_TOKEN); over the unix socket the daemon must \
             run as your user"
        }
        ErrorKind::Authorization => "the authenticated principal lacks permission for this action",
        ErrorKind::RawPayloadAccessDenied => {
            "raw payloads need an authorized principal; export without --include-raw"
        }
        ErrorKind::UnsupportedProtocolVersion => {
            "client and daemon share no protocol version; upgrade the older one (craft version)"
        }
        ErrorKind::UnsupportedCapability => {
            "this daemon does not offer the capability the command needs"
        }
        ErrorKind::SessionConflict => {
            "the session is busy or in another state; inspect it with: craft session inspect <id>"
        }
        ErrorKind::IdempotencyConflict => {
            "the idempotency key was already used with different arguments; use a new key"
        }
        ErrorKind::CursorInvalid | ErrorKind::CursorExpired => {
            "the cursor is no longer usable; repeat the command without --cursor"
        }
        ErrorKind::Unavailable => "the daemon is temporarily unavailable; retry shortly",
        ErrorKind::NotFound if code == ExitCode::NotFound => {
            "check the id; list commands print valid ids"
        }
        _ => return None,
    };
    Some(hint.to_owned())
}

impl From<RpcError> for CliError {
    fn from(error: RpcError) -> Self {
        let code = exit_code_for_rpc(&error);
        let (correlation_id, details) = error
            .error_data()
            .map_or((None, None), |d| (d.correlation_id, d.details));
        Self {
            code,
            hint: hint_for_rpc(&error, code),
            kind: kind_name(error.kind()),
            correlation_id: correlation_id.map(|id| id.as_str().to_owned()),
            details: details.map(Box::new),
            message: error.message,
        }
    }
}

impl From<TransportError> for CliError {
    fn from(error: TransportError) -> Self {
        match &error {
            TransportError::Unsupported(_) => Self::unsupported(error.to_string()).with_hint(
                "use a unix socket or ws:// URL; wss:// and https:// need a build with the `tls` \
                 feature",
            ),
            TransportError::Http { status: 401 | 403 } => {
                Self::new(ExitCode::Auth, error.to_string())
                    .with_hint("check the token (--token-file or CRAFT_TOKEN)")
            }
            _ => Self::connection(format!("cannot reach the daemon: {error}")),
        }
    }
}

impl From<SubscriptionError> for CliError {
    fn from(error: SubscriptionError) -> Self {
        match error {
            SubscriptionError::Rejected(rpc) => rpc.into(),
            SubscriptionError::ConnectionClosed(cause) => {
                Self::connection(format!("the connection to the daemon was closed: {cause}"))
            }
            SubscriptionError::Unsupported => {
                Self::unsupported("this transport cannot stream events")
                    .with_hint("connect over the unix socket or a ws:// URL instead of http://")
            }
            other => Self::generic(other.to_string()),
        }
    }
}

impl From<ClientError> for CliError {
    fn from(error: ClientError) -> Self {
        match error {
            ClientError::Transport(t) => t.into(),
            ClientError::Rpc(rpc) => rpc.into(),
            ClientError::Subscription(s) => s.into(),
            ClientError::Timeout { method, after } => Self::new(
                ExitCode::Timeout,
                format!(
                    "request `{method}` timed out after {}s",
                    after.as_secs_f32()
                ),
            )
            .with_hint("raise the deadline with --timeout <seconds>"),
            ClientError::Closed => Self::connection("the connection to the daemon is closed"),
            ClientError::VersionNegotiation { message, error } => {
                let mut out = match error {
                    Some(rpc) => Self::from(*rpc),
                    None => Self::unsupported(String::new()),
                };
                out.code = ExitCode::Unsupported;
                out.message = format!("protocol version negotiation failed: {message}");
                out.hint.get_or_insert_with(|| {
                    "client and daemon share no protocol version; upgrade the older one".into()
                });
                out
            }
            ClientError::CapabilityMismatch { missing } => Self::unsupported(format!(
                "the daemon does not offer required capabilities: {}",
                missing.join(", ")
            )),
            ClientError::Unsupported(what) => Self::unsupported(what),
            ClientError::Config(what) => {
                Self::usage(format!("invalid connection settings: {what}"))
            }
            ClientError::Cancelled => Self::generic("request cancelled"),
            other => Self::generic(other.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_are_the_documented_numbers() {
        let codes: Vec<u8> = ExitCode::ALL.iter().map(|c| c.code()).collect();
        assert_eq!(codes, vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 12, 130]);
    }

    #[test]
    fn rpc_kinds_map_to_exit_codes() {
        let cases = [
            (ErrorKind::Authentication, ExitCode::Auth),
            (ErrorKind::Authorization, ExitCode::Auth),
            (ErrorKind::NotFound, ExitCode::NotFound),
            (ErrorKind::SessionConflict, ExitCode::Conflict),
            (ErrorKind::IdempotencyConflict, ExitCode::Conflict),
            (ErrorKind::UnsupportedCapability, ExitCode::Unsupported),
            (ErrorKind::Validation, ExitCode::Usage),
            (ErrorKind::Unavailable, ExitCode::Connection),
            (ErrorKind::Internal, ExitCode::Generic),
            (ErrorKind::ProviderFailure, ExitCode::Generic),
        ];
        for (kind, expected) in cases {
            let err = CliError::from(RpcError::from_kind(kind, "boom"));
            assert_eq!(err.code, expected, "{kind:?}");
            assert_eq!(err.message, "boom");
            assert!(err.kind.is_some());
        }
    }

    #[test]
    fn method_not_found_is_unsupported() {
        let err = CliError::from(RpcError::method_not_found("replay.create"));
        assert_eq!(err.code, ExitCode::Unsupported);
        assert!(err.hint.is_some());
    }

    #[test]
    fn client_errors_map_to_exit_codes() {
        let refused = ClientError::Transport(TransportError::Connect("refused".into()));
        let err = CliError::from(refused);
        assert_eq!(err.code, ExitCode::Connection);
        assert_eq!(err.hint.as_deref(), Some(DAEMON_START_HINT));

        let timeout = ClientError::Timeout {
            method: "session.list".into(),
            after: std::time::Duration::from_secs(3),
        };
        assert_eq!(CliError::from(timeout).code, ExitCode::Timeout);
        assert_eq!(
            CliError::from(ClientError::Unsupported("x".into())).code,
            ExitCode::Unsupported
        );
        assert_eq!(
            CliError::from(ClientError::Config("x".into())).code,
            ExitCode::Usage
        );
        assert_eq!(
            CliError::from(ClientError::Subscription(SubscriptionError::Unsupported)).code,
            ExitCode::Unsupported
        );
    }

    #[test]
    fn correlation_id_is_carried() {
        let id = craft_protocol::ids::CorrelationId::new("cor-123");
        let Ok(id) = id else {
            panic!("valid correlation id")
        };
        let rpc =
            RpcError::from_kind(ErrorKind::NotFound, "no such session").with_correlation_id(id);
        let err = CliError::from(rpc);
        assert_eq!(err.correlation_id.as_deref(), Some("cor-123"));
        assert_eq!(err.kind.as_deref(), Some("not_found"));
    }
}
