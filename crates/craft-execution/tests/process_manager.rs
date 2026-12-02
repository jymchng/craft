//! ProcessManager lifecycle, output, shutdown and reconciliation.
#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(unix)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{fixture, fixture_with, process_alive};
use craft_domain::entities::ProcessRecord;
use craft_domain::ids::{ProcessId, RuntimeId, SessionId};
use craft_domain::state::ProcessStatus;
use craft_execution::{
    ChannelProcessEventSink, ExecutionError, ManagerConfig, OnShutdown, ProcessEvent,
    ProcessLiveness, ProcessManager, ProcessSpec, Signal, StartRequest, StreamKind, read_log,
};
use tokio::sync::{broadcast, mpsc};

struct Harness {
    fixture: common::Fixture,
    manager: ProcessManager,
    events: mpsc::Receiver<ProcessEvent>,
    sink: ChannelProcessEventSink,
}

fn harness_with(config: impl FnOnce(&mut ManagerConfig)) -> Harness {
    let fixture = fixture();
    let mut cfg = ManagerConfig::for_policy(&fixture.policy);
    cfg.flush_idle = Duration::from_millis(20);
    cfg.drain_grace = Duration::from_millis(300);
    config(&mut cfg);
    let (sink, events) = ChannelProcessEventSink::new(4096);
    let manager =
        ProcessManager::new(fixture.executor.clone(), Arc::new(sink.clone()), cfg).unwrap();
    Harness {
        fixture,
        manager,
        events,
        sink,
    }
}

fn harness() -> Harness {
    harness_with(|_| {})
}

fn request(script: &str) -> StartRequest {
    StartRequest::new(
        RuntimeId::new(),
        SessionId::new(),
        ProcessSpec::shell(script),
    )
}

