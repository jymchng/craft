//! Snapshots (PRD §8.6).
//!
//! A [`SessionSnapshot`] lets a client (or recovering runtime) rebuild session
//! state without replaying an unbounded event history. It is a **read model**
//! derived from the event log at `last_event_sequence`; the log stays
//! authoritative. To continue after loading a snapshot, replay events with
//! `sequence > last_event_sequence` ([`SessionSnapshot::resume_cursor`]).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::agent::AgentDelegation;
use super::approval::ApprovalRequest;
use super::item::Item;
use super::process::ProcessRecord;
use super::runtime::Runtime;
use super::session::Session;
use super::turn::Turn;
use crate::errors::{DomainResult, ValidationError};
use crate::events::EventCursor;
use crate::ids::{ArtifactId, SessionId, SnapshotId, WorkspaceId};
use crate::sequence::Sequence;
use crate::state::ApprovalStatus;

/// Schema version of the [`SessionSnapshot`] shape.
pub const SESSION_SNAPSHOT_SCHEMA_VERSION: u32 = 1;

/// What a stored snapshot captures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotKind {
    /// Session read model.
    Session,
    /// Workspace file state (git commit / archive).
    Workspace,
}

/// Metadata about a stored snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Identity.
    pub id: SnapshotId,
    /// Session it belongs to.
    pub session_id: SessionId,
    /// Workspace it captured (workspace snapshots).
    #[serde(default)]
    pub workspace_id: Option<WorkspaceId>,
    /// What was captured.
    pub kind: SnapshotKind,
    /// Event sequence the snapshot reflects.
    #[serde(default)]
    pub last_event_sequence: Option<Sequence>,
    /// Schema version of the stored body.
    pub schema_version: u32,
    /// Where the body is stored.
    #[serde(default)]
    pub artifact_id: Option<ArtifactId>,
    /// Creation time.
    pub created_at: DateTime<Utc>,
}

/// Everything a client needs to render a session and resume the event stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    /// Shape version ([`SESSION_SNAPSHOT_SCHEMA_VERSION`]).
    pub schema_version: u32,
    /// Session metadata and current status.
    pub session: Session,
    /// Turns (all, or a recent window).
    pub turns: Vec<Turn>,
    /// Relevant items (e.g. for the retained turns).
    pub items: Vec<Item>,
    /// Active runtime metadata, if any.
    #[serde(default)]
    pub runtime: Option<Runtime>,
    /// Approvals still awaiting a decision.
    #[serde(default)]
    pub pending_approvals: Vec<ApprovalRequest>,
    /// Delegations still in flight.
    #[serde(default)]
    pub active_agents: Vec<AgentDelegation>,
    /// Processes that may still be alive.
    #[serde(default)]
    pub active_processes: Vec<ProcessRecord>,
    /// Sequence of the last event reflected in this snapshot.
    #[serde(default)]
    pub last_event_sequence: Option<Sequence>,
    /// When the snapshot was taken.
    pub taken_at: DateTime<Utc>,
}

impl SessionSnapshot {
    /// Cursor from which to resume replay (`None` if the session has no events).
    #[must_use]
    pub fn resume_cursor(&self) -> Option<EventCursor> {
        self.last_event_sequence.map(|sequence| EventCursor {
            session_id: self.session.id,
            sequence,
        })
    }

