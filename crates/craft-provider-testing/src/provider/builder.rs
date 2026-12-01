//! [`MockedProviderBuilder`] and [`ScenarioBuilder`].
//!
//! # Builder semantics
//!
//! * Provider-level options (`id`, `model`, capability flags, defaults, ...) are set on
//!   [`MockedProviderBuilder`].
//! * The response methods on the **provider builder** (`respond_with_*`,
//!   `stream_chunks`, `fail_with`) define the **fallback** response: what the provider
//!   answers when no scenario is eligible. It repeats forever and is never consumed.
//!   This is the shorthand for a provider that always answers the same way.
//! * [`scenario()`](MockedProviderBuilder::scenario) starts an ordered scenario; the
//!   same response methods on [`ScenarioBuilder`] define what *that scenario* does.
//!   Scenarios are used once by default.
//! * Misconfiguration (bad ids, a scenario without a response, `times(0)`, ...) is
//!   collected and reported by [`build`](MockedProviderBuilder::build) as a
//!   `Configuration` error. Builder methods never panic.

use craft_domain::entities::{ModelCapabilities, ModelInfo, ReasoningEffort};
use craft_domain::names::{ModelId, ProviderId};
use craft_observability::Redactor;
use craft_provider::{
    GenerationParams, Metadata, ProviderCapabilities, ProviderError, ProviderResult, Usage,
};
use serde_json::Value;
use std::sync::Arc;

use super::error::MockError;
use super::matcher::{InvocationMatcher, InvocationView};
use super::mock::{Config, MockedProvider};
use super::response::{MockResponse, MockToolCall};
use super::scenario::{Outcome, Scenario};
use super::script::MockStreamChunk;

/// Default model id when none is configured.
pub const DEFAULT_MODEL: &str = "mock-model";
/// Default provider id.
pub const DEFAULT_PROVIDER_ID: &str = "mock";
/// Default context window of generated model metadata.
pub const DEFAULT_CONTEXT_WINDOW: u32 = 128_000;

/// Response-defining methods shared by the provider builder (fallback) and the
/// scenario builder (that scenario).
macro_rules! outcome_methods {
    () => {
        /// A plain text completion. Empty text is an empty completion.
        #[must_use]
        pub fn respond_with_text(self, text: impl Into<String>) -> Self {
            self.set_outcome(Outcome::Respond(MockResponse::text(text)))
        }

        /// An empty completion: no content blocks, finish reason `Stop`.
        #[must_use]
        pub fn respond_with_empty(self) -> Self {
            self.set_outcome(Outcome::Respond(MockResponse::empty()))
        }

        /// One or more tool calls (finish reason `ToolCalls`).
        #[must_use]
        pub fn respond_with_tool_calls(
            self,
            calls: impl IntoIterator<Item = MockToolCall>,
        ) -> Self {
            self.set_outcome(Outcome::Respond(MockResponse::tool_calls(calls)))
        }

        /// Structured output: the JSON `value` as the response text.
        #[must_use]
        pub fn respond_with_json(self, value: Value) -> Self {
            self.set_outcome(Outcome::Respond(MockResponse::json(value)))
        }

        /// A fully specified response (finish reason, usage, metadata, latency,
        /// chunking, ...).
        #[must_use]
        pub fn respond_with(self, response: MockResponse) -> Self {
            self.set_outcome(Outcome::Respond(response))
        }

        /// An explicit stream script. `stream()` plays it; `complete()` accumulates it
        /// (so a script ending in an error makes `complete()` fail).
        #[must_use]
        pub fn stream_chunks(self, chunks: impl IntoIterator<Item = MockStreamChunk>) -> Self {
            self.set_outcome(Outcome::Script(chunks.into_iter().collect()))
        }

        /// Fails the call before any response begins (`stream()` returns `Err`).
        #[must_use]
        pub fn fail_with(self, error: MockError) -> Self {
            self.set_outcome(Outcome::Fail(error))
        }
    };
}

