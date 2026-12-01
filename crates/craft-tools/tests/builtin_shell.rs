//! `shell_run` and background process tools.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use craft_application::ports::{ToolContent, ToolHost, ToolOutcomeStatus};
use craft_domain::entities::{PermissionCategory, PolicyEffect};
use craft_domain::ids::SessionId;
use craft_execution::{
    ExecutionPolicy, HostEnv, LocalExecutor, ManagerConfig, NullProcessEventSink, ProcessManager,
};
use craft_permissions::PolicyRule;
use craft_permissions::matcher::{PatternKind, TargetPattern};
use craft_tools::BuiltinConfig;
use craft_tools::builtin::ShellPolicy;
use serde_json::json;

use common::{
    Harness, HarnessOptions, awaiting, completed, rejected, rule, run_approved, tools_harness,
};

#[tokio::test]
async fn argv_runs_and_reports_exit_code_and_streams() {
    let h = tools_harness();
    let ok = run_approved(
        &h,
        "shell_run",
        json!({"argv": ["sh", "-c", "echo out; echo err >&2"]}),
    )
    .await;
    assert_eq!(ok.status, ToolOutcomeStatus::Succeeded);
    assert!(ok.model_text.contains("exit code: 0"), "{}", ok.model_text);
    assert!(ok.model_text.contains("--- stdout ---\nout"));
    assert!(ok.model_text.contains("--- stderr ---\nerr"));
    let bad = run_approved(&h, "shell_run", json!({"argv": ["sh", "-c", "exit 3"]})).await;
    assert_eq!(bad.status, ToolOutcomeStatus::Failed);
    assert!(bad.is_error);
    assert_eq!(bad.error_code.as_deref(), Some("tool.nonzero_exit"));
    assert!(bad.model_text.contains("exit code: 3"));
}

#[tokio::test]
async fn argv_is_never_interpreted_by_a_shell() {
    let h = tools_harness();
    let marker = h.root().join("pwned");
    let out = completed(
        h.begin(
            "shell_run",
            json!({"argv": ["echo", "a; touch pwned", "$(touch pwned)", "`touch pwned`", "x && touch pwned"]}),
        )
        .await,
    );
    assert_eq!(out.status, ToolOutcomeStatus::Succeeded);
    assert!(
        out.model_text.contains("a; touch pwned $(touch pwned)"),
        "{}",
        out.model_text
    );
    assert!(!marker.exists(), "argv metacharacters must stay literal");
}

#[tokio::test]
async fn shell_strings_can_be_disabled_by_policy() {
    let h = common::tools_harness_with(BuiltinConfig {
        shell: ShellPolicy {
            allow_shell_strings: false,
        },
        ..BuiltinConfig::default()
    });
    let out = rejected(h.begin("shell_run", json!({"command": "echo hi"})).await);
    assert!(
        out.model_text.contains("disabled by policy"),
        "{}",
        out.model_text
    );
    let ok = completed(h.begin("shell_run", json!({"argv": ["echo", "hi"]})).await);
    assert_eq!(ok.status, ToolOutcomeStatus::Succeeded);
}

#[tokio::test]
async fn exactly_one_of_command_or_argv() {
    let h = tools_harness();
    for args in [
        json!({}),
        json!({"command": "ls", "argv": ["ls"]}),
        json!({"argv": []}),
        json!({"argv": ["ls"], "extra": 1}),
    ] {
        let out = rejected(h.begin("shell_run", args.clone()).await);
        assert_eq!(
            out.error_code.as_deref(),
            Some("tool.invalid_arguments"),
            "{args}"
        );
    }
}

fn allow_only_ls() -> PolicyRule {
    PolicyRule {
        pattern: Some(TargetPattern::parse(PatternKind::Command, "ls *").unwrap()),
        ..rule(PolicyEffect::Allow, PermissionCategory::ShellExecution)
    }
}

