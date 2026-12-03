//! [`SessionControlService`]: model switching, manual compaction, context
//! usage and per-session usage totals.
//!
//! | Operation | Access | Durable effect |
//! |---|---|---|
//! | [`set_model`](SessionControlService::set_model) | editor (`Operation::Update`) | session configuration + `session.updated` |
//! | [`set_profile`](SessionControlService::set_profile) | editor (`Operation::Update`); a pre-approving permission mode also needs approval rights | session configuration and permission mode + `session.updated` (+ `session.permission_mode_changed`) |
//! | [`compact`](SessionControlService::compact) | editor (`Operation::SubmitInput`) | a queued compaction turn (see [`compaction`](super::compaction)) |
//! | [`context`](SessionControlService::context) | observer | none (read) |
//! | [`usage`](SessionControlService::usage) | observer | none (read) |
//!
//! A model selection is validated against the [`ModelCatalog`] before it is
//! stored, and it applies from the **next** turn: the agent loop reads the
//! configuration once when a turn starts, so a turn already running keeps its
//! model.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use craft_domain::authz::Operation;
use craft_domain::entities::{
    CompactionStrategy, ContextAccounting, ModelInfo, PermissionMode, ProviderInvocation,
    ReasoningEffort, Session, Turn, UsageRecord, UsageTotals,
};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{SessionPermissionModeChangedPayload, SessionUpdatedPayload};
use craft_domain::ids::{ItemId, SessionId};
use craft_domain::names::{ModelId, ProviderId};

use super::catalog::{ModelCatalog, validate_selection};
use super::compaction::{
    CompactionRequest, SummaryFacts, create_compaction_turn, validate_instructions,
};
use super::config_profiles::{check_profile_name, resolve_profile};
use super::context::ServiceContext;
use super::control::warn;
use super::error::{ServiceError, ServiceResult};
use super::principal::Principal;
use crate::ports::{
    ConfigProfileCatalog, PageRequest, ProfileSessionValues, Revision, TranscriptAnchor,
    TranscriptFilter, UsageRepo, Versioned,
};

/// Patch of the model selection: `None` = unchanged, `Some(None)` = clear the
/// override, `Some(Some(v))` = set.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModelSelection {
    /// Provider override.
    pub provider: Option<Option<ProviderId>>,
    /// Model override.
    pub model: Option<Option<ModelId>>,
    /// Reasoning effort override.
    pub reasoning_effort: Option<Option<ReasoningEffort>>,
    /// Optimistic concurrency guard.
    pub expected_revision: Option<Revision>,
}

/// Result of [`SessionControlService::set_model`].
#[derive(Debug, Clone, PartialEq)]
pub struct ModelChange {
    /// The session after the change.
    pub session: Versioned<Session>,
    /// Facts about the selected model, when known.
    pub model: Option<ModelInfo>,
}

/// Params of [`SessionControlService::set_profile`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProfileSelection {
    /// The configuration profile to apply; `None` clears the label and keeps
    /// the values.
    pub profile: Option<String>,
    /// Optimistic concurrency guard.
    pub expected_revision: Option<Revision>,
}

/// Result of [`SessionControlService::compact`].
#[derive(Debug, Clone, PartialEq)]
pub struct CompactionStarted {
    /// The session (status `queued` while the compaction waits to run).
    pub session: Versioned<Session>,
    /// The compaction turn.
    pub turn: Versioned<Turn>,
}

/// Where [`ContextReport::model`] comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelSource {
    /// The session configuration.
    Session,
    /// The most recent provider request.
    LastRequest,
    /// The daemon default.
    Default,
}

/// The most recent summary of a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionInfo {
    /// The summary item.
    pub item_id: ItemId,
    /// Parsed facts.
    pub facts: SummaryFacts,
}

/// How the most recent request filled the window (the runtime's estimate).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextBreakdownReport {
    /// The engine's accounting of that request.
    pub accounting: ContextAccounting,
    /// When the request started.
    pub measured_at: DateTime<Utc>,
}

