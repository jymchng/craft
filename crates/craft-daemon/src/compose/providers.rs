//! Providers: registry and router from `[[providers]]`.
//!
//! | `kind` | Adapter |
//! |---|---|
//! | `openai`, `openai_compatible` (also `openai-compatible`) | `OpenAiCompatibleProvider` (bearer auth, `base_url` defaults to the OpenAI API) |
//! | `local`, `ollama` | `OpenAiCompatibleProvider::local_builder` (no auth unless `api_key` is set) |
//! | `anthropic` | `AnthropicProvider` |
//!
//! Credentials are resolved through the standard resolver chain (environment,
//! file, keyring) and every resolved secret is registered with the daemon's
//! redactor before any request is built.
//!
//! # Degraded start
//!
//! A daemon without a usable provider still starts: sessions, history and
//! inspection do not need a model. Turns then fail with a provider
//! *configuration* error that says what to add. A provider that cannot be built
//! (unknown kind, unresolvable credential) is skipped with a warning and listed
//! in [`ProviderStack::skipped`]; `craft-daemon --check` reports the same list.
//!
//! # Retries
//!
//! The agent loop owns retries: each attempt is a durable `ProviderInvocation`
//! record. The router therefore runs with `RetryPolicy::none()` and contributes
//! routing, fallback and circuit breaking only (one retry layer, not two).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use craft_config::{CraftConfig, ProviderConfig};
use craft_domain::entities::ModelInfo;
use craft_domain::names::{ModelId, ProviderId};
use craft_observability::{MetricsRegistry, Redactor, RetryPolicy, Secret};
use craft_provider::{
    AnthropicProvider, CallContext, ChainResolver, ChatRequest, ChatResponse, ChatStream,
    CredentialResolver, CredentialSpec, OpenAiCompatibleProvider, Provider, ProviderBinding,
    ProviderCapabilities, ProviderError, ProviderRegistry, ProviderResult, ProviderRouter,
    Timeouts,
};

use crate::error::DaemonError;

/// Model id used when nothing is configured; never sent to a real provider.
const UNCONFIGURED_MODEL: &str = "unconfigured";

/// A provider entry that could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedProvider {
    /// `providers[].name`.
    pub name: String,
    /// Why it was skipped (never contains credential material).
    pub reason: String,
}

/// The provider side of the daemon.
#[derive(Debug, Clone)]
pub struct ProviderStack {
    /// What the agent loop calls: the router, or a stand-in that reports the
    /// missing configuration.
    pub provider: Arc<dyn Provider>,
    /// Registered adapters.
    pub registry: Arc<ProviderRegistry>,
    /// Model used when neither the session nor the agent profile names one.
    pub default_model: ModelId,
    /// Provider the router uses when neither the session nor the agent
    /// profile names one (`None` when no provider is usable).
    pub default_provider: Option<ProviderId>,
    /// Entries that were skipped.
    pub skipped: Vec<SkippedProvider>,
}

impl ProviderStack {
    /// Whether at least one provider is usable.
    #[must_use]
    pub fn is_configured(&self) -> bool {
        !self.registry.ids().is_empty()
    }
}

