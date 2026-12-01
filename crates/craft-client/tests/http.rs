//! HTTP request/response transport (feature `http`) against a tiny raw server.

#![cfg(feature = "http")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use craft_client::{
    Auth, Client, ClientError, Endpoint, Secret, SubscribeOptions, SubscriptionError,
};
use craft_protocol::jsonrpc::{Message, Response};
use serde_json::{Value, json};
use support::{fast_options, session_id, within};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Default)]
struct Seen {
    authorization: Vec<Option<String>>,
    methods: Vec<String>,
}

async fn start() -> (Endpoint, Arc<Mutex<Seen>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let log = log.clone();
            tokio::spawn(async move {
                let mut buffer = Vec::new();
                loop {
                    // Read one request (headers + content-length body).
                    let (head, body) = loop {
                        if let Some(pos) = find(&buffer, b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buffer[..pos]).to_string();
                            let length = head
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap())
                                })
                                .unwrap_or(0);
                            if buffer.len() >= pos + 4 + length {
                                let body = buffer[pos + 4..pos + 4 + length].to_vec();
                                buffer.drain(..pos + 4 + length);
                                break (head, body);
                            }
                        }
                        let mut chunk = [0u8; 4096];
                        let n = stream.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buffer.extend_from_slice(&chunk[..n]);
                    };
                    let authorization = head.lines().find_map(|l| {
                        l.to_ascii_lowercase()
                            .starts_with("authorization:")
                            .then(|| l.split_once(':').unwrap().1.trim().to_owned())
                    });
                    let message = Message::parse(std::str::from_utf8(&body).unwrap()).unwrap();
                    let (status, payload) = match message {
                        Message::Request(request) => {
                            {
                                let mut seen = log.lock().unwrap();
                                seen.authorization.push(authorization);
                                seen.methods.push(request.method.clone());
                            }
                            let result = match request.method.as_str() {
                                "client.hello" => hello(),
                                "system.health" => json!({"status": "ok", "uptime_secs": 3}),
                                _ => json!({}),
                            };
                            (
                                "200 OK",
                                Response::success(request.id, result).to_json_string(),
                            )
                        }
                        _ => ("202 Accepted", String::new()),
                    };
                    let reply = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{payload}",
                        payload.len()
                    );
                    if stream.write_all(reply.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (
        Endpoint::parse(&format!("http://{addr}/rpc")).unwrap(),
        seen,
    )
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn hello() -> Value {
    json!({
        "client_id": "cli_http", "connection_id": "con_http", "protocol_version": 1,
        "capabilities": [],
        "server": {"protocol": {"min": 1, "max": 1}, "server_version": "http-fake", "features": [],
                   "limits": {"max_page_size": 100, "max_event_batch": 100, "max_frame_bytes": 1048576}},
        "auth": {"required": true, "credential_types": ["api_token"]}
    })
}

#[tokio::test]
async fn requests_flow_over_http_with_a_bearer_header() {
    let (endpoint, seen) = start().await;
    let options = fast_options(endpoint).with_auth(Auth::Token(Secret::new("test-token")));
    let client = within(5, Client::connect(options)).await.unwrap();
    let health = within(5, client.system().health()).await.unwrap();
    assert_eq!(health.uptime_secs, 3);
    {
        let seen = seen.lock().unwrap();
        assert!(
            !seen.methods.iter().any(|m| m == "auth.authenticate"),
            "stateless transport: the bearer header authenticates every request"
        );
        assert!(
            seen.authorization
                .iter()
                .all(|a| a.as_deref() == Some("Bearer test-token"))
        );
    }
    // Concurrent requests share the transport.
    let mut calls = Vec::new();
    for _ in 0..10 {
        let client = client.clone();
        calls.push(tokio::spawn(async move { client.system().health().await }));
    }
    for call in calls {
        assert_eq!(within(5, call).await.unwrap().unwrap().uptime_secs, 3);
    }
    assert_eq!(client.close().await.live_tasks, 0);
}

#[tokio::test]
async fn subscriptions_are_unsupported_over_http() {
    let (endpoint, _seen) = start().await;
    let client = within(5, Client::connect(fast_options(endpoint)))
        .await
        .unwrap();
    let error = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap_err();
    assert!(
        matches!(
            error,
            ClientError::Subscription(SubscriptionError::Unsupported)
        ),
        "{error:?}"
    );
    client.close().await;
}

#[tokio::test]
async fn an_unreachable_http_server_is_a_transport_error() {
    let endpoint = Endpoint::parse("http://127.0.0.1:1/rpc").unwrap();
    let options = fast_options(endpoint).with_connect_timeout(Duration::from_secs(2));
    let error = Client::connect(options).await.unwrap_err();
    assert!(matches!(error, ClientError::Transport(_)), "{error:?}");
}
