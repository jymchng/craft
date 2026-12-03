//! Configuration profiles (ADR 0031) as the services use them: listing
//! (`profile.list`) and the rules for applying a profile's values to a
//! session (`session.create`, `session.set_profile`).
//!
//! | Operation | Access | Durable effect |
//! |---|---|---|
//! | [`list`](ConfigProfileService::list) | any authenticated caller; a named session or workspace must be visible | none (read) |
//!
//! Applying a profile **materialises** its session-scoped values on the
//! session: `configuration.provider`, `.model`, `.reasoning_effort`, the
//! permission mode, and the profile's name as `configuration.profile`. A
//! profile is a starting configuration, never a restriction: nothing is
//! compared with or clamped to a parent session.

use std::path::PathBuf;
use std::sync::Arc;

use craft_domain::entities::{PermissionMode, SessionConfig, is_valid_config_profile_name};
use craft_domain::ids::{SessionId, WorkspaceId};

use super::context::ServiceContext;
use super::error::{ServiceError, ServiceResult};
use super::principal::Principal;
use super::project::WorkspaceService;
use crate::ports::{
    ConfigProfileCatalog, ConfigProfileListing, ConfigProfileResolution, ProfileSessionValues,
    SessionProfileDefaults,
};

/// The request field naming a configuration profile.
pub const PROFILE_FIELD: &str = "profile";

/// Which workspace's project files `profile.list` reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProfileScope {
    /// The workspace of this session.
    pub session_id: Option<SessionId>,
    /// This workspace (ignored when `session_id` is set).
    pub workspace_id: Option<WorkspaceId>,
}

/// `profile.list`. Without a catalog every operation answers `unsupported`.
#[derive(Clone)]
pub struct ConfigProfileService {
    ctx: Arc<ServiceContext>,
    catalog: Option<Arc<dyn ConfigProfileCatalog>>,
}

impl std::fmt::Debug for ConfigProfileService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConfigProfileService")
            .field("catalog", &self.catalog.is_some())
            .finish_non_exhaustive()
    }
}

impl ConfigProfileService {
    /// New service; `catalog: None` disables it.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>, catalog: Option<Arc<dyn ConfigProfileCatalog>>) -> Self {
        Self { ctx, catalog }
    }

    /// Whether a catalog is attached.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.catalog.is_some()
    }

    /// The attached catalog.
    #[must_use]
    pub fn catalog(&self) -> Option<Arc<dyn ConfigProfileCatalog>> {
        self.catalog.clone()
    }

    /// Every configuration profile, including those the project and
    /// workspace files of `scope` define or refine.
    ///
    /// # Errors
    ///
    /// `unsupported` without a catalog, `not_found` for an invisible session
    /// or workspace, `unavailable` when a file cannot be read.
    pub async fn list(
        &self,
        principal: &Principal,
        scope: ProfileScope,
    ) -> ServiceResult<ConfigProfileListing> {
        let catalog = self
            .catalog
            .as_deref()
            .ok_or_else(|| ServiceError::unsupported("no configuration profiles are available"))?;
        let workspace_id = match (scope.session_id, scope.workspace_id) {
            (Some(sid), _) => Some(
                self.ctx
                    .authorize_session(principal, &sid, craft_domain::authz::Operation::Get)
                    .await?
                    .0
                    .value
                    .workspace_id,
            ),
            (None, wid) => wid,
        };
        let dir = match workspace_id {
            Some(wid) => Some(PathBuf::from(
                WorkspaceService::new(Arc::clone(&self.ctx))
                    .get(principal, &wid)
                    .await?
                    .working_directory,
            )),
            None => None,
        };
        Ok(catalog.list(dir.as_deref()).await?)
    }
}

/// Validate a profile name from a request.
pub(crate) fn check_profile_name(name: &str) -> ServiceResult<()> {
    if is_valid_config_profile_name(name) {
        Ok(())
    } else {
        Err(ServiceError::validation(
            PROFILE_FIELD,
            "a configuration profile name is 1 to 64 letters, digits, `_` or `-`",
        ))
    }
}

/// Resolve `name` for a session in `workspace`, mapping an unknown or broken
/// profile to a `validation_error` on `profile`.
pub(crate) async fn resolve_profile(
    catalog: &dyn ConfigProfileCatalog,
    workspace: Option<&std::path::Path>,
    name: &str,
) -> ServiceResult<ProfileSessionValues> {
    check_profile_name(name)?;
    match catalog.resolve(workspace, name).await? {
        ConfigProfileResolution::Resolved(values) => Ok(values),
        ConfigProfileResolution::Unknown { available } => {
            let listed = if available.is_empty() {
                "no profiles are defined".to_owned()
            } else {
                format!("available: {}", available.join(", "))
            };
            Err(ServiceError::validation(
                PROFILE_FIELD,
                format!("unknown configuration profile `{name}`; {listed}"),
            )
            .with_detail("code", "unknown_profile")
            .with_detail("profile", name)
            .with_detail("available", available))
        }
        ConfigProfileResolution::Invalid { problems } => Err(ServiceError::validation(
            PROFILE_FIELD,
            format!(
                "configuration profile `{name}` has problems: {}",
                problems.join("; ")
            ),
        )
        .with_detail("code", "invalid_profile")
        .with_detail("profile", name)
        .with_detail("problems", problems)),
    }
}

