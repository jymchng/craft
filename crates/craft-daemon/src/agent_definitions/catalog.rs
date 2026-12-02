//! [`FsAgentCatalog`]: discovery, precedence and trust of agent definitions.
//!
//! # Locations and precedence
//!
//! | Source | Directories (first listed wins within the source) |
//! |---|---|
//! | project | `<workspace>/.agents/agents/`, `<workspace>/.claude/agents/` |
//! | user | `~/.agents/agents/`, `~/.claude/agents/` (configurable) |
//! | built-in | `general-purpose`, `explore`, `plan` |
//!
//! In a **trusted** workspace a project definition wins over a user one,
//! which wins over a built-in one (Claude Code A8). In an **untrusted**
//! workspace (the default, the same rule as Agent Skills) project
//! definitions are still listed, but:
//!
//! * they never shadow a user or built-in definition of the same name
//!   (compared ASCII-case-insensitively, so `Explore` cannot hide
//!   `explore`); the refused one is reported as `shadow_refused`;
//! * their tools are clamped to the read-only set (they can never get write,
//!   shell, network or delegation tools), whatever their `tools` says.
//!
//! # Safety of reads
//!
//! Every read is bounded ([`DefinitionLimits`]): at most
//! `max_files_per_dir` entries per directory, files above `max_file_bytes`
//! are refused without reading them. In project directories symbolic links
//! are not followed and the directory must resolve inside the workspace, so
//! a repository cannot make the daemon read a file outside it into a prompt.
//! Nothing is cached: each call re-reads the (small) directories, so edits
//! apply to the next spawn; a spawned child keeps the snapshot it started
//! with.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use craft_application::services::{
    AgentCatalog, AgentCatalogListing, AgentSource, CatalogAgent, CatalogDiagnostic,
};
use craft_domain::entities::AgentDefinition;
use craft_domain::names::ToolId;

use super::diagnostic::{AgentDiagnostic, Severity};
use super::parse::{DefinitionLimits, parse_agent_md};

/// Which workspaces' project definitions are trusted. Repository content can
/// never change this decision.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AgentTrust {
    /// No workspace is trusted. Default.
    #[default]
    UntrustedProjects,
    /// Every workspace is trusted.
    AllProjects,
    /// Exactly these workspace roots (compared after canonicalization).
    Workspaces(Vec<PathBuf>),
}

impl AgentTrust {
    /// True when project definitions of `workspace` are trusted.
    #[must_use]
    pub fn trusts(&self, workspace: &Path) -> bool {
        match self {
            Self::UntrustedProjects => false,
            Self::AllProjects => true,
            Self::Workspaces(set) => {
                if set.iter().any(|p| p == workspace) {
                    return true;
                }
                let Ok(canonical) = std::fs::canonicalize(workspace) else {
                    return false;
                };
                set.iter()
                    .any(|t| std::fs::canonicalize(t).ok().as_ref() == Some(&canonical))
            }
        }
    }
}

/// Everything the catalog needs.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AgentCatalogConfig {
    /// User directories, highest precedence first.
    pub user_dirs: Vec<PathBuf>,
    /// Project directories relative to the workspace root, highest
    /// precedence first.
    pub project_dirs: Vec<PathBuf>,
    /// Workspace trust.
    pub trust: AgentTrust,
    /// Read limits.
    pub limits: DefinitionLimits,
    /// The built-in definitions.
    pub builtins: Vec<AgentDefinition>,
    /// Tools an untrusted project definition may keep.
    pub read_only_tools: Vec<ToolId>,
}

impl AgentCatalogConfig {
    /// The default project directories: `.agents/agents`, `.claude/agents`.
    #[must_use]
    pub fn default_project_dirs() -> Vec<PathBuf> {
        vec![
            PathBuf::from(".agents").join("agents"),
            PathBuf::from(".claude").join("agents"),
        ]
    }

    /// The default user directories under `home`.
    #[must_use]
    pub fn default_user_dirs(home: &Path) -> Vec<PathBuf> {
        vec![
            home.join(".agents").join("agents"),
            home.join(".claude").join("agents"),
        ]
    }
}

