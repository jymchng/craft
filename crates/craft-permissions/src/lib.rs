//! # craft-permissions
//!
//! The policy engine, shell-aware command matcher, approval broker and audit
//! trail behind every tool call (PRD section 16). No tool may run without
//! passing through [`PermissionBroker::authorize`]; the only way to obtain the
//! [`ExecutionPermit`] that execution APIs demand is
//! [`Authorization::Granted`].
//!
//! | Module | Contents |
//! |---|---|
//! | [`matcher`] | conservative shell tokenizer, command / path / network / tool patterns |
//! | [`engine`] | [`PolicyEngine`]: deterministic, explained policy evaluation |
//! | [`broker`] | [`PermissionBroker`]: authorize, resolve, wait, expire, cancel |
//! | [`sink`], [`store`], [`audit`] | the traits the control plane implements, plus in-memory versions |
//! | [`grant`] | "allow for session / workspace / project / command" grants |
//! | [`permit`] | [`ExecutionPermit`] |
//! | [`profile`] | tool side-effect and replay classification |
//! | [`preapproval`] | turn-scoped pre-approvals from skills' `allowed-tools` |
//!
//! See `docs/architecture/permissions-and-approvals.md` for the design.
//!
//! # Evaluating a policy
//!
//! A rule that allows `ls` does not allow `ls; rm -rf /`:
//!
//! ```
//! use std::sync::Arc;
//! use craft_domain::clock::test_epoch;
//! use craft_domain::entities::{
//!     CategoryFilter, PermissionCategory, PermissionPolicy, PolicyEffect, PolicyScope,
//!     TargetFilter,
//! };
//! use craft_domain::ids::{PolicyId, ProjectId, SessionId, UserId, WorkspaceId};
//! use craft_observability::Redactor;
//! use craft_permissions::matcher::{PatternKind, TargetPattern};
//! use craft_permissions::{
//!     Decision, PermissionRequest, PolicyEngine, PolicyRule, RequestScope, Target,
//! };
//!
//! let now = test_epoch();
//! let allow_ls = PolicyRule {
//!     policy: PermissionPolicy {
//!         id: PolicyId::new(),
//!         scope: PolicyScope::Global,
//!         category: CategoryFilter::Only(PermissionCategory::ShellExecution),
//!         target: TargetFilter::Any,
//!         effect: PolicyEffect::Allow,
//!         expires_at: None,
//!         reason: None,
//!         created_by: UserId::new(),
//!         created_at: now,
//!     },
//!     pattern: Some(TargetPattern::parse(PatternKind::Command, "ls *")?),
//! };
//! let engine = PolicyEngine::new(PolicyEffect::Ask, Arc::new(Redactor::new()?))
//!     .with_rules(vec![allow_ls]);
//!
//! let scope = RequestScope {
//!     session_id: SessionId::new(),
//!     project_id: ProjectId::new(),
//!     workspace_id: WorkspaceId::new(),
//!     agent: None,
//! };
//! let run = |line: &str| {
//!     let req = PermissionRequest::new(scope.clone(), PermissionCategory::ShellExecution)
//!         .with_target(Target::Command(line.to_owned()));
//!     engine.evaluate(&req, now)
//! };
//!
//! assert_eq!(run("ls -la src").decision, Decision::Allow);
//! assert_eq!(run("ls; rm -rf /").decision, Decision::Ask);   // second command is unmatched
//! assert_eq!(run("ls $(rm -rf /)").decision, Decision::Ask); // substitution: never matched through
//! println!("{}", run("ls; rm -rf /").explain());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Asking, approving, resuming
//!
//! ```
//! use std::sync::Arc;
//! use craft_domain::authz::AccessLevel;
//! use craft_domain::clock::{Clock, ManualClock};
//! use craft_domain::entities::{Approver, PermissionCategory};
//! use craft_domain::ids::{ProjectId, RuntimeId, SessionId, TurnId, UserId, WorkspaceId};
//! use craft_domain::names::AgentId;
//! use craft_observability::Redactor;
//! use craft_permissions::{
//!     ApprovalVerdict, AuthContext, Authorization, BrokerConfig, InMemoryApprovalSink,
//!     InMemoryAuditSink, InMemoryPolicyStore, PermissionBroker, PermissionRequest,
//!     RequestScope, Target,
//! };
//! use tokio_util::sync::CancellationToken;
//!
//! # tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
//! let clock = Arc::new(ManualClock::at_epoch());
//! let broker = PermissionBroker::new(
//!     Arc::new(InMemoryApprovalSink::new()),   // the control plane supplies a durable one
//!     Arc::new(InMemoryPolicyStore::new()),
//!     Arc::new(InMemoryAuditSink::new()),
//!     clock.clone(),
//!     Arc::new(Redactor::new()?),
//!     BrokerConfig::default(),
//! );
//! let scope = RequestScope {
//!     session_id: SessionId::new(),
//!     project_id: ProjectId::new(),
//!     workspace_id: WorkspaceId::new(),
//!     agent: None,
//! };
//! let request = PermissionRequest::new(scope, PermissionCategory::ShellExecution)
//!     .with_target(Target::Command("cargo publish".into()));
//! let ctx = AuthContext::new(TurnId::new(), RuntimeId::new(), AgentId::new("coder")?);
//!
//! // No policy matches, the default is "ask": the call parks on an approval.
//! let Authorization::Pending { approval_id, .. } =
//!     broker.authorize(request.clone(), &ctx).await?
//! else {
//!     unreachable!("default policy is ask");
//! };
//!
//! // Any client with the right access level approves; the runtime resumes.
//! let approver = Approver { user_id: UserId::new(), access_level: AccessLevel::Approver, client_id: None };
//! broker.resolve(approval_id, approver, ApprovalVerdict::approve(), clock.now()).await?;
//! let resolved = broker.wait_for_resolution(approval_id, &CancellationToken::new()).await?;
//! let Authorization::Granted { permit, .. } = resolved.into_authorization() else {
//!     unreachable!("approved");
//! };
//! permit.validate(&request, clock.now())?; // the permit is bound to this exact request
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! # })?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # A permit cannot be forged
//!
//! ```compile_fail
//! use craft_permissions::ExecutionPermit;
//! // Private fields and `#[non_exhaustive]`: there is no way to build one.
//! let _permit = ExecutionPermit { };
//! ```
#![warn(missing_docs)]

