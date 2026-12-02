//! [`RegistryModelCatalog`]: the application's [`ModelCatalog`] over the
//! daemon's provider registry.
//!
//! * `providers` lists every registered provider (`configured: true`) and every
//!   `[[providers]]` entry that was skipped at startup (`configured: false`,
//!   health `unavailable`). Health of a registered provider reflects its last
//!   model listing: `ok`, `unavailable`, or `unknown` before the first one.
//! * Model lists come from each provider's `list_models` and are **cached**
//!   (successes for [`LIST_TTL`], failures for [`FAILURE_TTL`]) so a client
//!   polling `model.list` or `session.context` never turns into a request per
//!   call against the provider API. Every listing is bounded by
//!   [`LIST_TIMEOUT`].
//! * A lookup of a model the provider lists is `Listed`; of one it does not
//!   list, `Unknown`. When the provider cannot list (no endpoint, unreachable)
//!   the adapter's static capability facts are returned as `Unverified`.
//!
//! No credentials ever leave this module: entries carry ids and names only.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use craft_application::ports::{PortError, PortResult};
use craft_application::services::{ModelCatalog, ModelLookup, ProviderEntry};
use craft_domain::entities::ModelInfo;
use craft_domain::names::{ModelId, ProviderId};
use craft_provider::{CallContext, Provider, ProviderRegistry};

use crate::compose::providers::ProviderStack;

/// How long a successful model listing is reused.
pub const LIST_TTL: Duration = Duration::from_secs(300);
/// How long a failed model listing is remembered before retrying.
pub const FAILURE_TTL: Duration = Duration::from_secs(30);
/// Deadline of one `list_models` call.
pub const LIST_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
enum Listing {
    Models(Vec<ModelInfo>),
    Failed,
}

#[derive(Debug, Clone)]
struct Cached {
    at: Instant,
    listing: Listing,
}

/// See the module docs.
#[derive(Debug)]
pub struct RegistryModelCatalog {
    registry: Arc<ProviderRegistry>,
    skipped: Vec<String>,
    default_provider: Option<ProviderId>,
    default_model: Option<ModelId>,
    cache: Mutex<HashMap<ProviderId, Cached>>,
}

impl RegistryModelCatalog {
    /// A catalog over the composed provider stack.
    #[must_use]
    pub fn new(stack: &ProviderStack) -> Self {
        Self {
            registry: Arc::clone(&stack.registry),
            skipped: stack.skipped.iter().map(|s| s.name.clone()).collect(),
            default_provider: stack.default_provider.clone(),
            default_model: stack
                .default_provider
                .as_ref()
                .map(|_| stack.default_model.clone()),
            cache: Mutex::new(HashMap::new()),
        }
    }

    fn cached(&self, id: &ProviderId) -> Option<Cached> {
        let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = cache.get(id)?;
        let ttl = match entry.listing {
            Listing::Models(_) => LIST_TTL,
            Listing::Failed => FAILURE_TTL,
        };
        (entry.at.elapsed() < ttl).then(|| entry.clone())
    }

    async fn listing(&self, id: &ProviderId, provider: &Arc<dyn Provider>) -> Listing {
        if let Some(c) = self.cached(id) {
            return c.listing;
        }
        let ctx = CallContext::new().with_timeout(LIST_TIMEOUT);
        let listing = match provider.list_models(&ctx).await {
            Ok(models) => Listing::Models(models),
            Err(e) => {
                tracing::info!(
                    component = "daemon",
                    provider = %id,
                    error = %e,
                    "provider model listing unavailable"
                );
                Listing::Failed
            }
        };
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                id.clone(),
                Cached {
                    at: Instant::now(),
                    listing: listing.clone(),
                },
            );
        listing
    }

    fn resolve(
        &self,
        provider: Option<&ProviderId>,
    ) -> PortResult<(ProviderId, Arc<dyn Provider>)> {
        let id = match provider {
            Some(p) => p.clone(),
            None => match &self.default_provider {
                Some(p) => p.clone(),
                None => {
                    let mut ids = self.registry.ids();
                    ids.sort();
                    ids.into_iter()
                        .next()
                        .ok_or_else(|| PortError::not_found("provider", "(default)"))?
                }
            },
        };
        let p = self
            .registry
            .get(&id)
            .ok_or_else(|| PortError::not_found("provider", id.as_str()))?;
        Ok((id, p))
    }
}

#[async_trait]
impl ModelCatalog for RegistryModelCatalog {
    async fn providers(&self) -> PortResult<Vec<ProviderEntry>> {
        let health: HashMap<ProviderId, &'static str> = self
            .cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(id, c)| {
                let h = match c.listing {
                    Listing::Models(_) => "ok",
                    Listing::Failed => "unavailable",
                };
                (id.clone(), h)
            })
            .collect();
        let mut out: Vec<ProviderEntry> = self
            .registry
            .ids()
            .into_iter()
            .map(|id| ProviderEntry {
                id: id.as_str().to_owned(),
                name: id.as_str().to_owned(),
                configured: true,
                health: Some(health.get(&id).copied().unwrap_or("unknown").to_owned()),
            })
            .collect();
        out.extend(self.skipped.iter().map(|name| ProviderEntry {
            id: name.clone(),
            name: name.clone(),
            configured: false,
            health: Some("unavailable".to_owned()),
        }));
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    async fn models(&self, provider: Option<&ProviderId>) -> PortResult<Vec<ModelInfo>> {
        let ids = match provider {
            Some(p) => {
                if self.registry.get(p).is_none() {
                    return Err(PortError::not_found("provider", p.as_str()));
                }
                vec![p.clone()]
            }
            None => self.registry.ids(),
        };
        let mut out = Vec::new();
        for id in ids {
            let Some(p) = self.registry.get(&id) else {
                continue;
            };
            match self.listing(&id, &p).await {
                Listing::Models(models) => out.extend(models),
                Listing::Failed => {
                    // Keep the configured default selectable when the
                    // provider cannot enumerate its models.
                    if self.default_provider.as_ref() == Some(&id)
                        && let Some(model) = &self.default_model
                        && let Ok(info) = p.model_metadata(model, &CallContext::new()).await
                    {
                        out.push(info);
                    }
                }
            }
        }
        Ok(out)
    }

    async fn lookup(
        &self,
        provider: Option<&ProviderId>,
        model: &ModelId,
    ) -> PortResult<ModelLookup> {
        let (id, p) = self.resolve(provider)?;
        match self.listing(&id, &p).await {
            Listing::Models(models) => Ok(models
                .into_iter()
                .find(|m| &m.id == model)
                .map_or(ModelLookup::Unknown, ModelLookup::Listed)),
            Listing::Failed => match p.model_metadata(model, &CallContext::new()).await {
                Ok(info) => Ok(ModelLookup::Unverified(info)),
                Err(e) => Err(PortError::Unavailable(format!(
                    "provider `{id}` cannot describe model `{model}`: {e}"
                ))),
            },
        }
    }

    fn default_model(&self) -> Option<(Option<ProviderId>, ModelId)> {
        self.default_model
            .clone()
            .map(|m| (self.default_provider.clone(), m))
    }
}
