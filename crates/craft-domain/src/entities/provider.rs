//! Provider, model and credential reference metadata (PRD §12).

use serde::{Deserialize, Serialize};

use super::common::Metadata;
use crate::errors::{DomainResult, ValidationError};
use crate::names::{ModelId, ProviderId};

/// Requested depth of model reasoning, where supported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    /// Minimal reasoning.
    Minimal,
    /// Low effort.
    Low,
    /// Medium effort.
    Medium,
    /// High effort.
    High,
}

/// Family of provider API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    /// OpenAI-compatible hosted API.
    OpenAiCompatible,
    /// Anthropic Messages API.
    Anthropic,
    /// Local OpenAI-compatible endpoint.
    LocalOpenAiCompatible,
    /// Anything else.
    Other,
}

/// Where a credential lives. **Never holds the secret value itself.**
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CredentialSource {
    /// Read from an environment variable at use time.
    EnvVar {
        /// Variable name.
        name: String,
    },
    /// Stored in the OS credential store.
    OsKeychain {
        /// Service name.
        service: String,
        /// Account name.
        account: String,
    },
    /// Stored in the encrypted local credential file under `key_id`.
    EncryptedFile {
        /// Entry key.
        key_id: String,
    },
    /// Resolved through an external secret manager.
    External {
        /// Opaque reference URI (e.g. `vault://path#key`).
        uri: String,
    },
}

/// A *reference* to a credential. The secret value is resolved by the
/// credential store at use time and must never appear in events, logs, API
/// responses or persisted entities.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CredentialReference {
    /// Human-readable label (`"work anthropic key"`).
    pub label: String,
    /// Where to resolve the credential from.
    pub source: CredentialSource,
}

impl CredentialReference {
    /// Reference an environment variable.
    pub fn env_var(label: impl Into<String>, name: impl Into<String>) -> DomainResult<Self> {
        let name = name.into();
        if name.is_empty() || name.contains('=') || name.contains('\0') {
            return Err(
                ValidationError::new("env_var", "invalid environment variable name").into(),
            );
        }
        Ok(Self {
            label: label.into(),
            source: CredentialSource::EnvVar { name },
        })
    }
}

/// Provider metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderInfo {
    /// Provider name.
    pub id: ProviderId,
    /// Display name.
    pub display_name: String,
    /// API family.
    pub kind: ProviderKind,
    /// Base URL for HTTP providers (no embedded credentials).
    #[serde(default)]
    pub base_url: Option<String>,
    /// Reference to the credential used to call the provider.
    #[serde(default)]
    pub credential: Option<CredentialReference>,
    /// Provider-specific metadata.
    #[serde(default)]
    pub metadata: Metadata,
}

/// What a model can do. Do not assume every model supports every feature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCapabilities {
    /// Context window in tokens.
    pub context_window: u32,
    /// Maximum output tokens, if limited separately.
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
    /// Supports tool calling.
    #[serde(default)]
    pub tool_calling: bool,
    /// Supports streaming responses.
    #[serde(default)]
    pub streaming: bool,
    /// Accepts image input.
    #[serde(default)]
    pub image_input: bool,
    /// Supports configurable reasoning.
    #[serde(default)]
    pub reasoning: bool,
    /// Supports structured (schema-constrained) output.
    #[serde(default)]
    pub structured_output: bool,
    /// Provider-specific capability flags.
    #[serde(default)]
    pub provider_specific: Metadata,
}

impl ModelCapabilities {
    /// Validate internal consistency.
    pub fn validate(&self) -> DomainResult<()> {
        if self.context_window == 0 {
            return Err(ValidationError::new("context_window", "must be > 0").into());
        }
        if let Some(max) = self.max_output_tokens
            && (max == 0 || max > self.context_window)
        {
            return Err(ValidationError::new(
                "max_output_tokens",
                "must be > 0 and not exceed the context window",
            )
            .into());
        }
        Ok(())
    }

    /// Whether `effort` may be requested from this model.
    #[must_use]
    pub fn supports_reasoning_effort(&self) -> bool {
        self.reasoning
    }
}

/// Model metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    /// Model name as known to the provider.
    pub id: ModelId,
    /// Owning provider.
    pub provider_id: ProviderId,
    /// Display name.
    pub display_name: String,
    /// Capabilities.
    pub capabilities: ModelCapabilities,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps() -> ModelCapabilities {
        ModelCapabilities {
            context_window: 200_000,
            max_output_tokens: Some(8_192),
            tool_calling: true,
            streaming: true,
            image_input: false,
            reasoning: true,
            structured_output: false,
            provider_specific: Metadata::new(),
        }
    }

    #[test]
    fn capability_validation() {
        assert!(caps().validate().is_ok());
        let mut c = caps();
        c.context_window = 0;
        assert!(c.validate().is_err());
        let mut c = caps();
        c.max_output_tokens = Some(300_000);
        assert!(c.validate().is_err());
        let mut c = caps();
        c.max_output_tokens = Some(0);
        assert!(c.validate().is_err());
    }

    #[test]
    fn credential_reference_has_no_secret_field() {
        let r = CredentialReference::env_var("work", "ANTHROPIC_API_KEY").unwrap();
        let json = serde_json::to_value(&r).unwrap();
        let text = json.to_string();
        assert!(text.contains("ANTHROPIC_API_KEY"));
        // Only a reference shape: label + source{type, name}.
        let keys: Vec<_> = json.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, vec!["label".to_owned(), "source".to_owned()]);
        assert!(CredentialReference::env_var("x", "A=B").is_err());
        assert!(CredentialReference::env_var("x", "").is_err());
    }

    #[test]
    fn effort_is_ordered() {
        assert!(ReasoningEffort::Low < ReasoningEffort::High);
    }

    #[test]
    fn credential_sources_roundtrip() {
        let sources = [
            CredentialSource::EnvVar { name: "X".into() },
            CredentialSource::OsKeychain {
                service: "craft".into(),
                account: "me".into(),
            },
            CredentialSource::EncryptedFile { key_id: "k".into() },
            CredentialSource::External {
                uri: "vault://a#b".into(),
            },
        ];
        for s in sources {
            let j = serde_json::to_string(&s).unwrap();
            assert_eq!(serde_json::from_str::<CredentialSource>(&j).unwrap(), s);
        }
    }
}