#[tokio::test]
async fn compound_and_obfuscated_commands_need_approval_even_when_ls_is_allowed() {
    let h = Harness::with(HarnessOptions {
        rules: vec![allow_only_ls()],
        ..HarnessOptions::default()
    });
    craft_tools::register_builtins(&h.registry, &BuiltinConfig::default()).unwrap();
    // The plain allowed command runs.
    let ok = completed(h.begin("shell_run", json!({"argv": ["ls", "-la"]})).await);
    assert_eq!(ok.status, ToolOutcomeStatus::Succeeded);
    // argv whose arguments contain shell syntax is still one `ls` invocation.
    let ok = completed(
        h.begin("shell_run", json!({"argv": ["ls", "a; rm -rf /"]}))
            .await,
    );
    assert_eq!(
        ok.error_code.as_deref(),
        Some("tool.nonzero_exit"),
        "ls fails on a missing path"
    );
    let marker = h.root().join("pwned");
    for line in [
        "ls; touch pwned",
        "ls && touch pwned",
        "ls $(touch pwned)",
        "ls `touch pwned`",
        "ls | sh",
        "ls > pwned",
        "sh -c 'ls'",
        "eval ls",
        "ls\ntouch pwned",
    ] {
        awaiting(h.begin("shell_run", json!({"command": line})).await);
    }
    assert!(!marker.exists(), "nothing ran while approvals are pending");
}

