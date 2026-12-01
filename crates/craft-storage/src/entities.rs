//! [`Stored`] projections: which typed columns each domain entity exposes next to its document.
//!
//! Columns are always derived from the entity being written, so they cannot drift from the
//! document. Anything a query filters, sorts or joins on is a column; everything else stays in
//! the document.

use craft_domain::entities::{
    AgentDelegation, ApprovalRequest, Artifact, Attachment, Client, Execution, Item,
    PermissionPolicy, ProcessRecord, Project, ProviderInvocation, ReplayManifest, Runtime, Session,
    ToolExecution, Turn, User, Worker, Workspace,
};
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

use crate::codec::{Cols, Val, enum_name, int_u64};
use crate::error::db;
use crate::stored::Stored;
use craft_application::ports::PortResult;
use craft_domain::ids::{
    ApprovalId, ArtifactId, AttachmentId, ClientId, DelegationId, ExecutionId, ItemId,
    OrganizationId, PolicyId, ProcessId, ProjectId, ProviderInvocationId, ReplayId, RuntimeId,
    SessionId, ToolExecutionId, TurnId, UserId, WorkerId, WorkspaceId,
};
use craft_domain::sequence::Sequence;

impl Stored for craft_domain::entities::Organization {
    type Id = OrganizationId;
    const TABLE: &'static str = "organizations";
    const ENTITY: &'static str = "organization";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Cols::new()
            .push("slug", self.slug.as_str())
            .push("name", self.name.as_str())
            .time("created_at", self.created_at)?
            .time("updated_at", self.updated_at)
    }
}

impl Stored for User {
    type Id = UserId;
    const TABLE: &'static str = "users";
    const ENTITY: &'static str = "user";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Cols::new()
            .push(
                "auth_provider",
                self.authentication_identity.provider.as_str(),
            )
            .push(
                "auth_subject",
                self.authentication_identity.subject.as_str(),
            )
            .push("name", self.name.as_str())
            .time("created_at", self.created_at)?
            .time("updated_at", self.updated_at)
    }
}

impl Stored for Project {
    type Id = ProjectId;
    const TABLE: &'static str = "projects";
    const ENTITY: &'static str = "project";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Cols::new()
            .id("owner_id", self.owner_id)
            .push("name", self.name.as_str())
            .time("created_at", self.created_at)?
            .time("updated_at", self.updated_at)
    }
}

impl Stored for Workspace {
    type Id = WorkspaceId;
    const TABLE: &'static str = "workspaces";
    const ENTITY: &'static str = "workspace";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Cols::new()
            .id("project_id", self.project_id)
            .push("name", self.name.as_str())
            .time("created_at", self.created_at)?
            .time("updated_at", self.updated_at)
    }
}

impl Stored for Session {
    type Id = SessionId;
    const TABLE: &'static str = "sessions";
    const ENTITY: &'static str = "session";
    const EXTRA: &'static str = ", last_event_sequence";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Cols::new()
            .id("project_id", self.project_id)
            .id("workspace_id", self.workspace_id)
            .id("owner_id", self.owner_id)
            .opt_id("parent_session_id", self.parent_session_id)
            .push("depth", i64::from(self.depth.get()))
            .push("title", self.title.as_str())
            .push("title_sort", self.title.to_lowercase())
            .push("status", self.status.as_str())
            .push("execution_mode", enum_name(&self.execution_mode)?)
            .push(
                "agent_profile",
                self.config.agent_profile.as_ref().map(ToString::to_string),
            )
            .opt_id("current_turn_id", self.current_turn_id)
            .push(
                "last_event_sequence",
                self.last_event_sequence
                    .map_or(Val::Null, |s| int_u64(s.get())),
            )
            .time("created_at", self.created_at)?
            .time("updated_at", self.updated_at)?
            .opt_time("completed_at", self.completed_at)?
            .opt_time("archived_at", self.archived_at)
    }
    fn post_load(&mut self, row: &SqliteRow) -> PortResult<()> {
        let seq: Option<i64> = row.try_get("last_event_sequence").map_err(db)?;
        self.last_event_sequence = seq
            .and_then(|s| u64::try_from(s).ok())
            .and_then(|s| Sequence::new(s).ok());
        Ok(())
    }
}