impl Harness {
    /// Receive events until one matches.
    async fn expect(&mut self, what: &str, pred: impl Fn(&ProcessEvent) -> bool) -> ProcessEvent {
        let fut = async {
            loop {
                let ev = self.events.recv().await.expect("event channel closed");
                if pred(&ev) {
                    return ev;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(20), fut)
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
    }

    async fn expect_output(&mut self, needle: &str) {
        let needle = needle.to_owned();
        self.expect(
            "output",
            |e| matches!(e, ProcessEvent::Output { text, .. } if text.contains(&needle)),
        )
        .await;
    }
}

#[tokio::test]
async fn start_streams_output_and_reports_exit() {
    let mut h = harness();
    let record = h
        .manager
        .start(request("echo out; echo err >&2; exit 3"))
        .await
        .unwrap();
    assert_eq!(record.status, ProcessStatus::Running);
    assert!(record.pid.is_some() && record.started_at.is_some());
    assert_eq!(
        record.executor_id,
        Some(*craft_execution::Executor::id(&*h.fixture.executor))
    );

    let done = h.manager.wait(record.id).await.unwrap();
    assert_eq!(done.status, ProcessStatus::Exited);
    assert_eq!(done.exit_code, Some(3));
    assert!(done.ended_at.is_some());

    let logs = h.manager.logs_since(record.id, 0, 1024).unwrap();
    let text = logs.text();
    assert!(text.contains("out\n") && text.contains("err\n"), "{text:?}");

    // Event order: Started, Output..., Exited. All offsets are contiguous.
    let mut kinds = Vec::new();
    let mut next_offset = 0;
    while let Ok(ev) = h.events.try_recv() {
        match ev {
            ProcessEvent::Started { .. } => kinds.push("started"),
            ProcessEvent::Output { offset, text, .. } => {
                assert_eq!(offset, next_offset);
                next_offset += text.len() as u64;
                kinds.push("output");
            }
            ProcessEvent::Exited { record } => {
                assert_eq!(record.exit_code, Some(3));
                kinds.push("exited");
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(kinds.first(), Some(&"started"));
    assert_eq!(kinds.last(), Some(&"exited"));
    assert!(kinds.contains(&"output"));
    assert_eq!(h.sink.dropped_lifecycle(), 0);
}

#[tokio::test]
async fn command_line_secrets_and_output_secrets_are_redacted() {
    let mut h = harness();
    let secret = concat!("hunter2-", "process-secret-value");
    h.fixture.policy.redactor().register_secret(secret);
    let rec = h
        .manager
        .start(StartRequest::new(
            RuntimeId::new(),
            SessionId::new(),
            ProcessSpec::argv(["echo", secret]),
        ))
        .await
        .unwrap();
    assert!(
        !rec.arguments.iter().any(|a| a.contains(secret)),
        "{:?}",
        rec.arguments
    );
    h.manager.wait(rec.id).await.unwrap();
    let logs = h.manager.logs_since(rec.id, 0, 4096).unwrap().text();
    assert!(!logs.contains(secret));
    assert!(logs.contains("[REDACTED]"));
    while let Ok(ev) = h.events.try_recv() {
        assert!(!serde_json::to_string(&ev).unwrap().contains(secret));
    }
}

#[tokio::test]
async fn stop_terminates_the_whole_tree() {
    let mut h = harness();
    let rec = h
        .manager
        .start(request("sleep 300 & echo child=$!; wait"))
        .await
        .unwrap();
    h.expect_output("child=").await;
    let text = h.manager.logs_since(rec.id, 0, 1024).unwrap().text();
    let child: u32 = text.trim().strip_prefix("child=").unwrap().parse().unwrap();
    assert!(process_alive(child));

    let stopped = h
        .manager
        .stop(rec.id, Some(Duration::from_secs(2)))
        .await
        .unwrap();
    assert_eq!(stopped.status, ProcessStatus::Terminated);
    assert_eq!(stopped.signal, Some(15));
    common::assert_dies(child, "grandchild").await;
    common::assert_dies(rec.pid.unwrap(), "leader").await;
    h.expect("terminated event", |e| {
        matches!(e, ProcessEvent::Terminated { .. })
    })
    .await;
    // Stopping again is a no-op returning the final record.
    let again = h.manager.stop(rec.id, None).await.unwrap();
    assert_eq!(again.status, ProcessStatus::Terminated);
}

#[tokio::test]
async fn stop_escalates_to_kill_after_grace() {
    let mut h = harness();
    let rec = h
        .manager
        .start(request(
            "trap '' TERM; echo ready; while :; do sleep 1; done",
        ))
        .await
        .unwrap();
    h.expect_output("ready").await;
    let stopped = h
        .manager
        .stop(rec.id, Some(Duration::from_millis(200)))
        .await
        .unwrap();
    assert_eq!(stopped.status, ProcessStatus::Terminated);
    assert_eq!(stopped.signal, Some(9));
}

#[tokio::test]
async fn signal_is_delivered_without_stopping() {
    let mut h = harness();
    let rec = h
        .manager
        .start(request(
            "trap 'echo got-usr1' USR1; echo ready; while :; do sleep 0.1; done",
        ))
        .await
        .unwrap();
    h.expect_output("ready").await;
    h.manager.signal(rec.id, Signal::User1).await.unwrap();
    h.expect_output("got-usr1").await;
    assert_eq!(
        h.manager.inspect(rec.id).unwrap().status,
        ProcessStatus::Running
    );
    h.manager
        .stop(rec.id, Some(Duration::from_secs(1)))
        .await
        .unwrap();
    // Cannot signal a finished process.
    let err = h.manager.signal(rec.id, Signal::User1).await.unwrap_err();
    assert!(matches!(err, ExecutionError::InvalidState(_)), "{err}");
}

#[tokio::test]
async fn restart_creates_a_new_record() {
    let mut h = harness();
    let first = h
        .manager
        .start(request("echo run; exec sleep 300"))
        .await
        .unwrap();
    h.expect_output("run").await;
    let second = h.manager.restart(first.id).await.unwrap();
    assert_ne!(first.id, second.id);
    assert_ne!(first.pid, second.pid);
    assert_eq!(
        h.manager.inspect(first.id).unwrap().status,
        ProcessStatus::Terminated
    );
    assert_eq!(
        h.manager.inspect(second.id).unwrap().status,
        ProcessStatus::Running
    );
    assert_eq!(h.manager.list().len(), 2);
    h.manager
        .stop(second.id, Some(Duration::from_secs(1)))
        .await
        .unwrap();
}

#[tokio::test]
async fn external_kill_is_reported_as_terminated_with_signal() {
    let mut h = harness();
    let rec = h
        .manager
        .start(request("echo up; kill -KILL $$"))
        .await
        .unwrap();
    let done = h.manager.wait(rec.id).await.unwrap();
    assert_eq!(done.status, ProcessStatus::Terminated);
    assert_eq!(done.signal, Some(9));
    let _ = h.events.try_recv();
}

#[tokio::test]
async fn spawn_failure_yields_failed_record_and_event() {
    let mut h = harness();
    let err = h
        .manager
        .start(StartRequest::new(
            RuntimeId::new(),
            SessionId::new(),
            ProcessSpec::argv(["definitely-not-a-program-xyz"]),
        ))
        .await
        .unwrap_err();
    assert!(matches!(err, ExecutionError::Spawn { .. }));
    let ev = h
        .expect("failed", |e| matches!(e, ProcessEvent::Failed { .. }))
        .await;
    let ProcessEvent::Failed { record, .. } = ev else {
        unreachable!()
    };
    assert_eq!(record.status, ProcessStatus::Failed);
    assert!(record.error.is_some());
    assert_eq!(
        h.manager.inspect(record.id).unwrap().status,
        ProcessStatus::Failed
    );
    // A cwd outside the roots is rejected by policy before any spawn.
    let err = h
        .manager
        .start(StartRequest::new(
            RuntimeId::new(),
            SessionId::new(),
            ProcessSpec::argv(["true"]).cwd("/"),
        ))
        .await
        .unwrap_err();
    assert!(err.is_denied());
}

#[tokio::test]
async fn ring_buffer_is_bounded_and_missed_bytes_reported() {
    let mut h = harness_with(|c| c.log_capacity_bytes = 200);
    let rec = h
        .manager
        .start(request(
            "i=0; while [ $i -lt 100 ]; do echo line-$i; i=$((i+1)); done",
        ))
        .await
        .unwrap();
    h.manager.wait(rec.id).await.unwrap();
    let all = h.manager.logs_since(rec.id, 0, 10_000).unwrap();
    let retained: usize = all.chunks.iter().map(|c| c.text.len()).sum();
    assert!(retained <= 200, "retained {retained}");
    assert!(all.missed_bytes > 0);
    assert!(all.text().contains("line-99"));
    assert!(!all.text().contains("line-0\n"));
    // Resume from where we left off: nothing new.
    let next = h.manager.logs_since(rec.id, all.next_offset, 100).unwrap();
    assert!(next.chunks.is_empty());
    assert_eq!(next.missed_bytes, 0);
    // Tail returns the last bytes.
    let tail = h.manager.logs_tail(rec.id, 8).unwrap().text();
    assert_eq!(tail, "line-99\n");
    let _ = h.events.try_recv();
}

#[tokio::test]
async fn broadcast_lag_is_reported_to_slow_subscribers_and_recoverable() {
    let mut h = harness_with(|c| c.broadcast_capacity = 1);
    let rec = h
        .manager
        .start(request(
            "sleep 0.3; for i in 1 2 3 4 5 6; do echo n$i; sleep 0.05; done",
        ))
        .await
        .unwrap();
    // Subscribe, then do not read while the process produces separate chunks.
    let mut rx = h.manager.subscribe(rec.id).unwrap();
    h.manager.wait(rec.id).await.unwrap();
    match rx.recv().await {
        Err(broadcast::error::RecvError::Lagged(n)) => assert!(n >= 1),
        other => panic!("expected lag, got {other:?}"),
    }
    // Resynchronise from the ring buffer: everything is there.
    let text = h.manager.logs_since(rec.id, 0, 4096).unwrap().text();
    for i in 1..=6 {
        assert!(text.contains(&format!("n{i}\n")), "{text:?}");
    }
    let _ = h.events.try_recv();
}

#[tokio::test]
async fn live_subscribers_receive_ordered_chunks() {
    let h = harness();
    let rec = h
        .manager
        .start(request("sleep 0.2; echo a; sleep 0.1; echo b"))
        .await
        .unwrap();
    let mut rx = h.manager.subscribe(rec.id).unwrap();
    let mut got = String::new();
    while !got.contains('b') {
        let chunk = rx.recv().await.unwrap();
        got.push_str(&chunk.text);
    }
    assert_eq!(got, "a\nb\n");
}

#[tokio::test]
async fn dropping_subscribers_never_affects_the_process() {
    let h = harness();
    let rec = h.manager.start(request("exec sleep 300")).await.unwrap();
    let rx = h.manager.subscribe(rec.id).unwrap();
    drop(rx);
    // Processes have no reference to any client: they run until explicitly
    // stopped.
    assert_eq!(
        h.manager.inspect(rec.id).unwrap().status,
        ProcessStatus::Running
    );
    assert!(process_alive(rec.pid.unwrap()));
    h.manager
        .stop(rec.id, Some(Duration::from_secs(1)))
        .await
        .unwrap();
}

#[tokio::test]
async fn partial_lines_are_flushed_when_idle() {
    let mut h = harness();
    let rec = h
        .manager
        .start(request("printf 'prompt> '; exec sleep 300"))
        .await
        .unwrap();
    h.expect_output("prompt>").await;
    h.manager
        .stop(rec.id, Some(Duration::from_secs(1)))
        .await
        .unwrap();
}

#[tokio::test]
async fn live_process_limit_is_enforced() {
    let h = harness_with(|c| c.max_live_processes = 1);
    let first = h.manager.start(request("exec sleep 300")).await.unwrap();
    let err = h
        .manager
        .start(request("exec sleep 300"))
        .await
        .unwrap_err();
    assert!(matches!(err, ExecutionError::LimitExceeded { .. }), "{err}");
    h.manager
        .stop(first.id, Some(Duration::from_secs(1)))
        .await
        .unwrap();
    let second = h.manager.start(request("true")).await.unwrap();
    h.manager.wait(second.id).await.unwrap();
}

#[tokio::test]
async fn finished_records_are_evicted_beyond_retention() {
    let h = harness_with(|c| c.max_finished_retained = 2);
    for _ in 0..5 {
        let r = h.manager.start(request("true")).await.unwrap();
        h.manager.wait(r.id).await.unwrap();
    }
    assert!(h.manager.list().len() <= 3);
}

#[tokio::test]
async fn spill_file_receives_output() {
    let spill = tempfile::tempdir().unwrap();
    let dir = spill.path().to_path_buf();
    let h = harness_with(move |c| c.spill_dir = Some(dir));
    let rec = h.manager.start(request("echo spilled")).await.unwrap();
    h.manager.wait(rec.id).await.unwrap();
    let path = h.manager.spill_path(rec.id).unwrap().unwrap();
    assert_eq!(path, spill.path().join(rec.id.to_string()));
    assert!(path.is_dir());
    let read = read_log(spill.path(), rec.id, 0, 1024, None)
        .unwrap()
        .unwrap();
    assert_eq!(read.slice.text(), "spilled\n");
}

#[tokio::test]
async fn durable_log_outlives_the_manager_with_streams_in_offset_order() {
    let spill = tempfile::tempdir().unwrap();
    let dir = spill.path().to_path_buf();
    let h = harness_with(move |c| c.spill_dir = Some(dir));
    assert_eq!(h.manager.log_dir(), Some(spill.path()));
    let script = "for i in 1 2 3 4 5; do printf 'out-%s\\n' $i; printf 'err-%s\\n' $i >&2; done";
    let rec = h.manager.start(request(script)).await.unwrap();
    h.manager.wait(rec.id).await.unwrap();

    // While known, the manager reads the durable log.
    let live = h.manager.read_logs(rec.id, 0, 1 << 20, None).await.unwrap();
    assert_eq!(live.end_offset, live.slice.next_offset);
    assert!(!live.has_more());
    let in_memory = h.manager.logs_since(rec.id, 0, 1 << 20).unwrap();
    assert_eq!(live.slice, in_memory, "file and ring agree");

    h.manager.forget(rec.id).unwrap();
    assert!(h.manager.inspect(rec.id).is_err());

    // Forgotten: still readable through the manager, with stream filters.
    let stdout = h
        .manager
        .read_logs(rec.id, 0, 1 << 20, Some(StreamKind::Stdout))
        .await
        .unwrap();
    assert_eq!(stdout.slice.text(), "out-1\nout-2\nout-3\nout-4\nout-5\n");
    assert!(
        stdout
            .slice
            .chunks
            .iter()
            .all(|c| c.stream == StreamKind::Stdout)
    );
    assert_eq!(stdout.slice.next_offset, stdout.end_offset);
    let stderr = h
        .manager
        .read_logs(rec.id, 0, 1 << 20, Some(StreamKind::Stderr))
        .await
        .unwrap();
    assert_eq!(stderr.slice.text(), "err-1\nerr-2\nerr-3\nerr-4\nerr-5\n");

    // After the manager is gone, only the files remain: page through them.
    drop(h);
    let mut offset = 0;
    let mut chunks = Vec::new();
    loop {
        let read = read_log(spill.path(), rec.id, offset, 7, None)
            .unwrap()
            .unwrap();
        assert!(read.slice.next_offset > offset);
        chunks.extend(read.slice.chunks.iter().cloned());
        offset = read.slice.next_offset;
        if !read.has_more() {
            break;
        }
    }
    let text: String = chunks.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(text.len(), 60);
    let mut by_stream = std::collections::HashMap::<StreamKind, String>::new();
    for c in &chunks {
        by_stream.entry(c.stream).or_default().push_str(&c.text);
    }
    assert_eq!(
        by_stream[&StreamKind::Stdout],
        "out-1\nout-2\nout-3\nout-4\nout-5\n"
    );
    assert_eq!(
        by_stream[&StreamKind::Stderr],
        "err-1\nerr-2\nerr-3\nerr-4\nerr-5\n"
    );
    // Offsets are contiguous: written in offset order across both pumps.
    let mut expected_offset = 0;
    for c in &chunks {
        assert_eq!(c.offset, expected_offset);
        expected_offset = c.end();
    }
}

#[tokio::test]
async fn read_logs_without_spilling_uses_the_ring_and_unknown_ids_fail() {
    let h = harness();
    assert!(h.manager.log_dir().is_none());
    let rec = h
        .manager
        .start(request("printf 'a\\n'; printf 'b\\n' >&2"))
        .await
        .unwrap();
    h.manager.wait(rec.id).await.unwrap();
    let read = h
        .manager
        .read_logs(rec.id, 0, 1 << 20, Some(StreamKind::Stderr))
        .await
        .unwrap();
    assert_eq!(read.slice.text(), "b\n");
    assert_eq!(read.end_offset, 4);
    assert_eq!(read.slice.next_offset, 4);
    h.manager.forget(rec.id).unwrap();
    assert!(matches!(
        h.manager.read_logs(rec.id, 0, 10, None).await,
        Err(ExecutionError::ProcessNotFound(_))
    ));

    // With spilling configured, an id without a directory is unknown too.
    let spill = tempfile::tempdir().unwrap();
    let dir = spill.path().to_path_buf();
    let h = harness_with(move |c| c.spill_dir = Some(dir));
    assert!(matches!(
        h.manager.read_logs(ProcessId::new(), 0, 10, None).await,
        Err(ExecutionError::ProcessNotFound(_))
    ));
}

#[tokio::test]
async fn shutdown_terminates_by_policy_within_the_deadline() {
    let mut h = harness();
    let stubborn = h
        .manager
        .start(
            request("trap '' TERM; echo stubborn-up; while :; do sleep 1; done")
                .stop_grace(Duration::from_secs(60)),
        )
        .await
        .unwrap();
    let polite = h
        .manager
        .start(request("echo polite-up; exec sleep 300"))
        .await
        .unwrap();
    h.expect_output("stubborn-up").await;
    h.expect_output("polite-up").await;

    let started = std::time::Instant::now();
    let report = h.manager.shutdown(Duration::from_secs(1)).await;
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(report.terminated.len(), 2, "{report:?}");
    assert!(report.detached.is_empty() && report.unfinished.is_empty());
    for r in [&stubborn, &polite] {
        assert_eq!(
            h.manager.inspect(r.id).unwrap().status,
            ProcessStatus::Terminated
        );
        common::assert_dies(r.pid.unwrap(), "shutdown victim").await;
    }
    // New work is refused after shutdown.
    let err = h.manager.start(request("true")).await.unwrap_err();
    assert!(matches!(err, ExecutionError::InvalidState(_)));
}

#[tokio::test]
async fn shutdown_detach_policy_leaves_the_process_running() {
    let mut h = harness();
    let rec = h
        .manager
        .start(request("echo up; exec sleep 300").on_shutdown(OnShutdown::Detach))
        .await
        .unwrap();
    h.expect_output("up").await;
    let report = h.manager.shutdown(Duration::from_secs(2)).await;
    assert_eq!(report.detached, vec![rec.id]);
    assert!(report.terminated.is_empty());
    let pid = rec.pid.unwrap();
    assert!(process_alive(pid), "detached process must survive");
    // Recorded state is honest: still `Running` (unsupervised); stopping it
    // through the manager is refused.
    assert_eq!(
        h.manager.inspect(rec.id).unwrap().status,
        ProcessStatus::Running
    );
    assert!(matches!(
        h.manager.stop(rec.id, None).await,
        Err(ExecutionError::InvalidState(_))
    ));
    // Test cleanup: kill the detached process group.
    std::process::Command::new("kill")
        .args(["-s", "KILL", "--", &format!("-{pid}")])
        .status()
        .unwrap();
}

#[tokio::test]
async fn dropping_the_manager_applies_the_shutdown_policy() {
    let h = harness();
    let rec = h.manager.start(request("exec sleep 300")).await.unwrap();
    let pid = rec.pid.unwrap();
    drop(h.manager);
    for _ in 0..200 {
        if !process_alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("process survived manager drop with Terminate policy");
}

fn live_record(
    pid: Option<u32>,
    started_at: Option<chrono::DateTime<chrono::Utc>>,
) -> ProcessRecord {
    let now = chrono::Utc::now();
    let mut r = ProcessRecord::new(
        RuntimeId::new(),
        SessionId::new(),
        "sleep",
        vec!["300".into()],
        "/w",
        None,
        now,
    )
    .unwrap();
    if let Some(pid) = pid {
        r.mark_running(pid, started_at.unwrap_or(now)).unwrap();
    }
    r
}

#[tokio::test]
async fn reconcile_marks_unsupervised_live_records_lost() {
    let mut h = harness();
    // A real orphan: spawned outside the manager.
    let mut orphan = std::process::Command::new("sleep")
        .arg("300")
        .spawn()
        .unwrap();
    let orphan_pid = orphan.id();
    let start = craft_execution::sys::process_start_time(orphan_pid);

    let gone = live_record(Some(4_000_000_000), None);
    let alive = live_record(Some(orphan_pid), start);
    let reused = live_record(
        Some(orphan_pid),
        start.map(|t| t - chrono::Duration::hours(3)),
    );
    let never_started = live_record(None, None);
    let mut finished = live_record(Some(4_000_000_001), None);
    finished.mark_exited(0, chrono::Utc::now()).unwrap();
    let mut already_lost = live_record(Some(4_000_000_002), None);
    already_lost.mark_lost().unwrap();

    let known = vec![
        gone.clone(),
        alive.clone(),
        reused.clone(),
        never_started.clone(),
        finished.clone(),
        already_lost.clone(),
    ];
    let out = h.manager.reconcile(&known).await;
    // The finished record is skipped.
    assert_eq!(out.len(), 5);
    let by_id = |id| out.iter().find(|r| r.record.id == id).unwrap();

    let r = by_id(gone.id);
    assert_eq!(r.record.status, ProcessStatus::Lost);
    assert_eq!(r.liveness, ProcessLiveness::Gone);
    assert!(r.changed && !r.orphan_possibly_alive);

    let r = by_id(alive.id);
    assert_eq!(r.record.status, ProcessStatus::Lost);
    assert!(r.orphan_possibly_alive, "{:?}", r.liveness);
    if start.is_some() {
        assert_eq!(r.liveness, ProcessLiveness::Alive);
        let r = by_id(reused.id);
        assert_eq!(r.liveness, ProcessLiveness::PidReused);
        assert!(!r.orphan_possibly_alive);
        assert_eq!(r.record.status, ProcessStatus::Lost);
    }

    let r = by_id(never_started.id);
    assert_eq!(r.record.status, ProcessStatus::Failed);

    let r = by_id(already_lost.id);
    assert!(!r.changed);
    assert_eq!(r.record.status, ProcessStatus::Lost);

    // Nothing was signalled: the orphan still runs.
    assert!(process_alive(orphan_pid));
    orphan.kill().unwrap();
    orphan.wait().unwrap();

    // Each changed record produced a Failed event.
    let mut failed = 0;
    while let Ok(ev) = h.events.try_recv() {
        if matches!(ev, ProcessEvent::Failed { .. }) {
            failed += 1;
        }
    }
    assert_eq!(failed, out.iter().filter(|r| r.changed).count());
}

#[tokio::test]
async fn reconcile_ignores_records_the_manager_is_supervising() {
    let h = harness();
    let rec = h.manager.start(request("exec sleep 300")).await.unwrap();
    let out = h.manager.reconcile(std::slice::from_ref(&rec)).await;
    assert!(out.is_empty());
    assert_eq!(
        h.manager.inspect(rec.id).unwrap().status,
        ProcessStatus::Running
    );
    h.manager
        .stop(rec.id, Some(Duration::from_secs(1)))
        .await
        .unwrap();
}

#[tokio::test]
async fn manager_requires_a_process_capable_executor() {
    let f = fixture();
    #[derive(Debug)]
    struct NoProcesses(craft_domain::ids::ExecutorId);
    impl craft_execution::Executor for NoProcesses {
        fn id(&self) -> &craft_domain::ids::ExecutorId {
            &self.0
        }
        fn kind(&self) -> craft_execution::ExecutorKind {
            craft_execution::ExecutorKind::Custom
        }
        fn capabilities(&self) -> craft_execution::ExecutorCapabilities {
            craft_execution::ExecutorCapabilities::default()
        }
    }
    let err = ProcessManager::new(
        Arc::new(NoProcesses(craft_domain::ids::ExecutorId::new())),
        Arc::new(craft_execution::NullProcessEventSink),
        ManagerConfig::for_policy(&f.policy),
    )
    .unwrap_err();
    assert!(err.is_unsupported());
}

#[tokio::test]
async fn unknown_process_ids_are_reported() {
    let h = harness();
    let id = craft_domain::ids::ProcessId::new();
    assert!(matches!(
        h.manager.inspect(id),
        Err(ExecutionError::ProcessNotFound(_))
    ));
    assert!(matches!(
        h.manager.stop(id, None).await,
        Err(ExecutionError::ProcessNotFound(_))
    ));
    assert!(matches!(
        h.manager.logs_tail(id, 10),
        Err(ExecutionError::ProcessNotFound(_))
    ));
    assert!(matches!(
        h.manager.subscribe(id),
        Err(ExecutionError::ProcessNotFound(_))
    ));
}

#[tokio::test]
async fn concurrent_starts_and_stops_are_safe() {
    let h = Arc::new(harness_with(|c| c.max_live_processes = 64));
    let mut tasks = Vec::new();
    for _ in 0..12 {
        let h = h.clone();
        tasks.push(tokio::spawn(async move {
            let r = h.manager.start(request("exec sleep 300")).await.unwrap();
            h.manager
                .stop(r.id, Some(Duration::from_secs(1)))
                .await
                .unwrap()
        }));
    }
    for t in tasks {
        assert_eq!(t.await.unwrap().status, ProcessStatus::Terminated);
    }
    let _ = fixture_with(|b| b);
}
