//! A service context for the supervisor's own use of application services
//! (`TurnService::begin_execution`, `RecoveryService::recover`).
//!
//! The application services take a [`ServiceContext`] whose collaborators
//! include the supervisor itself (`RuntimeControl`, `TurnScheduler`). The
//! supervisor must not depend on itself, so it builds a *detached* context
//! over the same ports whose out-calls are inert: none of the services the
//! supervisor uses calls them (they exist for client-originated commands, which
//! go through the server's own context).

use std::sync::Arc;

use async_trait::async_trait;
use craft_application::ports::{IdGenerator, PortError, PortResult};
use craft_application::services::{
    Collaborators, ControlAck, DomainRulesOnly, Ports, RuntimeControl, ServiceContext,
    ServiceLimits, SteerInput, TurnScheduler, WorkspaceOps, WorkspaceProvision, WorkspaceSource,
};
use craft_domain::clock::Clock;
use craft_domain::entities::{ApprovalRequest, Project, Workspace};
use craft_domain::ids::{RuntimeId, SessionId, TurnId};

#[derive(Debug)]
struct InertControl;

#[async_trait]
impl RuntimeControl for InertControl {
    async fn interrupt_turn(
        &self,
        _session: &SessionId,
        _turn: &TurnId,
        _reason: Option<&str>,
    ) -> PortResult<ControlAck> {
        Ok(ControlAck::NoRuntime)
    }

    async fn cancel_work(
        &self,
        _session: &SessionId,
        _reason: Option<&str>,
    ) -> PortResult<ControlAck> {
        Ok(ControlAck::NoRuntime)
    }

    async fn terminate_runtime(
        &self,
        _session: &SessionId,
        _runtime: &RuntimeId,
        _reason: Option<&str>,
    ) -> PortResult<ControlAck> {
        Ok(ControlAck::NoRuntime)
    }

    async fn deliver_input(
        &self,
        _session: &SessionId,
        _turn: &TurnId,
        _input: &SteerInput,
    ) -> PortResult<ControlAck> {
        Ok(ControlAck::NoRuntime)
    }

    async fn notify_approval_resolved(
        &self,
        _session: &SessionId,
        _approval: &ApprovalRequest,
    ) -> PortResult<()> {
        Ok(())
    }
}

#[derive(Debug)]
struct InertScheduler;

#[async_trait]
impl TurnScheduler for InertScheduler {
    async fn enqueue(&self, _session: &SessionId, _turn: &TurnId) -> PortResult<()> {
        Ok(())
    }
}

#[derive(Debug)]
struct NoWorkspaces;

#[async_trait]
impl WorkspaceOps for NoWorkspaces {
    async fn provision(
        &self,
        _project: &Project,
        _name: &str,
        _source: &WorkspaceSource,
    ) -> PortResult<WorkspaceProvision> {
        Err(PortError::Unsupported(
            "the supervisor does not provision workspaces".to_owned(),
        ))
    }

    async fn remove(&self, _workspace: &Workspace, _discard_changes: bool) -> PortResult<()> {
        Err(PortError::Unsupported(
            "the supervisor does not remove workspaces".to_owned(),
        ))
    }
}

/// Build the detached context.
#[must_use]
pub fn detached_context(
    ports: Ports,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGenerator>,
) -> Arc<ServiceContext> {
    Arc::new(ServiceContext::new(
        ports,
        Collaborators {
            runtime_control: Arc::new(InertControl),
            scheduler: Arc::new(InertScheduler),
            workspace_ops: Arc::new(NoWorkspaces),
            approval_policy: Arc::new(DomainRulesOnly),
        },
        clock,
        ids,
        ServiceLimits::default(),
    ))
}
