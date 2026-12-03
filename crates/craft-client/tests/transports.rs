//! Transport-level behavior against raw peers: WebSocket keepalive, Unix
//! socket framing, in-memory framing errors.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use craft_client::TransportError;
use craft_client::transport::{
    Inbound, Transport, TransportFeatures, WebSocketConfig, WebSocketTransport, memory_pair,
};
use craft_protocol::jsonrpc::{Message, Request};
use futures::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMessage;

fn ws_url(addr: std::net::SocketAddr) -> url::Url {
    url::Url::parse(&format!("ws://{addr}/")).unwrap()
}

#[tokio::test]
async fn websocket_answers_server_pings_with_pongs() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        ws.send(WsMessage::Ping(vec![1, 2, 3].into()))
            .await
            .unwrap();
        // The client must answer promptly with a pong carrying the payload.
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(frame) = ws.next().await {
                if let WsMessage::Pong(payload) = frame.unwrap() {
                    return payload.to_vec();
                }
            }
            Vec::new()
        })
        .await
        .unwrap()
    });
    let transport = WebSocketTransport::new(ws_url(addr));
    let mut connection = transport.connect().await.unwrap();
    // The reader half drives tungstenite's automatic pong.
    let reader = tokio::spawn(async move {
        let _ = connection.stream.recv().await;
        connection
    });
    assert_eq!(server.await.unwrap(), vec![1, 2, 3]);
    reader.abort();
}

#[tokio::test]
async fn websocket_keepalive_detects_a_silent_peer() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    // The server completes the handshake and then never reads again, so
    // pings go unanswered.
    let _server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let _ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        tokio::time::sleep(Duration::from_secs(30)).await;
    });
    let config = WebSocketConfig::default()
        .with_ping_interval(Some(Duration::from_millis(20)))
        .with_idle_timeout(Duration::from_millis(100));
    let transport = WebSocketTransport::new(ws_url(addr)).with_config(config);
    let mut connection = transport.connect().await.unwrap();
    assert_eq!(
        connection.sink.keepalive_interval(),
        Some(Duration::from_millis(20))
    );
    let failure = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            tokio::time::sleep(Duration::from_millis(20)).await;
            if let Err(error) = connection.sink.keepalive().await {
                return error;
            }
        }
    })
    .await
    .unwrap();
    assert!(
        matches!(failure, TransportError::KeepaliveTimeout(_)),
        "{failure:?}"
    );
}

#[tokio::test]
async fn websocket_keepalive_stays_quiet_with_a_responsive_peer() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        // Reading answers pings automatically.
        while ws.next().await.is_some() {}
    });
    let config = WebSocketConfig::default()
        .with_ping_interval(Some(Duration::from_millis(20)))
        .with_idle_timeout(Duration::from_secs(3));
    let transport = WebSocketTransport::new(ws_url(addr)).with_config(config);
    let mut connection = transport.connect().await.unwrap();
    let mut stream = connection.stream;
    let _reader = tokio::spawn(async move { while let Ok(Some(_)) = stream.recv().await {} });
    for _ in 0..15 {
        tokio::time::sleep(Duration::from_millis(40)).await;
        connection
            .sink
            .keepalive()
            .await
            .expect("pongs keep the link alive");
    }
}

#[tokio::test]
async fn websocket_text_frames_carry_one_message_each() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let frame = ws.next().await.unwrap().unwrap();
        let WsMessage::Text(text) = frame else {
            panic!("requests must be text frames");
        };
        assert!(matches!(
            Message::parse(text.as_str()).unwrap(),
            Message::Request(_)
        ));
        ws.send(WsMessage::text(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#))
            .await
            .unwrap();
        ws.send(WsMessage::text("not json")).await.unwrap();
    });
    let mut connection = WebSocketTransport::new(ws_url(addr))
        .connect()
        .await
        .unwrap();
    assert!(connection.features.server_push);
    connection
        .sink
        .send(Request::new(1, "system.health", None).into())
        .await
        .unwrap();
    let first = connection.stream.recv().await.unwrap().unwrap();
    assert!(matches!(first, Inbound::Message(Message::Response(_))));
    let second = connection.stream.recv().await.unwrap().unwrap();
    assert!(
        matches!(second, Inbound::Malformed(_)),
        "bad frames are reported, not fatal"
    );
    server.await.unwrap();
}

