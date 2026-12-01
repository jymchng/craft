//! Server-initiated requests: handlers, capability gating, deadlines,
//! cancellation, concurrency limits and presence.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use craft_client::{Client, ServerRequestContext, ServerRequestHandler};
use craft_protocol::capabilities::CapabilitySet;
use craft_protocol::dto::{ApprovalScope, DecisionKind};
use craft_protocol::events::{
    InputRequestParams, InputRequestResult, PermissionRequestParams, PermissionRequestResult,
};
use craft_protocol::jsonrpc::{ResponsePayload, RpcError};
use futures::StreamExt;
use serde_json::{Value, json};
use support::{FakeServer, eventually, fast_options, within};

fn approval() -> Value {
    serde_json::from_str(include_str!(
        "../../craft-protocol/tests/fixtures/approval_request.json"
    ))
    .unwrap()
}

fn caps(names: &[&str]) -> CapabilitySet {
    CapabilitySet::try_from_names(names.iter().copied()).unwrap()
}

#[derive(Default)]
struct Recorder {
    permission_calls: AtomicUsize,
    cancelled_seen: AtomicUsize,
    delay: Option<Duration>,
}

#[async_trait]
impl ServerRequestHandler for Recorder {
    async fn permission_request(
        &self,
        _params: PermissionRequestParams,
        ctx: &ServerRequestContext,
    ) -> Result<PermissionRequestResult, RpcError> {
        self.permission_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(delay) = self.delay {
            tokio::select! {
                () = tokio::time::sleep(delay) => {}
                () = ctx.cancelled() => {
                    self.cancelled_seen.fetch_add(1, Ordering::SeqCst);
                    return Err(RpcError::internal("cancelled"));
                }
            }
        }
        Ok(PermissionRequestResult {
            decision: DecisionKind::Approve,
            scope: ApprovalScope::Once,
            comment: Some("ok".into()),
        })
    }

    async fn input_request(
        &self,
        params: InputRequestParams,
        _ctx: &ServerRequestContext,
    ) -> Result<InputRequestResult, RpcError> {
        Ok(InputRequestResult {
            text: Some(format!("echo: {}", params.prompt)),
            cancelled: false,
        })
    }
}

fn server_with_interactive() -> (FakeServer, craft_client::Endpoint) {
    let (server, endpoint) = FakeServer::memory();
    server.configure(|c| {
        c.features.push("interactive_approval".into());
        c.features.push("message.input".into());
    });
    (server, endpoint)
}

async fn connect_with(
    endpoint: craft_client::Endpoint,
    handler: Arc<dyn ServerRequestHandler>,
    declared: &[&str],
) -> Client {
    let options = fast_options(endpoint)
        .with_capabilities(caps(declared))
        .with_server_request_handler(handler);
    within(5, Client::connect(options)).await.unwrap()
}

#[tokio::test]
async fn permission_request_is_answered_by_the_handler() {
    let (server, endpoint) = server_with_interactive();
    let recorder = Arc::new(Recorder::default());
    let client = connect_with(endpoint, recorder.clone(), &["interactive_approval"]).await;
    let response = server
        .server_request("permission.request", json!({ "approval": approval() }))
        .await;
    let ResponsePayload::Result(result) = response.payload else {
        panic!("expected a result, got {:?}", response.payload);
    };
    assert_eq!(result["decision"], "approve");
    assert_eq!(result["scope"], "once");
    assert_eq!(recorder.permission_calls.load(Ordering::SeqCst), 1);
    client.close().await;
}

#[tokio::test]
async fn input_request_is_answered_by_the_handler() {
    let (server, endpoint) = server_with_interactive();
    let client = connect_with(endpoint, Arc::new(Recorder::default()), &["message.input"]).await;
    let response = server
        .server_request(
            "input.request",
            json!({"session_id": support::SESSION, "prompt": "name?"}),
        )
        .await;
    let ResponsePayload::Result(result) = response.payload else {
        panic!("expected a result");
    };
    assert_eq!(result["text"], "echo: name?");
    client.close().await;
}

#[tokio::test]
async fn handlers_are_never_invoked_without_the_negotiated_capability() {
    let (server, endpoint) = server_with_interactive();
    let recorder = Arc::new(Recorder::default());
    // The client does NOT declare `interactive_approval`.
    let client = connect_with(endpoint, recorder.clone(), &["session.subscribe"]).await;
    let response = server
        .server_request("permission.request", json!({ "approval": approval() }))
        .await;
    let ResponsePayload::Error(error) = response.payload else {
        panic!("a request the client cannot handle must be refused");
    };
    assert_eq!(error.code.as_i64(), -32009);
    assert_eq!(
        recorder.permission_calls.load(Ordering::SeqCst),
        0,
        "handler untouched"
    );
    client.close().await;
}

