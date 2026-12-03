//! OpenAI-compatible Chat Completions adapter.
//!
//! Serves OpenAI itself and any server that speaks `POST {base}/chat/completions`
//! and `GET {base}/models` (Ollama, LM Studio, vLLM, llama.cpp server, OpenRouter,
//! Azure with `query`/`auth` configuration, ...).
//!
//! ```
//! use std::sync::Arc;
//! use craft_provider::{OpenAiCompatibleProvider, Provider};
//!
//! # fn main() -> Result<(), craft_provider::ProviderError> {
//! // Hosted: bearer auth against https://api.openai.com/v1.
//! let openai = OpenAiCompatibleProvider::builder()
//!     .api_key("example-key-not-real")
//!     .build()?;
//! assert_eq!(openai.id().as_str(), "openai");
//!
//! // Local server without credentials.
//! let local = OpenAiCompatibleProvider::local_builder()
//!     .base_url("http://localhost:11434/v1")
//!     .build()?;
//! assert!(local.capabilities().streaming);
//! # Ok(()) }
//! ```
//!
//! # Behaviour notes
//!
//! * `max_tokens` is sent as `max_completion_tokens` by default (required by
//!   reasoning models); local presets send legacy `max_tokens`.
//! * Streaming requests set `stream_options.include_usage` (disable with
//!   [`stream_usage`](OpenAiCompatibleProviderBuilder::stream_usage) for servers that
//!   reject it).
//! * Only the first choice is used; extra choices are counted in
//!   `provider_metadata["ignored_choices"]`.
//! * Tool-result `is_error` has no wire equivalent; the content is sent unchanged.
//!   Assistant `Reasoning` blocks are not sent back (the API has no channel for them).
//! * `model_metadata` is answered from the capability catalog (overrides, then a
//!   built-in table of well-known models, then the configured default) because the
//!   `/models` endpoint does not describe capabilities.

mod stream;
mod wire;

use std::sync::Arc;

use async_trait::async_trait;
use craft_domain::entities::{ModelCapabilities, ModelInfo};
use craft_domain::names::{ModelId, ProviderId};
use craft_observability::{Redactor, Secret};

use super::common::{AuthScheme, CapabilityCatalog, HttpCore, ProviderConfig, Timeouts};
use crate::context::CallContext;
use crate::error::{ProviderError, ProviderResult};
use crate::provider::{
    Provider, ProviderCapabilities, check_provider_supported, check_request_supported,
};
use crate::stream::ChatStream;
use crate::transport::{Headers, HttpMethod, HttpTransport};
use crate::types::{ChatRequest, ChatResponse, Metadata};
pub use wire::MaxTokensField;
use wire::{WireModelList, WireOptions, WireResponse, builtin_capabilities, parse_error};

/// Default base URL of the hosted API.
pub const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
/// Default base URL for a local Ollama server's OpenAI-compatible endpoint.
pub const LOCAL_BASE_URL: &str = "http://localhost:11434/v1";

/// Protocol-level capabilities of Chat Completions.
const CAPABILITIES: ProviderCapabilities = ProviderCapabilities {
    streaming: true,
    tool_calling: true,
    image_input: true,
    reasoning: true,
    structured_output: true,
    model_listing: true,
    stream_usage: true,
};

fn default_model_caps(context_window: u32, max_output: Option<u32>) -> ModelCapabilities {
    ModelCapabilities {
        context_window,
        max_output_tokens: max_output,
        tool_calling: true,
        streaming: true,
        image_input: false,
        reasoning: false,
        structured_output: false,
        provider_specific: Metadata::new(),
    }
}

/// An adapter for OpenAI-compatible APIs.
#[derive(Debug)]
pub struct OpenAiCompatibleProvider {
    core: HttpCore,
    catalog: CapabilityCatalog,
    capabilities: ProviderCapabilities,
    options: WireOptions,
}

/// Builder for [`OpenAiCompatibleProvider`].
#[derive(Debug)]
pub struct OpenAiCompatibleProviderBuilder {
    id: String,
    base_url: String,
    auth: AuthScheme,
    api_key: Option<Secret<String>>,
    headers: Headers,
    query: Vec<(String, String)>,
    timeouts: Timeouts,
    max_response_bytes: Option<usize>,
    transport: Option<Arc<dyn HttpTransport>>,
    redactor: Option<Arc<Redactor>>,
    options: WireOptions,
    capabilities: ProviderCapabilities,
    default_caps: ModelCapabilities,
    overrides: Vec<(ModelId, ModelCapabilities)>,
}