impl Stored for Turn {
    type Id = TurnId;
    const TABLE: &'static str = "turns";
    const ENTITY: &'static str = "turn";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Cols::new()
            .id("session_id", self.session_id)
            .push("ordinal", int_u64(self.ordinal.get()))
            .push("status", self.status.as_str())
            .push(
                "idempotency_key",
                self.idempotency_key.as_ref().map(|k| k.as_str().to_owned()),
            )
            .opt_id("runtime_id", self.runtime_id)
            .time("created_at", self.created_at)?
            .opt_time("started_at", self.started_at)?
            .opt_time("completed_at", self.completed_at)
    }
}

impl Stored for Item {
    type Id = ItemId;
    const TABLE: &'static str = "items";
    const ENTITY: &'static str = "item";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Cols::new()
            .id("session_id", self.session_id)
            .id("turn_id", self.turn_id)
            .push("ordinal", int_u64(self.ordinal.get()))
            .push("kind", enum_name(&self.kind())?)
            .push("status", self.status.as_str())
            .opt_id("execution_id", self.execution_id)
            .opt_id("redaction_id", self.redaction_id)
            .time("created_at", self.created_at)?
            .opt_time("completed_at", self.completed_at)
    }
}

impl Stored for Runtime {
    type Id = RuntimeId;
    const TABLE: &'static str = "runtimes";
    const ENTITY: &'static str = "runtime";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        let liveness = self
            .heartbeat_at
            .or(self.started_at)
            .unwrap_or(self.created_at);
        Cols::new()
            .id("session_id", self.session_id)
            .opt_id("worker_id", self.worker_id)
            .push("status", self.status.as_str())
            .push("generation", int_u64(self.generation.get()))
            .time("liveness_at", liveness)?
            .time("created_at", self.created_at)
    }
}

impl Stored for Worker {
    type Id = WorkerId;
    const TABLE: &'static str = "workers";
    const ENTITY: &'static str = "worker";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Cols::new()
            .push("status", self.status.as_str())
            .time("registered_at", self.registered_at)?
            .time(
                "liveness_at",
                self.health.last_heartbeat_at.unwrap_or(self.registered_at),
            )
    }
}

impl Stored for Client {
    type Id = ClientId;
    const TABLE: &'static str = "clients";
    const ENTITY: &'static str = "client";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Cols::new()
            .id("user_id", self.user_id)
            .time("connected_at", self.connected_at)?
            .time("last_seen_at", self.last_seen_at)
    }
}

impl Stored for Attachment {
    type Id = AttachmentId;
    const TABLE: &'static str = "attachments";
    const ENTITY: &'static str = "attachment";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Ok(Cols::new()
            .id("session_id", self.session_id)
            .id("client_id", self.client_id)
            .id("user_id", self.user_id)
            .time("connected_at", self.connected_at)?
            .opt_time("detached_at", self.detached_at)?
            .push(
                "last_acknowledged_sequence",
                self.last_acknowledged_sequence
                    .map_or(Val::Null, |s| int_u64(s.get())),
            ))
    }
}

impl Stored for Execution {
    type Id = ExecutionId;
    const TABLE: &'static str = "executions";
    const ENTITY: &'static str = "execution";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Cols::new()
            .id("session_id", self.session_id)
            .opt_id("parent_execution_id", self.parent_execution_id)
            .push("kind", enum_name(&self.kind)?)
            .push("status", self.status.as_str())
            .push("active", self.is_active())
            .time("created_at", self.created_at)
    }
}

impl Stored for ProviderInvocation {
    type Id = ProviderInvocationId;
    const TABLE: &'static str = "provider_invocations";
    const ENTITY: &'static str = "provider_invocation";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Ok(Cols::new()
            .id("session_id", self.session_id)
            .id("execution_id", self.execution_id)
            .opt_id("turn_id", self.turn_id)
            .id(
                "root_invocation_id",
                self.original_invocation_id.unwrap_or(self.id),
            )
            .push("attempt", i64::from(self.attempt))
            .push("provider_id", self.provider_id.to_string())
            .push("model_id", self.model_id.to_string())
            .push("status", self.status.as_str())
            .push("terminal", self.status.is_terminal())
            .time("started_at", self.started_at)?
            .push("trace_id", self.trace_id.map(|t| t.to_string())))
    }
}

