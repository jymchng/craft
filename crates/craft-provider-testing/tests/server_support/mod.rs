//! Shared helpers for the `server_*` integration tests.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use craft_domain::names::ModelId;
use craft_provider::{
    AnthropicProvider, CallContext, ChatRequest, Message, OpenAiCompatibleProvider,
    ReqwestTransport, Timeouts,
};
use craft_provider_testing::server::MockedProviderServer;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// A clearly fake credential (never a real key shape).
pub const KEY: &str = "test-key";

/// Fails the test instead of hanging when `fut` takes longer than thirty seconds (a hang
/// guard, generous on purpose: CI machines can be heavily loaded).
pub async fn within<T>(fut: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(30), fut)
        .await
        .expect("operation did not finish within 30 s")
}

pub fn model(name: &str) -> ModelId {
    ModelId::new(name).unwrap()
}

pub fn chat_request(text: &str) -> ChatRequest {
    ChatRequest::new(model("mock-model"), vec![Message::user(text)])
}

pub fn transport() -> Arc<ReqwestTransport> {
    Arc::new(ReqwestTransport::new().unwrap())
}

pub fn openai_provider(server: &MockedProviderServer) -> OpenAiCompatibleProvider {
    openai_provider_with(server, KEY, Timeouts::default())
}

pub fn openai_provider_with(
    server: &MockedProviderServer,
    key: &str,
    timeouts: Timeouts,
) -> OpenAiCompatibleProvider {
    OpenAiCompatibleProvider::builder()
        .api_key(key)
        .base_url(server.openai_base_url())
        .timeouts(timeouts)
        .transport(transport())
        .build()
        .unwrap()
}

pub fn anthropic_provider(server: &MockedProviderServer) -> AnthropicProvider {
    anthropic_provider_with(server, KEY, Timeouts::default())
}

pub fn anthropic_provider_with(
    server: &MockedProviderServer,
    key: &str,
    timeouts: Timeouts,
) -> AnthropicProvider {
    AnthropicProvider::builder()
        .api_key(key)
        .base_url(server.anthropic_base_url())
        .timeouts(timeouts)
        .transport(transport())
        .build()
        .unwrap()
}

pub fn ctx() -> CallContext {
    CallContext::new()
}

/// A parsed raw HTTP/1.1 response.
#[derive(Debug)]
pub struct Raw {
    pub head: String,
    pub body: Vec<u8>,
    /// The body bytes as received, chunk framing included.
    pub wire_body: Vec<u8>,
}

impl Raw {
    pub fn status(&self) -> u16 {
        self.head
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap()
    }

    pub fn header(&self, name: &str) -> Option<String> {
        self.head.lines().skip(1).find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case(name)
                .then(|| v.trim().to_owned())
        })
    }

    pub fn body_text(&self) -> String {
        String::from_utf8(self.body.clone()).unwrap()
    }
}

/// Decodes `Transfer-Encoding: chunked`. Tolerates a missing terminal chunk.
pub fn decode_chunked(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = data.windows(2).position(|w| w == b"\r\n") else {
            return out;
        };
        let size = usize::from_str_radix(std::str::from_utf8(&data[..pos]).unwrap().trim(), 16)
            .unwrap_or(0);
        data = &data[pos + 2..];
        if size == 0 || data.len() < size {
            return out;
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size..];
        data = data.strip_prefix(b"\r\n").unwrap_or(data);
    }
}

/// Sends `request` (raw HTTP/1.1 text) and reads until the server closes the connection.
pub async fn raw_exchange(addr: SocketAddr, request: &str) -> Raw {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(request.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    within(s.read_to_end(&mut buf)).await.unwrap();
    parse_raw(&buf)
}

pub fn parse_raw(buf: &[u8]) -> Raw {
    let split = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("no header terminator");
    let head = String::from_utf8(buf[..split].to_vec()).unwrap();
    let wire_body = buf[split + 4..].to_vec();
    let chunked = head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked");
    let body = if chunked {
        decode_chunked(&wire_body)
    } else {
        wire_body.clone()
    };
    Raw {
        head,
        body,
        wire_body,
    }
}

/// A simple GET with `Connection: close`.
pub fn get_request(path: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
}

/// A POST with a JSON body and `Connection: close`.
pub fn post_request(path: &str, body: &str) -> String {
    format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

/// Waits until `cond` holds, yielding to the scheduler in between (no timing assumptions;
/// bounded by the `within` guard).
pub async fn eventually(mut cond: impl FnMut() -> bool) {
    within(async {
        while !cond() {
            tokio::task::yield_now().await;
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
}
