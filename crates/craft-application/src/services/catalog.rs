//! [`ModelCatalog`]: the provider / model registry as the control plane sees
//! it, and [`CatalogService`] (`provider.list`, `model.list`).
//!
//! The catalog is an out-call port implemented by the daemon over the provider
//! registry (`craft-provider`); the application never talks to a provider
//! directly. It is used for listing and for **validating** a model selection
//! (`session.set_model`, `session.update` with a changed model): a selection is
//! accepted only when the provider is registered and, if the provider can list
//! its models, the model is among them.
//!
//! [`NoModelCatalog`] is the default when nothing is wired: listing answers
//! `unsupported` and validation refuses any explicit selection, so a daemon
//! without providers can never persist a model nobody can serve.

use std::sync::Arc;

use async_trait::async_trait;
use craft_domain::entities::{ModelInfo, ReasoningEffort, SessionConfig};
use craft_domain::names::{ModelId, ProviderId};

use super::context::ServiceContext;
use super::error::{ServiceError, ServiceResult};
use super::principal::Principal;
use crate::ports::{PortError, PortResult};

/// A configured provider. Never carries credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderEntry {
    /// Provider id as used in session configuration.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Registered and usable (credentials resolved).
    pub configured: bool,
    /// `ok`, `degraded`, `unavailable` or `unknown`, as last observed.
    pub health: Option<String>,
}

/// How the catalog knows a model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelLookup {
    /// The provider listed the model.
    Listed(ModelInfo),
    /// The provider cannot list its models (no listing endpoint, or it is
    /// unreachable); these are the adapter's static capability facts. The
    /// selection cannot be verified.
    Unverified(ModelInfo),
    /// The provider lists its models and this one is not among them.
    Unknown,
}

impl ModelLookup {
    /// The model facts, when known.
    #[must_use]
    pub fn info(&self) -> Option<&ModelInfo> {
        match self {
            Self::Listed(i) | Self::Unverified(i) => Some(i),
            Self::Unknown => None,
        }
    }
}

/// The provider / model registry (implemented by the daemon).
#[async_trait]
pub trait ModelCatalog: Send + Sync {
    /// Every configured provider, registered or skipped, sorted by id.
    async fn providers(&self) -> PortResult<Vec<ProviderEntry>>;

    /// Models of `provider`, or of every registered provider. A provider that
    /// cannot list its models contributes nothing (it is not an error for the
    /// whole call).
    async fn models(&self, provider: Option<&ProviderId>) -> PortResult<Vec<ModelInfo>>;

    /// Look up `model` at `provider` (the default provider when `None`).
    ///
    /// # Errors
    ///
    /// [`PortError::NotFound`] when `provider` is not registered.
    async fn lookup(
        &self,
        provider: Option<&ProviderId>,
        model: &ModelId,
    ) -> PortResult<ModelLookup>;

    /// The daemon's default provider and model, when configured.
    fn default_model(&self) -> Option<(Option<ProviderId>, ModelId)>;
}

/// The catalog when no provider registry is wired.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoModelCatalog;

#[async_trait]
impl ModelCatalog for NoModelCatalog {
    async fn providers(&self) -> PortResult<Vec<ProviderEntry>> {
        Ok(Vec::new())
    }

    async fn models(&self, _provider: Option<&ProviderId>) -> PortResult<Vec<ModelInfo>> {
        Ok(Vec::new())
    }

    async fn lookup(
        &self,
        provider: Option<&ProviderId>,
        _model: &ModelId,
    ) -> PortResult<ModelLookup> {
        Err(PortError::not_found(
            "provider",
            provider.map_or("(default)", ProviderId::as_str),
        ))
    }

    fn default_model(&self) -> Option<(Option<ProviderId>, ModelId)> {
        None
    }
}

/// `provider.list` / `model.list` and model-selection validation.
#[derive(Clone)]
pub struct CatalogService {
    ctx: Arc<ServiceContext>,
    catalog: Arc<dyn ModelCatalog>,
}

impl std::fmt::Debug for CatalogService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CatalogService").finish_non_exhaustive()
    }
}

