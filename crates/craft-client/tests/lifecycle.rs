//! Shutdown, drop safety, reconnection limits and secret hygiene.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use craft_client::{
    Auth, Client, ClientError, ConnectOptions, ConnectionState, Endpoint, ReconnectPolicy,
    RetryPolicy, Secret, SessionEvent, SubscribeOptions,
};
use futures::StreamExt;
use support::{Action, FakeServer, eventually, fast_options, session_id, within};

#[tokio::test]
async fn close_stops_every_task_within_the_deadline() {
    let (server, endpoint) = FakeServer::memory();
    let client = within(5, Client::connect(fast_options(endpoint)))
        .await
        .unwrap();
    // Busy client: a subscription, an unanswered request, a handler-less peer.
    server.on("system.health", |_| Action::Silence);
    let mut sub = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap();
    assert!(matches!(
        within(5, sub.next()).await,
        Some(Ok(SessionEvent::Live { .. }))
    ));
    let stuck = {
        let client = client.clone();
        tokio::spawn(async move { client.system().health().await })
    };
    assert!(
        eventually(Duration::from_secs(2), || client.stats().pending_requests
            == 1)
        .await
    );
    assert!(client.stats().live_tasks >= 4, "{:?}", client.stats());

    let started = tokio::time::Instant::now();
    let report = client.close_within(Duration::from_secs(3)).await;
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(report.aborted_tasks, 0, "everything finished gracefully");
    assert_eq!(report.live_tasks, 0, "no leaked tasks");
    assert_eq!(client.stats().live_tasks, 0);
    assert!(matches!(
        client.connection_state(),
        ConnectionState::Closed { .. }
    ));

    // The in-flight call and the subscription ended; new calls fail cleanly.
    assert!(within(5, stuck).await.unwrap().is_err());
    within(5, async { while sub.next().await.is_some() {} }).await;
    assert!(matches!(
        client.system().health().await.unwrap_err(),
        ClientError::Closed
    ));
    // Idempotent.
    assert_eq!(client.close().await.live_tasks, 0);
    // The server saw a polite goodbye.
    assert_eq!(server.requests("client.bye").len(), 1);
}

#[tokio::test]
async fn dropping_the_last_handle_releases_the_connection() {
    let (server, endpoint) = FakeServer::memory();
    let client = within(5, Client::connect(fast_options(endpoint)))
        .await
        .unwrap();
    assert!(eventually(Duration::from_secs(2), || server.connected() == 1).await);
    drop(client);
    assert!(
        eventually(Duration::from_secs(3), || server.connected() == 0).await,
        "dropping the client must tear the connection down"
    );
}

#[tokio::test]
async fn a_live_subscription_keeps_the_connection_alive() {
    let (server, endpoint) = FakeServer::memory();
    let client = within(5, Client::connect(fast_options(endpoint)))
        .await
        .unwrap();
    let mut sub = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap();
    drop(client);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(server.connected(), 1);
    assert!(matches!(
        within(5, sub.next()).await,
        Some(Ok(SessionEvent::Live { .. }))
    ));
    drop(sub);
    assert!(eventually(Duration::from_secs(3), || server.connected() == 0).await);
}

#[tokio::test]
async fn connection_state_changes_are_awaitable() {
    let (server, endpoint) = FakeServer::memory();
    let options = fast_options(endpoint).with_reconnect(ReconnectPolicy::disabled());
    let client = within(5, Client::connect(options)).await.unwrap();
    let mut states = client.connection_states();
    // The current state first, without waiting for a change.
    assert_eq!(
        within(5, states.next()).await,
        Some(ConnectionState::Connected)
    );
    server.drop_connections();
    // Then every change, awaited (no polling tick).
    let closed = within(5, async {
        while let Some(s) = states.next().await {
            if matches!(s, ConnectionState::Closed { .. }) {
                return true;
            }
        }
        false
    })
    .await;
    assert!(closed);
    assert_eq!(client.close().await.live_tasks, 0);
}

#[tokio::test]
async fn without_reconnect_a_lost_connection_closes_the_client() {
    let (server, endpoint) = FakeServer::memory();
    let options = fast_options(endpoint).with_reconnect(ReconnectPolicy::disabled());
    let client = within(5, Client::connect(options)).await.unwrap();
    server.drop_connections();
    assert!(
        eventually(Duration::from_secs(3), || {
            matches!(client.connection_state(), ConnectionState::Closed { .. })
        })
        .await
    );
    assert!(client.system().health().await.is_err());
    assert_eq!(client.close().await.live_tasks, 0);
}

