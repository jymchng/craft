//! SessionControlService, CatalogService and WorkspaceViewService behaviour:
//! validated model switching, compaction turns, context and usage reports,
//! workspace listings, and the authorization matrix (observers cannot switch
//! models or compact).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use craft_application::ports::{
    ItemRepo, PortError, PortResult, ProviderInvocationRepo, Revision, SessionRepo, TurnRepo,
    UsageRepo,
};
use craft_application::services::testing::Harness;
use craft_application::services::{
    COMPACTION_SUMMARY_MARKER, ChangeKind, CompactionRequest, DiffQuery, DiffView, EntryKind,
    ErrorKind, FileEntry, FileQuery, FileReferenceRequest, FileScan, ModelCatalog, ModelLookup,
    ModelSelection, ModelSource, PRICE_SOURCE_MIXED, ProviderEntry, ReferenceQuery, ReferenceRead,
    ScanRequest, ScanSource, ServiceExtensions, Services, StartTurn, StatusView,
    WorkspaceInspector,
};
use craft_domain::authz::AccessLevel;
use craft_domain::entities::{
    ContextAccounting, FileReferenceKind, Item, ItemPayload, LineRange, ModelCapabilities,
    ModelInfo, PRICE_SOURCE_COST_ESTIMATOR, ProviderInvocation, ProviderUsage, ReasoningEffort,
    Session, StatusUpdatePayload, TokenUsage, UsageRecord, Workspace,
};
use craft_domain::events::EventType;
use craft_domain::ids::ExecutionId;
use craft_domain::names::{ModelId, ProviderId};
use craft_domain::state::{SessionStatus, TurnStatus};

// ---- fakes ---------------------------------------------------------------------

#[derive(Debug, Default)]
struct FakeCatalog {
    /// `None`: the provider cannot list its models.
    listed: Option<Vec<ModelInfo>>,
}

fn caps(reasoning: bool) -> ModelCapabilities {
    ModelCapabilities {
        context_window: 200_000,
        max_output_tokens: Some(8_192),
        tool_calling: true,
        streaming: true,
        image_input: false,
        reasoning,
        structured_output: false,
        provider_specific: Default::default(),
    }
}

fn info(provider: &str, model: &str, reasoning: bool) -> ModelInfo {
    ModelInfo {
        id: ModelId::new(model).unwrap(),
        provider_id: ProviderId::new(provider).unwrap(),
        display_name: model.to_owned(),
        capabilities: caps(reasoning),
    }
}

impl FakeCatalog {
    fn standard() -> Self {
        Self {
            listed: Some(vec![
                info("mock", "mock-small", false),
                info("mock", "mock-large", true),
            ]),
        }
    }
}

#[async_trait]
impl ModelCatalog for FakeCatalog {
    async fn providers(&self) -> PortResult<Vec<ProviderEntry>> {
        Ok(vec![
            ProviderEntry {
                id: "mock".into(),
                name: "mock".into(),
                configured: true,
                health: Some("ok".into()),
            },
            ProviderEntry {
                id: "broken".into(),
                name: "broken".into(),
                configured: false,
                health: Some("unavailable".into()),
            },
        ])
    }

    async fn models(&self, _provider: Option<&ProviderId>) -> PortResult<Vec<ModelInfo>> {
        Ok(self.listed.clone().unwrap_or_default())
    }

    async fn lookup(
        &self,
        provider: Option<&ProviderId>,
        model: &ModelId,
    ) -> PortResult<ModelLookup> {
        if provider.is_some_and(|p| p.as_str() != "mock") {
            return Err(PortError::not_found("provider", "x"));
        }
        Ok(match &self.listed {
            Some(list) => list
                .iter()
                .find(|m| &m.id == model)
                .cloned()
                .map_or(ModelLookup::Unknown, ModelLookup::Listed),
            None => ModelLookup::Unverified(info("mock", model.as_str(), false)),
        })
    }