#[derive(Debug, Clone)]
enum ModelEntry {
    Simple {
        id: String,
        context_window: Option<u32>,
        max_output_tokens: Option<u32>,
    },
    Explicit(Box<ModelInfo>),
}

/// Builder for [`MockedProvider`]. See the [module docs](self).
///
/// ```
/// use craft_provider_testing::provider::{MockedProvider, MockToolCall};
/// use serde_json::json;
///
/// let provider = MockedProvider::builder()
///     .id("mock")
///     .model("mock-model")
///     .context_window(32_000)
///     .tool_calling(true)
///     .scenario()
///         .respond_with_tool_calls([MockToolCall::new("call-1", "get_weather")
///             .arguments(json!({"city": "Singapore"}))])
///     .scenario()
///         .respond_with_text("It is sunny.")
///     .build()
///     .unwrap();
/// assert_eq!(provider.scenario_status().len(), 2);
/// ```
#[derive(Debug)]
pub struct MockedProviderBuilder {
    id: String,
    models: Vec<ModelEntry>,
    caps: ProviderCapabilities,
    context_window: u32,
    max_output_tokens: Option<u32>,
    default_params: GenerationParams,
    default_usage: Option<Usage>,
    provider_metadata: Metadata,
    strict_models: bool,
    enforce_context_window: bool,
    redactor: Option<Arc<Redactor>>,
    scenarios: Vec<Scenario>,
    fallback: Option<Arc<Outcome>>,
    errors: Vec<String>,
}

impl Default for MockedProviderBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl MockedProviderBuilder {
    /// A builder with defaults: provider id `mock`, model `mock-model`, every
    /// capability on, a 128k context window and default usage of 10 input / 5 output
    /// tokens (reported).
    #[must_use]
    pub fn new() -> Self {
        Self {
            id: DEFAULT_PROVIDER_ID.to_owned(),
            models: Vec::new(),
            caps: ProviderCapabilities {
                streaming: true,
                tool_calling: true,
                image_input: true,
                reasoning: true,
                structured_output: true,
                model_listing: true,
                stream_usage: true,
            },
            context_window: DEFAULT_CONTEXT_WINDOW,
            max_output_tokens: None,
            default_params: GenerationParams::default(),
            default_usage: Some(Usage::reported(10, 5)),
            provider_metadata: Metadata::new(),
            strict_models: false,
            enforce_context_window: false,
            redactor: None,
            scenarios: Vec::new(),
            fallback: None,
            errors: Vec::new(),
        }
    }

    /// The provider id (validated at `build`).
    #[must_use]
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    /// Adds a model with capabilities derived from the provider flags. May be called
    /// repeatedly; the first model is the default one.
    #[must_use]
    pub fn model(mut self, id: impl Into<String>) -> Self {
        self.models.push(ModelEntry::Simple {
            id: id.into(),
            context_window: None,
            max_output_tokens: None,
        });
        self
    }

    /// Adds a model with its own context window.
    #[must_use]
    pub fn model_with_context_window(mut self, id: impl Into<String>, window: u32) -> Self {
        self.models.push(ModelEntry::Simple {
            id: id.into(),
            context_window: Some(window),
            max_output_tokens: None,
        });
        self
    }

    /// Adds fully specified model metadata. Its `provider_id` must equal the provider
    /// id (checked at `build`).
    #[must_use]
    pub fn model_info(mut self, info: ModelInfo) -> Self {
        self.models.push(ModelEntry::Explicit(Box::new(info)));
        self
    }

    /// Context window of models added with [`model`](Self::model) (default 128000).
    #[must_use]
    pub fn context_window(mut self, tokens: u32) -> Self {
        self.context_window = tokens;
        self
    }

    /// Maximum output tokens of models added with [`model`](Self::model).
    #[must_use]
    pub fn max_output_tokens(mut self, tokens: u32) -> Self {
        self.max_output_tokens = Some(tokens);
        self
    }

    /// Sets every capability flag at once.
    #[must_use]
    pub fn capabilities(mut self, caps: ProviderCapabilities) -> Self {
        self.caps = caps;
        self
    }