impl OpenAiCompatibleProvider {
    /// A builder preconfigured for the hosted OpenAI API: id `openai`, bearer auth,
    /// `max_completion_tokens`.
    #[must_use]
    pub fn builder() -> OpenAiCompatibleProviderBuilder {
        OpenAiCompatibleProviderBuilder {
            id: "openai".into(),
            base_url: OPENAI_BASE_URL.into(),
            auth: AuthScheme::Bearer,
            api_key: None,
            headers: Headers::new(),
            query: Vec::new(),
            timeouts: Timeouts::default(),
            max_response_bytes: None,
            transport: None,
            redactor: None,
            options: WireOptions {
                max_tokens_field: MaxTokensField::MaxCompletionTokens,
                stream_usage: true,
            },
            capabilities: CAPABILITIES,
            default_caps: default_model_caps(128_000, None),
            overrides: Vec::new(),
        }
    }

    /// A builder preconfigured for a local keyless server: id `local`, no auth,
    /// legacy `max_tokens`, conservative default model capabilities (8192-token
    /// context, tool calling on, no images or reasoning).
    #[must_use]
    pub fn local_builder() -> OpenAiCompatibleProviderBuilder {
        let mut b = Self::builder();
        b.id = "local".into();
        b.base_url = LOCAL_BASE_URL.into();
        b.auth = AuthScheme::None;
        b.options.max_tokens_field = MaxTokensField::MaxTokens;
        b.default_caps = default_model_caps(8192, None);
        b.capabilities.reasoning = false;
        b.capabilities.structured_output = false;
        b
    }
}

impl OpenAiCompatibleProviderBuilder {
    /// Provider id (default `openai` / `local`).
    #[must_use]
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    /// API key, sent according to the auth scheme.
    #[must_use]
    pub fn api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(Secret::new(key.into()));
        self
    }

    /// API key already wrapped as a secret (for example from a `CredentialResolver`).
    #[must_use]
    pub fn api_key_secret(mut self, key: Secret<String>) -> Self {
        self.api_key = Some(key);
        self
    }

    /// Base URL including any path prefix (`https://host/v1`).
    #[must_use]
    pub fn base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into();
        self
    }

    /// Credential placement (default bearer; `None` for keyless servers).
    #[must_use]
    pub fn auth(mut self, auth: AuthScheme) -> Self {
        self.auth = auth;
        self
    }

    /// Disables authentication.
    #[must_use]
    pub fn no_auth(self) -> Self {
        self.auth(AuthScheme::None)
    }

    /// Adds a header sent with every request.
    #[must_use]
    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.insert(name, value);
        self
    }

    /// Adds a query parameter sent with every request.
    #[must_use]
    pub fn query(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.query.push((name.into(), value.into()));
        self
    }

    /// Timeouts.
    #[must_use]
    pub fn timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Maximum non-streaming response size.
    #[must_use]
    pub fn max_response_bytes(mut self, n: usize) -> Self {
        self.max_response_bytes = Some(n);
        self
    }

    /// The HTTP transport (default: `ReqwestTransport`).
    #[must_use]
    pub fn transport(mut self, transport: Arc<dyn HttpTransport>) -> Self {
        self.transport = Some(transport);
        self
    }

    /// Redactor that scrubs the key from error messages (default: a private one).
    #[must_use]
    pub fn redactor(mut self, redactor: Arc<Redactor>) -> Self {
        self.redactor = Some(redactor);
        self
    }

    /// Which request field carries the output limit.
    #[must_use]
    pub fn max_tokens_field(mut self, field: MaxTokensField) -> Self {
        self.options.max_tokens_field = field;
        self
    }

    /// Whether streaming requests ask for usage (`stream_options.include_usage`).
    #[must_use]
    pub fn stream_usage(mut self, on: bool) -> Self {
        self.options.stream_usage = on;
        self
    }

    /// Overrides the provider-level capability ceiling (for example a local server
    /// without tool support).
    #[must_use]
    pub fn capabilities(mut self, caps: ProviderCapabilities) -> Self {
        self.capabilities = caps;
        self
    }

    /// Capabilities assumed for models that are neither overridden nor well known.
    #[must_use]
    pub fn default_model_capabilities(mut self, caps: ModelCapabilities) -> Self {
        self.default_caps = caps;
        self
    }

    /// Declares the capabilities of one model.
    #[must_use]
    pub fn model_capabilities(mut self, model: ModelId, caps: ModelCapabilities) -> Self {
        self.overrides.push((model, caps));
        self
    }

    /// Builds the provider.
    ///
    /// # Errors
    /// `Configuration` for an invalid id or base URL, a missing/superfluous key for the
    /// chosen auth scheme, or when no transport was given and the
    /// `reqwest-transport` feature is disabled.
    pub fn build(self) -> ProviderResult<OpenAiCompatibleProvider> {
        let id = ProviderId::new(self.id)
            .map_err(|_| ProviderError::configuration("invalid provider id"))?;
        let mut config = ProviderConfig::new(&self.base_url, self.auth)?;
        config.default_headers = self.headers;
        config.query = self.query;
        config.timeouts = self.timeouts;
        if let Some(n) = self.max_response_bytes {
            config.max_response_bytes = n;
        }
        let transport = match self.transport {
            Some(t) => t,
            None => super::default_transport()?,
        };
        let redactor = match self.redactor {
            Some(r) => r,
            None => Arc::new(
                Redactor::new()
                    .map_err(|_| ProviderError::configuration("cannot initialise redaction"))?,
            ),
        };
        let core = HttpCore::new(id, config, transport, self.api_key, redactor)?;
        let mut catalog = CapabilityCatalog::new(self.default_caps, builtin_capabilities);
        for (m, c) in &self.overrides {
            c.validate()
                .map_err(|_| ProviderError::configuration("invalid model capabilities"))?;
            catalog.set_override(m, c.clone());
        }
        Ok(OpenAiCompatibleProvider {
            core,
            catalog,
            capabilities: self.capabilities,
            options: self.options,
        })
    }
}