impl Stored for ToolExecution {
    type Id = ToolExecutionId;
    const TABLE: &'static str = "tool_executions";
    const ENTITY: &'static str = "tool_execution";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Ok(Cols::new()
            .id("session_id", self.session_id)
            .id("turn_id", self.turn_id)
            .opt_id("execution_id", self.execution_id)
            .push("agent_id", self.agent_id.as_ref().map(ToString::to_string))
            .push("tool_id", self.tool_id.to_string())
            .push("status", self.status.as_str())
            .push("terminal", self.status.is_terminal())
            .time("requested_at", self.requested_at)?
            .push("trace_id", self.trace_id.map(|t| t.to_string())))
    }
}

impl Stored for ProcessRecord {
    type Id = ProcessId;
    const TABLE: &'static str = "processes";
    const ENTITY: &'static str = "process";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Cols::new()
            .id("runtime_id", self.runtime_id)
            .id("session_id", self.session_id)
            .push("status", self.status.as_str())
            .push("terminal", self.status.is_terminal())
            .time("created_at", self.created_at)
    }
}

/// Canonical text key of a policy scope (`{"type":"session","id":"ses_..."}`), used for lookup.
pub(crate) fn scope_key(scope: &craft_domain::entities::PolicyScope) -> PortResult<String> {
    serde_json::to_string(scope)
        .map_err(|_| craft_application::ports::PortError::Constraint("policy scope".to_owned()))
}

impl Stored for PermissionPolicy {
    type Id = PolicyId;
    const TABLE: &'static str = "permission_policies";
    const ENTITY: &'static str = "policy";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Cols::new()
            .push("scope_key", scope_key(&self.scope)?)
            .opt_time("expires_at", self.expires_at)?
            .time("created_at", self.created_at)
    }
}

impl Stored for ApprovalRequest {
    type Id = ApprovalId;
    const TABLE: &'static str = "approval_requests";
    const ENTITY: &'static str = "approval";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Cols::new()
            .id("session_id", self.session_id)
            .id("turn_id", self.turn_id)
            .id("runtime_id", self.runtime_id)
            .opt_id("tool_execution_id", self.tool_execution_id)
            .push("status", self.status.as_str())
            .time("created_at", self.created_at)?
            .time("expires_at", self.expires_at)?
            .opt_time("resolved_at", self.resolved_at)
    }
}

impl Stored for AgentDelegation {
    type Id = DelegationId;
    const TABLE: &'static str = "agent_delegations";
    const ENTITY: &'static str = "delegation";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Cols::new()
            .id("parent_session_id", self.parent_session_id)
            .id("child_session_id", self.child_session_id)
            .push("status", self.status.as_str())
            .push("active", self.is_active())
            .time("created_at", self.created_at)
    }
}

impl Stored for ReplayManifest {
    type Id = ReplayId;
    const TABLE: &'static str = "replay_manifests";
    const ENTITY: &'static str = "replay";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Cols::new()
            .id("source_session_id", self.source_session_id)
            .id("source_execution_id", self.source_execution_id)
            .push("status", self.status.as_str())
            .time("created_at", self.created_at)
    }
}

impl Stored for Artifact {
    type Id = ArtifactId;
    const TABLE: &'static str = "artifacts";
    const ENTITY: &'static str = "artifact";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Cols::new()
            .id("session_id", self.session_id)
            .push("sha256", self.sha256.clone())
            .push("media_type", self.media_type.as_str())
            .push("size_bytes", int_u64(self.size_bytes))
            .time("created_at", self.created_at)
    }
}

impl Stored for craft_domain::entities::Checkpoint {
    type Id = craft_domain::ids::CheckpointId;
    const TABLE: &'static str = "checkpoints";
    const ENTITY: &'static str = "checkpoint";
    fn id(&self) -> Self::Id {
        self.id
    }
    fn cols(&self) -> PortResult<Cols> {
        Cols::new()
            .id("session_id", self.session_id)
            .push("kind", enum_name(&self.kind)?)
            .push(
                "last_event_sequence",
                self.last_event_sequence
                    .map_or(Val::Null, |s| int_u64(s.get())),
            )
            .time("created_at", self.created_at)
    }
}