    /// Whether `stream()` is supported (else `Unsupported`).
    #[must_use]
    pub fn streaming(mut self, on: bool) -> Self {
        self.caps.streaming = on;
        self
    }

    /// Whether requests with tools are supported (else `Unsupported`).
    #[must_use]
    pub fn tool_calling(mut self, on: bool) -> Self {
        self.caps.tool_calling = on;
        self
    }

    /// Whether `ResponseFormat::JsonSchema` is supported (else `Unsupported`).
    #[must_use]
    pub fn structured_output(mut self, on: bool) -> Self {
        self.caps.structured_output = on;
        self
    }

    /// Whether image input is supported (else `Unsupported`).
    #[must_use]
    pub fn image_input(mut self, on: bool) -> Self {
        self.caps.image_input = on;
        self
    }

    /// Whether `reasoning_effort` is supported (else `Unsupported`).
    #[must_use]
    pub fn reasoning(mut self, on: bool) -> Self {
        self.caps.reasoning = on;
        self
    }

    /// Generation defaults, recorded as each invocation's `effective_params` where the
    /// request leaves a field unset.
    #[must_use]
    pub fn default_params(mut self, params: GenerationParams) -> Self {
        self.default_params = params;
        self
    }

    /// Convenience for a default sampling temperature.
    #[must_use]
    pub fn default_temperature(mut self, temperature: f32) -> Self {
        self.default_params.temperature = Some(temperature);
        self
    }

    /// Convenience for a default reasoning effort.
    #[must_use]
    pub fn default_reasoning_effort(mut self, effort: ReasoningEffort) -> Self {
        self.default_params.reasoning_effort = Some(effort);
        self
    }

    /// Usage reported by responses that do not set their own (default 10 / 5).
    #[must_use]
    pub fn default_usage(mut self, usage: Usage) -> Self {
        self.default_usage = Some(usage);
        self
    }

    /// Responses report **no** usage unless they set their own.
    #[must_use]
    pub fn without_default_usage(mut self) -> Self {
        self.default_usage = None;
        self
    }

    /// A `provider_metadata` entry added to every completion (responses may override
    /// the key).
    #[must_use]
    pub fn provider_metadata(mut self, key: impl Into<String>, value: Value) -> Self {
        self.provider_metadata.insert(key.into(), value);
        self
    }

    /// Requests for models that are not configured fail with `ModelNotFound`. The
    /// default is lenient: any model id is served, with the first configured model's
    /// capabilities. (`model_metadata` is always strict.)
    #[must_use]
    pub fn strict_models(mut self) -> Self {
        self.strict_models = true;
        self
    }

    /// Fails requests whose estimated prompt size (the router's characters/4
    /// heuristic) exceeds the model's context window with `ContextLengthExceeded`.
    #[must_use]
    pub fn enforce_context_window(mut self) -> Self {
        self.enforce_context_window = true;
        self
    }

    /// The redactor used when diagnostics include content. Default: the built-in
    /// rules. Register literal secrets on it with `Redactor::register_secret`.
    #[must_use]
    pub fn redactor(mut self, redactor: Arc<Redactor>) -> Self {
        self.redactor = Some(redactor);
        self
    }

    /// Starts a new ordered scenario; see [`ScenarioBuilder`].
    #[must_use]
    pub fn scenario(self) -> ScenarioBuilder {
        ScenarioBuilder {
            parent: self,
            matcher: InvocationMatcher::any(),
            times: Some(1),
            outcome: None,
            label: None,
        }
    }

    fn set_outcome(mut self, outcome: Outcome) -> Self {
        self.fallback = Some(Arc::new(outcome));
        self
    }

    outcome_methods!();

