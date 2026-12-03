//! Instruction files (`CLAUDE.md` family, WP12 T2) read **through
//! executors**, never with `std::fs` from the daemon.
//!
//! * Repository files (project, rules, local, nested) are read through the
//!   workspace's executor: its path guard confines every read to the
//!   workspace root, resolves symlinks (a link out of the workspace is
//!   refused) and applies the sensitive-path rules.
//! * Operator files (managed and user files, user rules) are read through a
//!   separate read-only [`LocalExecutor`] confined to the directories that
//!   hold them (`~/.claude`, `$XDG_CONFIG_HOME/craft`, `/etc/claude-code`,
//!   ...). Those directories are fixed when the daemon starts (they must
//!   exist then); the files in them are re-read on every request.
//!
//! The same adapter serves the runtime contributor (in the daemon and in a
//! worker process, which builds it over its own executors) and the
//! `instructions.resolve` read path of the control plane, so both see
//! exactly the same bundle.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use craft_application::ports::{InstructionResolver, PortError, PortResult};
use craft_config::{ExecutionConfig, InstructionSources, InstructionsConfig};
use craft_domain::entities::Workspace;
use craft_domain::ids::ExecutorId;
use craft_execution::{
    Actor, ExecContext, ExecutionError, Executor, ExecutorExt, ExecutorRegistry, FileKind,
    FileSystem, ListOptions, LocalExecutor,
};
use craft_instructions::{
    Activation, FsError, InstructionBundle, InstructionFs, OperatorSources, ResolveRequest,
    Resolver, ResolverConfig, SourcePolicy, paths,
};
use craft_observability::Redactor;
use craft_runtime::context::InstructionFiles;
use craft_runtime::seam::WorkspaceRef;
use craft_skills::SkillTrust;
use serde::{Deserialize, Serialize};

/// At most this many entries are listed per rule directory.
const MAX_RULE_ENTRIES: usize = 1_000;

/// What the daemon hands to the instruction adapter (and to worker
/// processes, as JSON): operator locations plus the resolver settings.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct InstructionSettings {
    /// `[instructions] enabled`.
    pub enabled: bool,
    /// Operator-owned locations (managed, user, user rules, home).
    pub operator: OperatorSources,
    /// Resolver limits and switches.
    pub resolver: ResolverConfig,
}

impl InstructionSettings {
    /// Settings from `[instructions]` with the given operator locations.
    #[must_use]
    pub fn from_config(config: &InstructionsConfig, operator: OperatorSources) -> Self {
        Self {
            enabled: config.enabled,
            operator,
            resolver: resolver_config(config),
        }
    }

    /// Instructions off (the library default when nothing is configured is
    /// *on* with no operator files; this is for tests and embedders).
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }
}

/// The resolver configuration `[instructions]` describes.
#[must_use]
pub fn resolver_config(config: &InstructionsConfig) -> ResolverConfig {
    ResolverConfig {
        sources: match config.sources {
            InstructionSources::All => SourcePolicy::All,
            InstructionSources::ClaudeMdOrAgentsMd => SourcePolicy::ClaudeMdOrAgentsMd,
            InstructionSources::ClaudeMd => SourcePolicy::ClaudeMd,
            InstructionSources::ManagedOnly => SourcePolicy::ManagedOnly,
        },
        exclude: config.exclude.clone(),
        max_file_bytes: config.max_file_bytes.max(1),
        on_demand_max_chars: usize::try_from(config.on_demand_max_chars)
            .unwrap_or(usize::MAX)
            .max(1),
        max_total_bytes: usize::try_from(config.max_total_bytes)
            .unwrap_or(usize::MAX)
            .max(1),
        ..ResolverConfig::default()
    }
}

/// Operator locations from the process environment and `[instructions]`:
/// managed files (configured, or the platform defaults), the user's
/// `~/.claude/CLAUDE.md` and `$XDG_CONFIG_HOME/craft/instructions.md`, and
/// their `rules/` directories. Used by the daemon binary only; the library
/// default reads no host file.
#[must_use]
pub fn operator_sources_from_process_env(config: &InstructionsConfig) -> OperatorSources {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_absolute());
    let xdg = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.as_ref().map(|h| h.join(".config")));
    let managed = if config.managed_files.is_empty() {
        let mut v = vec!["/etc/craft/instructions.md".to_owned()];
        if cfg!(target_os = "macos") {
            v.push("/Library/Application Support/ClaudeCode/CLAUDE.md".to_owned());
        } else {
            v.push("/etc/claude-code/CLAUDE.md".to_owned());
        }
        v
    } else {
        config.managed_files.clone()
    };
    let s = |p: PathBuf| p.to_string_lossy().into_owned();
    let mut user_files = Vec::new();
    let mut user_rule_dirs = Vec::new();
    if let Some(h) = &home {
        user_files.push(s(h.join(".claude").join("CLAUDE.md")));
        user_rule_dirs.push(s(h.join(".claude").join("rules")));
    }
    if let Some(x) = &xdg {
        user_files.push(s(x.join("craft").join("instructions.md")));
        user_rule_dirs.push(s(x.join("craft").join("rules")));
    }
    OperatorSources {
        managed_files: managed,
        user_files,
        user_rule_dirs,
        home: home.map(s),
    }
}