/// Result of [`SessionControlService::context`]. Values that are not known are
/// `None`; nothing is estimated here (the breakdown and the auto-compaction
/// threshold are the runtime's own estimates, recorded with the request).
#[derive(Debug, Clone, PartialEq)]
pub struct ContextReport {
    /// Session.
    pub session_id: SessionId,
    /// Provider of `model`.
    pub provider: Option<ProviderId>,
    /// Model the next request is expected to use.
    pub model: Option<ModelId>,
    /// Where `model` comes from.
    pub model_source: Option<ModelSource>,
    /// Context window of the model.
    pub context_window: Option<u32>,
    /// Max output tokens of the model.
    pub max_output_tokens: Option<u32>,
    /// Session cap on context tokens.
    pub max_context_tokens: Option<u32>,
    /// Input tokens of the most recent provider request.
    pub last_input_tokens: Option<u64>,
    /// Of those, served from a cache.
    pub last_cached_input_tokens: Option<u64>,
    /// When the most recent provider request started.
    pub last_request_at: Option<DateTime<Utc>>,
    /// Compaction strategy of the session.
    pub strategy: CompactionStrategy,
    /// Fraction of the input budget at which automatic compaction starts.
    pub compaction_threshold: Option<f64>,
    /// The most recent compaction summary.
    pub last_compaction: Option<CompactionInfo>,
    /// Input tokens at which the engine compacts automatically, from the
    /// most recent request when it used `model` (see
    /// [`ContextAccounting::auto_compact_at_tokens`]).
    pub auto_compact_at_tokens: Option<u64>,
    /// Per-category breakdown of the most recent request.
    pub breakdown: Option<ContextBreakdownReport>,
    /// Model of the most recent request.
    pub last_request_model: Option<ModelId>,
}

/// Usage of one provider / model pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelUsageTotals {
    /// Provider.
    pub provider: ProviderId,
    /// Model.
    pub model: ModelId,
    /// Totals.
    pub totals: UsageTotals,
    /// Price source of the priced records ([`PRICE_SOURCE_MIXED`] when they
    /// differ); `None` when none is priced.
    pub price_source: Option<String>,
}

/// Result of [`SessionControlService::usage`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageReport {
    /// Session.
    pub session_id: SessionId,
    /// Totals of the session.
    pub totals: UsageTotals,
    /// Price source of the priced records (see [`ModelUsageTotals`]).
    pub price_source: Option<String>,
    /// Totals per provider and model, sorted.
    pub by_model: Vec<ModelUsageTotals>,
}

/// Price source of a usage aggregate whose priced records name different
/// sources.
pub const PRICE_SOURCE_MIXED: &str = "mixed";

/// Folds the price sources of usage records into one label.
#[derive(Debug, Clone, Default)]
struct PriceSources(Option<String>, bool);

impl PriceSources {
    fn add(&mut self, record: &UsageRecord) {
        let Some(source) = record.effective_price_source() else {
            return;
        };
        match &self.0 {
            None => self.0 = Some(source.to_owned()),
            Some(seen) if seen != source => self.1 = true,
            Some(_) => {}
        }
    }

    fn label(&self) -> Option<String> {
        if self.1 {
            Some(PRICE_SOURCE_MIXED.to_owned())
        } else {
            self.0.clone()
        }
    }
}

/// Static facts the daemon passes in.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ControlsConfig {
    /// The context engine's compaction threshold (fraction of the input
    /// budget), when known.
    pub compaction_threshold: Option<f64>,
}

/// Turns scanned backwards for the most recent provider request.
const LAST_REQUEST_TURN_SCAN: usize = 20;
/// Transcript pages scanned backwards for the most recent summary.
const SUMMARY_SCAN_PAGES: usize = 25;

/// Session controls. See the module docs.
#[derive(Clone)]
pub struct SessionControlService {
    ctx: Arc<ServiceContext>,
    catalog: Arc<dyn ModelCatalog>,
    usage: Option<Arc<dyn UsageRepo>>,
    config: ControlsConfig,
    profiles: Option<Arc<dyn ConfigProfileCatalog>>,
}

impl std::fmt::Debug for SessionControlService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionControlService")
            .field("config", &self.config)
            .field("usage", &self.usage.is_some())
            .field("profiles", &self.profiles.is_some())
            .finish_non_exhaustive()
    }
}

impl SessionControlService {
    /// New service.
    #[must_use]
    pub fn new(
        ctx: Arc<ServiceContext>,
        catalog: Arc<dyn ModelCatalog>,
        usage: Option<Arc<dyn UsageRepo>>,
        config: ControlsConfig,
    ) -> Self {
        Self {
            ctx,
            catalog,
            usage,
            config,
            profiles: None,
        }
    }