    fn default_model(&self) -> Option<(Option<ProviderId>, ModelId)> {
        Some((
            Some(ProviderId::new("mock").unwrap()),
            ModelId::new("mock-small").unwrap(),
        ))
    }
}

#[derive(Debug, Default)]
struct FakeInspector {
    seen: Mutex<Vec<String>>,
}

#[async_trait]
impl WorkspaceInspector for FakeInspector {
    async fn list_files(&self, ws: &Workspace, _: &ScanRequest) -> PortResult<FileScan> {
        self.seen.lock().unwrap().push(ws.working_directory.clone());
        let file = |p: &str| FileEntry {
            path: p.into(),
            kind: EntryKind::File,
            size: Some(1),
        };
        Ok(FileScan {
            entries: vec![
                file("src/main.rs"),
                file("src/lib.rs"),
                file("src/util/mod.rs"),
                file("README.md"),
                file("docs/guide.md"),
            ],
            source: ScanSource::Git,
            truncated: false,
        })
    }

    async fn status(&self, _: &Workspace) -> PortResult<StatusView> {
        Err(PortError::Unsupported(
            "the workspace is not a git repository".into(),
        ))
    }

    async fn read_reference(&self, _: &Workspace, q: &ReferenceQuery) -> PortResult<ReferenceRead> {
        match q.path.as_str() {
            "src/lib.rs" => Ok(ReferenceRead::File {
                text: (1..=50).map(|n| format!("lib line {n}\n")).collect(),
                size: 600,
                binary: false,
            }),
            "src" => Ok(ReferenceRead::Directory {
                entries: vec![
                    FileEntry {
                        path: "lib.rs".into(),
                        kind: EntryKind::File,
                        size: Some(600),
                    },
                    FileEntry {
                        path: "util".into(),
                        kind: EntryKind::Directory,
                        size: None,
                    },
                ],
                truncated: false,
            }),
            ".env" => Err(PortError::Constraint("sensitive".into())),
            _ => Err(PortError::not_found("workspace path", "")),
        }
    }

    async fn diff(&self, _: &Workspace, q: &DiffQuery) -> PortResult<DiffView> {
        assert_eq!(q.max_bytes_per_file, 64 * 1024);
        Ok(DiffView {
            base: "abc".into(),
            files: vec![craft_application::services::FileDiff {
                path: "b.rs".into(),
                original_path: None,
                change: ChangeKind::Modified,
                additions: Some(1),
                deletions: Some(0),
                binary: false,
                diff: Some("+x".into()),
                truncated: false,
            }],
            truncated: false,
        })
    }
}

struct Kit {
    h: Harness,
    svc: Services,
    inspector: Arc<FakeInspector>,
}

impl Kit {
    async fn with(catalog: FakeCatalog) -> Self {
        let h = Harness::new().await;
        let inspector = Arc::new(FakeInspector::default());
        let svc = Services::new(Arc::clone(&h.ctx)).with_extensions(ServiceExtensions {
            catalog: Arc::new(catalog),
            usage: Some(Arc::new(h.store.clone())),
            inspector: inspector.clone(),
            controls: craft_application::services::ControlsConfig {
                compaction_threshold: Some(0.8),
            },
        });
        Self { h, svc, inspector }
    }

    async fn new() -> Self {
        Self::with(FakeCatalog::standard()).await
    }

    async fn session(&self) -> Session {
        self.h.seed_session("controls").await
    }

    async fn event_types(&self, s: &Session) -> Vec<EventType> {
        self.h
            .store
            .all_events(&s.id)
            .iter()
            .filter_map(|e| e.envelope.known_type())
            .collect()
    }
}

fn select(model: Option<&str>, effort: Option<ReasoningEffort>) -> ModelSelection {
    ModelSelection {
        model: model.map(|m| Some(ModelId::new(m).unwrap())),
        reasoning_effort: effort.map(Some),
        ..ModelSelection::default()
    }
}

// ---- set_model -------------------------------------------------------------------