    /// Builds the provider.
    ///
    /// # Errors
    /// `Configuration` listing every misconfiguration found: invalid provider or model
    /// ids, duplicate models, invalid model capabilities, a model whose `provider_id`
    /// differs from the provider id, a scenario without a response, `times(0)`.
    pub fn build(self) -> ProviderResult<MockedProvider> {
        let mut errors = self.errors;
        let id = match ProviderId::new(self.id.clone()) {
            Ok(id) => Some(id),
            Err(e) => {
                errors.push(format!("invalid provider id: {e}"));
                None
            }
        };
        let entries = if self.models.is_empty() {
            vec![ModelEntry::Simple {
                id: DEFAULT_MODEL.to_owned(),
                context_window: None,
                max_output_tokens: None,
            }]
        } else {
            self.models
        };
        let mut models: Vec<ModelInfo> = Vec::with_capacity(entries.len());
        if let Some(pid) = &id {
            for e in entries {
                let info = match e {
                    ModelEntry::Simple {
                        id: mid,
                        context_window,
                        max_output_tokens,
                    } => match ModelId::new(mid.clone()) {
                        Ok(model_id) => Some(ModelInfo {
                            id: model_id,
                            provider_id: pid.clone(),
                            display_name: mid,
                            capabilities: ModelCapabilities {
                                context_window: context_window.unwrap_or(self.context_window),
                                max_output_tokens: max_output_tokens.or(self.max_output_tokens),
                                tool_calling: self.caps.tool_calling,
                                streaming: self.caps.streaming,
                                image_input: self.caps.image_input,
                                reasoning: self.caps.reasoning,
                                structured_output: self.caps.structured_output,
                                provider_specific: Default::default(),
                            },
                        }),
                        Err(err) => {
                            errors.push(format!("invalid model id {mid:?}: {err}"));
                            None
                        }
                    },
                    ModelEntry::Explicit(info) => {
                        if info.provider_id != *pid {
                            errors.push(format!(
                                "model {} has provider_id {} but the provider id is {}",
                                info.id, info.provider_id, pid
                            ));
                        }
                        Some(*info)
                    }
                };
                if let Some(info) = info {
                    if let Err(err) = info.capabilities.validate() {
                        errors.push(format!("model {}: {err}", info.id));
                    }
                    if models.iter().any(|m| m.id == info.id) {
                        errors.push(format!("model {} is configured twice", info.id));
                    } else {
                        models.push(info);
                    }
                }
            }
        }
        let Some(id) = id else {
            return Err(config_error(&errors));
        };
        if !errors.is_empty() {
            return Err(config_error(&errors));
        }
        Ok(MockedProvider::from_config(Config {
            id,
            caps: self.caps,
            models,
            strict_models: self.strict_models,
            enforce_context_window: self.enforce_context_window,
            default_params: self.default_params,
            default_usage: self.default_usage,
            provider_metadata: self.provider_metadata,
            scenarios: self.scenarios,
            fallback: self.fallback,
            redactor: self.redactor,
        }))
    }
}

fn config_error(errors: &[String]) -> ProviderError {
    ProviderError::configuration(format!("invalid MockedProvider: {}", errors.join("; ")))
}

/// Builder for one ordered scenario. Created by
/// [`MockedProviderBuilder::scenario`]; ended by [`scenario`](Self::scenario) (next
/// scenario), [`done`](Self::done) (back to the provider builder) or
/// [`build`](Self::build).
///
/// A scenario has an optional **matcher** (default: matches everything), a **repeat
/// count** (default: once) and a **response** (required). See
/// [`MockedProvider`] for how scenarios are selected.
///
/// ```
/// use std::time::Duration;
/// use craft_provider_testing::provider::{MockError, MockedProvider};
///
/// let provider = MockedProvider::builder()
///     // Rate limited twice, then fine forever.
///     .scenario().times(2).fail_with(MockError::RateLimited { retry_after: Some(Duration::from_millis(10)) })
///     .scenario().repeat_forever().respond_with_text("ok")
///     .build()
///     .unwrap();
/// let status = provider.scenario_status();
/// assert_eq!(status[0].times, Some(2));
/// assert_eq!(status[1].times, None);
/// ```
#[derive(Debug)]
pub struct ScenarioBuilder {
    parent: MockedProviderBuilder,
    matcher: InvocationMatcher,
    times: Option<u32>,
    outcome: Option<Outcome>,
    label: Option<String>,
}

