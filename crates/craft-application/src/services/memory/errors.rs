//! [`MemoryServiceError`] to [`ServiceError`]: the client-facing memory
//! methods speak the shared error taxonomy, with a `details.reason` naming
//! the memory-specific case (`docs/api/errors.md`, memory section).

use craft_domain::entities::MemoryEntry;
use serde_json::{Value, json};

use crate::ports::{CursorProblem, MemoryServiceError};
use crate::services::error::{ErrorKind, ServiceError};

/// Summary of an entry for error details: never the body.
fn entry_ref(e: &MemoryEntry) -> Value {
    json!({
        "memory_id": e.id.to_string(),
        "name": e.content.name.as_str(),
        "scope": { "kind": e.scope.kind().as_str(), "id": e.scope.key() },
        "type": e.content.memory_type.as_str(),
        "revision": e.revision,
        "description": e.content.description,
    })
}

impl From<MemoryServiceError> for ServiceError {
    fn from(e: MemoryServiceError) -> Self {
        match e {
            MemoryServiceError::NotFound(what) => {
                Self::new(ErrorKind::NotFound, format!("memory not found: {what}"))
                    .with_detail("resource", "memory")
                    .with_detail("id", what)
            }
            MemoryServiceError::AlreadyExists {
                name,
                near_duplicates,
            } => Self::new(
                ErrorKind::SessionConflict,
                format!("a memory named {name} already exists in that scope; update it instead"),
            )
            .with_detail("reason", "already_exists")
            .with_detail("name", name.as_str())
            .with_detail(
                "near_duplicates",
                Value::Array(near_duplicates.iter().map(entry_ref).collect()),
            ),
            MemoryServiceError::RevisionConflict { expected, current } => Self::new(
                ErrorKind::SessionConflict,
                format!(
                    "revision conflict: expected {expected}, the memory is at revision {}",
                    current.revision
                ),
            )
            .with_detail("reason", "revision_conflict")
            .with_detail("memory_id", current.id.to_string())
            .with_detail("expected_revision", expected)
            .with_detail("current_revision", current.revision),
            MemoryServiceError::Invalid(reason) => {
                Self::validation("memory", reason).with_detail("reason", "invalid")
            }
            MemoryServiceError::LimitExceeded { what, limit } => Self::new(
                ErrorKind::Validation,
                format!("memory limit exceeded: {what} (limit {limit})"),
            )
            .with_detail("reason", "limit_exceeded")
            .with_detail("limit_name", what)
            .with_detail("limit", limit),
            MemoryServiceError::Forbidden => Self::authorization("memory", "editor")
                .with_detail("reason", "scope_not_accessible"),
            MemoryServiceError::Disabled => Self::new(ErrorKind::Unsupported, "memory is disabled")
                .with_detail("reason", "memory_disabled"),
            MemoryServiceError::Resync(r) => {
                let (kind, reason, message) = match r.problem {
                    CursorProblem::Expired => (
                        ErrorKind::CursorExpired,
                        "cursor_expired",
                        "memory changes before the cursor were pruned; re-list and continue from resync_from",
                    ),
                    CursorProblem::Invalid => (
                        ErrorKind::CursorInvalid,
                        "cursor_invalid",
                        "the memory change cursor is ahead of the feed; re-list and continue from resync_from",
                    ),
                };
                Self::new(kind, message)
                    .with_detail("feed", "memory")
                    .with_detail("reason", reason)
                    .with_detail("requested_since", r.since)
                    .with_detail("floor", r.bounds.floor)
                    .with_detail("head", r.bounds.head)
                    .with_detail("resync_from", r.resync_from)
            }
            MemoryServiceError::Port(p) => Self::from(p),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{MemoryFeedBounds, MemoryResync};

    #[test]
    fn resync_carries_resync_from() {
        let e = ServiceError::from(MemoryServiceError::Resync(MemoryResync {
            problem: CursorProblem::Expired,
            since: 2,
            bounds: MemoryFeedBounds { floor: 5, head: 9 },
            resync_from: 9,
        }));
        assert_eq!(e.kind(), ErrorKind::CursorExpired);
        assert_eq!(e.details().get("resync_from"), Some(&json!(9)));
        assert_eq!(e.details().get("feed"), Some(&json!("memory")));
    }

    #[test]
    fn limits_and_forbidden_map_to_the_taxonomy() {
        let e = ServiceError::from(MemoryServiceError::LimitExceeded {
            what: "memory writes per turn".into(),
            limit: 20,
        });
        assert_eq!(e.kind(), ErrorKind::Validation);
        assert_eq!(e.details().get("reason"), Some(&json!("limit_exceeded")));
        let e = ServiceError::from(MemoryServiceError::Forbidden);
        assert_eq!(e.kind(), ErrorKind::Authorization);
    }
}