impl OpenAiCompatibleProvider {
    fn check(&self, request: &ChatRequest, streaming: bool) -> ProviderResult<()> {
        request
            .validate()
            .map_err(|e| self.core.finish_error(e, None))?;
        check_provider_supported(request, &self.capabilities, streaming)
            .and_then(|()| {
                check_request_supported(
                    request,
                    &self.catalog.caps_for(request.model.as_str()),
                    streaming,
                )
            })
            .map_err(|e| self.core.finish_error(e, None))
    }
}

#[async_trait]
impl Provider for OpenAiCompatibleProvider {
    fn id(&self) -> &ProviderId {
        &self.core.provider_id
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.capabilities
    }

    async fn list_models(&self, ctx: &CallContext) -> ProviderResult<Vec<ModelInfo>> {
        let url = self.core.url("models", &[])?;
        let req = self.core.request(
            HttpMethod::Get,
            url,
            None,
            &[("accept", "application/json")],
        );
        let ctx = self.core.bounded(ctx);
        let (list, _): (WireModelList, _) = self.core.send_json(req, &ctx, parse_error).await?;
        let mut out = Vec::with_capacity(list.data.len());
        for m in list.data {
            match ModelId::new(m.id) {
                Ok(id) => out.push(self.catalog.info_for(&self.core.provider_id, &id)),
                Err(_) => tracing::debug!(
                    provider = %self.core.provider_id,
                    "skipping model with an id that is not a valid model name"
                ),
            }
        }
        Ok(out)
    }

    async fn model_metadata(
        &self,
        model: &ModelId,
        _ctx: &CallContext,
    ) -> ProviderResult<ModelInfo> {
        Ok(self.catalog.info_for(&self.core.provider_id, model))
    }

    async fn complete(
        &self,
        request: ChatRequest,
        ctx: &CallContext,
    ) -> ProviderResult<ChatResponse> {
        self.check(&request, false)?;
        let body = wire::build_request_body(&request, self.options, false)
            .map_err(|e| self.core.finish_error(e, None))?;
        let url = self.core.url("chat/completions", &[])?;
        let req = self.core.request(
            HttpMethod::Post,
            url,
            Some(body),
            &[("accept", "application/json")],
        );
        let ctx = self.core.bounded(ctx);
        let (wire, headers): (WireResponse, Headers) =
            self.core.send_json(req, &ctx, parse_error).await?;
        wire.into_response(super::common::request_id(&headers))
            .map_err(|e| self.core.finish_error(e, Some(&headers)))
    }

    async fn stream(&self, request: ChatRequest, ctx: &CallContext) -> ProviderResult<ChatStream> {
        self.check(&request, true)?;
        let body = wire::build_request_body(&request, self.options, true)
            .map_err(|e| self.core.finish_error(e, None))?;
        let url = self.core.url("chat/completions", &[])?;
        let req = self.core.request(
            HttpMethod::Post,
            url,
            Some(body),
            &[("accept", "text/event-stream")],
        );
        let sctx = ctx.child();
        let resp = self.core.send_checked(req, &sctx, parse_error).await?;
        let request_id = super::common::request_id(&resp.headers);
        let events = stream::events(resp, request_id);
        Ok(ChatStream::new(
            super::finish_stream_errors(
                events,
                self.core.provider_id.to_string(),
                self.core.redactor.clone(),
            ),
            sctx.cancel,
        ))
    }
}