    /// Resolve configuration profiles for
    /// [`set_profile`](Self::set_profile) through `catalog`.
    #[must_use]
    pub fn with_config_profiles(mut self, catalog: Arc<dyn ConfigProfileCatalog>) -> Self {
        self.profiles = Some(catalog);
        self
    }

    /// Apply a configuration profile (ADR 0031) to a session from its next
    /// turn on: the profile's provider, model and reasoning effort replace
    /// the session's (keys the profile leaves unset are kept), its permission
    /// mode follows the rules of `session.set_permission_mode`, and its name
    /// becomes `configuration.profile`. `profile: None` clears the name and
    /// keeps the values. Idempotent.
    ///
    /// # Errors
    ///
    /// `validation` (`profile`) for an unknown or broken profile and for a
    /// model the catalog does not know; `authorization` when the profile's
    /// permission mode pre-approves actions and the caller holds no approval
    /// rights; `unsupported` for `bypass` when the operator has not enabled
    /// it or when no catalog is attached; `conflict` for a stale
    /// `expected_revision`.
    pub async fn set_profile(
        &self,
        principal: &Principal,
        id: &SessionId,
        selection: ProfileSelection,
    ) -> ServiceResult<ModelChange> {
        let cmd = self.ctx.command(principal, "session.set_profile");
        if let Some(name) = &selection.profile {
            check_profile_name(name)?;
        }
        self.ctx
            .traced(&cmd, Some(*id), async {
                // Resolve once, outside the retry loop: it reads files.
                let (current, _) = self
                    .ctx
                    .authorize_session(principal, id, Operation::Update)
                    .await?;
                let values = match &selection.profile {
                    None => ProfileSessionValues::default(),
                    Some(name) => {
                        let catalog = self.profiles.as_deref().ok_or_else(|| {
                            ServiceError::unsupported("no configuration profiles are available")
                        })?;
                        let ws = self
                            .ctx
                            .ports
                            .workspaces
                            .get(&current.value.workspace_id)
                            .await?;
                        resolve_profile(
                            catalog,
                            Some(std::path::Path::new(&ws.working_directory)),
                            name,
                        )
                        .await?
                    }
                };
                if values.permission_mode == Some(PermissionMode::Bypass)
                    && !self.ctx.collab.approval_policy.bypass_mode_enabled()
                {
                    return Err(ServiceError::unsupported(
                        "permission mode `bypass` is disabled by the daemon configuration \
                         (permissions.allow_bypass_mode)",
                    ));
                }
                self.ctx
                    .retry_races(|| {
                        let selection = selection.clone();
                        let values = values.clone();
                        async move {
                            self.apply_profile(principal, id, &cmd, selection, values)
                                .await
                        }
                    })
                    .await
            })
            .await
    }

