//! The execution permit: proof that the broker said yes.
//!
//! [`ExecutionPermit`] cannot be constructed outside this crate (private
//! fields, `#[non_exhaustive]`, `pub(crate)` constructor) and is only handed
//! out inside [`Authorization::Granted`](crate::Authorization::Granted). A
//! tool-execution API that takes `&ExecutionPermit` (or `ExecutionPermit`)
//! therefore *cannot be called* for a denied, expired or pending request:
//! there is nothing to pass.
//!
//! # Intended use by `craft-tools`
//!
//! ```text
//! // The only signature through which a tool body may run:
//! async fn run(&self, permit: ExecutionPermit, req: &PermissionRequest, now: DateTime<Utc>) -> ToolResult {
//!     // Re-check that the permit is for exactly this call and still fresh;
//!     // this defeats confused-deputy reuse of a permit for another command.
//!     permit.validate(req, now)?;
//!     /* execute */
//! }
//! ```
//!
//! Permits are deliberately not `Clone`, not `Serialize` and short-lived
//! (`valid_until`), so they cannot be cached, forwarded or replayed across
//! restarts: after recovery the runtime asks the broker again, which finds
//! the durable approval (see [`PermissionBroker::authorize`](crate::PermissionBroker::authorize)).

use std::fmt::Write as _;

use chrono::{DateTime, Utc};
use craft_domain::entities::PermissionCategory;
use craft_domain::ids::{ApprovalId, PolicyId, SessionId};
use craft_domain::names::ToolId;
use sha2::{Digest, Sha256};

use crate::request::PermissionRequest;

/// Why a permit was issued.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PermitSource {
    /// Allowed by these policies.
    Policy(Vec<PolicyId>),
    /// Allowed because the default policy is `allow`.
    DefaultPolicy,
    /// A human approved it.
    Approval(ApprovalId),
}

/// A permit does not cover the call it was presented for.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PermitError {
    /// `valid_until` has passed.
    #[error("permit expired at {0}")]
    Expired(DateTime<Utc>),
    /// Issued for another session.
    #[error("permit was issued for a different session")]
    SessionMismatch,
    /// Issued for another category.
    #[error("permit was issued for a different permission category")]
    CategoryMismatch,
    /// Issued for another tool.
    #[error("permit was issued for a different tool")]
    ToolMismatch,
    /// Issued for another target (command, path, URL).
    #[error("permit was issued for a different target")]
    TargetMismatch,
}

/// Non-forgeable proof of authorization for exactly one kind of action.
#[derive(Debug)]
#[non_exhaustive]
pub struct ExecutionPermit {
    session_id: SessionId,
    category: PermissionCategory,
    tool_id: Option<ToolId>,
    fingerprint: String,
    source: PermitSource,
    issued_at: DateTime<Utc>,
    valid_until: DateTime<Utc>,
}

impl ExecutionPermit {
    pub(crate) fn issue(
        req: &PermissionRequest,
        source: PermitSource,
        issued_at: DateTime<Utc>,
        valid_until: DateTime<Utc>,
    ) -> Self {
        Self::issue_for_fingerprint(
            req.scope.session_id,
            req.category,
            req.tool_id.clone(),
            request_fingerprint(req),
            source,
            issued_at,
            valid_until,
        )
    }

    pub(crate) fn issue_for_fingerprint(
        session_id: SessionId,
        category: PermissionCategory,
        tool_id: Option<ToolId>,
        fingerprint: String,
        source: PermitSource,
        issued_at: DateTime<Utc>,
        valid_until: DateTime<Utc>,
    ) -> Self {
        Self {
            session_id,
            category,
            tool_id,
            fingerprint,
            source,
            issued_at,
            valid_until,
        }
    }

    /// Session the permit belongs to.
    #[must_use]
    pub const fn session_id(&self) -> SessionId {
        self.session_id
    }

    /// Category the permit covers.
    #[must_use]
    pub const fn category(&self) -> PermissionCategory {
        self.category
    }

    /// Why the permit exists.
    #[must_use]
    pub fn source(&self) -> &PermitSource {
        &self.source
    }

    /// When the permit was issued.
    #[must_use]
    pub const fn issued_at(&self) -> DateTime<Utc> {
        self.issued_at
    }

    /// Instant from which the permit is no longer valid (exclusive bound).
    #[must_use]
    pub const fn valid_until(&self) -> DateTime<Utc> {
        self.valid_until
    }

    /// Check that this permit covers `req` and has not expired at `now`.
    pub fn validate(&self, req: &PermissionRequest, now: DateTime<Utc>) -> Result<(), PermitError> {
        if now >= self.valid_until {
            return Err(PermitError::Expired(self.valid_until));
        }
        if req.scope.session_id != self.session_id {
            return Err(PermitError::SessionMismatch);
        }
        if req.category != self.category {
            return Err(PermitError::CategoryMismatch);
        }
        if req.tool_id != self.tool_id {
            return Err(PermitError::ToolMismatch);
        }
        if request_fingerprint(req) != self.fingerprint {
            return Err(PermitError::TargetMismatch);
        }
        Ok(())
    }
}

/// SHA-256 fingerprint binding an approval or permit to one request. Covers
/// category, tool, target kind, raw target text and workspace root. It
/// reveals nothing about the target beyond equality.
#[must_use]
pub fn request_fingerprint(req: &PermissionRequest) -> String {
    let mut h = Sha256::new();
    let mut field = |label: &str, value: &str| {
        h.update(label.as_bytes());
        h.update((value.len() as u64).to_le_bytes());
        h.update(value.as_bytes());
    };
    field("category", &format!("{:?}", req.category));
    field("tool", req.tool_id.as_ref().map_or("", |t| t.as_str()));
    field("kind", req.target.label());
    field("target", req.target.raw());
    field("root", req.workspace_root.as_deref().unwrap_or(""));
    // Only a present scope adds fields, so fingerprints of requests without
    // one (and of approvals stored before scopes existed) are unchanged.
    match &req.scratch {
        None => {}
        Some(crate::request::ScratchScope::Path { dir }) => field("scratch_path", dir),
        Some(crate::request::ScratchScope::Command { dir, cwd }) => {
            field("scratch_command", dir);
            field("scratch_cwd", cwd);
        }
    }
    let digest = h.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}