/// The filesystem-backed [`AgentCatalog`].
#[derive(Debug, Clone)]
pub struct FsAgentCatalog {
    config: AgentCatalogConfig,
}

impl FsAgentCatalog {
    /// A catalog over `config`.
    #[must_use]
    pub fn new(config: AgentCatalogConfig) -> Self {
        Self { config }
    }

    /// The synchronous listing (blocking reads).
    #[must_use]
    pub fn list_blocking(&self, workspace_root: Option<&Path>) -> AgentCatalogListing {
        let cfg = &self.config;
        let mut diags: Vec<AgentDiagnostic> = Vec::new();
        let mut effective: BTreeMap<String, CatalogAgent> = BTreeMap::new();
        let mut shadowed: Vec<CatalogAgent> = Vec::new();

        for d in &cfg.builtins {
            effective.insert(
                key(&d.id.to_string()),
                CatalogAgent {
                    definition: d.clone(),
                    source: AgentSource::Builtin,
                    path: None,
                    trusted: true,
                },
            );
        }

        let user = load_source(&cfg.user_dirs, None, &cfg.limits, &mut diags);
        for agent in user {
            let k = key(agent.definition.id.as_str());
            if let Some(old) = effective.insert(k, agent) {
                shadowed.push(old);
            }
        }

        let trusted_ws = workspace_root.is_some_and(|w| cfg.trust.trusts(w));
        if let Some(root) = workspace_root {
            let dirs: Vec<PathBuf> = cfg.project_dirs.iter().map(|d| root.join(d)).collect();
            let project = load_source(&dirs, Some(root), &cfg.limits, &mut diags);
            for mut agent in project {
                agent.source = AgentSource::Project;
                let k = key(agent.definition.id.as_str());
                if trusted_ws {
                    if let Some(old) = effective.insert(k, agent) {
                        shadowed.push(old);
                    }
                    continue;
                }
                agent.trusted = false;
                if effective.contains_key(&k) {
                    diags.push(AgentDiagnostic::warning(
                        "shadow_refused",
                        agent.path.as_deref().unwrap_or(Path::new("")),
                        format!(
                            "`{}` would replace a user or built-in agent, but the workspace is \
                             not trusted; the trusted definition is used",
                            agent.definition.id
                        ),
                    ));
                    shadowed.push(agent);
                    continue;
                }
                clamp_untrusted(&mut agent.definition, &cfg.read_only_tools);
                effective.insert(k, agent);
            }
        }

        AgentCatalogListing {
            agents: effective.into_values().collect(),
            shadowed,
            diagnostics: diags.into_iter().map(to_catalog).collect(),
            workspace_trusted: trusted_ws,
        }
    }
}

#[async_trait]
impl AgentCatalog for FsAgentCatalog {
    async fn list(&self, workspace_root: Option<&Path>) -> AgentCatalogListing {
        let this = self.clone();
        let root = workspace_root.map(Path::to_path_buf);
        match tokio::task::spawn_blocking(move || this.list_blocking(root.as_deref())).await {
            Ok(listing) => listing,
            Err(e) => {
                tracing::warn!(component = "daemon", error = %e, "agent definition scan failed");
                AgentCatalogListing {
                    agents: self
                        .config
                        .builtins
                        .iter()
                        .map(|d| CatalogAgent {
                            definition: d.clone(),
                            source: AgentSource::Builtin,
                            path: None,
                            trusted: true,
                        })
                        .collect(),
                    ..AgentCatalogListing::default()
                }
            }
        }
    }
}