/// Instruction files through executors. See the module docs.
#[derive(Clone)]
pub struct ExecutorInstructionFiles {
    executors: Arc<ExecutorRegistry>,
    operator: Option<OperatorReader>,
    settings: InstructionSettings,
    trust: SkillTrust,
}

impl std::fmt::Debug for ExecutorInstructionFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExecutorInstructionFiles")
            .field("enabled", &self.settings.enabled)
            .field(
                "operator_roots",
                &self.operator.as_ref().map(|o| o.roots.len()),
            )
            .finish_non_exhaustive()
    }
}

/// The read-only executor over the operator's instruction directories.
#[derive(Clone)]
struct OperatorReader {
    roots: Vec<String>,
    executor: Arc<LocalExecutor>,
}

impl ExecutorInstructionFiles {
    /// Read repository files through `executors` and operator files through
    /// a local executor confined to the directories of `settings.operator`
    /// that exist now. `trust` is the operator's workspace trust decision
    /// (the one Agent Skills use); it only changes the trust label.
    #[must_use]
    pub fn new(
        executors: Arc<ExecutorRegistry>,
        execution: &ExecutionConfig,
        redactor: &Arc<Redactor>,
        settings: InstructionSettings,
        trust: SkillTrust,
    ) -> Self {
        let operator = operator_reader(execution, redactor, &settings.operator);
        Self {
            executors,
            operator,
            settings,
            trust,
        }
    }

    /// Whether instructions are loaded at all.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.settings.enabled
    }

    fn reader(&self, executor_id: Option<ExecutorId>) -> ExecutorFs {
        ExecutorFs {
            executors: Arc::clone(&self.executors),
            executor_id,
            operator: self.operator.clone(),
        }
    }

    fn request_for(&self, root: &Path) -> ResolveRequest {
        let mut req = ResolveRequest::new(craft_runtime::context::instructions::slash_path(root));
        req.operator = self.settings.operator.clone();
        req.trusted = self.trust.trusts(root);
        req
    }
}

fn operator_reader(
    execution: &ExecutionConfig,
    redactor: &Arc<Redactor>,
    sources: &OperatorSources,
) -> Option<OperatorReader> {
    let mut dirs: Vec<String> = sources
        .managed_files
        .iter()
        .chain(&sources.user_files)
        .map(|f| paths::parent(f))
        .chain(sources.user_rule_dirs.iter().cloned())
        .collect();
    dirs.sort();
    dirs.dedup();
    // Drop directories inside another listed one (one root each).
    let mut roots: Vec<String> = Vec::new();
    for d in dirs {
        if Path::new(&d).is_dir() && !roots.iter().any(|r| paths::is_within(r, &d)) {
            roots.retain(|r| !paths::is_within(&d, r));
            roots.push(d);
        }
    }
    let canonical: Vec<PathBuf> = roots
        .iter()
        .filter_map(|r| std::fs::canonicalize(r).ok())
        .collect();
    if canonical.is_empty() {
        return None;
    }
    let policy = craft_execution::config::policy_builder(execution, canonical)
        .redactor(Arc::clone(redactor))
        .build()
        .map_err(|e| tracing::warn!(error = %e, "operator instruction directories unavailable"))
        .ok()?;
    Some(OperatorReader {
        roots,
        executor: Arc::new(LocalExecutor::with_id(ExecutorId::new(), Arc::new(policy))),
    })
}

/// [`InstructionFs`] for one workspace.
#[derive(Clone)]
struct ExecutorFs {
    executors: Arc<ExecutorRegistry>,
    executor_id: Option<ExecutorId>,
    operator: Option<OperatorReader>,
}

impl std::fmt::Debug for ExecutorFs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExecutorFs")
            .field("executor_id", &self.executor_id)
            .finish_non_exhaustive()
    }
}

fn exec_ctx() -> ExecContext {
    ExecContext::new().with_actor(Actor {
        session_id: None,
        runtime_id: None,
        label: "instructions".to_owned(),
    })
}

fn map_err(e: ExecutionError, max: u64) -> FsError {
    match e {
        ExecutionError::PathDenied { reason, .. } => FsError::Denied(format!("{reason:?}")),
        ExecutionError::TooLarge { .. } => FsError::TooLarge { max_bytes: max },
        // Never include paths or content beyond the error's own text.
        other => FsError::Unavailable(other.to_string()),
    }
}

