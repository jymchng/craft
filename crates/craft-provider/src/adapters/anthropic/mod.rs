//! Anthropic Messages API adapter.
//!
//! ```
//! use craft_provider::{AnthropicProvider, Provider};
//!
//! # fn main() -> Result<(), craft_provider::ProviderError> {
//! let anthropic = AnthropicProvider::builder()
//!     .api_key("example-key-not-real")
//!     .build()?;
//! assert_eq!(anthropic.id().as_str(), "anthropic");
//! assert!(!anthropic.capabilities().structured_output);
//! # Ok(()) }
//! ```
//!
//! # Behaviour notes
//!
//! * Auth is `x-api-key`; every request carries `anthropic-version`
//!   (default `2023-06-01`, configurable) and optional `anthropic-beta` flags.
//! * `max_tokens` is mandatory in the API; when a request does not set it the
//!   builder's `default_max_tokens` (8192) is used.
//! * `system` text (the request field and any `Role::System` messages) is hoisted
//!   into the `system` parameter; consecutive same-role turns are merged and
//!   `tool_result` blocks are placed first, as the API requires.
//! * `reasoning_effort` enables extended thinking with a token budget derived from the
//!   effort and capped at half of `max_tokens`; thinking blocks round-trip with their
//!   signatures, and blocks without one (from another provider) are not replayed.
//! * Structured output (`ResponseFormat::JsonSchema`) and `seed` are **unsupported**
//!   and fail with `Unsupported`; use a forced tool call for structured output.
//! * Usage is normalised: `input_tokens` includes cache reads and writes, which are
//!   also reported separately.
//! * Content blocks the adapter does not know are kept in
//!   `provider_metadata["unsupported_content_blocks"]`.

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
use wire::{WireMessage, WireModelList, WireOptions, builtin_capabilities, parse_error};

/// Default API base URL.
pub const ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com/v1";
/// Default value of the `anthropic-version` header.
pub const DEFAULT_API_VERSION: &str = "2023-06-01";

const CAPABILITIES: ProviderCapabilities = ProviderCapabilities {
    streaming: true,
    tool_calling: true,
    image_input: true,
    reasoning: true,
    structured_output: false,
    model_listing: true,
    stream_usage: true,
};

/// Maximum `models` pages followed.
const MAX_MODEL_PAGES: usize = 10;

/// Adapter for the Anthropic Messages API.
#[derive(Debug)]
pub struct AnthropicProvider {
    core: HttpCore,
    catalog: CapabilityCatalog,
    capabilities: ProviderCapabilities,
    options: WireOptions,
    version: String,
    beta: Vec<String>,
}

/// Builder for [`AnthropicProvider`].
#[derive(Debug)]
pub struct AnthropicProviderBuilder {
    id: String,
    base_url: String,
    api_key: Option<Secret<String>>,
    headers: Headers,
    timeouts: Timeouts,
    max_response_bytes: Option<usize>,
    transport: Option<Arc<dyn HttpTransport>>,
    redactor: Option<Arc<Redactor>>,
    options: WireOptions,
    version: String,
    beta: Vec<String>,
    default_caps: ModelCapabilities,
    overrides: Vec<(ModelId, ModelCapabilities)>,
}

impl AnthropicProvider {
    /// A builder preconfigured for `api.anthropic.com`.
    #[must_use]
    pub fn builder() -> AnthropicProviderBuilder {
        AnthropicProviderBuilder {
            id: "anthropic".into(),
            base_url: ANTHROPIC_BASE_URL.into(),
            api_key: None,
            headers: Headers::new(),
            timeouts: Timeouts::default(),
            max_response_bytes: None,
            transport: None,
            redactor: None,
            options: WireOptions {
                default_max_tokens: 8192,
            },
            version: DEFAULT_API_VERSION.into(),
            beta: Vec::new(),
            default_caps: ModelCapabilities {
                context_window: 200_000,
                max_output_tokens: None,
                tool_calling: true,
                streaming: true,
                image_input: true,
                reasoning: false,
                structured_output: false,
                provider_specific: Metadata::new(),
            },
            overrides: Vec::new(),
        }
    }
}

