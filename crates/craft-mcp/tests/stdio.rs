//! The protocol client against the fake stdio server: handshake and version
//! negotiation, discovery, calls, timeouts, cancellation, progress, hostile
//! output, crashes, environment allow-list, log redaction and process
//! cleanup.
#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use common::*;
use craft_mcp::testing::SCRIPT_ENV;
use craft_mcp::testing::{Behavior, FakeScript, FakeTool, InitBehavior};
use craft_mcp::{
    CallOptions, McpClient, McpError, McpLimits, NamedValue, ServerNotice, StdioSpec, TransportSpec,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

fn call_opts(timeout: Duration) -> CallOptions {
    CallOptions {
        timeout,
        cancel: CancellationToken::new(),
        progress: None,
    }
}

async fn try_connect(script: &FakeScript, startup: Duration) -> Result<McpClient, McpError> {
    let logs = logs();
    McpClient::connect(&stdio_spec(script), options(&logs, limits()), startup).await
}

#[tokio::test]
async fn handshake_and_paginated_discovery() {
    let tools = (0..5)
        .map(|i| FakeTool::new(&format!("t{i}"), Behavior::Echo))
        .collect();
    let script = FakeScript {
        page_size: Some(2),
        ..FakeScript::with_tools(tools)
    };
    let (client, _logs) = connect(&script).await;
    assert_eq!(client.protocol_version(), "2025-11-25");
    assert_eq!(client.server_info().server_info.name, "fake-mcp");
    let listed = client.list_tools().await.unwrap();
    let names: Vec<_> = listed.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["t0", "t1", "t2", "t3", "t4"]);
    client.ping().await.unwrap();
    let pid = client.pid().unwrap();
    client.close(Duration::from_secs(2)).await;
    assert!(
        wait_gone(pid, Duration::from_secs(5)).await,
        "child still alive"
    );
}

#[tokio::test]
async fn version_negotiation() {
    // An older supported revision is accepted.
    let script = FakeScript {
        protocol_version: Some("2025-06-18".into()),
        ..FakeScript::default()
    };
    let client = try_connect(&script, Duration::from_secs(10)).await.unwrap();
    assert_eq!(client.protocol_version(), "2025-06-18");
    client.close(Duration::from_secs(1)).await;

    // An unsupported one is refused (and the server is stopped).
    let script = FakeScript {
        protocol_version: Some("1999-01-01".into()),
        ..FakeScript::default()
    };
    let err = try_connect(&script, Duration::from_secs(10))
        .await
        .unwrap_err();
    assert_eq!(err, McpError::UnsupportedVersion("1999-01-01".into()));

    // A refused handshake surfaces the server's (sanitized) message.
    let script = FakeScript {
        init: InitBehavior::Error,
        ..FakeScript::default()
    };
    let err = try_connect(&script, Duration::from_secs(10))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, McpError::Rpc { message, .. } if message.contains("2026-07-28")),
        "{err}"
    );

    // A server that never answers times out within the startup bound.
    let script = FakeScript {
        init: InitBehavior::Hang,
        ..FakeScript::default()
    };
    let started = Instant::now();
    let err = try_connect(&script, Duration::from_millis(500))
        .await
        .unwrap_err();
    assert!(matches!(err, McpError::Timeout(_)), "{err}");
    assert!(started.elapsed() < Duration::from_secs(5));

    // A server that dies during the handshake.
    let script = FakeScript {
        init: InitBehavior::Crash,
        ..FakeScript::default()
    };
    let err = try_connect(&script, Duration::from_secs(10))
        .await
        .unwrap_err();
    assert!(matches!(err, McpError::Closed(_)), "{err}");

    // A program that does not exist.
    let logs = logs();
    let err = McpClient::connect(
        &TransportSpec::Stdio(StdioSpec {
            program: "/nonexistent/craft-mcp-server".into(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
        }),
        options(&logs, limits()),
        Duration::from_secs(5),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, McpError::Connect(_)), "{err}");
}

