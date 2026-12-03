//! Shared helpers for this crate's integration tests.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use bytes::Bytes;
use craft_provider::{
    CallContext, HttpMethod, HttpRequest, HttpResponse, HttpTransport, TransportError,
};
use craft_provider_testing::common::{IncomingRequest, RecordedRequest};
use craft_provider_testing::transport::MockedTransport;
use futures::StreamExt;
use serde_json::Value;
use url::Url;

/// A clearly fake credential. Never a real key shape.
pub const DUMMY_KEY: &str = "dummy-api-key-0123456789-not-real";

pub fn url(s: &str) -> Url {
    Url::parse(s).unwrap()
}

pub fn get(u: &str) -> HttpRequest {
    HttpRequest::get(url(u))
}

pub fn post_json(u: &str, body: Value) -> HttpRequest {
    HttpRequest::post_json(url(u), body)
}

pub fn request(method: HttpMethod, u: &str) -> HttpRequest {
    HttpRequest::new(method, url(u))
}

/// Sends with a fresh [`CallContext`].
pub async fn send(t: &MockedTransport, req: HttpRequest) -> Result<HttpResponse, TransportError> {
    t.send(req, &CallContext::new()).await
}

/// Sends and buffers the whole body (1 MiB limit).
pub async fn send_collect(
    t: &MockedTransport,
    req: HttpRequest,
) -> Result<(u16, Bytes), TransportError> {
    let resp = send(t, req).await?;
    let status = resp.status;
    Ok((status, resp.collect_body(1 << 20).await?))
}

/// Drains a body into its items.
pub async fn drain(resp: HttpResponse) -> Vec<Result<Bytes, TransportError>> {
    resp.body.collect::<Vec<_>>().await
}

/// A recorded request for matcher tests.
pub fn recorded(method: &str, u: &str) -> RecordedRequest {
    IncomingRequest::parse(method, u)
        .unwrap()
        .record(0, std::time::Duration::ZERO)
}

pub fn recorded_json(method: &str, u: &str, body: &Value) -> RecordedRequest {
    IncomingRequest::parse(method, u)
        .unwrap()
        .with_json_body(body)
        .record(0, std::time::Duration::ZERO)
}
