//! A scripted LLM for the daemon under test.
//!
//! [`ScriptedProvider`] runs a `MockedProviderServer` (OpenAI wire format)
//! on its own thread and Tokio runtime, so the tests themselves stay
//! synchronous: they block on processes and terminals while the provider
//! keeps answering the daemon's HTTP requests.

use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use craft_provider_testing::server::{MockedProviderServer, MockedProviderServerBuilder};
use serde_json::Value;

pub use craft_provider_testing::server::emulation::{Reply, StreamOptions, ToolCall};

/// Model name the mock serves and the daemon is configured with.
pub const MODEL: &str = "mock-model";
/// The placeholder API key the mock requires (not a credential).
pub const API_KEY: &str = "test-key";

/// A builder preset: OpenAI dialect, the key, the model.
#[must_use]
pub fn script() -> MockedProviderServerBuilder {
    MockedProviderServer::builder()
        .openai()
        .require_api_key(API_KEY)
        .models([MODEL])
        .default_model(MODEL)
}

/// A reply streamed slowly: `chunk` characters every `delay`.
#[must_use]
pub fn slow(text: &str, chunk: usize, delay: Duration) -> (Reply, StreamOptions) {
    (
        Reply::text(text),
        StreamOptions::new().chunk_size(chunk).event_delay(delay),
    )
}

enum Query {
    ChatRequests(mpsc::Sender<Vec<Value>>),
}

/// A running scripted provider. Stops when dropped.
#[derive(Debug)]
pub struct ScriptedProvider {
    base_url: String,
    queries: Option<tokio::sync::mpsc::UnboundedSender<Query>>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Query {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Query")
    }
}

impl ScriptedProvider {
    /// Builds and starts the server described by `builder`.
    ///
    /// # Panics
    ///
    /// When the server cannot start.
    #[must_use]
    pub fn start(builder: MockedProviderServerBuilder) -> Self {
        let (ready_tx, ready_rx) = mpsc::channel::<Result<String, String>>();
        let (query_tx, mut query_rx) = tokio::sync::mpsc::unbounded_channel::<Query>();
        let thread = std::thread::Builder::new()
            .name("scripted-provider".to_owned())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("runtime: {e}")));
                        return;
                    }
                };
                runtime.block_on(async move {
                    let server = match builder.build().await {
                        Ok(server) => server,
                        Err(e) => {
                            let _ = ready_tx.send(Err(format!("mock provider: {e}")));
                            return;
                        }
                    };
                    let _ = ready_tx.send(Ok(server.openai_base_url()));
                    while let Some(query) = query_rx.recv().await {
                        match query {
                            Query::ChatRequests(reply) => {
                                let _ = reply.send(chat_requests(&server));
                            }
                        }
                    }
                    let _ = server.shutdown_within(Duration::from_secs(2)).await;
                });
            })
            .unwrap_or_else(|e| panic!("cannot start the provider thread: {e}"));
        let base_url = match ready_rx.recv() {
            Ok(Ok(url)) => url,
            Ok(Err(why)) => panic!("the scripted provider did not start: {why}"),
            Err(_) => panic!("the scripted provider thread exited"),
        };
        Self {
            base_url,
            queries: Some(query_tx),
            thread: Some(thread),
        }
    }

    /// The OpenAI base URL (`http://127.0.0.1:PORT/v1`).
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// The JSON bodies of the chat requests received so far, in order.
    ///
    /// # Panics
    ///
    /// When the provider thread is gone.
    #[must_use]
    pub fn chat_requests(&self) -> Vec<Value> {
        let (tx, rx) = mpsc::channel();
        if let Some(queries) = &self.queries {
            let _ = queries.send(Query::ChatRequests(tx));
        }
        rx.recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|e| panic!("the scripted provider does not answer: {e}"))
    }
}

impl Drop for ScriptedProvider {
    fn drop(&mut self) {
        // Closing the channel ends the server loop.
        self.queries = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn chat_requests(server: &MockedProviderServer) -> Vec<Value> {
    server
        .received_requests()
        .iter()
        .filter(|r| r.method() == "POST" && r.path().ends_with("/chat/completions"))
        .filter_map(|r| r.json_body().ok())
        .collect()
}
