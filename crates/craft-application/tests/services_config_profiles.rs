//! Configuration profiles (ADR 0031) in the services: `session.create` with
//! and without a profile, the daemon's selection and base defaults,
//! `session.set_profile`, the permission-mode rules, `profile.list`, and
//! inheritance by forks (sessions stay equivalent: nothing is narrowed).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use craft_application::ports::{
    ConfigProfileCatalog, ConfigProfileListing, ConfigProfileResolution, ConfigProfileSummary,
    PortResult, ProfileSessionValues, SessionProfileDefaults,
};
use craft_application::services::testing::Harness;
use craft_application::services::{
    CreateSession, ErrorKind, ForkRequest, ModelCatalog, ModelLookup, ProfileScope,
    ProfileSelection, ProviderEntry, ServiceExtensions, Services,
};
use craft_domain::authz::AccessLevel;
use craft_domain::entities::{ModelInfo, PermissionMode, ReasoningEffort, Session, SessionConfig};
use craft_domain::events::EventType;
use craft_domain::names::{ModelId, ProviderId};

// ---- fakes ---------------------------------------------------------------------

#[derive(Debug, Default)]
struct FakeProfiles {
    defaults: SessionProfileDefaults,
    /// Workspaces the catalog was asked about.
    seen: Mutex<Vec<Option<PathBuf>>>,
}

fn values(
    provider: Option<&str>,
    model: Option<&str>,
    effort: Option<ReasoningEffort>,
    mode: Option<PermissionMode>,
) -> ProfileSessionValues {
    ProfileSessionValues {
        provider: provider.map(|p| ProviderId::new(p).unwrap()),
        model: model.map(|m| ModelId::new(m).unwrap()),
        reasoning_effort: effort,
        permission_mode: mode,
    }
}

impl FakeProfiles {
    fn profile(name: &str) -> Option<ProfileSessionValues> {
        Some(match name {
            "fast" => values(
                Some("mock"),
                Some("mock-small"),
                Some(ReasoningEffort::Low),
                None,
            ),
            "work" => values(Some("mock"), Some("mock-large"), None, None),
            "cautious" => values(
                None,
                None,
                Some(ReasoningEffort::High),
                Some(PermissionMode::Plan),
            ),
            "edits" => values(None, None, None, Some(PermissionMode::AcceptEdits)),
            "yolo" => values(None, None, None, Some(PermissionMode::Bypass)),
            "broken" => return None,
            _ => return None,
        })
    }
}

#[async_trait]
impl ConfigProfileCatalog for FakeProfiles {
    async fn list(&self, workspace: Option<&Path>) -> PortResult<ConfigProfileListing> {
        self.seen
            .lock()
            .unwrap()
            .push(workspace.map(Path::to_path_buf));
        Ok(ConfigProfileListing {
            items: ["cautious", "fast", "work"]
                .iter()
                .map(|n| ConfigProfileSummary {
                    name: (*n).to_owned(),
                    description: None,
                    sources: Vec::new(),
                    keys: Vec::new(),
                    ignored_keys: Vec::new(),
                    problems: Vec::new(),
                })
                .collect(),
            default_profile: self.defaults.profile.clone(),
        })
    }

    async fn resolve(
        &self,
        workspace: Option<&Path>,
        name: &str,
    ) -> PortResult<ConfigProfileResolution> {
        self.seen
            .lock()
            .unwrap()
            .push(workspace.map(Path::to_path_buf));
        if name == "broken" {
            return Ok(ConfigProfileResolution::Invalid {
                problems: vec!["profiles.broken.agent.default_modle: unknown key".into()],
            });
        }
        Ok(match Self::profile(name) {
            Some(v) => ConfigProfileResolution::Resolved(v),
            None => ConfigProfileResolution::Unknown {
                available: vec!["cautious".into(), "fast".into(), "work".into()],
            },
        })
    }

    fn defaults(&self) -> SessionProfileDefaults {
        self.defaults.clone()
    }
}

#[derive(Debug)]
struct FakeModels;