#[tokio::test]
async fn timeout_kills_the_command() {
    let h = tools_harness();
    let t0 = Instant::now();
    let out = completed(
        h.begin(
            "shell_run",
            json!({"argv": ["sleep", "30"], "timeout_secs": 1}),
        )
        .await,
    );
    assert_eq!(
        out.status,
        ToolOutcomeStatus::TimedOut,
        "{}",
        out.model_text
    );
    assert!(t0.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn large_output_is_bounded_and_spilled() {
    let h = tools_harness();
    let out = run_approved(
        &h,
        "shell_run",
        json!({"argv": ["sh", "-c", "head -c 3000000 /dev/zero | tr '\\0' 'x'"]}),
    )
    .await;
    assert!(out.truncated);
    assert!(out.model_text.len() < 40_000, "{}", out.model_text.len());
    assert!(
        out.content
            .iter()
            .any(|c| matches!(c, ToolContent::ArtifactRef { .. }))
    );
}

#[tokio::test]
async fn secrets_in_command_output_are_redacted() {
    let h = tools_harness();
    let secret = concat!("sk-ant-api03-", "FAKEFAKEFAKEFAKEFAKEFAKEFAKEFAKE");
    let out = completed(
        h.begin(
            "shell_run",
            json!({"argv": ["echo", format!("token={secret}")]}),
        )
        .await,
    );
    assert!(!out.model_text.contains("FAKEFAKE"), "{}", out.model_text);
}

#[tokio::test]
async fn host_environment_secrets_never_reach_the_command_or_the_output() {
    let h = Harness::allowing(&PermissionCategory::ALL);
    craft_tools::register_builtins(&h.registry, &BuiltinConfig::default()).unwrap();
    // A second executor with a controlled host environment, as the workspace's.
    let root = h.root();
    let env: BTreeMap<String, String> = [
        ("PATH", "/usr/bin:/bin"),
        ("HOME", "/home/x"),
        ("MY_API_SECRET_TOKEN", "sentinel-env-secret-value"),
        ("AWS_SECRET_ACCESS_KEY", "sentinel-aws-secret-value"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    let policy = Arc::new(
        ExecutionPolicy::builder([root])
            .host_env(HostEnv::Fixed(env))
            .build()
            .unwrap(),
    );
    let exec = Arc::new(LocalExecutor::new(policy));
    let exec_id = h.executors.register(exec).unwrap();
    let mut ctx = h.ctx();
    ctx.workspace.executor_id = Some(exec_id);
    let out = completed(
        h.runtime
            .begin(h.call("shell_run", json!({"argv": ["env"]})), ctx)
            .await
            .unwrap(),
    );
    assert_eq!(
        out.status,
        ToolOutcomeStatus::Succeeded,
        "{}",
        out.model_text
    );
    assert!(!out.model_text.contains("sentinel-"), "{}", out.model_text);
    assert!(!out.model_text.contains("SECRET"), "{}", out.model_text);
}

#[tokio::test]
async fn cwd_must_stay_inside_the_workspace() {
    let h = tools_harness();
    let out = rejected(
        h.begin("shell_run", json!({"argv": ["pwd"], "cwd": "../.."}))
            .await,
    );
    assert_eq!(out.error_code.as_deref(), Some("tool.invalid_arguments"));
    std::fs::create_dir(h.root().join("sub")).unwrap();
    let ok = completed(
        h.begin("shell_run", json!({"argv": ["pwd"], "cwd": "sub"}))
            .await,
    );
    assert!(ok.model_text.contains("/sub"), "{}", ok.model_text);
}

// ---- background processes ------------------------------------------------

fn with_process_manager(h: &Harness) -> Arc<ProcessManager> {
    let exec = h.executors.default_executor().unwrap();
    let policy = Arc::new(ExecutionPolicy::builder([h.root()]).build().unwrap());
    let pm = Arc::new(
        ProcessManager::new(
            exec.clone(),
            Arc::new(NullProcessEventSink),
            ManagerConfig::for_policy(&policy),
        )
        .unwrap(),
    );
    h.runtime.register_process_manager(*exec.id(), pm.clone());
    pm
}

fn process_id(out: &craft_application::ports::ToolOutcome) -> String {
    out.content
        .iter()
        .find_map(|c| match c {
            ToolContent::Json { value } => value["process_id"].as_str().map(str::to_owned),
            _ => None,
        })
        .expect("process id in structured output")
}

#[tokio::test]
async fn background_process_start_logs_stop() {
    let h = tools_harness();
    let pm = with_process_manager(&h);
    let started = run_approved(
        &h,
        "shell_bg_start",
        json!({"argv": ["sh", "-c", "echo ready; sleep 30"]}),
    )
    .await;
    assert_eq!(
        started.status,
        ToolOutcomeStatus::Succeeded,
        "{}",
        started.model_text
    );
    let pid = process_id(&started);
    let mut logs = String::new();
    for _ in 0..50 {
        let l = completed(h.begin("shell_bg_logs", json!({"process_id": pid})).await);
        logs = l.model_text;
        if logs.contains("ready") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(logs.contains("ready"), "{logs}");
    assert!(logs.to_lowercase().contains("running"), "{logs}");
    let stopped = completed(
        h.begin("shell_bg_stop", json!({"process_id": pid, "grace_secs": 1}))
            .await,
    );
    assert_eq!(
        stopped.status,
        ToolOutcomeStatus::Succeeded,
        "{}",
        stopped.model_text
    );
    assert!(pm.list().iter().all(|r| !r.status.is_live()));
}

#[tokio::test]
async fn background_processes_are_session_scoped() {
    let h = tools_harness();
    let pm = with_process_manager(&h);
    let started = completed(
        h.begin("shell_bg_start", json!({"argv": ["sleep", "30"]}))
            .await,
    );
    let pid = process_id(&started);
    // Another session guesses the id.
    let mut other = h.ctx();
    other.session_id = SessionId::new();
    let out = completed(
        h.runtime
            .begin(
                h.call("shell_bg_logs", json!({"process_id": pid})),
                other.clone(),
            )
            .await
            .unwrap(),
    );
    assert_eq!(out.error_code.as_deref(), Some("process.not_found"));
    let out = completed(
        h.runtime
            .begin(h.call("shell_bg_stop", json!({"process_id": pid})), other)
            .await
            .unwrap(),
    );
    assert_eq!(out.error_code.as_deref(), Some("process.not_found"));
    assert!(
        pm.list().iter().any(|r| r.status.is_live()),
        "still running"
    );
    pm.shutdown(Duration::from_secs(2)).await;
}

#[tokio::test]
async fn background_tools_report_missing_process_manager() {
    let h = tools_harness();
    let out = completed(
        h.begin("shell_bg_start", json!({"argv": ["sleep", "1"]}))
            .await,
    );
    assert_eq!(out.error_code.as_deref(), Some("tool.unavailable"));
    let defs = h
        .runtime
        .definitions(&craft_application::ports::ToolScope::default());
    assert!(defs.iter().any(|d| d.name == "shell_bg_start"));
}