#[tokio::test]
async fn reconnecting_gives_up_after_max_attempts() {
    let (server, endpoint) = FakeServer::memory();
    let options = fast_options(endpoint).with_reconnect(ReconnectPolicy {
        max_attempts: Some(3),
        initial_backoff: Duration::from_millis(5),
        max_backoff: Duration::from_millis(10),
        jitter: craft_client::Jitter::None,
        ..ReconnectPolicy::default()
    });
    let client = within(5, Client::connect(options)).await.unwrap();
    // The server stops accepting hellos: every reconnect attempt fails.
    server.on("client.hello", |_| Action::Disconnect);
    server.drop_connections();
    assert!(
        eventually(Duration::from_secs(5), || {
            matches!(client.connection_state(), ConnectionState::Closed { .. })
        })
        .await,
        "{:?}",
        client.connection_state()
    );
    client.close().await;
}

#[tokio::test]
async fn reconnect_stops_on_fatal_errors_instead_of_looping() {
    let (server, endpoint) = FakeServer::memory();
    let options = fast_options(endpoint);
    let client = within(5, Client::connect(options)).await.unwrap();
    // After the drop the server demands an upgrade: not worth retrying.
    server.configure(|c| {
        c.protocol = craft_protocol::version::VersionRange::new(
            craft_protocol::version::ProtocolVersion::new(7),
            craft_protocol::version::ProtocolVersion::new(8),
        )
        .unwrap();
    });
    server.drop_connections();
    assert!(
        eventually(Duration::from_secs(5), || {
            matches!(client.connection_state(), ConnectionState::Closed { .. })
        })
        .await
    );
    assert_eq!(server.requests("client.hello").len(), 2, "no retry storm");
    client.close().await;
}

#[tokio::test]
async fn requests_with_no_retry_surface_the_connection_loss() {
    let (server, endpoint) = FakeServer::memory();
    server.on("system.health", |_| Action::Silence);
    let options = fast_options(endpoint).with_retry(RetryPolicy::none());
    let client = within(5, Client::connect(options)).await.unwrap();
    let call = {
        let client = client.clone();
        tokio::spawn(async move { client.system().health().await })
    };
    assert!(
        eventually(Duration::from_secs(2), || client.stats().pending_requests
            == 1)
        .await
    );
    server.drop_connections();
    let error = within(5, call).await.unwrap().unwrap_err();
    assert!(matches!(error, ClientError::Transport(_)), "{error:?}");
    client.close().await;
}

#[tokio::test]
async fn secrets_never_appear_in_debug_output_or_errors() {
    let token = "super-secret-token-value";
    let auth = Auth::Token(Secret::new(token));
    assert!(!format!("{auth:?}").contains(token));
    assert!(!format!("{:?}", Secret::new(token)).contains(token));
    assert!(!Secret::new(token).to_string().contains(token));

    let endpoint =
        Endpoint::parse("ws://user:pw-secret@127.0.0.1:1/rpc?token=query-secret").unwrap();
    let debug = format!("{endpoint:?}");
    assert!(
        !debug.contains("pw-secret") && !debug.contains("query-secret"),
        "{debug}"
    );

    let options = ConnectOptions::new(endpoint).with_auth(auth);
    let debug = format!("{options:?}");
    assert!(
        !debug.contains(token) && !debug.contains("pw-secret"),
        "{debug}"
    );

    // A failing connect must not echo URL credentials either.
    let error = Client::connect(options.with_connect_timeout(Duration::from_millis(500)))
        .await
        .unwrap_err();
    let text = format!("{error} {error:?}");
    assert!(
        !text.contains(token) && !text.contains("pw-secret") && !text.contains("query-secret"),
        "{text}"
    );

    // The client and its transports redact too.
    let (_server, endpoint) = FakeServer::memory();
    let client = within(
        5,
        Client::connect(fast_options(endpoint).with_auth(Auth::LocalOwnerSocket)),
    )
    .await
    .unwrap();
    assert!(!format!("{client:?}").contains("token"));
    client.close().await;
}