fn model(name: &str) -> ModelInfo {
    ModelInfo {
        id: ModelId::new(name).unwrap(),
        provider_id: ProviderId::new("mock").unwrap(),
        display_name: name.to_owned(),
        capabilities: craft_domain::entities::ModelCapabilities {
            context_window: 100_000,
            max_output_tokens: None,
            tool_calling: true,
            streaming: true,
            image_input: false,
            reasoning: true,
            structured_output: false,
            provider_specific: Default::default(),
        },
    }
}

#[async_trait]
impl ModelCatalog for FakeModels {
    async fn providers(&self) -> PortResult<Vec<ProviderEntry>> {
        Ok(vec![ProviderEntry {
            id: "mock".into(),
            name: "mock".into(),
            configured: true,
            health: None,
        }])
    }

    async fn models(&self, _provider: Option<&ProviderId>) -> PortResult<Vec<ModelInfo>> {
        Ok(vec![model("mock-small"), model("mock-large")])
    }

    async fn lookup(&self, _provider: Option<&ProviderId>, m: &ModelId) -> PortResult<ModelLookup> {
        Ok(if ["mock-small", "mock-large"].contains(&m.as_str()) {
            ModelLookup::Listed(model(m.as_str()))
        } else {
            ModelLookup::Unknown
        })
    }

    fn default_model(&self) -> Option<(Option<ProviderId>, ModelId)> {
        Some((
            Some(ProviderId::new("mock").unwrap()),
            ModelId::new("mock-small").unwrap(),
        ))
    }
}

struct Kit {
    h: Harness,
    svc: Services,
    profiles: Arc<FakeProfiles>,
}

impl Kit {
    async fn with(defaults: SessionProfileDefaults) -> Self {
        let h = Harness::new().await;
        let profiles = Arc::new(FakeProfiles {
            defaults,
            ..FakeProfiles::default()
        });
        // `with_extensions` after `with_config_profiles` must keep them.
        let svc = Services::new(Arc::clone(&h.ctx))
            .with_config_profiles(profiles.clone())
            .with_extensions(ServiceExtensions {
                catalog: Arc::new(FakeModels),
                ..ServiceExtensions::default()
            });
        Self { h, svc, profiles }
    }

    async fn new() -> Self {
        Self::with(SessionProfileDefaults::default()).await
    }

    async fn create(&self, req: CreateSession) -> Result<Session, ErrorKind> {
        self.svc
            .sessions
            .create(
                &self.h.owner,
                CreateSession {
                    project_id: Some(self.h.project.id),
                    workspace_id: Some(self.h.workspace.id),
                    ..req
                },
            )
            .await
            .map(|v| v.value)
            .map_err(|e| e.kind())
    }

    fn event_types(&self, s: &Session) -> Vec<EventType> {
        self.h
            .store
            .all_events(&s.id)
            .iter()
            .filter_map(|e| e.envelope.known_type())
            .collect()
    }
}

fn named(profile: &str) -> CreateSession {
    CreateSession {
        profile: Some(profile.to_owned()),
        ..CreateSession::default()
    }
}

// ---- session.create ------------------------------------------------------------

#[tokio::test]
async fn a_session_created_with_a_profile_materialises_its_values() {
    let k = Kit::new().await;
    let s = k.create(named("fast")).await.unwrap();
    assert_eq!(s.config.config_profile.as_deref(), Some("fast"));
    assert_eq!(s.config.provider.as_ref().unwrap().as_str(), "mock");
    assert_eq!(s.config.model.as_ref().unwrap().as_str(), "mock-small");
    assert_eq!(s.config.reasoning_effort, Some(ReasoningEffort::Low));
    assert_eq!(s.permission_mode, PermissionMode::Default);
    assert_eq!(k.event_types(&s), vec![EventType::SessionCreated]);
    // The catalog was asked with the session's workspace (its project files).
    assert_eq!(
        k.profiles.seen.lock().unwrap().as_slice(),
        &[Some(PathBuf::from(&k.h.workspace.working_directory))]
    );
}

