//! Adapters: the implementations of other crates' ports that only make sense
//! in the composition root, because each one joins two crates that must not
//! depend on each other.
//!
//! | Adapter | Implements | Over |
//! |---|---|---|
//! | [`FsArtifactStore`] | `craft_application::ports::ArtifactStore` | `craft_artifacts::LocalFsArtifactStore` |
//! | [`GitWorkspaceOps`] | `craft_application::services::WorkspaceOps` | `craft_git::WorkspaceManager` |
//! | [`WorkspaceExecutor`] | `craft_execution::Executor` | one `LocalExecutor` per recorded workspace |
//! | [`ExecutorWorkspaceInspector`] | `craft_application::services::WorkspaceInspector` | [`WorkspaceExecutor`] files + `craft_git` over `ExecutorGitRunner` |
//! | [`WorkspaceAdmission`], [`AdmittingRunner`] | `craft_runtime::seam::TurnRunner` (decorator) | workspace records + [`WorkspaceExecutor`] |
//! | [`RepoConversationSource`] | `craft_runtime::context::ConversationSource` | repository ports + executor registry |
//! | [`DurableApprovalSink`] | `craft_permissions::ApprovalSink` | `ApprovalRepo`, `UnitOfWork`, `ApprovalService` |
//! | [`StoredPolicyStore`] | `craft_permissions::PolicyStore` | configured rules + `ConfigStore` |
//! | [`LogAuditSink`] | `craft_permissions::AuditSink` | structured logs |
//! | [`StoreUsageSink`] | `craft_application::ports::ProviderUsageSink` | `UsageRepo` |
//! | [`UsageAccountingGateway`] | `craft_application::ports::WorkerGateway` (decorator) | `UsageRepo` |
//! | [`StoreEventPublisher`] | `craft_application::ports::EventPublisher` | `EventStore` |
//! | [`ManagedProcessControl`] | `craft_server::ProcessControl` | `craft_execution::ProcessManager` |
//! | [`ProcessEventRecorder`] | (owned task) | `ProcessRepo`, `EventStore` |
//! | [`RegistryModelCatalog`] | `craft_application::services::ModelCatalog` | `craft_provider::ProviderRegistry` |
//! | [`RedactorSecretDetector`] | `craft_memory::SecretDetector` | built-in rules + `craft_observability::Redactor` |
//! | [`ConfigProfileAdapter`] | `craft_application::ports::ConfigProfileCatalog` | `craft_config::ConfigLoader` over [`ProfileSources`] (ADR 0031) |
//! | [`SkillsAdapter`] | `craft_runtime::context::SkillProvider`, `craft_application::ports::SkillCatalog` | `craft_skills::SkillRegistry` |

mod admission;
mod approval;
mod artifact_store;
mod catalog;
mod config_profiles;
mod conversation;
mod delegation;
mod executors;
mod instructions;
mod memory_secrets;
mod messaging;
mod process;
mod publisher;
mod skills;
mod snapshot_files;
mod usage;
mod workspace_inspector;
mod workspace_ops;

pub use admission::{AdmittingRunner, WORKSPACE_UNAVAILABLE_CODE, WorkspaceAdmission};
pub use approval::{
    DurableApprovalSink, LogAuditSink, PolicyAdmin, StoredPolicyStore, configured_rules,
    default_effect,
};
pub use artifact_store::FsArtifactStore;
pub use catalog::RegistryModelCatalog;
pub use config_profiles::{ConfigProfileAdapter, ProfileSources};
pub use conversation::{ExecutorProjectFiles, RepoConversationSource};
pub use delegation::OrchestrationBackend;
pub use executors::WorkspaceExecutor;
pub use instructions::{
    ExecutorInstructionFiles, InstructionSettings, operator_sources_from_process_env,
    resolver_config,
};
pub use memory_secrets::{REDACTOR_RULE, RedactorSecretDetector};
pub use messaging::MessagingAdapter;
pub use process::{ManagedProcessControl, ProcessEventRecorder};
pub use publisher::StoreEventPublisher;
pub use skills::SkillsAdapter;
pub use snapshot_files::{FsSnapshotBlobs, LocalWorkspaceFiles};
pub use usage::{StoreUsageSink, UsageAccountingGateway};
pub use workspace_inspector::ExecutorWorkspaceInspector;
pub use workspace_ops::GitWorkspaceOps;