#[tokio::test]
async fn set_model_persists_a_listed_model_and_emits_session_updated() {
    let k = Kit::new().await;
    let s = k.session().await;
    let change = k
        .svc
        .controls
        .set_model(
            &k.h.owner,
            &s.id,
            select(Some("mock-large"), Some(ReasoningEffort::High)),
        )
        .await
        .unwrap();
    assert_eq!(
        change
            .session
            .value
            .config
            .model
            .as_ref()
            .map(ModelId::as_str),
        Some("mock-large")
    );
    assert_eq!(
        change.session.value.config.reasoning_effort,
        Some(ReasoningEffort::High)
    );
    assert_eq!(change.model.unwrap().capabilities.context_window, 200_000);
    let stored = SessionRepo::get(&k.h.store, &s.id).await.unwrap();
    assert_eq!(stored.value.config.model, change.session.value.config.model);
    assert_eq!(
        k.event_types(&s).await.last(),
        Some(&EventType::SessionUpdated)
    );

    // Idempotent: the same selection writes nothing.
    let again = k
        .svc
        .controls
        .set_model(
            &k.h.owner,
            &s.id,
            select(Some("mock-large"), Some(ReasoningEffort::High)),
        )
        .await
        .unwrap();
    assert_eq!(again.session.revision, change.session.revision);

    // `null` clears the override.
    let cleared = k
        .svc
        .controls
        .set_model(
            &k.h.owner,
            &s.id,
            ModelSelection {
                model: Some(None),
                reasoning_effort: Some(None),
                ..ModelSelection::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(cleared.session.value.config.model, None);
}

#[tokio::test]
async fn unknown_models_providers_and_unsupported_effort_are_structured_errors() {
    let k = Kit::new().await;
    let s = k.session().await;
    let err = k
        .svc
        .controls
        .set_model(&k.h.owner, &s.id, select(Some("nope"), None))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Validation);
    assert_eq!(err.details()["code"], "unknown_model");

    let err = k
        .svc
        .controls
        .set_model(
            &k.h.owner,
            &s.id,
            ModelSelection {
                provider: Some(Some(ProviderId::new("broken").unwrap())),
                ..ModelSelection::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.details()["code"], "unknown_provider");

    let err = k
        .svc
        .controls
        .set_model(
            &k.h.owner,
            &s.id,
            select(Some("mock-small"), Some(ReasoningEffort::Low)),
        )
        .await
        .unwrap_err();
    assert_eq!(err.details()["code"], "reasoning_unsupported");

    // Nothing was persisted.
    let stored = SessionRepo::get(&k.h.store, &s.id).await.unwrap();
    assert_eq!(stored.value.config.model, None);
}

#[tokio::test]
async fn an_unlistable_provider_accepts_the_selection_unverified() {
    let k = Kit::with(FakeCatalog { listed: None }).await;
    let s = k.session().await;
    let change = k
        .svc
        .controls
        .set_model(&k.h.owner, &s.id, select(Some("anything-goes"), None))
        .await
        .unwrap();
    assert!(change.model.is_some());
}

#[tokio::test]
async fn expected_revision_guards_the_change() {
    let k = Kit::new().await;
    let s = k.session().await;
    let err = k
        .svc
        .controls
        .set_model(
            &k.h.owner,
            &s.id,
            ModelSelection {
                expected_revision: Some(Revision::from_raw(99)),
                ..select(Some("mock-large"), None)
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::SessionConflict);
}

#[tokio::test]
async fn observers_cannot_switch_models_or_compact_but_can_read_reports() {
    let k = Kit::new().await;
    let s = k.session().await;
    let observer = k.h.member(&s, AccessLevel::Observer);
    let err = k
        .svc
        .controls
        .set_model(&observer, &s.id, select(Some("mock-large"), None))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Authorization);
    let err = k
        .svc
        .controls
        .compact(&observer, &s.id, None)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Authorization);
    assert!(k.svc.controls.context(&observer, &s.id).await.is_ok());
    assert!(k.svc.controls.usage(&observer, &s.id).await.is_ok());
    assert!(
        k.svc
            .workspace_view
            .list_files(&observer, &s.id, FileQuery::default())
            .await
            .is_ok()
    );
    // A stranger does not even see the session.
    let err = k
        .svc
        .controls
        .context(&k.h.stranger(), &s.id)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn config_replacement_is_validated_too() {
    let k = Kit::new().await;
    let s = k.session().await;
    let mut next = s.config.clone();
    next.model = Some(ModelId::new("nope").unwrap());
    let err = k
        .svc
        .controls
        .check_config_change(&s.config, &next)
        .await
        .unwrap_err();
    assert_eq!(err.details()["code"], "unknown_model");
    // Unrelated changes are not checked against the catalog.
    let mut other = s.config.clone();
    other.temperature = Some(0.5);
    k.svc
        .controls
        .check_config_change(&s.config, &other)
        .await
        .unwrap();
}

// ---- compact ---------------------------------------------------------------------

#[tokio::test]
async fn compact_queues_a_compaction_turn_with_a_request_item() {
    let k = Kit::new().await;
    let s = k.session().await;
    let started = k
        .svc
        .controls
        .compact(&k.h.owner, &s.id, Some("keep the API decisions".into()))
        .await
        .unwrap();
    assert_eq!(started.turn.value.status, TurnStatus::Queued);
    assert_eq!(started.session.value.status, SessionStatus::Queued);
    assert_eq!(
        k.h.scheduler.enqueued(),
        vec![(s.id, started.turn.value.id)]
    );
    let items = ItemRepo::list_by_turn(&k.h.store, &started.turn.value.id)
        .await
        .unwrap();
    assert_eq!(items.len(), 1);
    let req = CompactionRequest::from_item(&items[0]).unwrap();
    assert_eq!(req.instructions.as_deref(), Some("keep the API decisions"));
    assert_eq!(started.turn.value.input_item_id, Some(items[0].id));
    let types = k.event_types(&s).await;
    assert!(types.contains(&EventType::TurnCreated));
    assert!(types.contains(&EventType::TurnQueued));
}

#[tokio::test]
async fn compact_is_refused_while_a_turn_is_active_or_queued() {
    let k = Kit::new().await;
    let s = k.session().await;
    k.svc
        .turns
        .start(
            &k.h.owner,
            StartTurn {
                session_id: s.id,
                text: "hello".into(),
                idempotency_key: None,
                queue_if_busy: false,
                skills: Vec::new(),
                file_references: Vec::new(),
            },
        )
        .await
        .unwrap();
    let err = k
        .svc
        .controls
        .compact(&k.h.owner, &s.id, None)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::SessionConflict);
    assert!(err.details().contains_key("active_turn_id"));
    let err = k
        .svc
        .controls
        .compact(&k.h.owner, &s.id, Some("\u{1b}[2J".into()))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Validation);
}