#[tokio::test]
async fn calls_round_trip_structured_errors_and_rpc_errors() {
    let script = FakeScript::with_tools(vec![
        FakeTool::new("echo", Behavior::Echo),
        FakeTool::new("add", Behavior::Add),
        FakeTool::new(
            "fails",
            Behavior::IsError {
                message: "nope".into(),
            },
        ),
        FakeTool::new(
            "rpc",
            Behavior::RpcError {
                code: -32000,
                message: "bad\u{1b}[2J thing".into(),
            },
        ),
    ]);
    let (client, _) = connect(&script).await;
    let r = client
        .call_tool(
            "echo",
            json!({"text": "hi"}),
            call_opts(Duration::from_secs(5)),
        )
        .await
        .unwrap();
    assert_eq!(r.content[0]["text"], "hi");
    assert!(!r.is_error);
    let r = client
        .call_tool(
            "add",
            json!({"a": 2, "b": 3}),
            call_opts(Duration::from_secs(5)),
        )
        .await
        .unwrap();
    assert_eq!(r.structured_content, Some(json!({"sum": 5.0})));
    let r = client
        .call_tool("fails", json!({}), call_opts(Duration::from_secs(5)))
        .await
        .unwrap();
    assert!(r.is_error);
    let err = client
        .call_tool("rpc", json!({}), call_opts(Duration::from_secs(5)))
        .await
        .unwrap_err();
    match err {
        McpError::Rpc { code, message } => {
            assert_eq!(code, -32000);
            assert!(!message.contains('\u{1b}'), "{message:?}");
        }
        other => panic!("{other}"),
    }
    // Concurrent calls are matched to their own responses.
    let calls = (0..8).map(|i| {
        client.call_tool(
            "echo",
            json!({"text": format!("n{i}")}),
            call_opts(Duration::from_secs(5)),
        )
    });
    let results = futures::future::join_all(calls).await;
    for (i, r) in results.into_iter().enumerate() {
        assert_eq!(r.unwrap().content[0]["text"], format!("n{i}"));
    }
    client.close(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn timeout_and_cancellation_notify_the_server() {
    let script = FakeScript::with_tools(vec![
        FakeTool::new("slow", Behavior::Sleep { ms: 30_000 }),
        FakeTool::new("echo", Behavior::Echo),
    ]);
    let (client, logs) = connect(&script).await;

    let started = Instant::now();
    let err = client
        .call_tool("slow", json!({}), call_opts(Duration::from_millis(200)))
        .await
        .unwrap_err();
    assert!(matches!(err, McpError::Timeout(_)), "{err}");
    assert!(started.elapsed() < Duration::from_secs(5));

    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        c2.cancel();
    });
    let err = client
        .call_tool(
            "slow",
            json!({}),
            CallOptions {
                timeout: Duration::from_secs(30),
                cancel,
                progress: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err, McpError::Cancelled);

    // The server received both cancellations (it logs them to stderr).
    assert!(
        eventually(Duration::from_secs(5), || {
            logs.snapshot()
                .iter()
                .filter(|l| l.contains("cancelled request"))
                .count()
                == 2
        })
        .await,
        "{:?}",
        logs.snapshot()
    );
    // The connection is still usable.
    let r = client
        .call_tool(
            "echo",
            json!({"text": "still here"}),
            call_opts(Duration::from_secs(5)),
        )
        .await
        .unwrap();
    assert_eq!(r.content[0]["text"], "still here");
    client.close(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn a_server_ignoring_cancellation_does_not_block_the_client() {
    let script = FakeScript::with_tools(vec![
        FakeTool::new("hang", Behavior::Hang),
        FakeTool::new("echo", Behavior::Echo),
    ]);
    let (client, _) = connect(&script).await;
    let err = client
        .call_tool("hang", json!({}), call_opts(Duration::from_millis(200)))
        .await
        .unwrap_err();
    assert!(matches!(err, McpError::Timeout(_)));
    let r = client
        .call_tool(
            "echo",
            json!({"text": "ok"}),
            call_opts(Duration::from_secs(5)),
        )
        .await
        .unwrap();
    assert_eq!(r.content[0]["text"], "ok");
    client.close(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn progress_is_surfaced() {
    let script =
        FakeScript::with_tools(vec![FakeTool::new("work", Behavior::Progress { steps: 3 })]);
    let (client, _) = connect(&script).await;
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let r = client
        .call_tool(
            "work",
            json!({}),
            CallOptions {
                timeout: Duration::from_secs(5),
                cancel: CancellationToken::new(),
                progress: Some(tx),
            },
        )
        .await
        .unwrap();
    assert_eq!(r.content[0]["text"], "done");
    let mut seen = Vec::new();
    while let Ok(p) = rx.try_recv() {
        seen.push(p);
    }
    assert_eq!(seen.len(), 3, "{seen:?}");
    assert_eq!(seen[2].progress, 3.0);
    assert_eq!(seen[2].total, Some(3.0));
    assert_eq!(seen[0].message.as_deref(), Some("step 1"));
    client.close(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn a_crash_mid_call_fails_the_call_and_closes_the_connection() {
    let script = FakeScript::with_tools(vec![FakeTool::new("crash", Behavior::Crash)]);
    let (client, _) = connect(&script).await;
    let started = Instant::now();
    let err = client
        .call_tool("crash", json!({}), call_opts(Duration::from_secs(30)))
        .await
        .unwrap_err();
    assert!(matches!(err, McpError::Closed(_)), "{err}");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(client.is_closed());
    let reason = client.closed().await;
    assert!(
        reason.contains("exited") || reason.contains("stdout"),
        "{reason}"
    );
    let err = client.ping().await.unwrap_err();
    assert!(matches!(err, McpError::Closed(_)));
}

#[tokio::test]
async fn garbage_on_stdout_is_skipped_and_logged() {
    let script = FakeScript::with_tools(vec![FakeTool::new("garbage", Behavior::Garbage)]);
    let (client, logs) = connect(&script).await;
    let r = client
        .call_tool("garbage", json!({}), call_opts(Duration::from_secs(5)))
        .await
        .unwrap();
    assert_eq!(r.content[0]["text"], "after garbage");
    let lines = logs.snapshot();
    assert!(
        lines
            .iter()
            .any(|l| l.contains("ignored non-protocol output")),
        "{lines:?}"
    );
    assert!(lines.iter().all(|l| !l.contains('\u{1b}')), "{lines:?}");
    client.close(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn oversized_and_deeply_nested_messages_close_the_connection() {
    for behavior in [
        Behavior::Huge { bytes: 200_000 },
        Behavior::Deep { depth: 500 },
    ] {
        let script = FakeScript::with_tools(vec![FakeTool::new("bad", behavior.clone())]);
        let logs = logs();
        let limits = McpLimits {
            max_message_bytes: 64 * 1024,
            ..limits()
        };
        let client = McpClient::connect(
            &stdio_spec(&script),
            options(&logs, limits),
            Duration::from_secs(10),
        )
        .await
        .unwrap();
        let pid = client.pid().unwrap();
        let err = client
            .call_tool("bad", json!({}), call_opts(Duration::from_secs(10)))
            .await
            .unwrap_err();
        match &err {
            McpError::Closed(reason) => assert!(reason.contains("protocol violation"), "{reason}"),
            other => panic!("{behavior:?}: {other}"),
        }
        client.close(Duration::from_millis(300)).await;
        assert!(wait_gone(pid, Duration::from_secs(5)).await);
    }
}

#[tokio::test]
async fn the_environment_is_an_allow_list() {
    let script = FakeScript::with_tools(vec![
        FakeTool::new(
            "secret",
            Behavior::Env {
                var: "CRAFT_TEST_PARENT_SECRET".into(),
            },
        ),
        FakeTool::new("path", Behavior::Env { var: "PATH".into() }),
        FakeTool::new(
            "given",
            Behavior::Env {
                var: "GIVEN".into(),
            },
        ),
    ]);
    // The daemon's environment contains a secret that is not allow-listed.
    let mut parent = parent_env();
    parent.push(("CRAFT_TEST_PARENT_SECRET".into(), "do-not-leak".into()));
    let env = StdioSpec::environment(
        parent,
        &[],
        vec![
            NamedValue::plain(SCRIPT_ENV, script.to_env()),
            NamedValue::plain("GIVEN", "configured"),
        ],
    );
    let spec = TransportSpec::Stdio(StdioSpec {
        program: fake_bin(),
        args: Vec::new(),
        cwd: None,
        env,
    });
    let logs = logs();
    let client = McpClient::connect(&spec, options(&logs, limits()), Duration::from_secs(10))
        .await
        .unwrap();
    let text =
        |r: craft_mcp::protocol::CallToolResult| r.content[0]["text"].as_str().unwrap().to_owned();
    let o = call_opts(Duration::from_secs(5));
    assert_eq!(
        text(
            client
                .call_tool("secret", json!({}), o.clone())
                .await
                .unwrap()
        ),
        "<unset>"
    );
    assert_ne!(
        text(
            client
                .call_tool("path", json!({}), o.clone())
                .await
                .unwrap()
        ),
        "<unset>"
    );
    assert_eq!(
        text(client.call_tool("given", json!({}), o).await.unwrap()),
        "configured"
    );
    client.close(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn stderr_is_captured_bounded_and_redacted() {
    let redactor = redactor();
    redactor.register_secret("mcp-server-api-key-123456789");
    let script = FakeScript {
        stderr_lines: vec![
            "starting with key mcp-server-api-key-123456789".into(),
            format!("long {}", "z".repeat(10_000)),
        ],
        log_message: Some("hello from the server".into()),
        ..FakeScript::default()
    };
    let ring = std::sync::Arc::new(craft_mcp::LogRing::new(50, 256, redactor));
    let client = McpClient::connect(
        &stdio_spec(&script),
        options(&ring, limits()),
        Duration::from_secs(10),
    )
    .await
    .unwrap();
    assert!(
        eventually(Duration::from_secs(5), || ring.snapshot().len() >= 3).await,
        "{:?}",
        ring.snapshot()
    );
    let lines = ring.snapshot();
    assert!(
        lines.iter().all(|l| !l.contains("mcp-server-api-key")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("[stderr] starting with key")),
        "{lines:?}"
    );
    assert!(lines.iter().all(|l| l.len() < 300), "{lines:?}");
    assert!(
        lines
            .iter()
            .any(|l| l.contains("[log] info: hello from the server")),
        "{lines:?}"
    );
    client.close(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn close_kills_a_hung_child_that_ignores_stdin_and_sigterm() {
    let script = FakeScript {
        ignore_stdin_close: true,
        ignore_sigterm: true,
        ..FakeScript::default()
    };
    let (client, _) = connect(&script).await;
    let pid = client.pid().unwrap();
    assert!(alive(pid));
    let started = Instant::now();
    client.close(Duration::from_millis(200)).await;
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
    assert!(
        wait_gone(pid, Duration::from_secs(3)).await,
        "child {pid} survived close"
    );
}

#[tokio::test]
async fn dropping_the_client_kills_the_child() {
    let script = FakeScript {
        ignore_stdin_close: true,
        ignore_sigterm: true,
        ..FakeScript::default()
    };
    let (client, _) = connect(&script).await;
    let pid = client.pid().unwrap();
    drop(client);
    assert!(
        wait_gone(pid, Duration::from_secs(5)).await,
        "child {pid} survived drop"
    );
}

#[tokio::test]
async fn resources_prompts_and_list_changed() {
    let script = FakeScript {
        resources: true,
        prompts: true,
        list_changed: true,
        ..FakeScript::with_tools(vec![FakeTool::new(
            "grow",
            Behavior::AddTool {
                name: "new_tool".into(),
            },
        )])
    };
    let (client, _) = connect(&script).await;
    let resources = client.list_resources().await.unwrap();
    assert_eq!(resources[0].uri, "fake://readme");
    let contents = client.read_resource("fake://readme").await.unwrap();
    assert_eq!(contents[0].text.as_deref(), Some("hello resource"));
    let prompts = client.list_prompts().await.unwrap();
    assert_eq!(prompts[0].name, "greet");
    let rendered = client
        .get_prompt(
            "greet",
            &BTreeMap::from([("who".to_owned(), "craft".to_owned())]),
        )
        .await
        .unwrap();
    assert_eq!(rendered.messages[0].content["text"], "Hello, craft");

    let mut notices = client.take_notices().unwrap();
    client
        .call_tool("grow", json!({}), call_opts(Duration::from_secs(5)))
        .await
        .unwrap();
    let notice = tokio::time::timeout(Duration::from_secs(5), notices.recv())
        .await
        .unwrap();
    assert_eq!(notice, Some(ServerNotice::ToolsChanged));
    let names: Vec<_> = client
        .list_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert!(names.contains(&"new_tool".to_owned()), "{names:?}");
    client.close(Duration::from_secs(1)).await;

    // Without the capability, resources/prompts are refused locally.
    let (client, _) = connect(&FakeScript::default()).await;
    assert_eq!(
        client.list_resources().await.unwrap_err(),
        McpError::NotSupported("resources")
    );
    assert_eq!(
        client.list_prompts().await.unwrap_err(),
        McpError::NotSupported("prompts")
    );
    client.close(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn random_bytes_on_stdout_never_panic_the_client() {
    for _ in 0..4 {
        let spec = TransportSpec::Stdio(StdioSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "head -c 200000 /dev/urandom; sleep 5".into()],
            cwd: None,
            env: StdioSpec::environment(parent_env(), &[], Vec::new()),
        });
        let logs = logs();
        let err = McpClient::connect(&spec, options(&logs, limits()), Duration::from_secs(10))
            .await
            .unwrap_err();
        assert!(
            matches!(&err, McpError::Closed(r) if r.contains("protocol violation")),
            "{err}"
        );
    }
}