impl AnthropicProviderBuilder {
    /// Provider id (default `anthropic`).
    #[must_use]
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    /// API key (sent as `x-api-key`).
    #[must_use]
    pub fn api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(Secret::new(key.into()));
        self
    }

    /// API key already wrapped as a secret.
    #[must_use]
    pub fn api_key_secret(mut self, key: Secret<String>) -> Self {
        self.api_key = Some(key);
        self
    }

    /// Base URL including the `/v1` prefix.
    #[must_use]
    pub fn base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into();
        self
    }

    /// Adds a header sent with every request.
    #[must_use]
    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.insert(name, value);
        self
    }

    /// Value of the `anthropic-version` header.
    #[must_use]
    pub fn api_version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into();
        self
    }

    /// Adds an `anthropic-beta` feature flag.
    #[must_use]
    pub fn beta(mut self, flag: impl Into<String>) -> Self {
        self.beta.push(flag.into());
        self
    }

    /// `max_tokens` used when a request does not set one.
    #[must_use]
    pub fn default_max_tokens(mut self, n: u32) -> Self {
        self.options.default_max_tokens = n;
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

    /// Redactor that scrubs the key from error messages.
    #[must_use]
    pub fn redactor(mut self, redactor: Arc<Redactor>) -> Self {
        self.redactor = Some(redactor);
        self
    }

    /// Capabilities assumed for unknown models.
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
    /// `Configuration` for a missing key, invalid id/URL/header values, or a missing
    /// transport without the `reqwest-transport` feature.
    pub fn build(self) -> ProviderResult<AnthropicProvider> {
        let id = ProviderId::new(self.id)
            .map_err(|_| ProviderError::configuration("invalid provider id"))?;
        let auth = AuthScheme::Header {
            name: "x-api-key".into(),
            prefix: None,
        };
        let mut config = ProviderConfig::new(&self.base_url, auth)?;
        config.default_headers = self.headers;
        config.timeouts = self.timeouts;
        if let Some(n) = self.max_response_bytes {
            config.max_response_bytes = n;
        }
        if self.options.default_max_tokens == 0 {
            return Err(ProviderError::configuration(
                "default_max_tokens must be > 0",
            ));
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
        Ok(AnthropicProvider {
            core,
            catalog,
            capabilities: CAPABILITIES,
            options: self.options,
            version: self.version,
            beta: self.beta,
        })
    }
}

impl AnthropicProvider {
    /// Wire options for `request`: the default `max_tokens` never exceeds the model's
    /// known output limit (the API rejects a larger value, for example 8192 for a
    /// Claude 3 model limited to 4096). An explicit `max_tokens` is sent unchanged.
    fn options_for(&self, request: &ChatRequest) -> WireOptions {
        let mut options = self.options;
        if let Some(limit) = self
            .catalog
            .caps_for(request.model.as_str())
            .max_output_tokens
            .filter(|l| *l > 0)
        {
            options.default_max_tokens = options.default_max_tokens.min(limit);
        }
        options
    }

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

    fn headers<'a>(&'a self, accept: &'a str, beta: &'a str) -> Vec<(&'a str, &'a str)> {
        let mut h = vec![
            ("anthropic-version", self.version.as_str()),
            ("accept", accept),
        ];
        if !self.beta.is_empty() {
            h.push(("anthropic-beta", beta));
        }
        h
    }
}

#[async_trait]
impl Provider for AnthropicProvider {
    fn id(&self) -> &ProviderId {
        &self.core.provider_id
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.capabilities
    }

    async fn list_models(&self, ctx: &CallContext) -> ProviderResult<Vec<ModelInfo>> {
        let ctx = self.core.bounded(ctx);
        let beta = self.beta.join(",");
        let mut out = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..MAX_MODEL_PAGES {
            let mut query = vec![("limit", "1000")];
            if let Some(a) = after.as_deref() {
                query.push(("after_id", a));
            }
            let url = self.core.url("models", &query)?;
            let req = self.core.request(
                HttpMethod::Get,
                url,
                None,
                &self.headers("application/json", &beta),
            );
            let (page, _): (WireModelList, _) = self.core.send_json(req, &ctx, parse_error).await?;
            for m in page.data {
                let Ok(id) = ModelId::new(m.id) else { continue };
                let mut info = self.catalog.info_for(&self.core.provider_id, &id);
                if let Some(c) = m.max_input_tokens {
                    info.capabilities.context_window = c;
                }
                if let Some(t) = m.max_tokens {
                    info.capabilities.max_output_tokens = Some(t);
                }
                if let Some(n) = m.display_name {
                    info.display_name = n;
                }
                out.push(info);
            }
            match (page.has_more, page.last_id) {
                (true, Some(last)) => after = Some(last),
                _ => break,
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
        let body = wire::build_request_body(&request, self.options_for(&request), false)
            .map_err(|e| self.core.finish_error(e, None))?;
        let url = self.core.url("messages", &[])?;
        let beta = self.beta.join(",");
        let req = self.core.request(
            HttpMethod::Post,
            url,
            Some(body),
            &self.headers("application/json", &beta),
        );
        let ctx = self.core.bounded(ctx);
        let (msg, headers): (WireMessage, Headers) =
            self.core.send_json(req, &ctx, parse_error).await?;
        msg.into_response(super::common::request_id(&headers))
            .map_err(|e| self.core.finish_error(e, Some(&headers)))
    }

    async fn stream(&self, request: ChatRequest, ctx: &CallContext) -> ProviderResult<ChatStream> {
        self.check(&request, true)?;
        let body = wire::build_request_body(&request, self.options_for(&request), true)
            .map_err(|e| self.core.finish_error(e, None))?;
        let url = self.core.url("messages", &[])?;
        let beta = self.beta.join(",");
        let req = self.core.request(
            HttpMethod::Post,
            url,
            Some(body),
            &self.headers("text/event-stream", &beta),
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