// ---- context / usage -------------------------------------------------------------

#[tokio::test]
async fn context_reports_only_known_numbers() {
    let k = Kit::new().await;
    let s = k.session().await;
    // Nothing ran yet: the default model, no request numbers, no summary.
    let r = k.svc.controls.context(&k.h.owner, &s.id).await.unwrap();
    assert_eq!(r.model.as_ref().map(ModelId::as_str), Some("mock-small"));
    assert_eq!(r.model_source, Some(ModelSource::Default));
    assert_eq!(r.context_window, Some(200_000));
    assert_eq!(r.last_input_tokens, None);
    assert_eq!(r.compaction_threshold, Some(0.8));
    assert!(r.last_compaction.is_none());

    // A turn with a provider invocation and a summary item.
    let started = k
        .svc
        .turns
        .start(
            &k.h.owner,
            StartTurn {
                session_id: s.id,
                text: "hello".into(),
                idempotency_key: None,
                queue_if_busy: false,
                skills: Vec::new(),
                file_references: Vec::new(),
            },
        )
        .await
        .unwrap();
    let turn = started.turn.value.id;
    let now = craft_domain::clock::Clock::now(k.h.clock.as_ref());
    let mut inv = ProviderInvocation::start(
        s.id,
        ExecutionId::new(),
        ProviderId::new("mock").unwrap(),
        ModelId::new("mock-large").unwrap(),
        serde_json::json!({}),
        now,
    );
    inv.turn_id = Some(turn);
    inv.usage = ProviderUsage::reported(TokenUsage {
        input_tokens: 1234,
        output_tokens: 10,
        cached_input_tokens: 200,
        reasoning_tokens: 0,
    });
    ProviderInvocationRepo::create(&k.h.store, inv)
        .await
        .unwrap();
    let json = r#"{"covers_from":2,"covers_through":5,"covered_items":4,"summary":"s","pinned":{},"created_at":"2026-12-01T10:00:00Z","trigger":"manual","tokens_before":900,"tokens_after":100}"#;
    let mut summary = Item::new(
        s.id,
        turn,
        ItemRepo::next_ordinal(&k.h.store, &s.id).await.unwrap(),
        ItemPayload::StatusUpdate(StatusUpdatePayload {
            message: format!("compacted\n<!--{COMPACTION_SUMMARY_MARKER} {json} -->"),
            phase: None,
        }),
        now,
    );
    summary.complete(None, now).unwrap();
    let summary_id = summary.id;
    ItemRepo::append(&k.h.store, summary).await.unwrap();

    let r = k.svc.controls.context(&k.h.owner, &s.id).await.unwrap();
    assert_eq!(r.model_source, Some(ModelSource::LastRequest));
    assert_eq!(r.model.as_ref().map(ModelId::as_str), Some("mock-large"));
    assert_eq!(r.last_input_tokens, Some(1234));
    assert_eq!(r.last_cached_input_tokens, Some(200));
    let c = r.last_compaction.unwrap();
    assert_eq!(c.item_id, summary_id);
    assert_eq!(c.facts.tokens_after, Some(100));

    // An explicit selection wins.
    k.svc
        .controls
        .set_model(&k.h.owner, &s.id, select(Some("mock-small"), None))
        .await
        .unwrap();
    let r = k.svc.controls.context(&k.h.owner, &s.id).await.unwrap();
    assert_eq!(r.model_source, Some(ModelSource::Session));
    assert_eq!(r.model.as_ref().map(ModelId::as_str), Some("mock-small"));
    let _ = TurnRepo::get(&k.h.store, &turn).await.unwrap();
}