impl ScenarioBuilder {
    fn set_outcome(mut self, outcome: Outcome) -> Self {
        if self.outcome.is_some() {
            self.parent.errors.push(format!(
                "scenario #{} has more than one response",
                self.parent.scenarios.len()
            ));
        }
        self.outcome = Some(outcome);
        self
    }

    outcome_methods!();

    /// A label shown in diagnostics and in [`ScenarioStatus`](super::ScenarioStatus).
    #[must_use]
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Replaces the matcher.
    #[must_use]
    pub fn matching(mut self, matcher: InvocationMatcher) -> Self {
        self.matcher = matcher;
        self
    }

    fn with_matcher(mut self, f: impl FnOnce(InvocationMatcher) -> InvocationMatcher) -> Self {
        self.matcher = f(self.matcher);
        self
    }

    /// Requires the request's model id to equal `model`.
    #[must_use]
    pub fn when_model(self, model: impl Into<String>) -> Self {
        self.with_matcher(|m| m.model(model))
    }

    /// Requires the last user message to contain `needle`.
    #[must_use]
    pub fn when_last_user_message_contains(self, needle: impl Into<String>) -> Self {
        self.with_matcher(|m| m.last_user_message_contains(needle))
    }

    /// Requires at least one tool definition in the request.
    #[must_use]
    pub fn when_tools_present(self) -> Self {
        self.with_matcher(InvocationMatcher::tools_present)
    }

    /// Requires a tool definition with this name.
    #[must_use]
    pub fn when_tool_named(self, name: impl Into<String>) -> Self {
        self.with_matcher(|m| m.tool_named(name))
    }

    /// Requires the last message to be a tool-result message.
    #[must_use]
    pub fn when_last_message_is_tool_result(self) -> Self {
        self.with_matcher(|m| m.last_message_is_tool_result(true))
    }

    /// Requires this 0-based invocation index (arrival order at the provider).
    #[must_use]
    pub fn on_invocation(self, index: u64) -> Self {
        self.with_matcher(|m| m.invocation_index(index))
    }

    /// Requires a streaming (`true`) or completion (`false`) call.
    #[must_use]
    pub fn when_streaming(self, streaming: bool) -> Self {
        self.with_matcher(|m| m.streaming(streaming))
    }

    /// Adds a custom predicate. It runs inside the selection critical section: keep it
    /// fast and do not call the same provider from it.
    #[must_use]
    pub fn when(
        self,
        predicate: impl Fn(&InvocationView<'_>) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.with_matcher(|m| m.custom(predicate))
    }

    /// The scenario may be selected `n` times (default 1). `n == 0` is a
    /// configuration error reported by `build`.
    #[must_use]
    pub fn times(mut self, n: u32) -> Self {
        if n == 0 {
            self.parent.errors.push(format!(
                "scenario #{}: times(0) can never match",
                self.parent.scenarios.len()
            ));
        }
        self.times = Some(n);
        self
    }

    /// The scenario is never used up.
    #[must_use]
    pub fn repeat_forever(mut self) -> Self {
        self.times = None;
        self
    }

    fn commit(mut self) -> MockedProviderBuilder {
        match self.outcome {
            Some(outcome) => self.parent.scenarios.push(Scenario {
                matcher: self.matcher,
                outcome: Arc::new(outcome),
                times: self.times,
                label: self.label,
            }),
            None => self.parent.errors.push(format!(
                "scenario #{} has no response",
                self.parent.scenarios.len()
            )),
        }
        self.parent
    }

    /// Finishes this scenario and starts the next.
    #[must_use]
    pub fn scenario(self) -> ScenarioBuilder {
        self.commit().scenario()
    }

    /// Finishes this scenario and returns to the provider builder (to set a fallback
    /// or provider options).
    #[must_use]
    pub fn done(self) -> MockedProviderBuilder {
        self.commit()
    }

    /// Finishes this scenario and builds the provider.
    ///
    /// # Errors
    /// See [`MockedProviderBuilder::build`].
    pub fn build(self) -> ProviderResult<MockedProvider> {
        self.commit().build()
    }
}
