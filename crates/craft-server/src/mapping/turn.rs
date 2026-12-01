//! Domain to wire mapping for `turn.*`.

use craft_domain::entities::{ErrorInfo, Turn};
use craft_protocol::dto::{CostUsage, ErrorSummary, TokenUsage, Turn as WireTurn};
use craft_protocol::error::ErrorKind;
use craft_protocol::ids::{ItemId, RuntimeId, SessionId, TurnId};

use super::common::{HandlerResult, enum_to_wire, wire};

/// Classifies a domain error code (`provider.rate_limited`, `tool.failed`,
/// ...) into the protocol error taxonomy by its namespace prefix.
#[must_use]
pub fn error_kind_from_code(code: &str) -> ErrorKind {
    match code.split('.').next().unwrap_or_default() {
        "provider" => ErrorKind::ProviderFailure,
        "tool" => ErrorKind::ToolFailure,
        "runtime" => ErrorKind::RuntimeFailure,
        "execution" | "executor" => ErrorKind::ExecutionFailure,
        "database" | "storage" => ErrorKind::DatabaseFailure,
        "recovery" => ErrorKind::RecoveryFailure,
        "cancelled" => ErrorKind::Cancelled,
        "validation" => ErrorKind::Validation,
        "unavailable" => ErrorKind::Unavailable,
        _ => ErrorKind::Internal,
    }
}

/// Maps a stored error to the wire summary. The domain `code` goes to
/// `details.code`.
#[must_use]
pub fn error_summary(e: &ErrorInfo) -> ErrorSummary {
    ErrorSummary {
        kind: error_kind_from_code(&e.code),
        message: crate::error_map::sanitize_message(&e.message),
        retryable: e.retryable,
        details: Some(serde_json::json!({ "code": e.code })),
    }
}

/// Maps a turn to its DTO.
///
/// # Errors
///
/// An internal error when an identifier is not representable on the wire.
pub fn turn(t: &Turn) -> HandlerResult<WireTurn> {
    let usage = &t.token_usage;
    Ok(WireTurn {
        schema_version: craft_protocol::dto::default_schema_version(),
        id: wire::<TurnId>(&t.id)?,
        session_id: wire::<SessionId>(&t.session_id)?,
        sequence: t.ordinal.get(),
        status: enum_to_wire(&t.status)?,
        input_message_id: t.input_item_id.as_ref().map(wire::<ItemId>).transpose()?,
        runtime_id: t.runtime_id.as_ref().map(wire::<RuntimeId>).transpose()?,
        created_at: t.created_at,
        started_at: t.started_at,
        completed_at: t.completed_at,
        token_usage: Some(TokenUsage {
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cached_tokens: Some(usage.cached_input_tokens),
            reasoning_tokens: Some(usage.reasoning_tokens),
        }),
        cost_usage: Some(CostUsage {
            currency: "USD".to_owned(),
            micros: t.cost_micro_usd,
        }),
        error: t.error.as_ref().map(error_summary),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_classify_by_prefix() {
        assert_eq!(
            error_kind_from_code("provider.rate_limited"),
            ErrorKind::ProviderFailure
        );
        assert_eq!(error_kind_from_code("tool.failed"), ErrorKind::ToolFailure);
        assert_eq!(error_kind_from_code("weird"), ErrorKind::Internal);
    }
}