    /// Check internal consistency: everything belongs to this session, the
    /// sequence matches the session's, and "pending"/"active" lists contain
    /// only pending/active entities.
    pub fn validate(&self) -> DomainResult<()> {
        let sid = self.session.id;
        let bad = |field: &str, msg: &str| -> DomainResult<()> {
            Err(ValidationError::new(field.to_owned(), msg.to_owned()).into())
        };
        if self.schema_version == 0 || self.schema_version > SESSION_SNAPSHOT_SCHEMA_VERSION {
            return bad("schema_version", "unsupported snapshot schema version");
        }
        if self.last_event_sequence != self.session.last_event_sequence {
            return bad(
                "last_event_sequence",
                "must equal the session's last event sequence",
            );
        }
        if self.turns.iter().any(|t| t.session_id != sid) {
            return bad("turns", "contains a turn of another session");
        }
        if self.items.iter().any(|i| i.session_id != sid) {
            return bad("items", "contains an item of another session");
        }
        if let Some(rt) = &self.runtime
            && rt.session_id != sid
        {
            return bad("runtime", "belongs to another session");
        }
        if self
            .pending_approvals
            .iter()
            .any(|a| a.session_id != sid || a.status != ApprovalStatus::Pending)
        {
            return bad(
                "pending_approvals",
                "must be pending approvals of this session",
            );
        }
        if self
            .active_agents
            .iter()
            .any(|d| d.parent_session_id != sid || !d.is_active())
        {
            return bad(
                "active_agents",
                "must be active delegations of this session",
            );
        }
        if self
            .active_processes
            .iter()
            .any(|p| p.session_id != sid || !p.status.is_live())
        {
            return bad("active_processes", "must be live processes of this session");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;
    use crate::entities::approval::{ApprovalRule, NewApprovalRequest};
    use crate::entities::item::{ItemPayload, StatusUpdatePayload};
    use crate::entities::permission::{PermissionCategory, RiskLevel};
    use crate::entities::session::NewSession;
    use crate::ids::{ProjectId, RuntimeId, TurnId, UserId};
    use crate::names::AgentId;
    use crate::sequence::Ordinal;
    use chrono::Duration;

    fn snapshot() -> SessionSnapshot {
        let mut session = Session::new_root(
            ProjectId::new(),
            WorkspaceId::new(),
            UserId::new(),
            NewSession::default(),
            test_epoch(),
        )
        .unwrap();
        session.record_event(Sequence::FIRST).unwrap();
        session.record_event(Sequence::new(2).unwrap()).unwrap();
        SessionSnapshot {
            schema_version: SESSION_SNAPSHOT_SCHEMA_VERSION,
            last_event_sequence: session.last_event_sequence,
            session,
            turns: vec![],
            items: vec![],
            runtime: None,
            pending_approvals: vec![],
            active_agents: vec![],
            active_processes: vec![],
            taken_at: test_epoch(),
        }
    }

    #[test]
    fn valid_snapshot_resumes_after_its_sequence() {
        let s = snapshot();
        s.validate().unwrap();
        let c = s.resume_cursor().unwrap();
        assert_eq!(c.sequence.get(), 2);
        assert_eq!(c.session_id, s.session.id);
        let j = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<SessionSnapshot>(&j).unwrap(), s);
    }

    #[test]
    fn rejects_foreign_entities() {
        let mut s = snapshot();
        s.turns.push(Turn::new(
            SessionId::new(),
            Ordinal::FIRST,
            None,
            None,
            test_epoch(),
        ));
        assert!(s.validate().is_err());

        let mut s = snapshot();
        s.items.push(Item::new(
            SessionId::new(),
            TurnId::new(),
            Ordinal::FIRST,
            ItemPayload::StatusUpdate(StatusUpdatePayload {
                message: "x".into(),
                phase: None,
            }),
            test_epoch(),
        ));
        assert!(s.validate().is_err());

        let mut s = snapshot();
        s.runtime = Some(Runtime::new(SessionId::new(), None, test_epoch()));
        assert!(s.validate().is_err());
    }

    #[test]
    fn rejects_sequence_mismatch_and_bad_version() {
        let mut s = snapshot();
        s.last_event_sequence = Some(Sequence::new(99).unwrap());
        assert!(s.validate().is_err());
        let mut s = snapshot();
        s.schema_version = 0;
        assert!(s.validate().is_err());
        s.schema_version = SESSION_SNAPSHOT_SCHEMA_VERSION + 1;
        assert!(s.validate().is_err());
    }

    #[test]
    fn pending_approvals_must_be_pending() {
        let mut s = snapshot();
        let mut a = ApprovalRequest::new(
            NewApprovalRequest {
                session_id: s.session.id,
                turn_id: TurnId::new(),
                runtime_id: RuntimeId::new(),
                tool_execution_id: None,
                requesting_agent: AgentId::new("a").unwrap(),
                action_description: "do thing".into(),
                risk_level: RiskLevel::Low,
                requested_permissions: vec![PermissionCategory::FilesystemRead],
                request_payload_summary: String::new(),
                rule: ApprovalRule::AnyApprover,
                expires_at: test_epoch() + Duration::minutes(5),
            },
            test_epoch(),
        )
        .unwrap();
        s.pending_approvals.push(a.clone());
        s.validate().unwrap();
        a.cancel(test_epoch()).unwrap();
        s.pending_approvals = vec![a];
        assert!(s.validate().is_err());
    }

    #[test]
    fn empty_session_snapshot_has_no_cursor() {
        let mut s = snapshot();
        s.session.last_event_sequence = None;
        s.last_event_sequence = None;
        s.validate().unwrap();
        assert!(s.resume_cursor().is_none());
    }
}