#[tokio::test]
async fn usage_aggregates_records_per_model() {
    let k = Kit::new().await;
    let s = k.session().await;
    let now = craft_domain::clock::Clock::now(k.h.clock.as_ref());
    for (model, input, cost) in [("a", 10, 5), ("b", 20, 7), ("a", 30, 11)] {
        UsageRepo::record(
            &k.h.store,
            UsageRecord {
                session_id: s.id,
                turn_id: None,
                runtime_id: None,
                provider_id: ProviderId::new("mock").unwrap(),
                model_id: ModelId::new(model).unwrap(),
                tokens: TokenUsage {
                    input_tokens: input,
                    output_tokens: 1,
                    ..TokenUsage::default()
                },
                cost_micro_usd: cost,
                duration_ms: 1,
                recorded_at: now,
                price_source: None,
            },
            None,
        )
        .await
        .unwrap();
    }
    let r = k.svc.controls.usage(&k.h.owner, &s.id).await.unwrap();
    assert_eq!(r.totals.tokens.input_tokens, 60);
    assert_eq!(r.totals.cost_micro_usd, 23);
    assert_eq!(r.totals.requests, 3);
    assert_eq!(r.by_model.len(), 2);
    assert_eq!(r.by_model[0].model.as_str(), "a");
    assert_eq!(r.by_model[0].totals.tokens.input_tokens, 40);
    assert_eq!(r.by_model[1].totals.requests, 1);
}

