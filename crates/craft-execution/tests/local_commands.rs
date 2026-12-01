//! Command execution on the local executor (Unix-only process semantics).
#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(unix)]

mod common;

use std::time::Duration;

use common::{fixture, fixture_with, pid_exists, process_alive};
use craft_execution::{
    Actor, AuditAction, AuditOutcome, CommandSpec, EnvPolicy, ExecContext, ExecutionError,
    Executor, OutputChunk, StreamKind, Termination,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn commands(f: &common::Fixture) -> &dyn craft_execution::CommandExecutor {
    f.executor.commands().expect("commands")
}

#[tokio::test]
async fn argv_is_never_shell_interpreted() {
    let f = fixture();
    let out = commands(&f)
        .execute_command(
            CommandSpec::argv(["echo", "$(echo injected); `id` && true"]),
            &ExecContext::new(),
        )
        .await
        .unwrap();
    assert!(out.success());
    assert_eq!(out.stdout.trim(), "$(echo injected); `id` && true");
}

#[tokio::test]
async fn shell_variant_is_explicit_opt_in() {
    let f = fixture();
    let out = commands(&f)
        .execute_command(
            CommandSpec::shell("echo a; echo b >&2"),
            &ExecContext::new(),
        )
        .await
        .unwrap();
    assert_eq!(out.stdout.trim(), "a");
    assert_eq!(out.stderr.trim(), "b");

    let denied = fixture_with(|b| b.allow_shell(false));
    let err = commands(&denied)
        .execute_command(CommandSpec::shell("true"), &ExecContext::new())
        .await
        .unwrap_err();
    assert!(matches!(err, ExecutionError::CommandRejected(_)), "{err}");
}

#[tokio::test]
async fn cwd_defaults_to_base_and_must_stay_in_roots() {
    let f = fixture();
    std::fs::create_dir(f.root.join("sub")).unwrap();
    let ctx = ExecContext::new();
    let out = commands(&f)
        .execute_command(CommandSpec::argv(["pwd"]), &ctx)
        .await
        .unwrap();
    assert_eq!(
        std::fs::canonicalize(out.stdout.trim()).unwrap(),
        std::fs::canonicalize(&f.root).unwrap()
    );
    let out = commands(&f)
        .execute_command(CommandSpec::argv(["pwd"]).cwd("sub"), &ctx)
        .await
        .unwrap();
    assert!(out.stdout.trim().ends_with("/sub"));

    for bad in ["..", "/", "sub/../.."] {
        let err = commands(&f)
            .execute_command(CommandSpec::argv(["pwd"]).cwd(bad), &ctx)
            .await
            .unwrap_err();
        assert!(err.is_denied(), "{bad}: {err}");
    }
}

#[tokio::test]
async fn environment_is_built_not_inherited() {
    let f = fixture();
    let ctx = ExecContext::new();
    let out = commands(&f)
        .execute_command(
            CommandSpec::argv(["env"])
                .env("PLAIN", "1")
                .env("DEPLOY_TOKEN", "dummy-deploy-token"),
            &ctx,
        )
        .await
        .unwrap();
    let vars: Vec<&str> = out.stdout.lines().collect();
    assert!(vars.iter().any(|l| l.starts_with("PATH=")));
    assert!(vars.contains(&"PLAIN=1"));
    assert!(vars.contains(&"LANG=C"));
    assert!(
        !vars.iter().any(|l| l.starts_with("GITHUB_TOKEN")),
        "{vars:?}"
    );
    assert!(!vars.iter().any(|l| l.starts_with("UNLISTED")));
    assert!(!vars.iter().any(|l| l.starts_with("DEPLOY_TOKEN")));
    assert!(!vars.iter().any(|l| l.starts_with("HOME=")));

    // Audit names the stripped variable but never any value.
    let rec = f
        .audit
        .records()
        .into_iter()
        .find(|r| r.action == AuditAction::Command)
        .unwrap();
    assert_eq!(rec.env_stripped, vec!["DEPLOY_TOKEN".to_owned()]);
    let json = serde_json::to_string(&rec).unwrap();
    assert!(!json.contains("dummy-deploy-token"));
}

#[tokio::test]
async fn granted_secret_is_passed_and_redacted_in_audit() {
    let f = fixture_with(|b| b.env_policy(EnvPolicy::default().grant(["DEPLOY_TOKEN"])));
    let out = commands(&f)
        .execute_command(
            CommandSpec::shell("echo \"$DEPLOY_TOKEN\"")
                .env("DEPLOY_TOKEN", "dummy-deploy-token-9999"),
            &ExecContext::new(),
        )
        .await
        .unwrap();
    assert_eq!(out.stdout.trim(), "dummy-deploy-token-9999");
    // The command text itself contains no secret; run one that does.
    let out = commands(&f)
        .execute_command(
            CommandSpec::shell("echo dummy-deploy-token-9999")
                .env("DEPLOY_TOKEN", "dummy-deploy-token-9999"),
            &ExecContext::new(),
        )
        .await
        .unwrap();
    assert!(out.success());
    let json = serde_json::to_string(&f.audit.records()).unwrap();
    assert!(!json.contains("dummy-deploy-token-9999"), "{json}");
    assert!(json.contains("[REDACTED]"));
}

#[tokio::test]
async fn stdin_is_delivered_and_closed() {
    let f = fixture();
    let out = commands(&f)
        .execute_command(
            CommandSpec::argv(["cat"]).stdin(b"hello stdin".to_vec()),
            &ExecContext::new(),
        )
        .await
        .unwrap();
    assert_eq!(out.stdout, "hello stdin");
    // No stdin given: child sees EOF immediately.
    let out = commands(&f)
        .execute_command(CommandSpec::argv(["cat"]), &ExecContext::new())
        .await
        .unwrap();
    assert!(out.success());
    assert!(out.stdout.is_empty());
}

#[tokio::test]
async fn exit_status_and_spawn_failure() {
    let f = fixture();
    let ctx = ExecContext::new();
    let out = commands(&f)
        .execute_command(CommandSpec::shell("exit 7"), &ctx)
        .await
        .unwrap();
    assert_eq!(out.termination, Termination::Exited);
    assert_eq!(out.exit_code, Some(7));
    assert!(!out.success());

    let out = commands(&f)
        .execute_command(CommandSpec::shell("kill -KILL $$"), &ctx)
        .await
        .unwrap();
    assert_eq!(out.exit_code, None);
    assert_eq!(out.signal, Some(9));

    let err = commands(&f)
        .execute_command(CommandSpec::argv(["definitely-not-a-program-xyz"]), &ctx)
        .await
        .unwrap_err();
    assert!(matches!(err, ExecutionError::Spawn { .. }), "{err}");

    for bad in [
        CommandSpec::argv(Vec::<String>::new()),
        CommandSpec::argv(["a\0b"]),
    ] {
        let err = commands(&f).execute_command(bad, &ctx).await.unwrap_err();
        assert!(matches!(err, ExecutionError::CommandRejected(_)));
    }
}

#[tokio::test]
async fn output_is_bounded_with_truncation_flags() {
    let f = fixture();
    let out = commands(&f)
        .execute_command(
            CommandSpec::shell(
                "head -c 100000 /dev/zero | tr '\\0' a; head -c 10 /dev/zero | tr '\\0' b >&2",
            )
            .max_output_bytes(1000),
            &ExecContext::new(),
        )
        .await
        .unwrap();
    assert!(out.success());
    assert_eq!(out.stdout.len(), 1000);
    assert!(out.stdout_truncated);
    assert_eq!(out.stdout_total_bytes, 100_000);
    assert!(!out.stderr_truncated);
    assert_eq!(out.stderr, "bbbbbbbbbb");
    assert!(out.truncated());
}

#[tokio::test]
async fn output_limit_cannot_exceed_policy_maximum() {
    let f = fixture_with(|b| {
        b.limits(craft_execution::ProcessLimits {
            max_output_bytes: 100,
            ..common::fast_limits()
        })
    });
    let out = commands(&f)
        .execute_command(
            CommandSpec::shell("head -c 5000 /dev/zero | tr '\\0' a").max_output_bytes(1 << 30),
            &ExecContext::new(),
        )
        .await
        .unwrap();
    assert_eq!(out.stdout.len(), 100);
}

#[tokio::test]
async fn live_output_is_streamed() {
    let f = fixture();
    let (tx, mut rx) = mpsc::channel::<OutputChunk>(16);
    let ctx = ExecContext::new().with_output(tx);
    let out = commands(&f)
        .execute_command(CommandSpec::shell("echo one; echo two >&2"), &ctx)
        .await
        .unwrap();
    assert!(out.success());
    drop(ctx);
    let mut seen = Vec::new();
    while let Some(chunk) = rx.recv().await {
        seen.push((chunk.stream, String::from_utf8(chunk.data).unwrap()));
    }
    assert!(seen.contains(&(StreamKind::Stdout, "one\n".to_owned())));
    assert!(seen.contains(&(StreamKind::Stderr, "two\n".to_owned())));
}

/// A command that prints a grandchild pid, then waits on it.
const TREE_SCRIPT: &str = "sleep 300 & echo $!; wait";

fn parse_pid(stdout: &str) -> u32 {
    stdout.lines().next().unwrap().trim().parse().unwrap()
}

#[tokio::test]
async fn timeout_kills_whole_process_tree() {
    let f = fixture();
    let (tx, mut rx) = mpsc::channel(16);
    let ctx = ExecContext::new().with_output(tx);
    let out = commands(&f)
        .execute_command(
            CommandSpec::shell(TREE_SCRIPT).timeout(Duration::from_millis(700)),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(out.termination, Termination::TimedOut);
    assert!(out.duration < Duration::from_secs(10));
    let grandchild = parse_pid(&out.stdout);
    assert!(rx.try_recv().is_ok(), "live output saw the pid");
    common::assert_dies(grandchild, "grandchild").await;

    let rec = f
        .audit
        .records()
        .into_iter()
        .rfind(|r| r.action == AuditAction::Command)
        .unwrap();
    assert_eq!(rec.outcome, AuditOutcome::TimedOut);
}

#[tokio::test]
async fn cancellation_mid_command_kills_tree_and_reports_cancelled() {
    let f = fixture();
    let (tx, mut rx) = mpsc::channel::<OutputChunk>(16);
    let token = CancellationToken::new();
    let ctx = ExecContext::new()
        .with_cancel(token.clone())
        .with_output(tx);
    let exec = f.executor.clone();
    let task = tokio::spawn(async move {
        exec.commands()
            .unwrap()
            .execute_command(CommandSpec::shell(TREE_SCRIPT), &ctx)
            .await
    });
    // Deterministic synchronisation: the grandchild pid arrives on the live
    // stream only once the tree exists.
    let chunk = rx.recv().await.expect("live chunk");
    let grandchild = parse_pid(&String::from_utf8(chunk.data).unwrap());
    assert!(process_alive(grandchild));
    token.cancel();
    let out = task.await.unwrap().unwrap();
    assert_eq!(out.termination, Termination::Cancelled);
    common::assert_dies(grandchild, "grandchild").await;
}

#[tokio::test]
async fn already_cancelled_context_does_not_hang() {
    let f = fixture();
    let token = CancellationToken::new();
    token.cancel();
    let out = commands(&f)
        .execute_command(
            CommandSpec::argv(["sleep", "300"]),
            &ExecContext::new().with_cancel(token),
        )
        .await
        .unwrap();
    assert_eq!(out.termination, Termination::Cancelled);
}

#[tokio::test]
async fn term_ignoring_process_is_force_killed_after_grace() {
    let f = fixture();
    let out = commands(&f)
        .execute_command(
            CommandSpec::shell("trap '' TERM; echo ready; while :; do sleep 1; done")
                .timeout(Duration::from_millis(500)),
            &ExecContext::new(),
        )
        .await
        .unwrap();
    assert_eq!(out.termination, Termination::TimedOut);
    assert_eq!(out.signal, Some(9), "needed SIGKILL after the grace period");
}

#[tokio::test]
async fn background_children_do_not_leak_after_normal_exit() {
    let f = fixture();
    let out = commands(&f)
        .execute_command(
            CommandSpec::shell("sleep 300 & echo $!"),
            &ExecContext::new(),
        )
        .await
        .unwrap();
    assert!(out.success());
    let pid = parse_pid(&out.stdout);
    // Killed by the post-exit group sweep; wait for init to reap if needed.
    for _ in 0..100 {
        if !process_alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("background child {pid} leaked");
}

#[tokio::test]
async fn leader_is_reaped_no_zombie() {
    let f = fixture();
    let out = commands(&f)
        .execute_command(CommandSpec::shell("echo $$"), &ExecContext::new())
        .await
        .unwrap();
    let pid = parse_pid(&out.stdout);
    assert!(
        !pid_exists(pid),
        "pid {pid} still present in /proc (zombie or alive)"
    );
    // Timeout path as well.
    let out = commands(&f)
        .execute_command(
            CommandSpec::shell("echo $$; sleep 300").timeout(Duration::from_millis(400)),
            &ExecContext::new(),
        )
        .await
        .unwrap();
    assert_eq!(out.termination, Termination::TimedOut);
    assert!(!pid_exists(parse_pid(&out.stdout)));
}

#[tokio::test]
async fn dropping_the_future_kills_the_tree() {
    let f = fixture();
    let (tx, mut rx) = mpsc::channel::<OutputChunk>(16);
    let ctx = ExecContext::new().with_output(tx);
    let exec = f.executor.clone();
    let handle = tokio::spawn(async move {
        let _ = exec
            .commands()
            .unwrap()
            .execute_command(CommandSpec::shell(TREE_SCRIPT), &ctx)
            .await;
    });
    let chunk = rx.recv().await.expect("chunk");
    let grandchild = parse_pid(&String::from_utf8(chunk.data).unwrap());
    handle.abort();
    let _ = handle.await;
    for _ in 0..100 {
        if !process_alive(grandchild) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("grandchild {grandchild} survived future drop");
}

#[tokio::test]
async fn concurrent_commands_succeed_and_slots_are_released() {
    let f = fixture();
    let mut tasks = Vec::new();
    for i in 0..16 {
        let exec = f.executor.clone();
        tasks.push(tokio::spawn(async move {
            exec.commands()
                .unwrap()
                .execute_command(
                    CommandSpec::argv(["echo", &i.to_string()]),
                    &ExecContext::new(),
                )
                .await
                .unwrap()
        }));
    }
    for (i, t) in tasks.into_iter().enumerate() {
        assert_eq!(t.await.unwrap().stdout.trim(), i.to_string());
    }
    assert_eq!(
        f.executor.available_slots(),
        f.policy.limits().max_concurrent_processes
    );
}

#[tokio::test]
async fn concurrency_limit_fails_fast() {
    let f = fixture_with(|b| {
        b.limits(craft_execution::ProcessLimits {
            max_concurrent_processes: 1,
            ..common::fast_limits()
        })
    });
    let token = CancellationToken::new();
    let (tx, mut rx) = mpsc::channel::<OutputChunk>(4);
    let ctx = ExecContext::new()
        .with_cancel(token.clone())
        .with_output(tx);
    let exec = f.executor.clone();
    let first = tokio::spawn(async move {
        exec.commands()
            .unwrap()
            .execute_command(CommandSpec::shell("echo started; sleep 300"), &ctx)
            .await
    });
    rx.recv().await.expect("first command running");
    let err = commands(&f)
        .execute_command(CommandSpec::argv(["true"]), &ExecContext::new())
        .await
        .unwrap_err();
    assert!(matches!(err, ExecutionError::LimitExceeded { .. }), "{err}");
    token.cancel();
    let _ = first.await.unwrap().unwrap();
    // Slot released: now it works.
    assert!(
        commands(&f)
            .execute_command(CommandSpec::argv(["true"]), &ExecContext::new())
            .await
            .unwrap()
            .success()
    );
}

#[tokio::test]
async fn audit_records_commands_denials_and_actor() {
    let f = fixture();
    let ctx = ExecContext::new().with_actor(Actor::labelled("shell-tool"));
    commands(&f)
        .execute_command(CommandSpec::argv(["true"]), &ctx)
        .await
        .unwrap();
    let _ = commands(&f)
        .execute_command(CommandSpec::argv(["true"]).cwd("/"), &ctx)
        .await
        .unwrap_err();
    let recs = f.audit.records();
    assert_eq!(recs.len(), 2);
    assert_eq!(recs[0].actor.label, "shell-tool");
    assert_eq!(recs[0].outcome, AuditOutcome::Success);
    assert!(matches!(recs[1].outcome, AuditOutcome::Denied { .. }));
    assert_eq!(recs[0].executor_id, *f.executor.id());
}

#[tokio::test]
async fn audit_target_is_redacted() {
    let f = fixture();
    // Authorization-style secrets in the command line are scrubbed by the
    // shared redactor. The value is assembled so no key-shaped literal
    // exists in source.
    let secret = concat!("hunter2-", "very-secret-value");
    f.policy.redactor().register_secret(secret);
    commands(&f)
        .execute_command(CommandSpec::argv(["echo", secret]), &ExecContext::new())
        .await
        .unwrap();
    let json = serde_json::to_string(&f.audit.records()).unwrap();
    assert!(!json.contains(secret));
    assert!(json.contains("[REDACTED]"));
}

#[tokio::test]
async fn capability_flags_match_accessors_and_local_is_not_sandboxed() {
    let f = fixture();
    f.executor.check_consistency().unwrap();
    let caps = f.executor.capabilities();
    assert!(!caps.sandboxed);
    assert!(!caps.pty, "PTY is a distinct, unimplemented capability");
    assert!(caps.process_tree_kill);
    assert!(f.executor.snapshots().is_none());
    assert!(matches!(
        f.executor.kind(),
        craft_execution::ExecutorKind::Local
    ));
}
