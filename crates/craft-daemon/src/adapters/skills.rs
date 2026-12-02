//! [`SkillsAdapter`]: the one `craft_skills::SkillRegistry` behind the
//! runtime's `SkillProvider` (context for turns), the application's
//! `SkillCatalog` (`skill.list`) and the turn-scoped pre-approvals of
//! activated skills' `allowed-tools` ([`SkillPreApprovals`](super::SkillPreApprovals)).
//!
//! The registry does synchronous, bounded file I/O; every call runs it on a
//! blocking thread and awaits it (no detached work). Only `skill.list`
//! (`SkillCatalog::list` / `reload`) hashes skill directories; the prompt
//! path (`SkillProvider`) only scans and uses cached hashes. Project skills are read
//! from the workspace root on the daemon's host file system.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use craft_application::ports::{
    MissingSkill, PortError, PortResult, ShadowedSkill, SkillCatalog, SkillListing, SkillProblem,
    SkillProvenance, SkillReload, SkillSummary,
};
use craft_domain::entities::SkillActivation;
use craft_domain::names::SkillId;
use craft_runtime::context::{ContextSnippet, ContributionContext, SkillProvider, SnippetKind};
use craft_skills::{
    Activation, ContextPlan, Diagnostic, Provenance, RequestedSkill, Severity, SkillAllowedTools,
    SkillEntry, SkillRegistry, SkillSet,
};

/// Skills for the runtime and the server.
#[derive(Debug, Clone)]
pub struct SkillsAdapter {
    registry: SkillRegistry,
}

const fn provenance(p: Provenance) -> SkillProvenance {
    match p {
        Provenance::Project => SkillProvenance::Project,
        Provenance::User => SkillProvenance::User,
        Provenance::BuiltIn => SkillProvenance::BuiltIn,
    }
}

fn summary(e: &SkillEntry) -> Option<SkillSummary> {
    let s = &e.skill;
    Some(SkillSummary {
        name: SkillId::new(s.name()).ok()?,
        description: s.manifest.description.clone(),
        provenance: provenance(s.provenance),
        trusted: e.trusted,
        available: s.available(),
        problem: s.problem.clone(),
        integrity: s.integrity.label().to_owned(),
        lock_source: s.lock_source.clone(),
        lock_source_type: s.lock_source_type.clone(),
        argument_hint: s.manifest.argument_hint.clone(),
        allowed_tools: s.manifest.allowed_tools.clone(),
        user_invocable_only: s.manifest.disable_model_invocation,
        path: s.dir.clone(),
        file_count: u64::try_from(s.file_count).unwrap_or(u64::MAX),
        size_bytes: s.size_bytes,
    })
}

fn problem(d: &Diagnostic) -> SkillProblem {
    let severity = match d.severity {
        Severity::Info => "info",
        Severity::Warning => "warning",
        Severity::Error => "error",
    };
    SkillProblem {
        severity: severity.to_owned(),
        code: d.code.to_owned(),
        path: d.path.clone(),
        skill: d.skill.clone(),
        message: match &d.hint {
            Some(h) => format!("{} (hint: {h})", d.message),
            None => d.message.clone(),
        },
    }
}

fn listing(set: &SkillSet) -> SkillListing {
    SkillListing {
        skills: set.entries.values().filter_map(summary).collect(),
        shadowed: set
            .shadowed
            .iter()
            .filter_map(|s| {
                Some(ShadowedSkill {
                    name: SkillId::new(&s.name).ok()?,
                    path: s.hidden.clone(),
                    provenance: provenance(s.hidden_provenance),
                    shadowed_by: s.winner.clone(),
                })
            })
            .collect(),
        missing: set
            .missing
            .iter()
            .map(|m| MissingSkill {
                name: m.name.clone(),
                provenance: provenance(m.provenance),
                source: m.source.clone(),
                source_type: m.source_type.clone(),
            })
            .collect(),
        problems: set.diagnostics.iter().map(problem).collect(),
        workspace_trusted: set.workspace_trusted,
    }
}

