//! Lifecycle of `MockedProviderServer`: ephemeral ports, loopback-only default, startup
//! errors, graceful shutdown, drop semantics and task cleanup (PRD 03 §6.2, §8.3, §10).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod server_support;

use std::net::{SocketAddr, TcpListener};
use std::time::Duration;

use craft_provider_testing::common::{ResponseSpec, StreamStep};
use craft_provider_testing::server::{ExchangeOutcome, MockedProviderServer, ServerError};
use serde_json::json;
use server_support::{eventually, get_request, raw_exchange, within};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn ok_route(
    b: craft_provider_testing::server::MockedProviderServerBuilder,
) -> craft_provider_testing::server::MockedProviderServerBuilder {
    b.route("GET", "/ping")
        .any_times()
        .respond_with_json(200, json!({"pong": true}))
}

#[tokio::test]
async fn sixteen_parallel_servers_get_distinct_ephemeral_ports() {
    let servers = within(futures::future::join_all((0..16).map(|_| async {
        ok_route(MockedProviderServer::builder())
            .build()
            .await
            .unwrap()
    })))
    .await;
    let mut ports: Vec<u16> = servers.iter().map(|s| s.local_addr().port()).collect();
    assert!(ports.iter().all(|p| *p != 0));
    ports.sort_unstable();
    ports.dedup();
    assert_eq!(ports.len(), 16, "ports must be distinct");
    // Each one answers on its own port.
    for s in &servers {
        let r = raw_exchange(s.local_addr(), &get_request("/ping")).await;
        assert_eq!(r.status(), 200);
    }
    for s in &servers {
        assert_eq!(s.request_count(), 1, "requests do not leak between servers");
        s.shutdown().await;
    }
}

#[tokio::test]
async fn base_url_construction() {
    let s = MockedProviderServer::builder().build().await.unwrap();
    let port = s.local_addr().port();
    assert_eq!(s.local_addr().ip().to_string(), "127.0.0.1");
    assert_eq!(s.base_url(), format!("http://127.0.0.1:{port}"));
    assert_eq!(s.openai_base_url(), format!("http://127.0.0.1:{port}/v1"));
    assert_eq!(
        s.anthropic_base_url(),
        format!("http://127.0.0.1:{port}/v1")
    );
    assert_eq!(s.url("/health"), format!("http://127.0.0.1:{port}/health"));
    s.shutdown().await;
}

#[tokio::test]
async fn non_loopback_bind_needs_the_explicit_opt_in() {
    let any: SocketAddr = "0.0.0.0:0".parse().unwrap();
    let refused = MockedProviderServer::builder().bind(any).build().await;
    match refused {
        Err(ServerError::NonLoopbackBind { addr }) => assert_eq!(addr, any),
        other => panic!("expected NonLoopbackBind, got {other:?}"),
    }
    let message = MockedProviderServer::builder()
        .bind(any)
        .build()
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("dangerously_allow_non_loopback_bind"),
        "{message}"
    );

    // The loudly named opt-in works; the advertised URL is still client-usable.
    let s = MockedProviderServer::builder()
        .bind(any)
        .dangerously_allow_non_loopback_bind()
        .build()
        .await
        .unwrap();
    assert!(s.local_addr().ip().is_unspecified());
    assert!(
        s.base_url().starts_with("http://127.0.0.1:"),
        "{}",
        s.base_url()
    );
    s.shutdown().await;
}

#[tokio::test]
async fn default_bind_is_loopback_even_without_configuration() {
    let s = MockedProviderServer::builder().build().await.unwrap();
    assert!(s.local_addr().ip().is_loopback());
    assert!(s.base_url().starts_with("http://127.0.0.1:"));
    s.shutdown().await;
}

#[tokio::test]
async fn bind_failure_is_a_structured_error() {
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = taken.local_addr().unwrap();
    let err = MockedProviderServer::builder()
        .bind(addr)
        .build()
        .await
        .unwrap_err();
    match &err {
        ServerError::Bind { addr: a, source } => {
            assert_eq!(*a, addr);
            assert_eq!(source.kind(), std::io::ErrorKind::AddrInUse);
        }
        other => panic!("expected Bind, got {other:?}"),
    }
    assert!(err.to_string().contains(&addr.to_string()), "{err}");
}

#[tokio::test]
async fn configuration_problems_are_all_reported() {
    let err = MockedProviderServer::builder()
        .openai()
        .anthropic()
        .build()
        .await
        .unwrap_err();
    match err {
        ServerError::Configuration { problems } => {
            assert_eq!(problems.len(), 1, "{problems:?}");
            assert!(problems[0].contains("one provider"), "{problems:?}");
        }
        other => panic!("expected Configuration, got {other:?}"),
    }
    // Scripting and API-key requirements need a preset; both problems are listed.
    let err = MockedProviderServer::builder()
        .respond_with_text("x")
        .require_api_key("test-key")
        .build()
        .await
        .unwrap_err();
    match err {
        ServerError::Configuration { problems } => assert_eq!(problems.len(), 2, "{problems:?}"),
        other => panic!("expected Configuration, got {other:?}"),
    }
}