/// Build the provider stack. Unusable provider entries never fail the build
/// (see "Degraded start").
///
/// # Errors
///
/// Only when the built-in placeholder names are rejected by the domain's name
/// grammar, which the unit tests rule out.
pub async fn build(
    config: &CraftConfig,
    redactor: &Arc<Redactor>,
    metrics: Option<&MetricsRegistry>,
) -> Result<ProviderStack, DaemonError> {
    let registry = Arc::new(ProviderRegistry::new());
    let resolver = ChainResolver::standard(Some(Arc::clone(redactor)));
    let mut skipped = Vec::new();
    let mut first: Option<(ProviderId, Option<ModelId>)> = None;

    for entry in config.providers.iter().filter(|p| p.enabled) {
        match build_one(entry, &resolver, redactor).await {
            Ok((provider, model)) => {
                let id = provider.id().clone();
                if let Err(e) = registry.register(provider) {
                    skipped.push(SkippedProvider {
                        name: entry.name.clone(),
                        reason: e.to_string(),
                    });
                    continue;
                }
                first.get_or_insert((id, model));
            }
            Err(reason) => {
                tracing::warn!(
                    component = "daemon",
                    provider = %entry.name,
                    reason = %reason,
                    "provider skipped"
                );
                skipped.push(SkippedProvider {
                    name: entry.name.clone(),
                    reason,
                });
            }
        }
    }

    let configured_default = config
        .agent
        .default_provider
        .as_deref()
        .and_then(|name| ProviderId::new(name).ok())
        .filter(|id| registry.get(id).is_some());
    let default_provider = configured_default.or_else(|| first.as_ref().map(|(id, _)| id.clone()));
    let default_model = config
        .agent
        .default_model
        .as_deref()
        .and_then(|m| ModelId::new(m).ok())
        .or_else(|| {
            let id = default_provider.as_ref()?;
            config
                .providers
                .iter()
                .find(|p| p.name == id.as_str())
                .and_then(|p| p.default_model.as_deref())
                .and_then(|m| ModelId::new(m).ok())
        });

    let routed_provider = default_provider.clone().filter(|_| default_model.is_some());
    let provider: Arc<dyn Provider> = match (default_provider, &default_model) {
        (Some(id), Some(model)) => {
            let mut builder = ProviderRouter::builder(Arc::clone(&registry))
                .default_binding(ProviderBinding::new(id).with_model(model.clone()))
                .retry_policy(RetryPolicy::none())
                .circuit_breaker(config.circuit_breaker.clone());
            if let Some(metrics) = metrics {
                builder = builder.metrics(metrics.clone());
            }
            match builder.build() {
                Ok(router) => Arc::new(router),
                Err(e) => Arc::new(UnconfiguredProvider::new(format!(
                    "the provider router could not be built: {e}"
                ))?),
            }
        }
        (Some(_), None) => Arc::new(UnconfiguredProvider::new(
            "no default model is configured: set `agent.default_model` or `default_model` on the provider",
        )?),
        (None, _) => Arc::new(UnconfiguredProvider::new(
            "no provider is configured: add a `[[providers]]` entry (name, kind, api_key) to the configuration",
        )?),
    };

    let default_model = match default_model {
        Some(model) => model,
        None => {
            ModelId::new(UNCONFIGURED_MODEL).map_err(|e| DaemonError::compose("providers", e))?
        }
    };
    Ok(ProviderStack {
        provider,
        registry,
        default_model,
        default_provider: routed_provider,
        skipped,
    })
}

async fn build_one(
    entry: &ProviderConfig,
    resolver: &ChainResolver,
    redactor: &Arc<Redactor>,
) -> Result<(Arc<dyn Provider>, Option<ModelId>), String> {
    ProviderId::new(entry.name.as_str()).map_err(|e| format!("invalid provider name: {e}"))?;
    let key: Option<Secret<String>> = match &entry.api_key {
        Some(reference) => Some(
            resolver
                .resolve(&CredentialSpec::from(reference))
                .await
                .map_err(|e| format!("credential could not be resolved: {e}"))?,
        ),
        None => None,
    };
    let timeouts = Timeouts {
        response: Duration::from_secs(entry.request_timeout_seconds.max(1)),
        ..Timeouts::default()
    };
    let model = match entry.default_model.as_deref() {
        Some(m) => Some(ModelId::new(m).map_err(|e| format!("invalid default_model: {e}"))?),
        None => None,
    };
    let kind = entry.kind.trim().to_ascii_lowercase().replace('-', "_");
    let provider: Arc<dyn Provider> = match kind.as_str() {
        "openai" | "openai_compatible" | "local" | "ollama" => {
            let local = matches!(kind.as_str(), "local" | "ollama");
            let mut builder = if local {
                OpenAiCompatibleProvider::local_builder()
            } else {
                OpenAiCompatibleProvider::builder()
            }
            .id(entry.name.clone())
            .timeouts(timeouts)
            .redactor(Arc::clone(redactor));
            if let Some(url) = &entry.base_url {
                builder = builder.base_url(url.clone());
            }
            match key {
                Some(key) => builder = builder.api_key_secret(key),
                None if !local => return Err("`api_key` is required for this kind".to_owned()),
                None => {}
            }
            Arc::new(builder.build().map_err(|e| e.to_string())?)
        }
        "anthropic" => {
            let key = key.ok_or_else(|| "`api_key` is required for this kind".to_owned())?;
            let mut builder = AnthropicProvider::builder()
                .id(entry.name.clone())
                .api_key_secret(key)
                .timeouts(timeouts)
                .redactor(Arc::clone(redactor));
            if let Some(url) = &entry.base_url {
                builder = builder.base_url(url.clone());
            }
            Arc::new(builder.build().map_err(|e| e.to_string())?)
        }
        other => {
            return Err(format!(
                "unknown provider kind `{other}` (expected openai, openai_compatible, local, ollama or anthropic)"
            ));
        }
    };
    Ok((provider, model))
}

