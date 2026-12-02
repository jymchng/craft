//! In-memory [`InstructionActivationRepo`] (migration 0022's double).

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use craft_domain::ids::SessionId;

use crate::ports::{InstructionActivation, InstructionActivationRepo, PortResult};

/// In-memory durable activations: one list per session, unique by path.
#[derive(Debug, Default)]
pub struct MemoryInstructionActivations {
    rows: Mutex<BTreeMap<SessionId, Vec<InstructionActivation>>>,
}

impl MemoryInstructionActivations {
    /// Empty.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<SessionId, Vec<InstructionActivation>>> {
        self.rows.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait]
impl InstructionActivationRepo for MemoryInstructionActivations {
    async fn record_activation(&self, activation: &InstructionActivation) -> PortResult<bool> {
        let mut rows = self.lock();
        let list = rows.entry(activation.session_id).or_default();
        if list.iter().any(|a| a.path == activation.path) {
            return Ok(false);
        }
        list.push(activation.clone());
        Ok(true)
    }

    async fn list_activations(
        &self,
        session: &SessionId,
    ) -> PortResult<Vec<InstructionActivation>> {
        Ok(self.lock().get(session).cloned().unwrap_or_default())
    }
}