fn join_error(e: &tokio::task::JoinError) -> PortError {
    PortError::Other(format!("skill registry task failed: {e}"))
}

impl SkillsAdapter {
    /// Wrap a registry.
    #[must_use]
    pub fn new(registry: SkillRegistry) -> Self {
        Self { registry }
    }

    /// The registry.
    #[must_use]
    pub fn registry(&self) -> &SkillRegistry {
        &self.registry
    }

    async fn plan(
        &self,
        ctx: &ContributionContext,
        profile: &[SkillId],
    ) -> Option<(SkillSet, ContextPlan)> {
        self.plan_for(ctx.workspace.root.clone(), &ctx.requested_skills, profile)
            .await
            .map_err(|e| {
                tracing::warn!(component = "skills", error = %e, "skill resolution failed");
            })
            .ok()
    }

    async fn plan_for(
        &self,
        workspace: PathBuf,
        requested: &[SkillActivation],
        profile: &[SkillId],
    ) -> PortResult<(SkillSet, ContextPlan)> {
        let registry = self.registry.clone();
        let requested: Vec<RequestedSkill> = requested
            .iter()
            .map(|a| RequestedSkill {
                name: a.name.to_string(),
                arguments: a.arguments.clone(),
            })
            .collect();
        let profile: Vec<String> = profile.iter().map(ToString::to_string).collect();
        let result = tokio::task::spawn_blocking(move || {
            let names: Vec<String> = requested.iter().map(|r| r.name.clone()).collect();
            let set = registry.resolve_with(Some(&workspace), &names);
            let plan = set.plan_context(
                Activation {
                    requested: &requested,
                    profile: &profile,
                },
                &registry.config().limits,
            );
            (set, plan)
        })
        .await;
        result.map_err(|e| join_error(&e))
    }

    /// The `allowed-tools` of the skills a turn activates: the ones the user
    /// `requested` for it and the agent `profile`'s trusted skills, exactly
    /// as the turn's context plan activates them (an untrusted project skill
    /// counts only when the user requested it).
    ///
    /// # Errors
    ///
    /// The registry task failed.
    pub async fn activated_allowed_tools(
        &self,
        workspace: PathBuf,
        requested: &[SkillActivation],
        profile: &[SkillId],
    ) -> PortResult<Vec<SkillAllowedTools>> {
        let (set, plan) = self.plan_for(workspace, requested, profile).await?;
        Ok(set.allowed_tools(&plan.activated))
    }

    async fn blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(&SkillRegistry) -> T + Send + 'static,
    ) -> PortResult<T> {
        let registry = self.registry.clone();
        tokio::task::spawn_blocking(move || f(&registry))
            .await
            .map_err(|e| join_error(&e))
    }
}

#[async_trait]
impl SkillProvider for SkillsAdapter {
    async fn skill_snippets(
        &self,
        ctx: &ContributionContext,
        skills: &[SkillId],
    ) -> Vec<ContextSnippet> {
        let Some((_, plan)) = self.plan(ctx, skills).await else {
            return Vec::new();
        };
        for d in &plan.diagnostics {
            tracing::info!(
                component = "skills",
                session_id = %ctx.session_id,
                code = d.code,
                skill = d.skill.as_deref().unwrap_or(""),
                "{}",
                d.message
            );
        }
        plan.snippets
            .into_iter()
            .map(|s| ContextSnippet {
                kind: SnippetKind::Skill,
                source: s.source,
                title: s.title,
                content: s.content,
                priority: s.priority,
            })
            .collect()
    }
}

#[async_trait]
impl SkillCatalog for SkillsAdapter {
    async fn list(&self, workspace: Option<&Path>) -> PortResult<SkillListing> {
        let ws: Option<PathBuf> = workspace.map(Path::to_path_buf);
        self.blocking(move |r| {
            let _ = r.reload_and_verify(ws.as_deref());
            listing(&r.resolve_for(ws.as_deref()))
        })
        .await
    }

