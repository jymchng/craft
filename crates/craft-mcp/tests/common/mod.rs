//! Shared helpers: the fake stdio server binary, specs and assertions.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use craft_config::{McpServerConfig, McpTransport};
use craft_mcp::testing::{FakeScript, SCRIPT_ENV};
use craft_mcp::{
    ClientOptions, LogRing, McpClient, McpLimits, NamedValue, StdioSpec, TransportSpec,
};
use craft_observability::Redactor;

/// Path of the fake server binary.
pub fn fake_bin() -> String {
    env!("CARGO_BIN_EXE_craft-mcp-fake-server").to_owned()
}

/// The parent environment the allow-list draws from in tests.
pub fn parent_env() -> Vec<(String, String)> {
    std::env::vars()
        .filter(|(k, _)| k == "PATH" || k == "HOME")
        .collect()
}

pub fn stdio_spec(script: &FakeScript) -> TransportSpec {
    stdio_spec_with(script, Vec::new())
}

pub fn stdio_spec_with(script: &FakeScript, extra: Vec<NamedValue>) -> TransportSpec {
    let mut explicit = vec![NamedValue::plain(SCRIPT_ENV, script.to_env())];
    explicit.extend(extra);
    TransportSpec::Stdio(StdioSpec {
        program: fake_bin(),
        args: Vec::new(),
        cwd: None,
        env: StdioSpec::environment(parent_env(), &[], explicit),
    })
}

pub fn redactor() -> Arc<Redactor> {
    Arc::new(Redactor::new().unwrap())
}

pub fn limits() -> McpLimits {
    McpLimits {
        close_grace: Duration::from_millis(300),
        list_changed_debounce: Duration::from_millis(50),
        ..McpLimits::default()
    }
}

pub fn options(logs: &Arc<LogRing>, limits: McpLimits) -> ClientOptions {
    ClientOptions {
        server: "fake".into(),
        limits,
        request_timeout: Duration::from_secs(10),
        logs: Arc::clone(logs),
    }
}

pub fn logs() -> Arc<LogRing> {
    Arc::new(LogRing::new(100, 1024, redactor()))
}

pub async fn connect(script: &FakeScript) -> (McpClient, Arc<LogRing>) {
    let logs = logs();
    let client = McpClient::connect(
        &stdio_spec(script),
        options(&logs, limits()),
        Duration::from_secs(10),
    )
    .await
    .expect("connect to the fake server");
    (client, logs)
}

/// Config of a stdio server running the fake.
pub fn fake_config(name: &str, script: &FakeScript) -> McpServerConfig {
    let mut c = McpServerConfig {
        name: name.into(),
        transport: McpTransport::Stdio,
        command: Some(fake_bin()),
        startup_timeout_seconds: 10,
        request_timeout_seconds: 10,
        tool_timeout_seconds: 10,
        ..McpServerConfig::default()
    };
    c.env.insert(SCRIPT_ENV.into(), script.to_env());
    c
}

/// Whether a process with this pid still exists (zombies count as gone).
pub fn alive(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => {
            // Field 3 is the state; `Z` is a zombie, `X` dead.
            let state = stat
                .rsplit_once(") ")
                .and_then(|(_, rest)| rest.chars().next());
            !matches!(state, Some('Z' | 'X') | None)
        }
        Err(_) => false,
    }
}

pub async fn wait_gone(pid: u32, within: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + within;
    while tokio::time::Instant::now() < deadline {
        if !alive(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    !alive(pid)
}

pub async fn eventually(within: Duration, mut f: impl FnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + within;
    while tokio::time::Instant::now() < deadline {
        if f() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    f()
}
