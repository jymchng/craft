//! Registry of providers by id.

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};

use craft_domain::names::ProviderId;

use crate::error::{ProviderError, ProviderResult};
use crate::provider::Provider;

/// Thread-safe map of [`ProviderId`] to provider.
#[derive(Debug, Default)]
pub struct ProviderRegistry {
    providers: RwLock<BTreeMap<ProviderId, Arc<dyn Provider>>>,
}

impl ProviderRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a provider under its own id.
    ///
    /// # Errors
    /// `Configuration` when the id is already taken (use [`replace`](Self::replace)).
    pub fn register(&self, provider: Arc<dyn Provider>) -> ProviderResult<()> {
        let mut map = self
            .providers
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let id = provider.id().clone();
        if map.contains_key(&id) {
            return Err(ProviderError::configuration(format!(
                "provider {id} is already registered"
            )));
        }
        map.insert(id, provider);
        Ok(())
    }

    /// Registers or replaces; returns the previous provider.
    pub fn replace(&self, provider: Arc<dyn Provider>) -> Option<Arc<dyn Provider>> {
        let mut map = self
            .providers
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        map.insert(provider.id().clone(), provider)
    }

    /// Removes a provider.
    pub fn remove(&self, id: &ProviderId) -> Option<Arc<dyn Provider>> {
        self.providers
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id)
    }

    /// Looks a provider up.
    #[must_use]
    pub fn get(&self, id: &ProviderId) -> Option<Arc<dyn Provider>> {
        self.providers
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .cloned()
    }

    /// Like [`get`](Self::get) but an error when missing.
    ///
    /// # Errors
    /// `Unavailable` (nothing registered under that id).
    pub fn require(&self, id: &ProviderId) -> ProviderResult<Arc<dyn Provider>> {
        self.get(id).ok_or_else(|| {
            ProviderError::unavailable(None, format!("provider {id} is not registered"))
        })
    }

    /// Registered ids in order.
    #[must_use]
    pub fn ids(&self) -> Vec<ProviderId> {
        self.providers
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect()
    }

    /// All providers in id order.
    #[must_use]
    pub fn all(&self) -> Vec<Arc<dyn Provider>> {
        self.providers
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    /// Number of providers.
    #[must_use]
    pub fn len(&self) -> usize {
        self.providers
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Whether the registry is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
