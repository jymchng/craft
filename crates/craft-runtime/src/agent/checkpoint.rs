//! Checkpoints (PRD 01 §7.5).
//!
//! A checkpoint records where the loop is (transcript position, pending
//! operations) together with the **event sequence it reflects**. It lets
//! recovery start from a known point instead of replaying a whole session. It
//! is *not* a substitute for the event log: recovery replays every event after
//! `event_sequence`, and the transcript items remain the source of truth for
//! what the conversation contains.
//!
//! Written at state boundaries only, never per token, as configured by
//! [`CheckpointPolicy`](super::CheckpointPolicy). A failed checkpoint write is
//! logged and does not fail the turn (the event log still has everything),
//! except when the gateway fences the worker.

use craft_domain::entities::{
    Checkpoint, CheckpointKind, CheckpointPayload, OperationKind, OperationRef, PendingWork,
    SideEffectClass, TranscriptPosition,
};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::CheckpointCreatedPayload;
use craft_domain::ids::{ApprovalId, CheckpointId};

use super::stop::{Flow, Stop};
use super::tools::PendingCall;
use super::turn::TurnRun;

impl TurnRun<'_> {
    pub(crate) async fn checkpoint_before_turn(&mut self) -> Flow<()> {
        if self.r.config.checkpoint.before_turn {
            self.checkpoint(CheckpointKind::BeforeTurn, Vec::new())
                .await?;
        }
        Ok(())
    }

    pub(crate) async fn checkpoint_after_model_response(&mut self) -> Flow<()> {
        if self.r.config.checkpoint.after_model_response {
            self.checkpoint(CheckpointKind::AfterModelResponse, Vec::new())
                .await?;
        }
        Ok(())
    }

    pub(crate) async fn checkpoint_before_tools(&mut self, pending: &[PendingCall]) -> Flow<()> {
        if self.r.config.checkpoint.before_tools {
            let work = pending
                .iter()
                .map(|p| PendingWork {
                    kind: OperationKind::ToolExecution,
                    operation: OperationRef::ToolExecution(p.id),
                    side_effect_class: SideEffectClass::Unknown,
                    has_recorded_result: false,
                })
                .collect();
            self.checkpoint(CheckpointKind::BeforeTool, work).await?;
        }
        Ok(())
    }

    pub(crate) async fn checkpoint_after_tool(&mut self) -> Flow<()> {
        if self.r.config.checkpoint.after_tool {
            self.checkpoint(CheckpointKind::AfterTool, Vec::new())
                .await?;
        }
        Ok(())
    }

    pub(crate) async fn checkpoint_after_permission_resolution(&mut self) -> Flow<()> {
        if self.r.config.checkpoint.after_permission_resolution {
            self.checkpoint(CheckpointKind::AfterPermissionResolution, Vec::new())
                .await?;
        }
        Ok(())
    }

    pub(crate) async fn checkpoint_after_turn(&mut self) -> Flow<()> {
        if self.r.config.checkpoint.after_turn {
            self.checkpoint(CheckpointKind::AfterTurn, Vec::new())
                .await?;
        }
        Ok(())
    }

    /// The waiting state of a parked turn. Always written (the policy only
    /// governs optional boundaries): the supervisor resumes from it.
    pub(crate) async fn checkpoint_awaiting_approval(
        &mut self,
        call: &PendingCall,
        approval: ApprovalId,
    ) -> Flow<()> {
        let work = vec![
            PendingWork {
                kind: OperationKind::ApprovalWait,
                operation: OperationRef::Approval(approval),
                side_effect_class: SideEffectClass::PureReadOnly,
                has_recorded_result: false,
            },
            PendingWork {
                kind: OperationKind::ToolExecution,
                operation: OperationRef::ToolExecution(call.id),
                side_effect_class: SideEffectClass::Unknown,
                has_recorded_result: false,
            },
        ];
        self.checkpoint(CheckpointKind::BeforeTool, work).await
    }

    async fn checkpoint(&mut self, kind: CheckpointKind, pending: Vec<PendingWork>) -> Flow<()> {
        self.io.guard()?;
        let Some(sequence) = self.io.last_sequence else {
            // No event exists yet, so there is nothing a checkpoint could
            // reference. The next boundary will write one.
            tracing::debug!(?kind, "checkpoint skipped: no event sequence yet");
            return Ok(());
        };
        let now = self.io.now();
        let mut payload = CheckpointPayload::new(
            CheckpointId::new(),
            self.io.session_id,
            sequence,
            self.r.config.runtime_version.clone(),
            now,
        );
        payload.execution_id = Some(self.io.execution_id);
        let last = self.items.iter().max_by_key(|i| i.ordinal);
        payload.transcript_position = TranscriptPosition {
            last_item_id: last.map(|i| i.id),
            last_item_ordinal: last.map(|i| i.ordinal),
            last_turn_id: Some(self.io.turn_id),
        };
        payload.pending_work = pending;
        let sealed = payload
            .seal()
            .and_then(|()| Checkpoint::from_payload(kind, &payload, now));
        let mut checkpoint = match sealed {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(error = %e, ?kind, "checkpoint could not be built");
                return Ok(());
            }
        };
        checkpoint.runtime_id = Some(self.io.token.runtime_id);
        checkpoint.generation = Some(self.io.token.generation);
        let id = checkpoint.id;
        let hash = payload.content_hash.clone();
        match self.io.save_checkpoint(checkpoint).await {
            Err(Stop::Fenced) => return Err(Stop::Fenced),
            Err(e) => {
                tracing::warn!(error = ?e, ?kind, "checkpoint not saved");
                return Ok(());
            }
            Ok(()) => {}
        }
        match self
            .io
            .publish(vec![EventPayload::CheckpointCreated(
                CheckpointCreatedPayload {
                    checkpoint_id: id,
                    event_sequence: sequence,
                    content_hash: hash,
                    execution_id: Some(self.io.execution_id),
                },
            )])
            .await
        {
            Err(Stop::Fenced) => Err(Stop::Fenced),
            Err(e) => {
                tracing::warn!(error = ?e, "checkpoint.created not published");
                Ok(())
            }
            Ok(_) => Ok(()),
        }
    }
}