    async fn apply_profile(
        &self,
        principal: &Principal,
        id: &SessionId,
        cmd: &super::context::CommandCtx,
        selection: ProfileSelection,
        values: ProfileSessionValues,
    ) -> ServiceResult<ModelChange> {
        let (current, access) = self
            .ctx
            .authorize_session(principal, id, Operation::Update)
            .await?;
        if let Some(want) = selection.expected_revision
            && want != current.revision
        {
            return Err(ServiceError::conflict(format!(
                "session changed: expected revision {}, found {}",
                want.get(),
                current.revision.get()
            ))
            .with_detail("current_revision", current.revision.get()));
        }
        let before = &current.value.config;
        let mut config = before.clone();
        if values.provider.is_some() {
            config.provider.clone_from(&values.provider);
        }
        if values.model.is_some() {
            config.model.clone_from(&values.model);
        }
        if values.reasoning_effort.is_some() {
            config.reasoning_effort = values.reasoning_effort;
        }
        config.config_profile.clone_from(&selection.profile);
        let mut changed = Vec::new();
        if config.provider != before.provider {
            changed.push("config.provider");
        }
        if config.model != before.model {
            changed.push("config.model");
        }
        if config.reasoning_effort != before.reasoning_effort {
            changed.push("config.reasoning_effort");
        }
        let info = if changed.is_empty() {
            None
        } else {
            validate_selection(
                self.catalog.as_ref(),
                config.provider.as_ref(),
                config.model.as_ref(),
                config.reasoning_effort,
            )
            .await?
        };
        if config.config_profile != before.config_profile {
            changed.push("config.profile");
        }
        let mode = values
            .permission_mode
            .filter(|m| *m != current.value.permission_mode);
        if matches!(
            mode,
            Some(PermissionMode::AcceptEdits | PermissionMode::Bypass)
        ) && !access.allows(Operation::ResolveApproval)
        {
            return Err(ServiceError::authorization(
                "session.set_profile",
                "owner (the profile's permission mode pre-approves actions, which needs approval rights)",
            ));
        }
        if changed.is_empty() && mode.is_none() {
            return Ok(ModelChange {
                session: current,
                model: info,
            });
        }
        let mut s = current.value.clone();
        let now = self.ctx.now();
        let mut events = Vec::new();
        if !changed.is_empty() {
            s.update_config(config, now)?;
            let mut fields = vec!["config".to_owned()];
            fields.extend(changed.into_iter().map(str::to_owned));
            events.push(self.ctx.event(
                cmd,
                s.id,
                EventPayload::SessionUpdated(SessionUpdatedPayload {
                    changed_fields: fields,
                }),
            )?);
        }
        if let Some(to) = mode {
            let from = s.permission_mode;
            s.set_permission_mode(to, now);
            events.push(
                self.ctx.event(
                    cmd,
                    s.id,
                    EventPayload::SessionPermissionModeChanged(
                        SessionPermissionModeChangedPayload {
                            from,
                            to,
                            changed_by: Some(principal.user_id),
                            reason: selection
                                .profile
                                .as_ref()
                                .map(|name| format!("configuration profile `{name}`")),
                        },
                    ),
                )?,
            );
        }
        s.updated_at = now;
        let (stored, _) = self
            .ctx
            .ports
            .sessions
            .update(s, current.revision, events)
            .await?;
        Ok(ModelChange {
            session: stored,
            model: info,
        })
    }

    /// Change the provider / model / reasoning effort of a session from its
    /// next turn on. Validated against the catalog; idempotent.
    pub async fn set_model(
        &self,
        principal: &Principal,
        id: &SessionId,
        selection: ModelSelection,
    ) -> ServiceResult<ModelChange> {
        let cmd = self.ctx.command(principal, "session.set_model");
        self.ctx
            .traced(&cmd, Some(*id), async {
                self.ctx
                    .retry_races(|| {
                        let selection = selection.clone();
                        async move {
                            let (current, _) = self
                                .ctx
                                .authorize_session(principal, id, Operation::Update)
                                .await?;
                            if let Some(want) = selection.expected_revision
                                && want != current.revision
                            {
                                return Err(ServiceError::conflict(format!(
                                    "session changed: expected revision {}, found {}",
                                    want.get(),
                                    current.revision.get()
                                ))
                                .with_detail("current_revision", current.revision.get()));
                            }
                            let mut config = current.value.config.clone();
                            if let Some(p) = selection.provider {
                                config.provider = p;
                            }
                            if let Some(m) = selection.model {
                                config.model = m;
                            }
                            if let Some(e) = selection.reasoning_effort {
                                config.reasoning_effort = e;
                            }
                            let info = validate_selection(
                                self.catalog.as_ref(),
                                config.provider.as_ref(),
                                config.model.as_ref(),
                                config.reasoning_effort,
                            )
                            .await?;
                            let before = &current.value.config;
                            let mut changed = Vec::new();
                            if config.provider != before.provider {
                                changed.push("config.provider");
                            }
                            if config.model != before.model {
                                changed.push("config.model");
                            }
                            if config.reasoning_effort != before.reasoning_effort {
                                changed.push("config.reasoning_effort");
                            }
                            if changed.is_empty() {
                                return Ok(ModelChange {
                                    session: current,
                                    model: info,
                                });
                            }
                            let mut s = current.value.clone();
                            let now = self.ctx.now();
                            s.update_config(config, now)?;
                            s.updated_at = now;
                            let mut fields = vec!["config".to_owned()];
                            fields.extend(changed.into_iter().map(str::to_owned));
                            let ev = self.ctx.event(
                                &cmd,
                                s.id,
                                EventPayload::SessionUpdated(SessionUpdatedPayload {
                                    changed_fields: fields,
                                }),
                            )?;
                            let (stored, _) = self
                                .ctx
                                .ports
                                .sessions
                                .update(s, current.revision, vec![ev])
                                .await?;
                            Ok(ModelChange {
                                session: stored,
                                model: info,
                            })
                        }
                    })
                    .await
            })
            .await
    }