/// Stand-in used when no provider can serve a turn. Every call fails with a
/// non-retryable configuration error that says what is missing.
#[derive(Debug)]
struct UnconfiguredProvider {
    id: ProviderId,
    message: String,
}

impl UnconfiguredProvider {
    fn new(message: impl Into<String>) -> Result<Self, DaemonError> {
        Ok(Self {
            id: ProviderId::new("unconfigured")
                .map_err(|e| DaemonError::compose("providers", e))?,
            message: message.into(),
        })
    }

    fn error(&self) -> ProviderError {
        ProviderError::configuration(&self.message)
    }
}

#[async_trait]
impl Provider for UnconfiguredProvider {
    fn id(&self) -> &ProviderId {
        &self.id
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities::NONE
    }

    async fn list_models(&self, _ctx: &CallContext) -> ProviderResult<Vec<ModelInfo>> {
        Err(self.error())
    }

    async fn model_metadata(
        &self,
        _model: &ModelId,
        _ctx: &CallContext,
    ) -> ProviderResult<ModelInfo> {
        Err(self.error())
    }

    async fn complete(
        &self,
        _request: ChatRequest,
        _ctx: &CallContext,
    ) -> ProviderResult<ChatResponse> {
        Err(self.error())
    }

    async fn stream(
        &self,
        _request: ChatRequest,
        _ctx: &CallContext,
    ) -> ProviderResult<ChatStream> {
        Err(self.error())
    }
}

#[cfg(test)]
mod tests {
    use craft_config::CredentialRef;
    use craft_provider::{Message, ProviderErrorKind};

    use super::*;

    fn redactor() -> Arc<Redactor> {
        Arc::new(Redactor::new().unwrap())
    }

    #[test]
    fn fallback_names_are_valid() {
        assert!(ModelId::new(UNCONFIGURED_MODEL).is_ok());
        assert!(ProviderId::new("unconfigured").is_ok());
    }

    #[tokio::test]
    async fn no_providers_yields_a_clear_configuration_error() {
        let stack = build(&CraftConfig::default(), &redactor(), None)
            .await
            .unwrap();
        assert!(!stack.is_configured());
        assert!(stack.skipped.is_empty());
        let request = ChatRequest::new(stack.default_model.clone(), vec![Message::user("hi")]);
        let err = stack
            .provider
            .complete(request, &CallContext::new())
            .await
            .unwrap_err();
        assert_eq!(*err.kind(), ProviderErrorKind::Configuration);
        assert!(err.to_string().contains("[[providers]]"), "{err}");
        assert!(!err.is_retryable());
    }

    #[tokio::test]
    async fn unusable_entries_are_skipped_not_fatal() {
        let mut config = CraftConfig::default();
        config.providers.extend([
            ProviderConfig {
                name: "mystery".into(),
                kind: "carrier-pigeon".into(),
                ..ProviderConfig::default()
            },
            ProviderConfig {
                name: "needs-key".into(),
                kind: "openai".into(),
                api_key: Some(CredentialRef::Env(
                    "CRAFT_DAEMON_TEST_SURELY_UNSET_VARIABLE".into(),
                )),
                ..ProviderConfig::default()
            },
            ProviderConfig {
                name: "off".into(),
                kind: "openai".into(),
                enabled: false,
                ..ProviderConfig::default()
            },
        ]);
        let stack = build(&config, &redactor(), None).await.unwrap();
        assert!(!stack.is_configured());
        let names: Vec<_> = stack.skipped.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["mystery", "needs-key"]);
        assert!(stack.skipped[0].reason.contains("unknown provider kind"));
    }

    #[tokio::test]
    async fn a_local_provider_builds_a_router_with_the_configured_model() {
        let mut config = CraftConfig::default();
        config.providers.push(ProviderConfig {
            name: "mock".into(),
            kind: "local".into(),
            base_url: Some("http://127.0.0.1:9/v1".into()),
            default_model: Some("mock-model".into()),
            ..ProviderConfig::default()
        });
        let stack = build(&config, &redactor(), None).await.unwrap();
        assert!(stack.is_configured(), "{:?}", stack.skipped);
        assert_eq!(stack.default_model.as_str(), "mock-model");
        assert_eq!(stack.provider.id().as_str(), "router");
    }
}