#[tokio::test]
async fn usage_without_records_port_is_unsupported() {
    let h = Harness::new().await;
    let svc = Services::new(Arc::clone(&h.ctx));
    let s = h.seed_session("x").await;
    let err = svc.controls.usage(&h.owner, &s.id).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unsupported);
    // And the default catalog refuses any explicit selection.
    let err = svc
        .controls
        .set_model(&h.owner, &s.id, select(Some("m"), None))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Validation);
}

fn usage_record(s: &Session, model: &str, cost: u64, source: Option<&str>) -> UsageRecord {
    UsageRecord {
        session_id: s.id,
        turn_id: None,
        runtime_id: None,
        provider_id: ProviderId::new("mock").unwrap(),
        model_id: ModelId::new(model).unwrap(),
        tokens: TokenUsage {
            input_tokens: 10,
            output_tokens: 1,
            ..TokenUsage::default()
        },
        cost_micro_usd: cost,
        duration_ms: 1,
        recorded_at: chrono::Utc::now(),
        price_source: source.map(str::to_owned),
    }
}

#[tokio::test]
async fn usage_says_whether_the_cost_is_known() {
    let k = Kit::new().await;
    let s = k.session().await;
    // No records: nothing to price, the cost is a known zero.
    let r = k.svc.controls.usage(&k.h.owner, &s.id).await.unwrap();
    assert!(r.totals.fully_priced());
    assert_eq!(r.price_source, None);

    // An unpriced request: zero cost means "unknown".
    UsageRepo::record(&k.h.store, usage_record(&s, "a", 0, None), None)
        .await
        .unwrap();
    let r = k.svc.controls.usage(&k.h.owner, &s.id).await.unwrap();
    assert!(!r.totals.fully_priced());
    assert_eq!((r.totals.requests, r.totals.priced_requests), (1, 0));
    assert_eq!(r.price_source, None);

    // A priced request of another model (even at zero cost) is known.
    UsageRepo::record(
        &k.h.store,
        usage_record(&s, "b", 0, Some(PRICE_SOURCE_COST_ESTIMATOR)),
        None,
    )
    .await
    .unwrap();
    let r = k.svc.controls.usage(&k.h.owner, &s.id).await.unwrap();
    assert_eq!(r.price_source.as_deref(), Some(PRICE_SOURCE_COST_ESTIMATOR));
    assert!(!r.by_model[0].totals.fully_priced());
    assert!(r.by_model[1].totals.fully_priced());
    assert_eq!(
        r.by_model[1].price_source.as_deref(),
        Some(PRICE_SOURCE_COST_ESTIMATOR)
    );
    // A legacy priced record (cost, no source) makes the sources mixed.
    UsageRepo::record(&k.h.store, usage_record(&s, "b", 9, None), None)
        .await
        .unwrap();
    let r = k.svc.controls.usage(&k.h.owner, &s.id).await.unwrap();
    assert_eq!(
        r.by_model[1].price_source.as_deref(),
        Some(PRICE_SOURCE_MIXED)
    );
    assert!(r.by_model[1].totals.fully_priced());
}