#[tokio::test]
async fn a_capability_the_server_lacks_is_not_negotiated_either() {
    // The client declares it, but the server does not offer it: the
    // intersection excludes it, so the handler must stay silent.
    let (server, endpoint) = FakeServer::memory();
    let recorder = Arc::new(Recorder::default());
    let client = connect_with(endpoint, recorder.clone(), &["interactive_approval"]).await;
    let response = server
        .server_request("permission.request", json!({ "approval": approval() }))
        .await;
    assert!(matches!(response.payload, ResponsePayload::Error(_)));
    assert_eq!(recorder.permission_calls.load(Ordering::SeqCst), 0);
    client.close().await;
}

#[tokio::test]
async fn requests_without_a_handler_are_refused_and_ping_is_answered() {
    let (server, endpoint) = server_with_interactive();
    let options = fast_options(endpoint).with_capabilities(caps(&["interactive_approval"]));
    let client = within(5, Client::connect(options)).await.unwrap();
    let response = server
        .server_request("permission.request", json!({ "approval": approval() }))
        .await;
    let ResponsePayload::Error(error) = response.payload else {
        panic!("no handler means no approval");
    };
    assert_eq!(error.code.as_i64(), -32601);
    let pong = server.server_request("client.ping", json!({})).await;
    assert!(matches!(pong.payload, ResponsePayload::Result(_)));
    let unknown = server.server_request("nope.nope", json!({})).await;
    assert!(matches!(unknown.payload, ResponsePayload::Error(_)));
    client.close().await;
}

#[tokio::test]
async fn handler_deadline_answers_with_cancelled_never_an_approval() {
    let (server, endpoint) = server_with_interactive();
    let recorder = Arc::new(Recorder {
        delay: Some(Duration::from_secs(30)),
        ..Recorder::default()
    });
    let options = fast_options(endpoint)
        .with_capabilities(caps(&["interactive_approval"]))
        .with_server_request_handler(recorder.clone())
        .with_server_request_timeout(Duration::from_millis(80));
    let client = within(5, Client::connect(options)).await.unwrap();
    let response = server
        .server_request("permission.request", json!({ "approval": approval() }))
        .await;
    let ResponsePayload::Error(error) = response.payload else {
        panic!("a timed out approval must not be approved");
    };
    assert_eq!(error.code.as_i64(), -32012);
    assert!(
        eventually(Duration::from_secs(2), || {
            recorder.cancelled_seen.load(Ordering::SeqCst) == 1
        })
        .await,
        "the handler is told to stop"
    );
    client.close().await;
}

#[tokio::test]
async fn server_cancel_request_reaches_the_handler() {
    let (server, endpoint) = server_with_interactive();
    let recorder = Arc::new(Recorder {
        delay: Some(Duration::from_secs(30)),
        ..Recorder::default()
    });
    let client = connect_with(endpoint, recorder.clone(), &["interactive_approval"]).await;
    server.server_request_nowait(
        "srv-x",
        "permission.request",
        json!({ "approval": approval() }),
    );
    assert!(
        eventually(Duration::from_secs(2), || {
            recorder.permission_calls.load(Ordering::SeqCst) == 1
        })
        .await
    );
    server.push_notification("$/cancelRequest", json!({"id": "srv-x"}));
    assert!(
        eventually(Duration::from_secs(2), || {
            recorder.cancelled_seen.load(Ordering::SeqCst) == 1
        })
        .await
    );
    client.close().await;
}

#[tokio::test]
async fn concurrent_handlers_are_bounded() {
    let (server, endpoint) = server_with_interactive();
    let recorder = Arc::new(Recorder {
        delay: Some(Duration::from_millis(300)),
        ..Recorder::default()
    });
    let mut options = fast_options(endpoint)
        .with_capabilities(caps(&["interactive_approval"]))
        .with_server_request_handler(recorder.clone());
    options.max_server_requests = 1;
    let client = within(5, Client::connect(options)).await.unwrap();
    server.server_request_nowait(
        "srv-a",
        "permission.request",
        json!({ "approval": approval() }),
    );
    assert!(
        eventually(Duration::from_secs(2), || {
            recorder.permission_calls.load(Ordering::SeqCst) == 1
        })
        .await
    );
    let second = server
        .server_request("permission.request", json!({ "approval": approval() }))
        .await;
    let ResponsePayload::Error(error) = second.payload else {
        panic!("over the limit");
    };
    assert_eq!(error.code.as_i64(), -32013);
    client.close().await;
}

#[tokio::test]
async fn presence_notifications_are_streamed() {
    let (server, endpoint) = FakeServer::memory();
    let client = within(5, Client::connect(fast_options(endpoint)))
        .await
        .unwrap();
    let mut presence = client.presence();
    server.push_notification(
        "presence.notify",
        json!({
            "session_id": support::SESSION,
            "presence": {
                "client_id": "cli_other",
                "info": {"client_type": "web", "version": "1"},
                "status": "active",
                "last_seen_at": "2026-12-01T10:00:00Z"
            }
        }),
    );
    let update = within(5, presence.next()).await.unwrap();
    assert_eq!(update.presence.client_id.as_str(), "cli_other");
    client.close().await;
}