#[cfg(unix)]
mod unix {
    use super::*;
    use craft_client::transport::UnixTransport;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    fn socket_path(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("craft-client-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("s.sock")
    }

    #[tokio::test]
    async fn newline_delimited_framing_in_both_directions() {
        let path = socket_path("framing");
        let listener = UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            // Two messages in one write, one split across writes, CRLF and a blank line.
            stream
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{}}\n")
                .await
                .unwrap();
            stream
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":3,")
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(30)).await;
            stream.write_all(b"\"result\":{}}\r\n\n").await.unwrap();
            // The client's request arrives as exactly one line.
            let mut buf = vec![0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap();
            let text = String::from_utf8(buf[..n].to_vec()).unwrap();
            assert!(text.ends_with('\n'));
            assert_eq!(text.matches('\n').count(), 1);
            assert!(matches!(
                Message::parse(text.trim_end()).unwrap(),
                Message::Request(_)
            ));
        });
        let transport = UnixTransport::new(&path);
        let mut connection = transport.connect().await.unwrap();
        for expected in 1..=3 {
            let Inbound::Message(Message::Response(response)) =
                connection.stream.recv().await.unwrap().unwrap()
            else {
                panic!("expected a response");
            };
            assert_eq!(response.id, Some(expected.into()));
        }
        connection
            .sink
            .send(
                Request::new(
                    9,
                    "system.health",
                    Some(serde_json::json!({"text": "a\nb"})),
                )
                .into(),
            )
            .await
            .unwrap();
        server.await.unwrap();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[tokio::test]
    async fn oversized_lines_are_rejected_without_unbounded_buffering() {
        let path = socket_path("oversize");
        let listener = UnixListener::bind(&path).unwrap();
        let _server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let junk = vec![b'x'; 64 * 1024];
            let _ = stream.write_all(&junk).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let transport = UnixTransport::new(&path).with_max_frame_bytes(1024);
        let mut connection = transport.connect().await.unwrap();
        let error = connection.stream.recv().await.expect_err("must fail");
        assert!(
            matches!(error, TransportError::FrameTooLarge { limit: 1024 }),
            "{error:?}"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[tokio::test]
    async fn eof_in_the_middle_of_a_frame_is_a_lost_connection() {
        let path = socket_path("truncated");
        let listener = UnixListener::bind(&path).unwrap();
        let _server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            stream
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1")
                .await
                .unwrap();
        });
        let mut connection = UnixTransport::new(&path).connect().await.unwrap();
        let error = connection.stream.recv().await.expect_err("must fail");
        assert!(
            matches!(error, TransportError::ConnectionLost(_)),
            "{error:?}"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[tokio::test]
    async fn connecting_to_a_missing_socket_fails_cleanly() {
        let error = UnixTransport::new("/nonexistent/craft.sock")
            .connect()
            .await
            .expect_err("must fail");
        assert!(matches!(error, TransportError::Connect(_)));
    }
}

#[tokio::test]
async fn memory_transport_reports_malformed_frames_and_peer_loss() {
    let (connector, mut acceptor) = memory_pair();
    let mut connection = connector.connect().await.unwrap();
    let peer = acceptor.accept().await.unwrap();
    assert_eq!(
        connection.features,
        TransportFeatures {
            server_push: true,
            connection_scoped_auth: true
        }
    );
    peer.send_text("garbage").await.unwrap();
    assert!(matches!(
        connection.stream.recv().await.unwrap().unwrap(),
        Inbound::Malformed(_)
    ));
    drop(peer);
    assert!(
        connection.stream.recv().await.unwrap().is_none(),
        "EOF is a clean end"
    );
    let error = connection
        .sink
        .send(Request::new(1, "x.y", None).into())
        .await
        .unwrap_err();
    assert!(matches!(error, TransportError::ConnectionLost(_)));
}

#[tokio::test]
async fn memory_connector_fails_when_the_server_side_is_gone() {
    let (connector, acceptor) = memory_pair();
    drop(acceptor);
    assert!(matches!(
        connector.connect().await.err().unwrap(),
        TransportError::Connect(_)
    ));
}
