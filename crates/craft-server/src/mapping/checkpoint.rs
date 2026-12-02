//! Domain to wire mapping for `checkpoint`.
//!
//! `chk_<body>` is the domain `ckp_<body>` id with its prefix swapped. The
//! domain checkpoint wraps a versioned [`CheckpointPayload`] in `state`; the
//! wire view is derived from it (the store validates the payload on write, so
//! decoding only fails for foreign data, in which case the record is reported
//! with defaults and `validity = incompatible`).
//!
//! | Wire field | Source |
//! |---|---|
//! | `event_sequence` | `last_event_sequence` (0 when none) |
//! | `trigger` | `after_turn` is `turn_completed`, `before_tool` is `before_risky_operation`, `explicit` is `explicit`, every other kind is `state_transition` |
//! | `execution_id`, `runtime_version`, `content_hash`, `payload_schema_version`, `artifacts` | the payload |
//! | `transcript_sequence` | the payload's last item **ordinal** (see the transcript mapping) |
//! | `incomplete_operations` | the payload's pending work: recorded results are `reconstructable`, operations without external effects `safely_retryable`, the rest `requires_intervention` |
//! | `validity` | `unverified` (this server never re-hashes payloads); `incompatible` when the payload cannot be decoded |
//! | `label` | none (the domain has no label) |

use craft_domain::entities::{
    CHECKPOINT_PAYLOAD_SCHEMA_VERSION, Checkpoint, CheckpointKind, CheckpointPayload, OperationRef,
    PendingWork,
};
use craft_protocol::dto as w;

use super::common::{HandlerResult, wire};
use super::execution::{artifact_ref, rewire};

fn trigger(k: CheckpointKind) -> w::CheckpointTrigger {
    match k {
        CheckpointKind::AfterTurn => w::CheckpointTrigger::TurnCompleted,
        CheckpointKind::BeforeTool => w::CheckpointTrigger::BeforeRiskyOperation,
        CheckpointKind::Explicit => w::CheckpointTrigger::Explicit,
        _ => w::CheckpointTrigger::StateTransition,
    }
}

fn operation(w_: &PendingWork) -> w::IncompleteOperation {
    let (kind, id) = match w_.operation {
        OperationRef::ProviderInvocation(i) => (w::EntityKind::ProviderInvocation, i.to_string()),
        OperationRef::ToolExecution(i) => (
            w::EntityKind::ToolInvocation,
            i.to_string().replacen("tex_", "tli_", 1),
        ),
        OperationRef::Process(i) => (w::EntityKind::Unknown, i.to_string()),
        OperationRef::Approval(i) => (w::EntityKind::Approval, i.to_string()),
        OperationRef::Message(i) => (
            w::EntityKind::Message,
            i.to_string().replacen("itm_", "msg_", 1),
        ),
        OperationRef::Checkpoint(i) => (
            w::EntityKind::Checkpoint,
            i.to_string().replacen("ckp_", "chk_", 1),
        ),
        OperationRef::Delegation(i) => (w::EntityKind::Agent, i.to_string()),
    };
    let class = if w_.has_recorded_result {
        w::IncompleteOperationClass::Reconstructable
    } else if w_.side_effect_class.may_have_external_effects() {
        w::IncompleteOperationClass::RequiresIntervention
    } else {
        w::IncompleteOperationClass::SafelyRetryable
    };
    w::IncompleteOperation {
        operation: w::EntityRef::new(kind, id),
        class,
        note: None,
    }
}

/// Wire checkpoint.
pub(crate) fn checkpoint(c: &Checkpoint) -> HandlerResult<w::Checkpoint> {
    let payload: Option<CheckpointPayload> = c.payload().ok();
    let mut out = w::Checkpoint {
        schema_version: w::default_schema_version(),
        id: rewire(&c.id, "chk")?,
        session_id: wire(&c.session_id)?,
        execution_id: None,
        turn_id: c.turn_id.as_ref().map(wire).transpose()?,
        event_sequence: c.last_event_sequence.map_or(0, |s| s.get()),
        transcript_sequence: None,
        trigger: trigger(c.kind),
        label: None,
        payload_schema_version: CHECKPOINT_PAYLOAD_SCHEMA_VERSION,
        runtime_version: None,
        content_hash: None,
        validity: w::CheckpointValidity::Incompatible,
        artifacts: Vec::new(),
        incomplete_operations: Vec::new(),
        created_at: c.created_at,
    };
    if let Some(p) = payload {
        out.execution_id = p.execution_id.as_ref().map(wire).transpose()?;
        out.transcript_sequence = p.transcript_position.last_item_ordinal.map(|o| o.get());
        out.payload_schema_version = p.schema_version;
        out.runtime_version = Some(p.runtime_version.clone());
        out.content_hash = p.content_hash.clone();
        out.validity = w::CheckpointValidity::Unverified;
        out.artifacts = p
            .artifact_refs
            .iter()
            .map(|a| artifact_ref(a, w::ArtifactSensitivity::Standard))
            .collect::<HandlerResult<Vec<_>>>()?;
        out.incomplete_operations = p.pending_work.iter().map(operation).collect();
    }
    Ok(out)
}