#[tokio::test]
async fn explicit_configuration_beats_the_profile() {
    let k = Kit::new().await;
    let s = k
        .create(CreateSession {
            config: SessionConfig {
                model: Some(ModelId::new("mock-large").unwrap()),
                ..SessionConfig::default()
            },
            permission_mode: Some(PermissionMode::Default),
            ..named("cautious")
        })
        .await
        .unwrap();
    assert_eq!(s.config.model.as_ref().unwrap().as_str(), "mock-large");
    assert_eq!(s.config.reasoning_effort, Some(ReasoningEffort::High));
    assert_eq!(s.permission_mode, PermissionMode::Default);
    assert_eq!(s.config.config_profile.as_deref(), Some("cautious"));
}

#[tokio::test]
async fn a_profile_permission_mode_is_applied_with_its_event() {
    let k = Kit::new().await;
    let s = k.create(named("cautious")).await.unwrap();
    assert_eq!(s.permission_mode, PermissionMode::Plan);
    assert_eq!(
        k.event_types(&s),
        vec![
            EventType::SessionCreated,
            EventType::SessionPermissionModeChanged
        ]
    );
    let stored = k.svc.sessions.get(&k.h.owner, &s.id).await.unwrap();
    assert_eq!(stored.value.permission_mode, PermissionMode::Plan);
}

#[tokio::test]
async fn bypass_from_a_profile_needs_the_operator_switch() {
    let k = Kit::new().await;
    assert_eq!(
        k.create(named("yolo")).await.unwrap_err(),
        ErrorKind::Unsupported
    );
    k.h.policy.set_bypass(true);
    let s = k.create(named("yolo")).await.unwrap();
    assert_eq!(s.permission_mode, PermissionMode::Bypass);
}

#[tokio::test]
async fn unknown_broken_and_malformed_profiles_are_validation_errors() {
    let k = Kit::new().await;
    for name in ["nope", "broken", "../../etc/passwd", ""] {
        let e = k
            .svc
            .sessions
            .create(
                &k.h.owner,
                CreateSession {
                    project_id: Some(k.h.project.id),
                    workspace_id: Some(k.h.workspace.id),
                    ..named(name)
                },
            )
            .await
            .unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Validation, "{name}");
        assert_eq!(
            e.details().get("field").and_then(|v| v.as_str()),
            Some("profile"),
            "{name}"
        );
    }
    let e = k
        .svc
        .sessions
        .create(
            &k.h.owner,
            CreateSession {
                project_id: Some(k.h.project.id),
                workspace_id: Some(k.h.workspace.id),
                ..named("nope")
            },
        )
        .await
        .unwrap_err();
    assert!(
        e.message().contains("available: cautious, fast, work"),
        "{e}"
    );
    // A malformed name never reaches the catalog.
    assert_eq!(
        k.profiles.seen.lock().unwrap().len(),
        3,
        "only `nope` (twice) and `broken` reach the catalog"
    );
}

#[tokio::test]
async fn sessions_naming_no_profile_get_the_daemon_selection_and_base_defaults() {
    let k = Kit::with(SessionProfileDefaults {
        profile: Some("work".into()),
        values: values(Some("mock"), Some("mock-large"), None, None),
        base: values(
            None,
            None,
            Some(ReasoningEffort::Medium),
            Some(PermissionMode::Plan),
        ),
    })
    .await;
    let s = k.create(CreateSession::default()).await.unwrap();
    assert_eq!(s.config.config_profile.as_deref(), Some("work"));
    assert_eq!(s.config.model.as_ref().unwrap().as_str(), "mock-large");
    // Unset by the profile: the daemon's base defaults.
    assert_eq!(s.config.reasoning_effort, Some(ReasoningEffort::Medium));
    assert_eq!(s.permission_mode, PermissionMode::Plan);
    // No file is read for a session that names no profile.
    assert!(k.profiles.seen.lock().unwrap().is_empty());

    // A named profile replaces the selection; base defaults still fill gaps.
    let fast = k.create(named("fast")).await.unwrap();
    assert_eq!(fast.config.config_profile.as_deref(), Some("fast"));
    assert_eq!(fast.config.reasoning_effort, Some(ReasoningEffort::Low));
    assert_eq!(fast.permission_mode, PermissionMode::Plan);
}

