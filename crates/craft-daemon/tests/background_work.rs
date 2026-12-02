//! `BackgroundWork` over a real `ProcessManager` and the in-memory store:
//! session isolation of reads and stops, limits, the monitor notice rate,
//! atomic settlement of an end with its notice, and idempotent recovery.
//! (End-to-end flows through the SDK live in `e2e_background.rs`.)

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(unix)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use craft_application::memory::MemoryBackgroundStore;
use craft_application::ports::{
    BackgroundStore, BackgroundTask, BackgroundTaskKind, BackgroundTaskStatus, EventFilter,
    NoticeKind,
};
use craft_application::services::ErrorKind;
use craft_application::services::testing::Harness;
use craft_config::BackgroundWorkConfig;
use craft_daemon::background::BackgroundWork;
use craft_domain::events::EventPayload;
use craft_domain::ids::{ProcessId, RuntimeId, SessionId, ToolExecutionId};
use craft_execution::{
    ExecutionPolicy, HostEnv, LocalExecutor, ManagerConfig, NullProcessEventSink, ProcessManager,
    ProcessSpec, StartRequest,
};
use craft_tools::{AdoptShell, ReadOutput, StartMonitor};

struct Fx {
    h: Harness,
    store: Arc<MemoryBackgroundStore>,
    manager: Arc<ProcessManager>,
    bg: BackgroundWork,
    _dir: tempfile::TempDir,
}

async fn fx(config: impl FnOnce(&mut BackgroundWorkConfig)) -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("ws");
    std::fs::create_dir_all(&root).unwrap();
    let mut env = BTreeMap::new();
    env.insert(
        "PATH".to_owned(),
        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned()),
    );
    let policy = Arc::new(
        ExecutionPolicy::builder([root])
            .host_env(HostEnv::Fixed(env))
            .build()
            .unwrap(),
    );
    let mut mc = ManagerConfig::for_policy(&policy);
    mc.flush_idle = Duration::from_millis(20);
    mc.spill_dir = Some(dir.path().join("process-logs"));
    let manager = Arc::new(
        ProcessManager::new(
            Arc::new(LocalExecutor::new(Arc::clone(&policy))),
            Arc::new(NullProcessEventSink),
            mc,
        )
        .unwrap(),
    );
    let mut c = BackgroundWorkConfig::default();
    config(&mut c);
    let h = Harness::new().await;
    let store = Arc::new(MemoryBackgroundStore::new());
    let bg = BackgroundWork::new(
        Arc::clone(&h.ctx),
        Arc::clone(&store) as Arc<dyn BackgroundStore>,
        Arc::clone(&manager),
        Arc::new(craft_observability::Redactor::new().unwrap()),
        c,
    );
    Fx {
        h,
        store,
        manager,
        bg,
        _dir: dir,
    }
}

impl Fx {
    /// Start `script` for `session` and adopt it as a background shell.
    async fn shell(&self, session: SessionId, script: &str) -> BackgroundTask {
        let record = self
            .manager
            .start(StartRequest::new(
                RuntimeId::new(),
                session,
                ProcessSpec::shell(script),
            ))
            .await
            .unwrap();
        self.bg
            .adopt_shell(AdoptShell {
                session_id: session,
                runtime_id: record.runtime_id,
                tool_execution_id: ToolExecutionId::new(),
                process_id: record.id,
                description: "job".to_owned(),
                command: script.to_owned(),
                promoted: false,
            })
            .await
            .unwrap()
    }