/// What a new session starts with once its profile is applied.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AppliedProfile {
    /// The configuration, with `config_profile` set.
    pub config: SessionConfig,
    /// The permission mode to start in, when not `default`.
    pub permission_mode: Option<PermissionMode>,
}

/// Fill a new session's configuration: explicit request values win, then the
/// profile's values, then the daemon's base defaults (effort and permission
/// mode only; provider and model fall back when a turn runs).
pub(crate) fn apply_to_new_session(
    mut config: SessionConfig,
    explicit_mode: Option<PermissionMode>,
    profile: Option<(&str, &ProfileSessionValues)>,
    base: &ProfileSessionValues,
) -> AppliedProfile {
    let empty = ProfileSessionValues::default();
    let values = profile.map_or(&empty, |(_, v)| v);
    if config.provider.is_none() {
        config.provider.clone_from(&values.provider);
    }
    if config.model.is_none() {
        config.model.clone_from(&values.model);
    }
    if config.reasoning_effort.is_none() {
        config.reasoning_effort = values.reasoning_effort.or(base.reasoning_effort);
    }
    config.config_profile = profile.map(|(name, _)| name.to_owned());
    let permission_mode = explicit_mode
        .or(values.permission_mode)
        .or(base.permission_mode)
        .filter(|m| *m != PermissionMode::Default);
    AppliedProfile {
        config,
        permission_mode,
    }
}

/// The profile of a new root session: the request's, else the daemon's
/// selection; resolved, and applied over the request.
pub(crate) async fn apply_for_create(
    catalog: Option<&dyn ConfigProfileCatalog>,
    workspace: Option<&std::path::Path>,
    requested: Option<&str>,
    config: SessionConfig,
    explicit_mode: Option<PermissionMode>,
) -> ServiceResult<AppliedProfile> {
    let Some(catalog) = catalog else {
        if let Some(name) = requested {
            check_profile_name(name)?;
            return Err(ServiceError::validation(
                PROFILE_FIELD,
                format!(
                    "unknown configuration profile `{name}`: this server has no configuration profiles"
                ),
            )
            .with_detail("code", "unknown_profile")
            .with_detail("profile", name));
        }
        return Ok(apply_to_new_session(
            config,
            explicit_mode,
            None,
            &ProfileSessionValues::default(),
        ));
    };
    let SessionProfileDefaults {
        profile: default_name,
        values: default_values,
        base,
    } = catalog.defaults();
    match requested {
        Some(name) => {
            let values = resolve_profile(catalog, workspace, name).await?;
            Ok(apply_to_new_session(
                config,
                explicit_mode,
                Some((name, &values)),
                &base,
            ))
        }
        None => Ok(apply_to_new_session(
            config,
            explicit_mode,
            default_name.as_deref().map(|n| (n, &default_values)),
            &base,
        )),
    }
}

#[cfg(test)]
mod tests {
    use craft_domain::entities::ReasoningEffort;
    use craft_domain::names::{ModelId, ProviderId};

    use super::*;

    fn values() -> ProfileSessionValues {
        ProfileSessionValues {
            provider: Some(ProviderId::new("local").unwrap()),
            model: Some(ModelId::new("small").unwrap()),
            reasoning_effort: Some(ReasoningEffort::Low),
            permission_mode: Some(PermissionMode::Plan),
        }
    }

    #[test]
    fn explicit_values_beat_the_profile_which_beats_the_base() {
        let explicit = SessionConfig {
            model: Some(ModelId::new("mine").unwrap()),
            ..SessionConfig::default()
        };
        let base = ProfileSessionValues {
            reasoning_effort: Some(ReasoningEffort::High),
            permission_mode: Some(PermissionMode::AcceptEdits),
            ..ProfileSessionValues::default()
        };
        let applied = apply_to_new_session(explicit, None, Some(("fast", &values())), &base);
        assert_eq!(applied.config.model.as_ref().unwrap().as_str(), "mine");
        assert_eq!(applied.config.provider.as_ref().unwrap().as_str(), "local");
        assert_eq!(applied.config.reasoning_effort, Some(ReasoningEffort::Low));
        assert_eq!(applied.config.config_profile.as_deref(), Some("fast"));
        assert_eq!(applied.permission_mode, Some(PermissionMode::Plan));

        let only_base = apply_to_new_session(SessionConfig::default(), None, None, &base);
        assert_eq!(
            only_base.config.reasoning_effort,
            Some(ReasoningEffort::High)
        );
        assert_eq!(only_base.config.config_profile, None);
        assert_eq!(only_base.config.model, None);
        assert_eq!(only_base.permission_mode, Some(PermissionMode::AcceptEdits));

        let explicit_mode = apply_to_new_session(
            SessionConfig::default(),
            Some(PermissionMode::Default),
            Some(("fast", &values())),
            &base,
        );
        assert_eq!(explicit_mode.permission_mode, None);
    }

    #[test]
    fn nothing_changes_without_profiles_or_base_defaults() {
        let applied = apply_to_new_session(
            SessionConfig::default(),
            None,
            None,
            &ProfileSessionValues::default(),
        );
        assert_eq!(applied.config, SessionConfig::default());
        assert_eq!(applied.permission_mode, None);
    }

    #[test]
    fn names_are_checked_before_anything_is_read() {
        assert!(check_profile_name("work").is_ok());
        for bad in ["", "../etc/passwd", "a/b", "a b", &"x".repeat(65)] {
            let e = check_profile_name(bad).unwrap_err();
            assert_eq!(e.kind(), super::super::ErrorKind::Validation, "{bad}");
        }
    }
}