impl ExecutorFs {
    /// The executor that may serve `path`: the operator reader for a path
    /// inside an operator directory, the workspace's executor otherwise.
    fn files_for(&self, path: &str) -> Result<Arc<dyn Executor>, FsError> {
        if let Some(op) = &self.operator
            && op.roots.iter().any(|r| paths::is_within(r, path))
        {
            return Ok(Arc::clone(&op.executor) as Arc<dyn Executor>);
        }
        let by_id = self.executor_id.and_then(|id| self.executors.get(&id).ok());
        match by_id {
            Some(e) => Ok(e),
            None => self
                .executors
                .default_executor()
                .map_err(|e| FsError::Unavailable(format!("no executor: {e}"))),
        }
    }
}

#[async_trait]
impl InstructionFs for ExecutorFs {
    async fn read(&self, path: &str, max_bytes: u64) -> Result<Option<Vec<u8>>, FsError> {
        let executor = self.files_for(path)?;
        let files: &dyn FileSystem = executor
            .require_files()
            .map_err(|e| FsError::Unavailable(e.to_string()))?;
        match files
            .read_file(Path::new(path), Some(max_bytes), &exec_ctx())
            .await
        {
            Ok(bytes) => Ok(Some(bytes)),
            Err(ExecutionError::NotFound { .. }) => Ok(None),
            Err(e) => Err(map_err(e, max_bytes)),
        }
    }

    async fn list_markdown(&self, dir: &str) -> Result<Vec<String>, FsError> {
        let executor = self.files_for(dir)?;
        let files: &dyn FileSystem = executor
            .require_files()
            .map_err(|e| FsError::Unavailable(e.to_string()))?;
        match files
            .list_files(
                Path::new(dir),
                ListOptions {
                    recursive: true,
                    max_entries: MAX_RULE_ENTRIES,
                },
                &exec_ctx(),
            )
            .await
        {
            Ok(listing) => {
                let mut out: Vec<String> = listing
                    .entries
                    .into_iter()
                    .filter(|e| e.kind == FileKind::File && e.path.ends_with(".md"))
                    .map(|e| e.path)
                    .collect();
                out.sort();
                Ok(out)
            }
            Err(ExecutionError::NotFound { .. }) => Ok(Vec::new()),
            // A path that is not a directory has no rules.
            Err(ExecutionError::InvalidInput(_)) => Ok(Vec::new()),
            Err(e) => Err(map_err(e, 0)),
        }
    }
}

impl InstructionFiles for ExecutorInstructionFiles {
    fn fs(&self, workspace: &WorkspaceRef) -> Arc<dyn InstructionFs> {
        Arc::new(self.reader(Some(workspace.executor_id)))
    }

    fn request(&self, workspace: &WorkspaceRef) -> ResolveRequest {
        self.request_for(&workspace.root)
    }

    fn config(&self) -> &ResolverConfig {
        &self.settings.resolver
    }
}

#[async_trait]
impl InstructionResolver for ExecutorInstructionFiles {
    async fn resolve(
        &self,
        workspace: &Workspace,
        activations: &[Activation],
    ) -> PortResult<InstructionBundle> {
        if !self.settings.enabled {
            return Ok(InstructionBundle::default());
        }
        let root = PathBuf::from(&workspace.working_directory);
        if !root.is_absolute() {
            return Err(PortError::Unsupported(
                "the workspace directory is not an absolute local path".to_owned(),
            ));
        }
        let mut req = self.request_for(&root);
        req.activations = activations.to_vec();
        let fs = self.reader(workspace.executor_id);
        Ok(Resolver::new(&fs, &self.settings.resolver)
            .resolve(&req)
            .await)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn config_maps_to_the_resolver() {
        let c = InstructionsConfig {
            sources: InstructionSources::ClaudeMd,
            exclude: vec!["/x/**".into()],
            max_total_bytes: 10,
            ..InstructionsConfig::default()
        };
        let r = resolver_config(&c);
        assert_eq!(r.sources, SourcePolicy::ClaudeMd);
        assert_eq!(r.exclude, ["/x/**"]);
        assert_eq!(r.max_total_bytes, 10);
        assert_eq!(r.on_demand_max_chars, 40_000);
    }

    #[test]
    fn operator_defaults_name_the_documented_locations() {
        let s = operator_sources_from_process_env(&InstructionsConfig::default());
        assert!(
            s.managed_files
                .iter()
                .any(|f| f == "/etc/craft/instructions.md")
        );
        if let Some(home) = &s.home {
            assert!(s.user_files.contains(&format!("{home}/.claude/CLAUDE.md")));
            assert!(s.user_rule_dirs.contains(&format!("{home}/.claude/rules")));
        }
        let c = InstructionsConfig {
            managed_files: vec!["/opt/policy.md".into()],
            ..InstructionsConfig::default()
        };
        assert_eq!(
            operator_sources_from_process_env(&c).managed_files,
            ["/opt/policy.md"]
        );
    }
}