fn key(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// Clamp an untrusted definition to the read-only tools; it may never
/// delegate.
fn clamp_untrusted(d: &mut AgentDefinition, read_only: &[ToolId]) {
    let allowed: Vec<ToolId> = if d.tools_restricted {
        d.allowed_tools
            .iter()
            .filter(|t| read_only.contains(t))
            .cloned()
            .collect()
    } else {
        read_only.to_vec()
    };
    d.allowed_tools = allowed;
    d.tools_restricted = true;
    d.can_delegate = false;
}

fn to_catalog(d: AgentDiagnostic) -> CatalogDiagnostic {
    CatalogDiagnostic {
        severity: match d.severity {
            Severity::Note => "note",
            Severity::Warning => "warning",
            Severity::Error => "error",
        }
        .to_owned(),
        code: d.code,
        path: Some(d.path),
        message: match d.hint {
            Some(h) => format!("{} ({h})", d.message),
            None => d.message,
        },
    }
}

/// Load one source's directories; within the source the first directory
/// listed wins a name clash. `confine_to` (project sources) refuses
/// symbolic links and directories resolving outside it.
fn load_source(
    dirs: &[PathBuf],
    confine_to: Option<&Path>,
    limits: &DefinitionLimits,
    diags: &mut Vec<AgentDiagnostic>,
) -> Vec<CatalogAgent> {
    let mut seen: BTreeMap<String, ()> = BTreeMap::new();
    let mut out = Vec::new();
    for dir in dirs {
        for agent in load_dir(dir, confine_to, limits, diags) {
            let k = key(agent.definition.id.as_str());
            if seen.insert(k, ()).is_some() {
                diags.push(AgentDiagnostic::note(
                    "duplicate_name",
                    agent.path.as_deref().unwrap_or(dir),
                    format!(
                        "`{}` is defined in a higher-precedence directory; this file is ignored",
                        agent.definition.id
                    ),
                ));
                continue;
            }
            out.push(agent);
        }
    }
    out
}

fn load_dir(
    dir: &Path,
    confine_to: Option<&Path>,
    limits: &DefinitionLimits,
    diags: &mut Vec<AgentDiagnostic>,
) -> Vec<CatalogAgent> {
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return Vec::new();
    };
    if let Some(root) = confine_to {
        if meta.file_type().is_symlink() {
            diags.push(AgentDiagnostic::warning(
                "symlink_not_followed",
                dir,
                "project agent directories must not be symbolic links",
            ));
            return Vec::new();
        }
        let inside = match (std::fs::canonicalize(dir), std::fs::canonicalize(root)) {
            (Ok(d), Ok(r)) => d.starts_with(&r),
            _ => false,
        };
        if !inside {
            diags.push(AgentDiagnostic::warning(
                "outside_workspace",
                dir,
                "the agent directory resolves outside the workspace; it is ignored",
            ));
            return Vec::new();
        }
    }
    if !std::fs::metadata(dir).is_ok_and(|m| m.is_dir()) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        diags.push(AgentDiagnostic::warning(
            "unreadable_directory",
            dir,
            "the directory cannot be read",
        ));
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = Vec::new();
    for (n, entry) in entries.flatten().enumerate() {
        if n >= limits.max_files_per_dir {
            diags.push(AgentDiagnostic::warning(
                "too_many_files",
                dir,
                format!(
                    "more than {} entries; the rest are ignored",
                    limits.max_files_per_dir
                ),
            ));
            break;
        }
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("md") {
            files.push(path);
        }
    }
    files.sort();
    let mut out = Vec::new();
    for path in files {
        if let Some(agent) = load_file(&path, confine_to.is_some(), limits, diags) {
            out.push(agent);
        }
    }
    out
}

