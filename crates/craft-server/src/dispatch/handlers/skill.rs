//! `skill.*` handlers.
//!
//! `skill.list` reads the [`SkillCatalog`] port (attached by the daemon). The
//! workspace whose project skills are listed comes from `session_id` (its
//! workspace) or `workspace_id`; both are authorized through the application
//! services. Without either, only user-level and built-in skills are listed.
//! Without a catalog the method answers `unsupported_capability`.

use std::path::PathBuf;

use craft_application::ports::{
    MissingSkill, ShadowedSkill, SkillCatalog, SkillListing, SkillProblem, SkillProvenance,
    SkillSummary,
};
use craft_application::services::ServiceError;
use craft_domain::ids::{SessionId, WorkspaceId};
use craft_protocol::dto::{
    DefinitionScope, MissingSkillInfo, ShadowedSkillInfo, SkillInfo, SkillProblemInfo,
};
use craft_protocol::methods::{CatalogScopeParams, Request, Response, SkillListResult};

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::{HandlerResult, dom};

/// Most problems returned by one `skill.list`.
const MAX_PROBLEMS: usize = 200;

const fn scope(p: SkillProvenance) -> DefinitionScope {
    match p {
        SkillProvenance::Project => DefinitionScope::Project,
        SkillProvenance::User => DefinitionScope::User,
        SkillProvenance::BuiltIn => DefinitionScope::Builtin,
    }
}

fn info(s: &SkillSummary) -> SkillInfo {
    SkillInfo {
        name: s.name.to_string(),
        description: s.description.clone(),
        scope: scope(s.provenance),
        required_tools: Vec::new(),
        trusted: s.trusted,
        available: s.available,
        problem: s.problem.clone(),
        integrity: Some(s.integrity.clone()),
        lock_source: s.lock_source.clone(),
        lock_source_type: s.lock_source_type.clone(),
        argument_hint: s.argument_hint.clone(),
        allowed_tools: s.allowed_tools.clone(),
        user_invocable_only: s.user_invocable_only,
        path: Some(s.path.display().to_string()),
        size_bytes: Some(s.size_bytes),
    }
}

fn shadowed(s: &ShadowedSkill) -> ShadowedSkillInfo {
    ShadowedSkillInfo {
        name: s.name.to_string(),
        scope: scope(s.provenance),
        path: s.path.display().to_string(),
        shadowed_by: s.shadowed_by.display().to_string(),
    }
}

fn missing(m: &MissingSkill) -> MissingSkillInfo {
    MissingSkillInfo {
        name: m.name.clone(),
        scope: scope(m.provenance),
        source: m.source.clone(),
        source_type: m.source_type.clone(),
    }
}

fn problem(p: &SkillProblem) -> SkillProblemInfo {
    SkillProblemInfo {
        severity: p.severity.clone(),
        code: p.code.clone(),
        path: p.path.display().to_string(),
        skill: p.skill.clone(),
        message: p.message.clone(),
    }
}

/// Map a listing to the wire result.
pub(crate) fn list_result(listing: &SkillListing, with_workspace: bool) -> SkillListResult {
    SkillListResult {
        items: listing.skills.iter().map(info).collect(),
        shadowed: listing.shadowed.iter().map(shadowed).collect(),
        missing: listing.missing.iter().map(missing).collect(),
        problems: listing
            .problems
            .iter()
            .take(MAX_PROBLEMS)
            .map(problem)
            .collect(),
        workspace_trusted: with_workspace.then_some(listing.workspace_trusted),
    }
}

/// The local directory of the workspace the request names, authorized.
async fn workspace_dir(call: &Call<'_>, p: &CatalogScopeParams) -> HandlerResult<Option<PathBuf>> {
    let principal = &call.principal;
    let workspace_id: Option<WorkspaceId> = match (&p.session_id, &p.workspace_id) {
        (Some(sid), _) => {
            let sid: SessionId = dom(sid.as_str(), "session_id")?;
            let session = call.svc.sessions.get(principal, &sid).await?;
            Some(session.value.workspace_id)
        }
        (None, Some(wid)) => Some(dom(wid.as_str(), "workspace_id")?),
        (None, None) => None,
    };
    let Some(wid) = workspace_id else {
        if let Some(pid) = &p.project_id {
            // Authorize the project even though only user skills are listed.
            let pid = dom(pid.as_str(), "project_id")?;
            call.svc.projects.get(principal, &pid).await?;
        }
        return Ok(None);
    };
    let ws = call.svc.workspaces.get(principal, &wid).await?;
    Ok(Some(PathBuf::from(ws.working_directory)))
}

fn catalog<'a>(call: &'a Call<'_>) -> HandlerResult<&'a dyn SkillCatalog> {
    call.shared.skills.as_deref().ok_or_else(|| {
        ServiceError::unsupported("no skill catalog is attached to this server").into()
    })
}

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    Ok(match request {
        Request::SkillList(p) => {
            let catalog = catalog(call)?;
            let dir = workspace_dir(call, &p).await?;
            let listing = catalog.list(dir.as_deref()).await?;
            Response::SkillList(list_result(&listing, dir.is_some()))
        }
        other => return Err(not_implemented(other.method().as_str(), "skill namespace").into()),
    })
}