#[tokio::test]
async fn graceful_shutdown_lets_an_in_flight_exchange_finish() {
    let server = MockedProviderServer::builder()
        .route("GET", "/slow")
        .respond_with(ResponseSpec::text(200, "finished").delayed(Duration::from_millis(200)))
        .build()
        .await
        .unwrap();
    let monitor = server.task_monitor();
    let addr = server.local_addr();

    let client = tokio::spawn(async move { raw_exchange(addr, &get_request("/slow")).await });
    within(server.wait_for_request()).await.unwrap();
    // The request is in flight (its head is delayed): shut down now.
    let report = within(server.shutdown()).await;
    assert!(report.graceful, "{report:?}");
    assert_eq!(report.connections_aborted, 0);

    let response = within(client).await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.body_text(), "finished");
    assert_eq!(
        server.exchange(0).unwrap().outcome,
        ExchangeOutcome::Completed
    );
    assert_eq!(monitor.live(), 0, "every task ended when shutdown returned");
    assert!(
        TcpStream::connect(addr).await.is_err(),
        "the listener is closed after shutdown"
    );
}

#[tokio::test]
async fn shutdown_aborts_what_outlives_the_grace_period() {
    let server = MockedProviderServer::builder()
        .route("GET", "/stuck")
        .respond_with_stream(200, vec![StreamStep::chunk("first"), StreamStep::Hang])
        .build()
        .await
        .unwrap();
    let monitor = server.task_monitor();
    let mut client = TcpStream::connect(server.local_addr()).await.unwrap();
    client
        .write_all(get_request("/stuck").as_bytes())
        .await
        .unwrap();
    // Read until the first chunk arrived: the stream is live and now hangs.
    let mut seen = Vec::new();
    within(async {
        let mut buf = [0u8; 256];
        while !String::from_utf8_lossy(&seen).contains("first") {
            let n = client.read(&mut buf).await.unwrap();
            assert!(n > 0, "closed before the first chunk");
            seen.extend_from_slice(&buf[..n]);
        }
    })
    .await;

    let report = within(server.shutdown_within(Duration::from_millis(50))).await;
    assert!(!report.graceful, "{report:?}");
    assert_eq!(monitor.live(), 0);
    assert_eq!(
        server.exchange(0).unwrap().outcome,
        ExchangeOutcome::ServerShutdown
    );
    // The client sees the connection end (reset or EOF), not a hang.
    let mut rest = Vec::new();
    let _ = within(client.read_to_end(&mut rest)).await;
}

#[tokio::test]
async fn shutdown_is_idempotent_and_safe_to_call_concurrently() {
    let server = ok_route(MockedProviderServer::builder())
        .build()
        .await
        .unwrap();
    let (a, b) = within(async { tokio::join!(server.shutdown(), server.shutdown()) }).await;
    assert!(a.graceful);
    assert_eq!(a, b, "the second call returns the first call's report");
    assert_eq!(server.shutdown().await, a);
    assert_eq!(server.task_monitor().live(), 0);
}

#[tokio::test]
async fn dropping_without_shutdown_releases_the_port_and_every_task() {
    let server = ok_route(MockedProviderServer::builder())
        .build()
        .await
        .unwrap();
    let addr = server.local_addr();
    let monitor = server.task_monitor();
    // Leave a keep-alive connection behind so there is a connection task to clean up.
    let mut client = TcpStream::connect(addr).await.unwrap();
    client
        .write_all(b"GET /ping HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .unwrap();
    within(server.wait_for_request_count(1)).await;
    assert!(monitor.live() >= 2, "supervisor plus a connection task");

    drop(server); // no shutdown: must not block or panic

    eventually(|| TcpListener::bind(addr).is_ok()).await;
    eventually(|| monitor.live() == 0).await;
    // The abandoned client connection was closed by the server.
    let mut rest = Vec::new();
    let _ = within(client.read_to_end(&mut rest)).await;
}

#[test]
fn dropping_after_the_runtime_is_gone_does_not_panic() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(async {
        ok_route(MockedProviderServer::builder())
            .build()
            .await
            .unwrap()
    });
    drop(rt);
    drop(server);
}

#[tokio::test]
async fn many_keep_alive_requests_leave_no_task_behind() {
    let server = ok_route(MockedProviderServer::builder())
        .build()
        .await
        .unwrap();
    let monitor = server.task_monitor();
    let mut client = TcpStream::connect(server.local_addr()).await.unwrap();
    for i in 0..20u64 {
        client
            .write_all(b"GET /ping HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        within(server.wait_for_request_count(i as usize + 1)).await;
        within(server.wait_until_finished(i)).await;
    }
    let report = server.shutdown().await;
    assert!(report.graceful);
    assert_eq!(monitor.live(), 0);
    assert_eq!(server.open_streams(), 0);
    assert_eq!(server.request_count(), 20);
}

#[tokio::test]
async fn a_panicking_handler_only_costs_its_own_connection() {
    let server = MockedProviderServer::builder()
        .route("GET", "/boom")
        .any_times()
        .respond_with_fn(|_| panic!("scripted handler panic (expected in this test)"))
        .route("GET", "/ok")
        .any_times()
        .respond_with_json(200, json!({"ok": true}))
        .build()
        .await
        .unwrap();
    let mut doomed = TcpStream::connect(server.local_addr()).await.unwrap();
    doomed
        .write_all(get_request("/boom").as_bytes())
        .await
        .unwrap();
    let mut buf = Vec::new();
    let _ = within(doomed.read_to_end(&mut buf)).await;
    assert!(buf.is_empty(), "no response is sent for a panicked handler");

    // Other sessions are unaffected and the engine is still usable.
    let r = raw_exchange(server.local_addr(), &get_request("/ok")).await;
    assert_eq!(r.status(), 200);
    let report = server.shutdown().await;
    assert_eq!(report.connection_panics, 1, "{report:?}");
    assert_eq!(server.task_monitor().live(), 0);
}