    async fn ended(&self, process: &ProcessId) -> BackgroundTask {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let t = self.store.get_task(process).await.unwrap();
                if !t.status.is_live() {
                    return t;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the task ends")
    }

    async fn payloads(&self, session: &SessionId) -> Vec<EventPayload> {
        self.h
            .ctx
            .ports
            .events
            .read_range(session, None, None, 1000, &EventFilter::default())
            .await
            .unwrap()
            .into_iter()
            .map(|e| e.envelope.payload)
            .collect()
    }
}

fn read(session: SessionId, process: ProcessId, offset: u64, max: usize) -> ReadOutput {
    ReadOutput {
        session_id: session,
        process_id: process,
        offset: Some(offset),
        tail_bytes: 0,
        max_bytes: max,
        stream: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_session_can_neither_read_nor_stop_a_process() {
    let f = fx(|_| {}).await;
    let a = f.h.seed_session("a").await.id;
    let b = f.h.seed_session("b").await.id;
    let task = f.shell(a, "echo one; echo two; sleep 30").await;

    // The other session gets `not_found`, exactly as for an unknown id.
    let denied = f.bg.read_output(read(b, task.process_id, 0, 100)).await;
    assert_eq!(denied.unwrap_err().kind(), ErrorKind::NotFound);
    let unknown = f.bg.read_output(read(a, ProcessId::new(), 0, 100)).await;
    assert_eq!(unknown.unwrap_err().kind(), ErrorKind::NotFound);
    let denied = f.bg.stop(&b, &task.process_id).await;
    assert_eq!(denied.unwrap_err().kind(), ErrorKind::NotFound);
    assert!(
        f.store
            .get_task(&task.process_id)
            .await
            .unwrap()
            .status
            .is_live()
    );

    // The owner pages the durable log by offset.
    let mut text = String::new();
    let mut offset = 0;
    tokio::time::timeout(Duration::from_secs(10), async {
        while text != "one\ntwo\n" {
            let page =
                f.bg.read_output(read(a, task.process_id, offset, 3))
                    .await
                    .unwrap();
            assert!(page.live);
            assert!(page.text.len() <= 3, "{page:?}");
            text.push_str(&page.text);
            offset = page.next_offset;
            if page.text.is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    })
    .await
    .expect("output arrives");

    // The owner stops it: `stopped`, and no wake-up notice.
    let answer = f.bg.stop(&a, &task.process_id).await.unwrap();
    assert!(answer.contains("stopped"), "{answer}");
    let done = f.ended(&task.process_id).await;
    assert_eq!(done.status, BackgroundTaskStatus::Stopped);
    assert!(f.store.pending_notices(&a).await.unwrap().is_empty());
    // The log stays readable after the end.
    let page =
        f.bg.read_output(read(a, task.process_id, 0, 100))
            .await
            .unwrap();
    assert_eq!(page.text, "one\ntwo\n");
    assert!(!page.live);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_requested_through_process_stop_ends_the_task_as_stopped() {
    let f = fx(|_| {}).await;
    let a = f.h.seed_session("a").await.id;
    let task = f.shell(a, "sleep 30").await;
    // What `process.stop` does (ManagedProcessControl::stop).
    f.bg.note_stop_requested(&task.process_id).await;
    f.manager.stop(task.process_id, None).await.unwrap();
    let done = f.ended(&task.process_id).await;
    assert_eq!(done.status, BackgroundTaskStatus::Stopped);
    assert!(f.store.pending_notices(&a).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_shell_settles_with_exactly_one_exit_notice() {
    let f = fx(|c| c.notice_tail_lines = 2).await;
    let a = f.h.seed_session("a").await.id;
    let task = f.shell(a, "echo l1; echo l2; echo l3; exit 2").await;
    let done = f.ended(&task.process_id).await;
    assert_eq!(done.status, BackgroundTaskStatus::Exited);
    assert_eq!(done.exit_code, Some(2));
    let notices = f.store.pending_notices(&a).await.unwrap();
    assert_eq!(notices.len(), 1, "{notices:?}");
    let n = &notices[0];
    assert_eq!(n.id, format!("exit:{}", task.process_id));
    assert_eq!(n.kind, NoticeKind::Exit);
    assert!(n.text.contains("completed (exit code 2)"), "{}", n.text);
    assert!(n.text.contains("l3") && n.text.contains("l2"), "{}", n.text);
    assert!(!n.text.contains("l1"), "only the last 2 lines: {}", n.text);
    assert!(n.text.contains("process_output"), "{}", n.text);
    // The task's end message is the same text.
    assert_eq!(done.end_message.as_deref(), Some(n.text.as_str()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn limits_count_running_tasks_per_session_and_globally() {
    let f = fx(|c| {
        c.max_tasks_per_session = 1;
        c.max_tasks_global = 2;
    })
    .await;
    let a = f.h.seed_session("a").await.id;
    let b = f.h.seed_session("b").await.id;
    let c = f.h.seed_session("c").await.id;
    let first = f.shell(a, "sleep 30").await;
    let refused = f.bg.admit(&a).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::RateLimited);
    assert!(
        refused.message().contains("limit 1"),
        "{}",
        refused.message()
    );
    f.shell(b, "sleep 30").await;
    let refused = f.bg.admit(&c).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::RateLimited);
    assert!(
        refused.message().contains("limit 2"),
        "{}",
        refused.message()
    );
    // Ended tasks free their slot.
    f.bg.stop(&a, &first.process_id).await.unwrap();
    f.ended(&first.process_id).await;
    f.bg.admit(&a).await.unwrap();
    f.bg.admit(&c).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_notice_rate_holds_monitor_batches_and_merges_them() {
    let f = fx(|c| {
        c.max_notices_per_minute = 1;
        c.monitor_batch_window_ms = 50;
    })
    .await;
    let a = f.h.seed_session("a").await.id;
    let script = "echo a; sleep 0.6; echo b; sleep 0.6; echo c; sleep 0.3";
    let task =
        f.bg.start_monitor(StartMonitor {
            session_id: a,
            runtime_id: RuntimeId::new(),
            tool_execution_id: ToolExecutionId::new(),
            spec: ProcessSpec::shell(script),
            command: script.to_owned(),
            description: "ticks".to_owned(),
            timeout_ms: Some(20_000),
            filter: None,
            wake: true,
        })
        .await
        .unwrap();
    assert_eq!(task.kind, BackgroundTaskKind::Monitor);
    let done = f.ended(&task.process_id).await;
    assert_eq!(done.status, BackgroundTaskStatus::Exited);
    // One batch within the minute; the rest was held and delivered together
    // when the stream ended.
    let batches: Vec<String> = f
        .payloads(&a)
        .await
        .into_iter()
        .filter_map(|p| match p {
            EventPayload::MonitorOutput(o) => Some(o.text),
            _ => None,
        })
        .collect();
    assert_eq!(batches, vec!["a\n".to_owned(), "b\nc\n".to_owned()]);
    assert_eq!(done.events_delivered, 2);
    let ids: Vec<String> = f
        .store
        .pending_notices(&a)
        .await
        .unwrap()
        .into_iter()
        .map(|n| n.id)
        .collect();
    let p = task.process_id;
    assert_eq!(ids.len(), 3, "{ids:?}");
    for want in [
        format!("mon:{p}:1"),
        format!("mon:{p}:2"),
        format!("monend:{p}"),
    ] {
        assert!(ids.contains(&want), "{ids:?} lacks {want}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_monitor_filter_delivers_only_matching_lines_and_wake_false_records_no_notice() {
    let f = fx(|c| c.monitor_batch_window_ms = 50).await;
    let a = f.h.seed_session("a").await.id;
    let script = "echo keep 1; echo drop; echo keep 2";
    let task =
        f.bg.start_monitor(StartMonitor {
            session_id: a,
            runtime_id: RuntimeId::new(),
            tool_execution_id: ToolExecutionId::new(),
            spec: ProcessSpec::shell(script),
            command: script.to_owned(),
            description: "filtered".to_owned(),
            timeout_ms: None,
            filter: Some("^keep".to_owned()),
            wake: false,
        })
        .await
        .unwrap();
    f.ended(&task.process_id).await;
    let text: String = f
        .payloads(&a)
        .await
        .into_iter()
        .filter_map(|p| match p {
            EventPayload::MonitorOutput(o) => Some(o.text),
            _ => None,
        })
        .collect();
    assert_eq!(text, "keep 1\nkeep 2\n");
    assert!(f.store.pending_notices(&a).await.unwrap().is_empty());
    // An invalid filter is refused before anything starts.
    let bad =
        f.bg.start_monitor(StartMonitor {
            session_id: a,
            runtime_id: RuntimeId::new(),
            tool_execution_id: ToolExecutionId::new(),
            spec: ProcessSpec::shell("true"),
            command: "true".to_owned(),
            description: String::new(),
            timeout_ms: None,
            filter: Some("(".to_owned()),
            wake: true,
        })
        .await;
    assert_eq!(bad.unwrap_err().kind(), ErrorKind::Validation);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recovery_marks_running_tasks_lost_once_and_never_completed() {
    let f = fx(|_| {}).await;
    let a = f.h.seed_session("a").await.id;
    let shell = BackgroundTask {
        process_id: ProcessId::new(),
        session_id: a,
        kind: BackgroundTaskKind::Shell,
        description: "dev server".to_owned(),
        command: "npm run dev".to_owned(),
        tool_execution_id: Some(ToolExecutionId::new()),
        promoted: false,
        status: BackgroundTaskStatus::Running,
        exit_code: None,
        wake: true,
        timeout_ms: None,
        deadline_at: None,
        filter: None,
        events_delivered: 0,
        created_at: f.h.ctx.now(),
        ended_at: None,
        end_message: None,
    };
    f.store.create_task(shell.clone()).await.unwrap();
    let mut monitor = shell.clone();
    monitor.process_id = ProcessId::new();
    monitor.tool_execution_id = Some(ToolExecutionId::new());
    monitor.kind = BackgroundTaskKind::Monitor;
    monitor.timeout_ms = Some(60_000);
    f.store.create_task(monitor.clone()).await.unwrap();

    assert_eq!(f.bg.recover().await.unwrap(), 2);
    // A second pass (a restart right after) changes nothing.
    assert_eq!(f.bg.recover().await.unwrap(), 0);

    for t in [&shell, &monitor] {
        let got = f.store.get_task(&t.process_id).await.unwrap();
        assert_eq!(got.status, BackgroundTaskStatus::Lost);
        assert!(got.exit_code.is_none());
    }
    let notices = f.store.pending_notices(&a).await.unwrap();
    assert_eq!(notices.len(), 2, "{notices:?}");
    assert!(notices.iter().all(|n| n.kind == NoticeKind::Lost));
    assert!(notices.iter().all(|n| {
        n.text
            .contains("did not finish before the daemon restarted")
    }));
    let payloads = f.payloads(&a).await;
    let failed = payloads
        .iter()
        .filter(|p| matches!(p, EventPayload::ProcessFailed(x) if x.process_id == shell.process_id))
        .count();
    let ended = payloads
        .iter()
        .filter(
            |p| matches!(p, EventPayload::MonitorEnded(x) if x.process_id == monitor.process_id),
        )
        .count();
    assert_eq!((failed, ended), (1, 1), "one durable event each");
    assert!(
        !payloads
            .iter()
            .any(|p| matches!(p, EventPayload::ProcessExited(_))),
        "never reported as completed"
    );
}
