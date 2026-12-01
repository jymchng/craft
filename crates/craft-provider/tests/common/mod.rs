//! Minimal scripted transport for this crate's adapter and router tests.
//!
//! This is deliberately tiny and private to `craft-provider/tests/`. The dedicated
//! `craft-provider-testing` crate (PRD 03, wave 2b) provides the full
//! `MockedTransport`, `MockedProvider` and `MockedProviderServer` and will replace
//! it. It implements the production [`HttpTransport`] trait, so adapters run
//! unmodified.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use craft_provider::{
    CallContext, Headers, HttpMethod, HttpRequest, HttpResponse, HttpTransport, TransportError,
};
use futures::StreamExt;
use serde_json::Value;
use url::Url;

/// Loads `tests/fixtures/<provider>/<name>`.
pub fn fixture(provider: &str, name: &str) -> Vec<u8> {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("tests/fixtures");
    p.push(provider);
    p.push(name);
    std::fs::read(&p).unwrap_or_else(|e| panic!("fixture {}: {e}", p.display()))
}

/// How the scripted body behaves.
#[derive(Clone)]
pub enum Body {
    /// One chunk (or none when empty).
    Whole(Vec<u8>),
    /// Several chunks, delivered one per poll.
    Chunks(Vec<Vec<u8>>),
    /// Chunks, then a transport error.
    ChunksThenError(Vec<Vec<u8>>, TransportError),
    /// Chunks, then silence forever (until dropped or cancelled).
    ChunksThenHang(Vec<Vec<u8>>),
}

/// One scripted exchange.
#[derive(Clone)]
pub enum Step {
    Reply {
        status: u16,
        headers: Vec<(String, String)>,
        body: Body,
    },
    Fail(TransportError),
}

impl Step {
    pub fn json(status: u16, body: Vec<u8>) -> Self {
        Step::Reply {
            status,
            headers: vec![("content-type".into(), "application/json".into())],
            body: Body::Whole(body),
        }
    }

    pub fn json_with(status: u16, body: Vec<u8>, headers: &[(&str, &str)]) -> Self {
        let mut h = vec![("content-type".to_owned(), "application/json".to_owned())];
        h.extend(
            headers
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
        );
        Step::Reply {
            status,
            headers: h,
            body: Body::Whole(body),
        }
    }

    /// An SSE reply whose body is split into chunks of `chunk` bytes.
    pub fn sse(body: Vec<u8>, chunk: usize) -> Self {
        let chunks = body.chunks(chunk.max(1)).map(<[u8]>::to_vec).collect();
        Step::Reply {
            status: 200,
            headers: vec![
                ("content-type".into(), "text/event-stream".into()),
                ("x-request-id".into(), "req_sse_1".into()),
            ],
            body: Body::Chunks(chunks),
        }
    }

    pub fn sse_whole(body: Vec<u8>) -> Self {
        Self::sse(body, usize::MAX)
    }

    pub fn sse_then_hang(body: Vec<u8>) -> Self {
        Step::Reply {
            status: 200,
            headers: vec![("content-type".into(), "text/event-stream".into())],
            body: Body::ChunksThenHang(vec![body]),
        }
    }

    pub fn sse_then_error(body: Vec<u8>, e: TransportError) -> Self {
        Step::Reply {
            status: 200,
            headers: vec![("content-type".into(), "text/event-stream".into())],
            body: Body::ChunksThenError(vec![body], e),
        }
    }
}

/// A request as the transport saw it.
#[derive(Clone)]
pub struct Recorded {
    pub method: HttpMethod,
    pub url: Url,
    pub headers: Headers,
    pub body: Vec<u8>,
    pub ctx_attempt: u32,
}

impl Recorded {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("request body is JSON")
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)
    }
}

/// Decrements a counter when the body stream is dropped.
struct OpenBody(Arc<AtomicUsize>);

impl OpenBody {
    fn new(c: &Arc<AtomicUsize>) -> Self {
        c.fetch_add(1, Ordering::SeqCst);
        Self(c.clone())
    }
}

impl Drop for OpenBody {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A transport that replays scripted steps in order and records requests.
///
/// Concurrency semantics: steps are consumed strictly in the order `send` is called;
/// tests using it are sequential. An exhausted script is an error (strict mode).
#[derive(Debug, Clone, Default)]
pub struct ScriptedTransport {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    steps: Mutex<VecDeque<Step>>,
    requests: Mutex<Vec<Recorded>>,
    open_bodies: Arc<AtomicUsize>,
}

impl std::fmt::Debug for Inner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ScriptedTransport")
    }
}

impl ScriptedTransport {
    pub fn new(steps: Vec<Step>) -> Self {
        let t = Self::default();
        *t.inner.steps.lock().unwrap() = steps.into();
        t
    }

    pub fn push(&self, step: Step) {
        self.inner.steps.lock().unwrap().push_back(step);
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.inner.requests.lock().unwrap().clone()
    }

    pub fn last(&self) -> Recorded {
        self.requests().pop().expect("a request was sent")
    }

    pub fn request_count(&self) -> usize {
        self.inner.requests.lock().unwrap().len()
    }

    pub fn remaining_steps(&self) -> usize {
        self.inner.steps.lock().unwrap().len()
    }

    /// Response bodies currently alive (not yet dropped).
    pub fn open_bodies(&self) -> usize {
        self.inner.open_bodies.load(Ordering::SeqCst)
    }

    pub fn arc(&self) -> Arc<dyn HttpTransport> {
        Arc::new(self.clone())
    }
}

#[async_trait]
impl HttpTransport for ScriptedTransport {
    async fn send(
        &self,
        req: HttpRequest,
        ctx: &CallContext,
    ) -> Result<HttpResponse, TransportError> {
        let body = req.body.to_bytes().expect("serialisable body").to_vec();
        self.inner.requests.lock().unwrap().push(Recorded {
            method: req.method,
            url: req.url.clone(),
            headers: req.headers.clone(),
            body,
            ctx_attempt: ctx.attempt,
        });
        let step = self.inner.steps.lock().unwrap().pop_front();
        let Some(step) = step else {
            return Err(TransportError::Other(
                "scripted transport has no more steps".into(),
            ));
        };
        match step {
            Step::Fail(e) => Err(e),
            Step::Reply {
                status,
                headers,
                body,
            } => {
                let mut h = Headers::new();
                for (k, v) in headers {
                    h.append(&k, v);
                }
                let guard = OpenBody::new(&self.inner.open_bodies);
                let cancel = ctx.cancel.clone();
                let stream = async_stream::stream! {
                    let _guard = guard;
                    let (chunks, tail) = match body {
                        Body::Whole(b) => (if b.is_empty() { vec![] } else { vec![b] }, None),
                        Body::Chunks(c) => (c, None),
                        Body::ChunksThenError(c, e) => (c, Some(Ok(e))),
                        Body::ChunksThenHang(c) => (c, Some(Err(()))),
                    };
                    for c in chunks {
                        if cancel.is_cancelled() {
                            yield Err(TransportError::Cancelled);
                            return;
                        }
                        yield Ok(Bytes::from(c));
                        tokio::task::yield_now().await;
                    }
                    match tail {
                        None => {}
                        Some(Ok(e)) => yield Err(e),
                        Some(Err(())) => {
                            cancel.cancelled().await;
                            yield Err(TransportError::Cancelled);
                        }
                    }
                };
                Ok(HttpResponse::new(status, h, stream.boxed()))
            }
        }
    }
}

/// A pausable-clock helper: sleeps `d` of (possibly virtual) time.
pub async fn sleep(d: Duration) {
    tokio::time::sleep(d).await;
}