    async fn get(
        &self,
        workspace: Option<&Path>,
        name: &SkillId,
    ) -> PortResult<Option<SkillSummary>> {
        let ws: Option<PathBuf> = workspace.map(Path::to_path_buf);
        let name = name.to_string();
        self.blocking(move |r| r.get(ws.as_deref(), &name).as_ref().and_then(summary))
            .await
    }

    async fn reload(&self, workspace: Option<&Path>) -> PortResult<SkillReload> {
        let ws: Option<PathBuf> = workspace.map(Path::to_path_buf);
        self.blocking(move |r| {
            let report = r.reload_and_verify(ws.as_deref());
            SkillReload {
                added: report.added,
                removed: report.removed,
                changed: report.changed,
                problems: report.diagnostics.iter().map(problem).collect(),
            }
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_domain::ids::{ExecutorId, SessionId, WorkspaceId};
    use craft_domain::names::AgentId;
    use craft_runtime::seam::WorkspaceRef;
    use craft_skills::{SkillTrust, SkillsConfig};

    fn write_skill(root: &Path, name: &str, extra: &str, body: &str) {
        let dir = root.join(".agents/skills").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: The {name} skill.\n{extra}---\n{body}\n"),
        )
        .unwrap();
    }

    fn ctx(root: &Path, requested: &[&str]) -> ContributionContext {
        ContributionContext {
            session_id: SessionId::new(),
            workspace: WorkspaceRef {
                workspace_id: WorkspaceId::new(),
                root: root.to_path_buf(),
                executor_id: ExecutorId::new(),
            },
            agent_id: AgentId::new("build").unwrap(),
            latest_user_text: String::new(),
            requested_skills: requested
                .iter()
                .map(|n| SkillActivation {
                    name: SkillId::new(*n).unwrap(),
                    arguments: None,
                })
                .collect(),
        }
    }

    #[tokio::test]
    async fn provider_and_catalog_share_the_registry() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "lint",
            "allowed-tools: fs_read\n",
            "Run the linter.",
        );
        let adapter = SkillsAdapter::new(SkillRegistry::new(
            SkillsConfig::default().with_trust(SkillTrust::AllProjects),
        ));
        let none = adapter.skill_snippets(&ctx(dir.path(), &[]), &[]).await;
        assert_eq!(none.len(), 1);
        assert!(none[0].content.contains("`lint`"));
        assert!(!none[0].content.contains("Run the linter."));
        let none_declared = adapter
            .activated_allowed_tools(dir.path().to_path_buf(), &[], &[])
            .await
            .unwrap();
        assert!(
            none_declared.is_empty(),
            "not activated: nothing pre-approved"
        );

        let on = adapter
            .skill_snippets(&ctx(dir.path(), &["lint"]), &[])
            .await;
        assert!(on.iter().any(|s| s.content.contains("Run the linter.")));
        let declared = adapter
            .activated_allowed_tools(
                dir.path().to_path_buf(),
                &ctx(dir.path(), &["lint"]).requested_skills,
                &[],
            )
            .await
            .unwrap();
        assert_eq!(
            declared,
            vec![SkillAllowedTools {
                skill: "lint".into(),
                allowed_tools: vec!["fs_read".into()],
            }]
        );

        let listing = SkillCatalog::list(&adapter, Some(dir.path()))
            .await
            .unwrap();
        assert_eq!(listing.skills.len(), 1);
        assert!(listing.skills[0].trusted);
        assert_eq!(listing.skills[0].integrity, "untracked");
        write_skill(dir.path(), "fmt", "", "Format.");
        let reload = SkillCatalog::reload(&adapter, Some(dir.path()))
            .await
            .unwrap();
        assert_eq!(reload.added, ["fmt"]);
        let got = SkillCatalog::get(&adapter, Some(dir.path()), &SkillId::new("fmt").unwrap())
            .await
            .unwrap();
        assert!(got.is_some());
    }
}
