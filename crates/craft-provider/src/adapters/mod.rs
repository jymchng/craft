//! HTTP provider adapters.
//!
//! Each adapter owns its wire types (private) and converts to and from the
//! normalised model in [`crate::types`] and [`crate::stream`]. They share the
//! machinery in [`common`]: configuration, request construction, status and error
//! handling, retry-after parsing.

pub mod anthropic;
pub(crate) mod common;
pub mod openai_compatible;
mod sse_body;

use std::sync::Arc;

use craft_observability::Redactor;
use futures::StreamExt;

pub use common::{AuthScheme, ProviderConfig, Timeouts, parse_retry_after};

use crate::error::{ProviderError, ProviderResult};
use crate::stream::EventStream;
use crate::transport::HttpTransport;

/// The transport used when a builder is not given one.
#[cfg(feature = "reqwest-transport")]
pub(crate) fn default_transport() -> ProviderResult<Arc<dyn HttpTransport>> {
    let t = crate::transport::ReqwestTransport::new()
        .map_err(|e| ProviderError::configuration(format!("cannot create HTTP transport: {e}")))?;
    Ok(Arc::new(t))
}

/// Without the `reqwest-transport` feature a transport must be supplied.
#[cfg(not(feature = "reqwest-transport"))]
pub(crate) fn default_transport() -> ProviderResult<Arc<dyn HttpTransport>> {
    Err(ProviderError::configuration(
        "no transport supplied and the `reqwest-transport` feature is disabled",
    ))
}

/// Tags errors raised inside a stream with the provider id and scrubs their text,
/// exactly as errors raised before the stream starts are.
pub(crate) fn finish_stream_errors(
    events: EventStream,
    provider: String,
    redactor: Arc<Redactor>,
) -> EventStream {
    events
        .map(move |item| match item {
            Ok(ev) => Ok(ev),
            Err(e) => Err(e.with_provider(provider.as_str()).redacted(&redactor)),
        })
        .boxed()
}