#[tokio::test]
async fn without_profiles_or_defaults_nothing_changes() {
    let k = Kit::new().await;
    let s = k.create(CreateSession::default()).await.unwrap();
    assert_eq!(s.config, SessionConfig::default());
    assert_eq!(s.permission_mode, PermissionMode::Default);
    assert_eq!(k.event_types(&s), vec![EventType::SessionCreated]);

    // Without a catalog, naming a profile is a validation error.
    let h = Harness::new().await;
    let e = Services::new(Arc::clone(&h.ctx))
        .sessions
        .create(
            &h.owner,
            CreateSession {
                project_id: Some(h.project.id),
                workspace_id: Some(h.workspace.id),
                ..named("fast")
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Validation);
}

#[tokio::test]
async fn session_update_keeps_the_profile_label() {
    let k = Kit::new().await;
    let s = k.create(named("fast")).await.unwrap();
    let updated = k
        .svc
        .sessions
        .update(
            &k.h.owner,
            &s.id,
            craft_application::services::SessionPatch {
                config: Some(SessionConfig {
                    temperature: Some(0.5),
                    ..s.config.clone()
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.value.config.config_profile.as_deref(), Some("fast"));
    // A client that does not know the field cannot clear it by accident.
    let cleared = k
        .svc
        .sessions
        .update(
            &k.h.owner,
            &s.id,
            craft_application::services::SessionPatch {
                config: Some(SessionConfig {
                    config_profile: None,
                    ..updated.value.config.clone()
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(cleared.value.config.config_profile.as_deref(), Some("fast"));
}

// ---- forks and children --------------------------------------------------------

#[tokio::test]
async fn forks_inherit_the_profile_and_its_values() {
    let k = Kit::new().await;
    let s = k.create(named("fast")).await.unwrap();
    let fork = k
        .svc
        .sessions
        .fork(&k.h.owner, &s.id, ForkRequest::default())
        .await
        .unwrap();
    let child = &fork.value;
    assert_eq!(child.config.config_profile.as_deref(), Some("fast"));
    assert_eq!(child.config.model, s.config.model);
    assert_eq!(child.config.reasoning_effort, s.config.reasoning_effort);
}

// ---- session.set_profile -------------------------------------------------------

#[tokio::test]
async fn set_profile_applies_values_and_emits_events() {
    let k = Kit::new().await;
    let s = k.create(named("fast")).await.unwrap();
    let changed = k
        .svc
        .controls
        .set_profile(
            &k.h.owner,
            &s.id,
            ProfileSelection {
                profile: Some("cautious".into()),
                expected_revision: None,
            },
        )
        .await
        .unwrap();
    let after = &changed.session.value;
    assert_eq!(after.config.config_profile.as_deref(), Some("cautious"));
    // Set by `cautious`: effort and mode. Kept: provider and model of `fast`.
    assert_eq!(after.config.reasoning_effort, Some(ReasoningEffort::High));
    assert_eq!(after.config.model.as_ref().unwrap().as_str(), "mock-small");
    assert_eq!(after.permission_mode, PermissionMode::Plan);
    let types = k.event_types(after);
    assert_eq!(
        &types[types.len() - 2..],
        &[
            EventType::SessionUpdated,
            EventType::SessionPermissionModeChanged
        ]
    );

    // Idempotent.
    let again = k
        .svc
        .controls
        .set_profile(
            &k.h.owner,
            &s.id,
            ProfileSelection {
                profile: Some("cautious".into()),
                expected_revision: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(again.session.revision, changed.session.revision);

    // `null` clears the label and keeps the values.
    let cleared = k
        .svc
        .controls
        .set_profile(&k.h.owner, &s.id, ProfileSelection::default())
        .await
        .unwrap();
    assert_eq!(cleared.session.value.config.config_profile, None);
    assert_eq!(
        cleared.session.value.config.reasoning_effort,
        Some(ReasoningEffort::High)
    );
    assert_eq!(cleared.session.value.permission_mode, PermissionMode::Plan);
}

#[tokio::test]
async fn set_profile_follows_the_permission_mode_rules() {
    let k = Kit::new().await;
    let s = k.create(CreateSession::default()).await.unwrap();
    let editor = k.h.member(&s, AccessLevel::Editor);
    // An editor may apply a profile that makes the session safer ...
    k.svc
        .controls
        .set_profile(
            &editor,
            &s.id,
            ProfileSelection {
                profile: Some("cautious".into()),
                expected_revision: None,
            },
        )
        .await
        .unwrap();
    // ... but not one that pre-approves actions.
    let e = k
        .svc
        .controls
        .set_profile(
            &editor,
            &s.id,
            ProfileSelection {
                profile: Some("edits".into()),
                expected_revision: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Authorization);
    // Observers cannot change the configuration at all.
    let observer = k.h.member(&s, AccessLevel::Observer);
    let e = k
        .svc
        .controls
        .set_profile(
            &observer,
            &s.id,
            ProfileSelection {
                profile: Some("fast".into()),
                expected_revision: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Authorization);
    // Bypass needs the operator switch, even for the owner.
    let e = k
        .svc
        .controls
        .set_profile(
            &k.h.owner,
            &s.id,
            ProfileSelection {
                profile: Some("yolo".into()),
                expected_revision: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Unsupported);
    // The owner may pre-approve.
    let owner = k
        .svc
        .controls
        .set_profile(
            &k.h.owner,
            &s.id,
            ProfileSelection {
                profile: Some("edits".into()),
                expected_revision: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        owner.session.value.permission_mode,
        PermissionMode::AcceptEdits
    );
}

#[tokio::test]
async fn set_profile_checks_names_revisions_and_unknown_profiles() {
    let k = Kit::new().await;
    let s = k.create(CreateSession::default()).await.unwrap();
    let set = |profile: &str, expected_revision| ProfileSelection {
        profile: Some(profile.to_owned()),
        expected_revision,
    };
    for (selection, kind) in [
        (set("nope", None), ErrorKind::Validation),
        (set("../x", None), ErrorKind::Validation),
        (set("broken", None), ErrorKind::Validation),
    ] {
        let e = k
            .svc
            .controls
            .set_profile(&k.h.owner, &s.id, selection)
            .await
            .unwrap_err();
        assert_eq!(e.kind(), kind);
    }
    let stale = craft_application::ports::Revision::from_raw(99);
    let e = k
        .svc
        .controls
        .set_profile(&k.h.owner, &s.id, set("fast", Some(stale)))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::SessionConflict);
}

// ---- profile.list --------------------------------------------------------------

#[tokio::test]
async fn profile_list_reads_the_workspace_of_a_visible_session() {
    let k = Kit::with(SessionProfileDefaults {
        profile: Some("work".into()),
        ..SessionProfileDefaults::default()
    })
    .await;
    let s = k.create(CreateSession::default()).await.unwrap();
    let all = k
        .svc
        .profiles
        .list(&k.h.owner, ProfileScope::default())
        .await
        .unwrap();
    assert_eq!(all.items.len(), 3);
    assert_eq!(all.default_profile.as_deref(), Some("work"));
    k.svc
        .profiles
        .list(
            &k.h.owner,
            ProfileScope {
                session_id: Some(s.id),
                workspace_id: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        k.profiles.seen.lock().unwrap().as_slice(),
        &[None, Some(PathBuf::from(&k.h.workspace.working_directory))]
    );
    let e = k
        .svc
        .profiles
        .list(
            &k.h.stranger(),
            ProfileScope {
                session_id: Some(s.id),
                workspace_id: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound);

    let h = Harness::new().await;
    let e = Services::new(Arc::clone(&h.ctx))
        .profiles
        .list(&h.owner, ProfileScope::default())
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Unsupported);
}