pub mod audit;
pub mod broker;
pub mod engine;
pub mod error;
pub mod grant;
pub mod matcher;
pub mod permit;
pub mod preapproval;
pub mod profile;
pub mod request;
pub mod sink;
pub mod store;

pub use audit::{AuditKind, AuditRecord, AuditSink, InMemoryAuditSink};
pub use broker::{
    ApprovalVerdict, Authorization, BrokerConfig, DenialCause, PermissionBroker, Resolution,
    Resolved,
};
pub use engine::{
    Decision, Evaluation, PLAN_MODE_REASON, PartEvaluation, PolicyEngine, PolicyRule, ReasonKind,
};
pub use error::{AuditError, PermissionError, SinkError, StoreError};
pub use grant::{
    GrantError, GrantLimits, GrantScope, GrantSpec, GrantTarget, build_grant_rules,
    grant_rules_for_approval, offered_scopes,
};
pub use permit::{ExecutionPermit, PermitError, PermitSource, request_fingerprint};
pub use preapproval::{
    PreApproval, PreApprovalContext, PreApprovalSet, PreApprovalSource,
    pre_approvals_from_allowed_tools,
};
pub use request::{AuthContext, PermissionRequest, RequestScope, Target};
pub use sink::{
    ApprovalRecord, ApprovalSink, ApprovalSubject, DecisionApplied, DecisionRequest,
    InMemoryApprovalSink, apply_decision,
};
pub use store::{InMemoryPolicyStore, PolicyStore};