impl CatalogService {
    /// New service over `catalog`.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>, catalog: Arc<dyn ModelCatalog>) -> Self {
        Self { ctx, catalog }
    }

    /// The catalog port.
    #[must_use]
    pub fn catalog(&self) -> &Arc<dyn ModelCatalog> {
        &self.catalog
    }

    /// Configured providers. Any authenticated principal may list them: the
    /// entries carry no credentials.
    pub async fn providers(&self, principal: &Principal) -> ServiceResult<Vec<ProviderEntry>> {
        let cmd = self.ctx.command(principal, "provider.list");
        self.ctx
            .traced(&cmd, None, async { Ok(self.catalog.providers().await?) })
            .await
    }

    /// Models, sorted by provider then id.
    pub async fn models(
        &self,
        principal: &Principal,
        provider: Option<&ProviderId>,
    ) -> ServiceResult<Vec<ModelInfo>> {
        let cmd = self.ctx.command(principal, "model.list");
        self.ctx
            .traced(&cmd, None, async {
                let mut models = self.catalog.models(provider).await?;
                models.sort_by(|a, b| {
                    (a.provider_id.as_str(), a.id.as_str())
                        .cmp(&(b.provider_id.as_str(), b.id.as_str()))
                });
                models.dedup_by(|a, b| a.provider_id == b.provider_id && a.id == b.id);
                Ok(models)
            })
            .await
    }

    /// Validate the provider / model / reasoning-effort part of `config`.
    ///
    /// Returns the model facts when a model is selected and known. Errors are
    /// `validation` with `details.code` = `unknown_provider`, `unknown_model`
    /// or `reasoning_unsupported`.
    pub async fn validate_selection(
        &self,
        config: &SessionConfig,
    ) -> ServiceResult<Option<ModelInfo>> {
        validate_selection(
            self.catalog.as_ref(),
            config.provider.as_ref(),
            config.model.as_ref(),
            config.reasoning_effort,
        )
        .await
    }
}

/// See [`CatalogService::validate_selection`].
pub(crate) async fn validate_selection(
    catalog: &dyn ModelCatalog,
    provider: Option<&ProviderId>,
    model: Option<&ModelId>,
    effort: Option<ReasoningEffort>,
) -> ServiceResult<Option<ModelInfo>> {
    if let Some(p) = provider {
        let providers = catalog.providers().await?;
        if !providers.iter().any(|e| e.configured && e.id == p.as_str()) {
            let available: Vec<String> = providers
                .iter()
                .filter(|e| e.configured)
                .map(|e| e.id.clone())
                .collect();
            return Err(ServiceError::validation(
                "provider",
                format!("provider `{p}` is not configured"),
            )
            .with_detail("code", "unknown_provider")
            .with_detail("provider", p.as_str())
            .with_detail("available", available));
        }
    }
    let model = match model {
        Some(m) => m.clone(),
        None => match (effort, catalog.default_model()) {
            // Effort alone: check it against the model that will be used.
            (Some(_), Some((_, m))) => m,
            _ => return Ok(None),
        },
    };
    let lookup = match catalog.lookup(provider, &model).await {
        Ok(l) => l,
        Err(e) if e.kind() == crate::ports::PortErrorKind::NotFound => {
            return Err(ServiceError::validation(
                "provider",
                "no provider is configured to serve this model",
            )
            .with_detail("code", "unknown_provider")
            .with_detail("model", model.as_str()));
        }
        Err(e) => return Err(e.into()),
    };
    let info = match lookup {
        ModelLookup::Unknown => {
            return Err(ServiceError::validation(
                "model",
                format!("model `{model}` is not offered by the provider"),
            )
            .with_detail("code", "unknown_model")
            .with_detail("model", model.as_str())
            .with_detail(
                "provider",
                provider.map_or_else(String::new, |p| p.as_str().to_owned()),
            ));
        }
        ModelLookup::Listed(i) => i,
        ModelLookup::Unverified(i) => {
            tracing::warn!(
                component = "application",
                model = %model,
                "model selection accepted without verification: the provider cannot list its models"
            );
            i
        }
    };
    if effort.is_some() && !info.capabilities.supports_reasoning_effort() {
        return Err(ServiceError::validation(
            "reasoning_effort",
            format!("model `{model}` does not support a reasoning effort"),
        )
        .with_detail("code", "reasoning_unsupported")
        .with_detail("model", model.as_str()));
    }
    Ok(Some(info))
}
