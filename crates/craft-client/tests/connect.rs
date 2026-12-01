//! Handshake: version negotiation, capability negotiation, authentication and
//! the three always-available transports.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use craft_client::{Auth, Client, ClientError, Secret};
use craft_protocol::capabilities::CapabilitySet;
use craft_protocol::error::ErrorKind;
use craft_protocol::version::{ProtocolVersion, VersionRange};
use support::{FakeServer, fast_options, within};

fn caps(names: &[&str]) -> CapabilitySet {
    CapabilitySet::try_from_names(names.iter().copied()).unwrap()
}

#[tokio::test]
async fn hello_negotiates_version_and_capabilities() {
    let (server, endpoint) = FakeServer::memory();
    let options = fast_options(endpoint).with_capabilities(caps(&[
        "session.subscribe",
        "markdown",
        "x.future",
    ]));
    let client = within(5, Client::connect(options)).await.unwrap();

    let info = client.server_info();
    assert_eq!(info.protocol_version, ProtocolVersion::new(1));
    // Negotiated = client ∩ server; unknown/unsupported ones drop out.
    assert!(info.capabilities.contains("session.subscribe"));
    assert!(!info.capabilities.contains("markdown"));
    assert!(!info.capabilities.contains("x.future"));
    assert!(info.server.features.contains("streaming"));

    let hello = &server.requests("client.hello")[0];
    let params = hello.params.as_ref().unwrap();
    assert_eq!(params["client"]["client_type"], "sdk");
    assert_eq!(params["protocol"], serde_json::json!({"min": 1, "max": 1}));
    // The hello itself carries no protocol-version stamp.
    assert!(hello.meta.is_none());
    client.close().await;
}

#[tokio::test]
async fn incompatible_protocol_versions_fail_with_structured_error() {
    let (server, endpoint) = FakeServer::memory();
    server.configure(|c| {
        c.protocol = VersionRange::new(ProtocolVersion::new(3), ProtocolVersion::new(4)).unwrap();
    });
    let error = within(5, Client::connect(fast_options(endpoint)))
        .await
        .unwrap_err();
    let ClientError::VersionNegotiation {
        error: Some(rpc), ..
    } = &error
    else {
        panic!("expected VersionNegotiation, got {error:?}");
    };
    assert_eq!(rpc.kind(), ErrorKind::UnsupportedProtocolVersion);
    assert!(!rpc.is_retryable());
    // The server's structured details survive: hint, both ranges.
    let details = rpc.error_data().unwrap().details.unwrap();
    assert_eq!(details["hint"], "upgrade_client");
    assert_eq!(details["server"]["min"], 3);
    assert_eq!(error.kind(), Some(ErrorKind::UnsupportedProtocolVersion));
}

#[tokio::test]
async fn client_newer_than_server_says_upgrade_server() {
    let (_server, endpoint) = FakeServer::memory();
    let options = fast_options(endpoint).with_protocol(
        VersionRange::new(ProtocolVersion::new(5), ProtocolVersion::new(6)).unwrap(),
    );
    let error = within(5, Client::connect(options)).await.unwrap_err();
    let rpc = error.rpc_error().expect("structured error kept");
    assert_eq!(
        rpc.error_data().unwrap().details.unwrap()["hint"],
        "upgrade_server"
    );
}

#[tokio::test]
async fn missing_required_server_capability_is_a_structured_error() {
    let (_server, endpoint) = FakeServer::memory();
    let options =
        fast_options(endpoint).with_required_server_capabilities(caps(&["debug.inspect"]));
    let error = within(5, Client::connect(options)).await.unwrap_err();
    assert_eq!(error.kind(), Some(ErrorKind::UnsupportedCapability));
    let details = error
        .rpc_error()
        .unwrap()
        .error_data()
        .unwrap()
        .details
        .unwrap();
    assert_eq!(details["missing"], serde_json::json!(["debug.inspect"]));
}

#[tokio::test]
async fn methods_needing_a_missing_capability_fail_locally() {
    let (server, endpoint) = FakeServer::memory();
    let client = within(5, Client::connect(fast_options(endpoint)))
        .await
        .unwrap();
    // `transcript.get` needs `transcript.read`, which was not negotiated.
    let error = client
        .transcripts()
        .get(serde_json::from_value(serde_json::json!({"session_id": support::SESSION})).unwrap())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), Some(ErrorKind::UnsupportedCapability));
    assert!(
        server.requests("transcript.get").is_empty(),
        "no round trip for a call that cannot succeed"
    );
    client.close().await;
}