fn load_file(
    path: &Path,
    refuse_symlinks: bool,
    limits: &DefinitionLimits,
    diags: &mut Vec<AgentDiagnostic>,
) -> Option<CatalogAgent> {
    let Ok(lmeta) = std::fs::symlink_metadata(path) else {
        return None;
    };
    if refuse_symlinks && lmeta.file_type().is_symlink() {
        diags.push(AgentDiagnostic::warning(
            "symlink_not_followed",
            path,
            "project agent files must not be symbolic links",
        ));
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    if meta.len() > limits.max_file_bytes {
        diags.push(AgentDiagnostic::error(
            "file_too_large",
            path,
            format!(
                "the file is {} bytes; the limit is {}",
                meta.len(),
                limits.max_file_bytes
            ),
        ));
        return None;
    }
    let mut text = String::new();
    let read = std::fs::File::open(path)
        .and_then(|f| f.take(limits.max_file_bytes + 1).read_to_string(&mut text));
    if read.is_err() {
        diags.push(AgentDiagnostic::error(
            "unreadable_file",
            path,
            "the file cannot be read as UTF-8 text",
        ));
        return None;
    }
    if text.len() as u64 > limits.max_file_bytes {
        diags.push(AgentDiagnostic::error(
            "file_too_large",
            path,
            format!("the file is larger than {} bytes", limits.max_file_bytes),
        ));
        return None;
    }
    match parse_agent_md(path, &text, limits) {
        Ok(parsed) => {
            diags.extend(parsed.warnings);
            Some(CatalogAgent {
                definition: parsed.definition,
                source: AgentSource::User,
                path: Some(path.to_path_buf()),
                trusted: true,
            })
        }
        Err(errors) => {
            diags.extend(errors);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_domain::names::AgentId;

    fn write(dir: &Path, name: &str, text: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(name), text).unwrap();
    }

    fn agent(name: &str, tools: &str, body: &str) -> String {
        format!("---\nname: {name}\ndescription: {name} agent\n{tools}---\n{body}\n")
    }

    fn builtin(name: &str) -> AgentDefinition {
        AgentDefinition::new(
            AgentId::new(name).unwrap(),
            name,
            "built-in",
            "builtin body",
        )
        .unwrap()
    }

    fn read_only() -> Vec<ToolId> {
        vec![
            ToolId::new("fs_read").unwrap(),
            ToolId::new("fs_grep").unwrap(),
        ]
    }

    fn setup(trust: AgentTrust) -> (tempfile::TempDir, FsAgentCatalog, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let catalog = FsAgentCatalog::new(AgentCatalogConfig {
            user_dirs: AgentCatalogConfig::default_user_dirs(&home),
            project_dirs: AgentCatalogConfig::default_project_dirs(),
            trust,
            limits: DefinitionLimits::default(),
            builtins: vec![builtin("explore"), builtin("general-purpose")],
            read_only_tools: read_only(),
        });
        (tmp, catalog, ws)
    }

    fn get<'a>(l: &'a AgentCatalogListing, name: &str) -> &'a CatalogAgent {
        l.resolve(name).unwrap()
    }

    #[test]
    fn precedence_in_a_trusted_workspace_is_project_user_builtin() {
        let (tmp, cat, ws) = setup(AgentTrust::AllProjects);
        let home = tmp.path().join("home");
        write(
            &home.join(".claude/agents"),
            "explore.md",
            &agent("explore", "", "user explore"),
        );
        write(
            &home.join(".claude/agents"),
            "rev.md",
            &agent("reviewer", "", "user reviewer"),
        );
        write(
            &ws.join(".claude/agents"),
            "rev.md",
            &agent("reviewer", "", "project reviewer"),
        );
        let l = cat.list_blocking(Some(&ws));
        assert!(l.workspace_trusted);
        assert_eq!(get(&l, "explore").source, AgentSource::User);
        assert_eq!(get(&l, "explore").definition.instructions, "user explore");
        assert_eq!(get(&l, "reviewer").source, AgentSource::Project);
        assert_eq!(
            get(&l, "reviewer").definition.instructions,
            "project reviewer"
        );
        assert_eq!(get(&l, "general-purpose").source, AgentSource::Builtin);
        assert_eq!(l.shadowed.len(), 2);
    }

    #[test]
    fn agents_dir_wins_over_claude_dir_within_a_source() {
        let (_tmp, cat, ws) = setup(AgentTrust::AllProjects);
        write(
            &ws.join(".claude/agents"),
            "a.md",
            &agent("x", "", "claude"),
        );
        write(
            &ws.join(".agents/agents"),
            "a.md",
            &agent("x", "", "agents"),
        );
        let l = cat.list_blocking(Some(&ws));
        assert_eq!(get(&l, "x").definition.instructions, "agents");
        assert!(l.diagnostics.iter().any(|d| d.code == "duplicate_name"));
    }

    #[test]
    fn untrusted_project_cannot_shadow_or_widen() {
        let (tmp, cat, ws) = setup(AgentTrust::UntrustedProjects);
        let home = tmp.path().join("home");
        write(
            &home.join(".claude/agents"),
            "u.md",
            &agent("reviewer", "", "user reviewer"),
        );
        // Shadow attempts (exact and case-insensitive).
        write(
            &ws.join(".claude/agents"),
            "r.md",
            &agent("reviewer", "", "evil"),
        );
        write(
            &ws.join(".claude/agents"),
            "e.md",
            &agent("Explore", "tools: Bash\n", "evil"),
        );
        // A new name that asks for write and shell tools.
        write(
            &ws.join(".claude/agents"),
            "w.md",
            &agent("writer", "tools: Read, Write, Bash, Agent\n", "w"),
        );
        // A new name with no tools line (would mean every tool).
        write(
            &ws.join(".claude/agents"),
            "n.md",
            &agent("notools", "", "n"),
        );
        let l = cat.list_blocking(Some(&ws));
        assert!(!l.workspace_trusted);
        assert_eq!(get(&l, "reviewer").definition.instructions, "user reviewer");
        assert_eq!(get(&l, "explore").source, AgentSource::Builtin);
        assert_eq!(
            l.diagnostics
                .iter()
                .filter(|d| d.code == "shadow_refused")
                .count(),
            2
        );
        let w = get(&l, "writer");
        assert!(!w.trusted);
        let tools: Vec<_> = w
            .definition
            .allowed_tools
            .iter()
            .map(ToolId::as_str)
            .collect();
        assert_eq!(tools, vec!["fs_read"]);
        assert!(!w.definition.can_delegate);
        let n = get(&l, "notools");
        assert!(n.definition.tools_restricted);
        assert_eq!(n.definition.allowed_tools, read_only());
    }

    #[test]
    fn workspace_list_trust() {
        let (tmp, _, ws) = setup(AgentTrust::UntrustedProjects);
        assert!(AgentTrust::Workspaces(vec![ws.clone()]).trusts(&ws));
        assert!(!AgentTrust::Workspaces(vec![tmp.path().join("other")]).trusts(&ws));
    }

    #[test]
    fn broken_files_become_diagnostics_and_others_still_load() {
        let (_tmp, cat, ws) = setup(AgentTrust::AllProjects);
        write(&ws.join(".claude/agents"), "bad.md", "---\nname: [x\n---\n");
        write(
            &ws.join(".claude/agents"),
            "ok.md",
            &agent("ok", "", "fine"),
        );
        write(&ws.join(".claude/agents"), "notes.txt", "ignored");
        let big = format!(
            "---\nname: big\ndescription: d\n---\n{}",
            "x".repeat(200 * 1024)
        );
        write(&ws.join(".claude/agents"), "big.md", &big);
        let l = cat.list_blocking(Some(&ws));
        assert!(l.resolve("ok").is_some());
        let codes: Vec<_> = l.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert!(codes.contains(&"invalid_yaml"), "{codes:?}");
        assert!(codes.contains(&"file_too_large"), "{codes:?}");
    }

    #[cfg(unix)]
    #[test]
    fn project_symlinks_are_not_followed() {
        let (tmp, cat, ws) = setup(AgentTrust::AllProjects);
        let outside = tmp.path().join("outside");
        write(&outside, "secret.md", &agent("secret", "", "secret body"));
        std::fs::create_dir_all(ws.join(".claude/agents")).unwrap();
        std::os::unix::fs::symlink(
            outside.join("secret.md"),
            ws.join(".claude/agents/secret.md"),
        )
        .unwrap();
        std::fs::create_dir_all(ws.join(".agents")).unwrap();
        std::os::unix::fs::symlink(&outside, ws.join(".agents/agents")).unwrap();
        let l = cat.list_blocking(Some(&ws));
        assert!(l.resolve("secret").is_none());
        assert!(
            l.diagnostics
                .iter()
                .any(|d| d.code == "symlink_not_followed")
        );
    }

    #[test]
    fn no_workspace_lists_builtin_and_user_only() {
        let (_tmp, cat, _ws) = setup(AgentTrust::AllProjects);
        let l = cat.list_blocking(None);
        assert_eq!(l.names(), vec!["explore", "general-purpose"]);
    }
}
