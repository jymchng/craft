//! [`MemoryVerifier`]: checks the path and symbol claims of a memory against
//! the workspace when the memory is viewed or recalled (WP12 T4, study §4.8).
//!
//! The checks run **where the turn runs** (through a [`ClaimProbe`] over the
//! workspace executor, read-only and bounded) and are recorded through the
//! [`SessionMemory`] port, which bumps the index's suspect annotations. A
//! failed claim never changes the entry: the model is told the memory may be
//! stale and decides whether to update or delete it.

use std::fmt;
use std::sync::Arc;

use craft_domain::clock::Clock;
use craft_domain::entities::{MemoryClaimCheck, MemoryEntry};

use crate::ports::{
    CheckedMemory, ClaimProbe, MemoryCallContext, MemoryRequest, MemoryResponse, MemoryWorkspace,
    SessionMemory, SessionMemoryError, unexpected_memory_response,
};

/// See the module docs.
#[derive(Clone)]
pub struct MemoryVerifier {
    probe: Arc<dyn ClaimProbe>,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for MemoryVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryVerifier")
            .field("probe", &self.probe)
            .finish_non_exhaustive()
    }
}

impl MemoryVerifier {
    /// Check through `probe`, timestamped by `clock`.
    #[must_use]
    pub fn new(probe: Arc<dyn ClaimProbe>, clock: Arc<dyn Clock>) -> Self {
        Self { probe, clock }
    }

    /// Check every claim of `entry`'s current content in `workspace`.
    pub async fn check(
        &self,
        workspace: &MemoryWorkspace,
        entry: &MemoryEntry,
    ) -> Vec<MemoryClaimCheck> {
        let claims = &entry.content.claims;
        if claims.is_empty() {
            return Vec::new();
        }
        let results = self.probe.check(workspace, claims).await;
        let at = self.clock.now();
        claims
            .iter()
            .zip(results)
            .map(|(claim, result)| MemoryClaimCheck {
                claim: claim.clone(),
                result,
                checked_at: at,
            })
            .collect()
    }

    /// Check `entry` and record the results through `memory` (optionally
    /// marking it verified). An entry without claims is only recorded when
    /// `mark_verified` asks for it.
    ///
    /// # Errors
    ///
    /// Recording failed.
    pub async fn verify_and_record(
        &self,
        memory: &dyn SessionMemory,
        ctx: &MemoryCallContext,
        workspace: &MemoryWorkspace,
        entry: &MemoryEntry,
        mark_verified: bool,
    ) -> Result<Option<CheckedMemory>, SessionMemoryError> {
        if entry.content.claims.is_empty() && !mark_verified {
            return Ok(None);
        }
        let checks = self.check(workspace, entry).await;
        let response = memory
            .call(
                ctx,
                MemoryRequest::RecordChecks {
                    memory_id: entry.id,
                    revision: entry.revision,
                    checks,
                    mark_verified,
                },
            )
            .await?;
        match response {
            MemoryResponse::Checked(c) => Ok(Some(c)),
            _ => Err(unexpected_memory_response("record_checks")),
        }
    }
}