#[tokio::test]
async fn context_reports_the_last_requests_breakdown_and_threshold() {
    let k = Kit::new().await;
    let s = k.session().await;
    let started = k
        .svc
        .turns
        .start(&k.h.owner, start_with(&s, Vec::new()))
        .await
        .unwrap();
    let now = craft_domain::clock::Clock::now(k.h.clock.as_ref());
    let accounting = ContextAccounting {
        context_window: 200_000,
        system_tokens: 1_000,
        tools_tokens: 2_000,
        skills_tokens: 300,
        memory_tokens: 400,
        messages_tokens: 5_000,
        summary_tokens: 0,
        reserved_tokens: 12_192,
        auto_compact_at_tokens: Some(150_000),
    };
    let mut inv = ProviderInvocation::start(
        s.id,
        ExecutionId::new(),
        ProviderId::new("mock").unwrap(),
        ModelId::new("mock-small").unwrap(),
        serde_json::json!({}),
        now,
    );
    inv.turn_id = Some(started.turn.value.id);
    inv.usage = ProviderUsage::estimated(TokenUsage {
        input_tokens: accounting.input_tokens(),
        ..TokenUsage::default()
    });
    inv.context = Some(accounting);
    ProviderInvocationRepo::create(&k.h.store, inv)
        .await
        .unwrap();
    let r = k.svc.controls.context(&k.h.owner, &s.id).await.unwrap();
    assert_eq!(r.auto_compact_at_tokens, Some(150_000));
    let b = r.breakdown.unwrap();
    assert_eq!(b.accounting, accounting);
    let a = b.accounting;
    assert_eq!(
        a.input_tokens() + a.reserved_tokens + a.free_tokens(),
        a.context_window,
        "the categories sum to the window"
    );
    assert_eq!(r.last_input_tokens, Some(a.input_tokens()));

    // After switching models the old threshold does not describe the next
    // request; the breakdown of the last request stays.
    k.svc
        .controls
        .set_model(&k.h.owner, &s.id, select(Some("mock-large"), None))
        .await
        .unwrap();
    let r = k.svc.controls.context(&k.h.owner, &s.id).await.unwrap();
    assert_eq!(r.auto_compact_at_tokens, None);
    assert!(r.breakdown.is_some());
}

// ---- file references -------------------------------------------------------------

fn reference(path: &str, range: Option<(u32, Option<u32>)>) -> FileReferenceRequest {
    FileReferenceRequest {
        path: path.into(),
        range: range.map(|(start_line, end_line)| LineRange {
            start_line,
            end_line,
        }),
    }
}

fn start_with(s: &Session, references: Vec<FileReferenceRequest>) -> StartTurn {
    StartTurn {
        session_id: s.id,
        text: "look at these".into(),
        idempotency_key: None,
        queue_if_busy: true,
        skills: Vec::new(),
        file_references: references,
    }
}

#[tokio::test]
async fn file_references_are_expanded_onto_the_user_item() {
    let k = Kit::new().await;
    let s = k.session().await;
    let started = k
        .svc
        .turns
        .start(
            &k.h.owner,
            start_with(
                &s,
                vec![
                    reference("./src/lib.rs", Some((3, Some(4)))),
                    reference("src/", None),
                ],
            ),
        )
        .await
        .unwrap();
    let input = started.turn.value.input_item_id.unwrap();
    let item = ItemRepo::get(&k.h.store, &input).await.unwrap().value;
    let ItemPayload::UserMessage(m) = &item.payload else {
        panic!("not a user message: {:?}", item.payload)
    };
    assert_eq!(m.text, "look at these");
    assert_eq!(m.file_references.len(), 2);
    let file = &m.file_references[0];
    assert_eq!(file.path, "src/lib.rs");
    assert_eq!(file.content, "lib line 3\nlib line 4\n");
    assert_eq!((file.first_line, file.last_line), (Some(3), Some(4)));
    assert_eq!(file.total, Some(50));
    let dir = &m.file_references[1];
    assert_eq!(dir.kind, FileReferenceKind::Directory);
    assert_eq!(dir.path, "src");
    assert_eq!(dir.content, "lib.rs\nutil/\n");
}

#[tokio::test]
async fn refused_file_references_write_nothing() {
    let k = Kit::new().await;
    let s = k.session().await;
    for (refs, reason) in [
        (vec![reference(".env", None)], Some("refused")),
        (vec![reference("nope.rs", None)], Some("not_found")),
        (vec![reference("../etc/passwd", None)], None),
        (vec![reference("/etc/passwd", None)], None),
        (vec![reference("src", Some((1, None)))], None),
        (vec![reference("src/lib.rs", Some((4, Some(2))))], None),
    ] {
        let err = k
            .svc
            .turns
            .start(&k.h.owner, start_with(&s, refs.clone()))
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Validation, "{refs:?}: {err:?}");
        if let Some(reason) = reason {
            assert_eq!(err.details()["reason"], reason, "{refs:?}");
        }
    }
    let turns = TurnRepo::list_by_session(
        &k.h.store,
        &s.id,
        &craft_application::ports::PageRequest::first(10),
    )
    .await
    .unwrap();
    assert!(turns.items.is_empty(), "nothing was written");

    // Without an inspector references are unsupported.
    let h = Harness::new().await;
    let svc = Services::new(Arc::clone(&h.ctx));
    let s = h.seed_session("x").await;
    let err = svc
        .turns
        .start(&h.owner, start_with(&s, vec![reference("a.rs", None)]))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unsupported);
}