    /// Validate the model part of a full configuration replacement
    /// (`session.update`). Only checks what differs from `current`.
    pub async fn check_config_change(
        &self,
        current: &craft_domain::entities::SessionConfig,
        next: &craft_domain::entities::SessionConfig,
    ) -> ServiceResult<()> {
        if current.provider == next.provider
            && current.model == next.model
            && current.reasoning_effort == next.reasoning_effort
        {
            return Ok(());
        }
        validate_selection(
            self.catalog.as_ref(),
            next.provider.as_ref(),
            next.model.as_ref(),
            next.reasoning_effort,
        )
        .await
        .map(|_| ())
    }

    /// Queue a compaction turn. Refused while a turn is active or queued.
    pub async fn compact(
        &self,
        principal: &Principal,
        id: &SessionId,
        instructions: Option<String>,
    ) -> ServiceResult<CompactionStarted> {
        let cmd = self.ctx.command(principal, "session.compact");
        self.ctx
            .traced(&cmd, Some(*id), async {
                self.ctx
                    .authorize_session(principal, id, Operation::SubmitInput)
                    .await?;
                let instructions = instructions.filter(|t| !t.trim().is_empty());
                validate_instructions(instructions.as_deref())?;
                let request = CompactionRequest { instructions };
                let (turn, _) = self
                    .ctx
                    .retry_races(|| create_compaction_turn(&self.ctx, &cmd, id, &request))
                    .await?;
                if let Err(e) = self.ctx.collab.scheduler.enqueue(id, &turn.value.id).await {
                    warn(
                        &cmd,
                        "scheduler hand-off failed; compaction stays queued",
                        &e,
                    );
                }
                let session = self.ctx.ports.sessions.get(id).await?;
                Ok(CompactionStarted { session, turn })
            })
            .await
    }

    /// Context-window usage of a session.
    pub async fn context(
        &self,
        principal: &Principal,
        id: &SessionId,
    ) -> ServiceResult<ContextReport> {
        let (session, _) = self
            .ctx
            .authorize_session(principal, id, Operation::Get)
            .await?;
        let session = session.value;
        let last = self.last_request(&session).await?;
        let (provider, model, model_source) = match (&session.config.model, &last) {
            (Some(m), _) => (
                session.config.provider.clone(),
                Some(m.clone()),
                Some(ModelSource::Session),
            ),
            (None, Some(inv)) => (
                Some(inv.provider_id.clone()),
                Some(inv.model_id.clone()),
                Some(ModelSource::LastRequest),
            ),
            (None, None) => match self.catalog.default_model() {
                Some((p, m)) => (
                    session.config.provider.clone().or(p),
                    Some(m),
                    Some(ModelSource::Default),
                ),
                None => (session.config.provider.clone(), None, None),
            },
        };
        let info = match &model {
            Some(m) => match self.catalog.lookup(provider.as_ref(), m).await {
                Ok(lookup) => lookup.info().cloned(),
                Err(e) => {
                    tracing::debug!(error = %e, "model facts unavailable for session.context");
                    None
                }
            },
            None => None,
        };
        let usage = last.as_ref().and_then(|i| {
            i.usage
                .reported
                .or(i.usage.estimated)
                .map(|u| (u, i.started_at))
        });
        let breakdown = last.as_ref().and_then(|i| {
            i.context.map(|accounting| ContextBreakdownReport {
                accounting,
                measured_at: i.started_at,
            })
        });
        // The threshold depends on the window: only a request of the same
        // model tells what the next one will be held to.
        let same_model = last
            .as_ref()
            .is_some_and(|i| model.as_ref() == Some(&i.model_id));
        let auto_compact_at_tokens = breakdown
            .filter(|_| same_model)
            .and_then(|b| b.accounting.auto_compact_at_tokens);
        Ok(ContextReport {
            session_id: session.id,
            provider: info.as_ref().map(|i| i.provider_id.clone()).or(provider),
            model,
            model_source,
            context_window: info.as_ref().map(|i| i.capabilities.context_window),
            max_output_tokens: info.as_ref().and_then(|i| i.capabilities.max_output_tokens),
            max_context_tokens: session.config.context.max_context_tokens,
            last_input_tokens: usage.map(|(u, _)| u.input_tokens),
            last_cached_input_tokens: usage.map(|(u, _)| u.cached_input_tokens),
            last_request_at: usage.map(|(_, at)| at),
            strategy: session.config.context.compaction,
            compaction_threshold: self.config.compaction_threshold,
            last_compaction: self.last_compaction(&session.id).await?,
            auto_compact_at_tokens,
            breakdown,
            last_request_model: last.map(|i| i.model_id),
        })
    }