#[tokio::test]
async fn token_authentication_succeeds_and_failure_is_structured() {
    let (server, endpoint) = FakeServer::memory();
    server.configure(|c| c.auth_required = true);
    let good = fast_options(endpoint.clone()).with_auth(Auth::Token(Secret::new("test-token")));
    let client = within(5, Client::connect(good)).await.unwrap();
    let principal = client.server_info().principal.clone().unwrap();
    assert_eq!(principal.user_id.as_str(), "usr_owner");
    client.close().await;

    let bad = fast_options(endpoint).with_auth(Auth::Token(Secret::new("wrong-token")));
    let error = within(5, Client::connect(bad)).await.unwrap_err();
    assert_eq!(error.kind(), Some(ErrorKind::Authentication));
    assert!(
        !format!("{error} {error:?}").contains("wrong-token"),
        "credentials must not leak into errors"
    );
}

#[tokio::test]
async fn local_owner_auth_and_hello_stamp_protocol_version() {
    let (server, endpoint) = FakeServer::memory();
    let options = fast_options(endpoint).with_auth(Auth::LocalOwnerSocket);
    let client = within(5, Client::connect(options)).await.unwrap();
    let auth = &server.requests("auth.authenticate")[0];
    assert_eq!(
        auth.params.as_ref().unwrap()["credentials"]["type"],
        "local_owner"
    );
    assert_eq!(
        auth.meta.as_ref().unwrap().protocol_version,
        Some(ProtocolVersion::new(1))
    );
    client.system().health().await.unwrap();
    let health = &server.requests("system.health")[0];
    let meta = health.meta.as_ref().unwrap();
    assert_eq!(meta.protocol_version, Some(ProtocolVersion::new(1)));
    assert!(meta.correlation_id.is_some(), "every request is correlated");
    client.close().await;
}

#[tokio::test]
async fn connect_to_nothing_fails_fast_with_transport_error() {
    let (connector, acceptor) = craft_client::transport::memory_pair();
    drop(acceptor);
    let options = fast_options(craft_client::Endpoint::Memory(connector));
    let error = within(5, Client::connect(options)).await.unwrap_err();
    assert!(matches!(error, ClientError::Transport(_)), "{error:?}");
}

async fn exercise(endpoint: craft_client::Endpoint) {
    let client = within(5, Client::connect(fast_options(endpoint)))
        .await
        .unwrap();
    let health = within(5, client.system().health()).await.unwrap();
    assert_eq!(health.uptime_secs, 1);
    client.close().await;
}

#[tokio::test]
async fn memory_transport_round_trip() {
    let (_server, endpoint) = FakeServer::memory();
    exercise(endpoint).await;
}

#[tokio::test]
async fn websocket_transport_round_trip() {
    let (_server, endpoint) = FakeServer::websocket().await;
    exercise(endpoint).await;
}

#[cfg(unix)]
#[tokio::test]
async fn unix_socket_transport_round_trip() {
    let dir = std::env::temp_dir().join(format!("craft-client-uds-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (server, endpoint) = FakeServer::unix(&dir).await;
    exercise(endpoint).await;
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn endpoint_parsing() {
    use craft_client::Endpoint;
    assert!(matches!(
        Endpoint::parse("ws://127.0.0.1:1/rpc").unwrap(),
        Endpoint::WebSocket(_)
    ));
    assert!(matches!(
        Endpoint::parse("http://127.0.0.1:1/rpc").unwrap(),
        Endpoint::Http(_)
    ));
    assert!(matches!(
        Endpoint::parse("unix:///run/craft.sock").unwrap(),
        Endpoint::Unix(p) if p.to_str() == Some("/run/craft.sock")
    ));
    assert!(matches!(
        Endpoint::parse("/run/craft.sock").unwrap(),
        Endpoint::Unix(_)
    ));
    assert!(matches!(
        Endpoint::parse("pipe://craft").unwrap(),
        Endpoint::NamedPipe(n) if n == r"\\.\pipe\craft"
    ));
    assert!(matches!(
        Endpoint::parse("ftp://x").unwrap_err(),
        ClientError::Config(_)
    ));
}

#[cfg(not(feature = "tls"))]
#[tokio::test]
async fn wss_without_tls_feature_is_a_config_error() {
    let endpoint = craft_client::Endpoint::parse("wss://127.0.0.1:1/rpc").unwrap();
    let error = Client::connect(fast_options(endpoint)).await.unwrap_err();
    assert!(matches!(error, ClientError::Config(_)), "{error:?}");
}

#[cfg(not(windows))]
#[tokio::test]
async fn named_pipe_is_unsupported_off_windows() {
    use craft_client::transport::{NamedPipeTransport, Transport};
    let error = NamedPipeTransport::new(r"\\.\pipe\craft")
        .connect()
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        craft_client::TransportError::Unsupported(_)
    ));
}