// ---- catalog ---------------------------------------------------------------------

#[tokio::test]
async fn catalog_lists_providers_and_sorted_models() {
    let k = Kit::new().await;
    let providers = k.svc.catalog.providers(&k.h.owner).await.unwrap();
    assert_eq!(providers.len(), 2);
    let models = k.svc.catalog.models(&k.h.owner, None).await.unwrap();
    let ids: Vec<_> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["mock-large", "mock-small"]);
}

// ---- workspace views ---------------------------------------------------------------

#[tokio::test]
async fn list_files_filters_sorts_and_pages() {
    let k = Kit::new().await;
    let s = k.session().await;
    let all = k
        .svc
        .workspace_view
        .list_files(&k.h.owner, &s.id, FileQuery::default())
        .await
        .unwrap();
    let paths: Vec<_> = all.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "README.md",
            "docs/guide.md",
            "src/lib.rs",
            "src/main.rs",
            "src/util/mod.rs"
        ]
    );
    assert_eq!(
        k.inspector.seen.lock().unwrap().as_slice(),
        std::slice::from_ref(&k.h.workspace.working_directory)
    );

    let src = k
        .svc
        .workspace_view
        .list_files(
            &k.h.owner,
            &s.id,
            FileQuery {
                prefix: Some("src/".into()),
                include_directories: true,
                limit: Some(2),
                ..FileQuery::default()
            },
        )
        .await
        .unwrap();
    let paths: Vec<_> = src.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, ["src/lib.rs", "src/main.rs"]);
    let next = k
        .svc
        .workspace_view
        .list_files(
            &k.h.owner,
            &s.id,
            FileQuery {
                prefix: Some("src/".into()),
                include_directories: true,
                limit: Some(2),
                cursor: src.next_cursor.clone(),
                ..FileQuery::default()
            },
        )
        .await
        .unwrap();
    let paths: Vec<_> = next.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, ["src/util", "src/util/mod.rs"]);
    assert_eq!(next.entries[0].kind, EntryKind::Directory);
    assert!(next.next_cursor.is_none());

    // A cursor is bound to its filter.
    let err = k
        .svc
        .workspace_view
        .list_files(
            &k.h.owner,
            &s.id,
            FileQuery {
                cursor: src.next_cursor,
                ..FileQuery::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::CursorInvalid);

    let md = k
        .svc
        .workspace_view
        .list_files(
            &k.h.owner,
            &s.id,
            FileQuery {
                glob: Some("**/*.md".into()),
                ..FileQuery::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(md.entries.len(), 2);

    let err = k
        .svc
        .workspace_view
        .list_files(
            &k.h.owner,
            &s.id,
            FileQuery {
                prefix: Some("../etc".into()),
                ..FileQuery::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Validation);
}

#[tokio::test]
async fn status_of_a_non_git_workspace_is_unsupported_and_diff_uses_defaults() {
    let k = Kit::new().await;
    let s = k.session().await;
    let err = k
        .svc
        .workspace_view
        .status(&k.h.owner, &s.id)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unsupported);
    let view = k
        .svc
        .workspace_view
        .diff(&k.h.owner, &s.id, &[], true, None)
        .await
        .unwrap();
    assert_eq!(view.files.len(), 1);
    let err = k
        .svc
        .workspace_view
        .diff(&k.h.owner, &s.id, &["../x".into()], true, None)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Validation);
}
