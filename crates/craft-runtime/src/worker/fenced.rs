//! The typed "you are fenced out" error of the worker gateway.
//!
//! The [`WorkerGateway`](craft_application::ports::WorkerGateway) port reports
//! every refusal as a [`PortError`]. A *fenced* refusal is special: the worker
//! no longer owns the session (stale generation, expired or released lease,
//! superseded worker, runtime no longer accepting worker writes, or a token
//! for another session). The worker must stop immediately and must not retry;
//! every other [`PortError`] is either transient (retry) or an ordinary
//! failure of the individual operation.
//!
//! Fenced errors are `PortError::Conflict` with the dedicated entity name
//! [`FENCED_ENTITY`], so they survive any transport that preserves the error
//! kind and entity (the out-of-process worker maps them onto `lease_lost`).

use std::fmt::Display;

use craft_application::ports::PortError;

/// `entity` of the `PortError::Conflict` that marks a fenced writer.
pub const FENCED_ENTITY: &str = "fencing_token";

/// Build the fenced error. `reason` states what failed (no secrets).
pub fn fenced(reason: impl Display) -> PortError {
    PortError::Conflict {
        entity: FENCED_ENTITY,
        expected: "a live execution lease for this fencing token".to_owned(),
        actual: reason.to_string(),
    }
}

/// Whether `error` means the writer is fenced out and must stop.
#[must_use]
pub fn is_fenced(error: &PortError) -> bool {
    matches!(error, PortError::Conflict { entity, .. } if *entity == FENCED_ENTITY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fenced_is_recognised_and_others_are_not() {
        assert!(is_fenced(&fenced("stale generation")));
        assert!(!is_fenced(&PortError::conflict("session", 1, 2)));
        assert!(!is_fenced(&PortError::Unavailable("db".into())));
    }
}