    /// The most recent provider request with usage numbers: the current
    /// turn's, else the newest of the last [`LAST_REQUEST_TURN_SCAN`] turns.
    async fn last_request(&self, session: &Session) -> ServiceResult<Option<ProviderInvocation>> {
        let invocations = &self.ctx.ports.provider_invocations;
        let newest_with_usage = |list: Vec<ProviderInvocation>| {
            list.into_iter()
                .rev()
                .find(|i| i.usage.reported.is_some() || i.usage.estimated.is_some())
        };
        if let Some(turn) = session.current_turn_id
            && let Some(found) = newest_with_usage(invocations.list_by_turn(&turn).await?)
        {
            return Ok(Some(found));
        }
        let turns = super::control::all_turns(&self.ctx, &session.id).await?;
        for turn in turns.iter().rev().take(LAST_REQUEST_TURN_SCAN) {
            if Some(turn.value.id) == session.current_turn_id {
                continue;
            }
            if let Some(found) = newest_with_usage(invocations.list_by_turn(&turn.value.id).await?)
            {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// The newest compaction summary item of the session.
    async fn last_compaction(&self, session: &SessionId) -> ServiceResult<Option<CompactionInfo>> {
        // Typed summaries, and the `status_update` markers of sessions
        // written before the typed kind existed.
        let filter = TranscriptFilter {
            kinds: vec![
                craft_domain::entities::ItemKind::CompactionSummary,
                craft_domain::entities::ItemKind::StatusUpdate,
            ],
            ..TranscriptFilter::default()
        };
        let mut anchor = TranscriptAnchor::Latest;
        for _ in 0..SUMMARY_SCAN_PAGES {
            let page = self
                .ctx
                .ports
                .transcript
                .page(session, anchor, 200, &filter)
                .await?;
            if let Some(found) = page.items.iter().rev().find_map(|item| {
                SummaryFacts::from_item(item).map(|facts| CompactionInfo {
                    item_id: item.id,
                    facts,
                })
            }) {
                return Ok(Some(found));
            }
            match (page.has_more_before, page.first_ordinal()) {
                (true, Some(first)) => anchor = TranscriptAnchor::Before(first),
                _ => return Ok(None),
            }
        }
        Ok(None)
    }

    /// Token and cost totals of a session from the usage records.
    pub async fn usage(&self, principal: &Principal, id: &SessionId) -> ServiceResult<UsageReport> {
        self.ctx
            .authorize_session(principal, id, Operation::Get)
            .await?;
        let Some(repo) = &self.usage else {
            return Err(ServiceError::unsupported(
                "usage records are not available on this server",
            ));
        };
        let mut by_model: BTreeMap<(String, String), (ModelUsageTotals, PriceSources)> =
            BTreeMap::new();
        let mut totals = UsageTotals::default();
        let mut sources = PriceSources::default();
        let mut page = PageRequest::first(500);
        loop {
            let records = repo.list_by_session(id, &page).await?;
            for r in &records.items {
                totals.add(r);
                sources.add(r);
                let (row, row_sources) = by_model
                    .entry((
                        r.provider_id.as_str().to_owned(),
                        r.model_id.as_str().to_owned(),
                    ))
                    .or_insert_with(|| {
                        (
                            ModelUsageTotals {
                                provider: r.provider_id.clone(),
                                model: r.model_id.clone(),
                                totals: UsageTotals::default(),
                                price_source: None,
                            },
                            PriceSources::default(),
                        )
                    });
                row.totals.add(r);
                row_sources.add(r);
            }
            match records.next_cursor {
                Some(c) => page = PageRequest::after(c, 500),
                None => break,
            }
        }
        Ok(UsageReport {
            session_id: *id,
            totals,
            price_source: sources.label(),
            by_model: by_model
                .into_values()
                .map(|(mut row, sources)| {
                    row.price_source = sources.label();
                    row
                })
                .collect(),
        })
    }
}
