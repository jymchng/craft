//! Watcher tasks: one per live background task.
//!
//! * [`shell`] waits for the process to end and records the outcome and the
//!   exit notice.
//! * [`monitor`] polls the process's output, splits stdout into lines,
//!   filters them, batches bursts and records one `monitor.output` event (and
//!   notice) per batch, then the end (deadline, exit, stop).
//!
//! Both return without recording anything when the service is shutting down
//! (`Inner::cancel`): the task stays `running` and the next start marks it
//! lost, which is the honest answer for a process the shutdown terminated.

use std::sync::Arc;
use std::time::Duration;

use craft_application::ports::{
    BackgroundNotice, BackgroundTask, BackgroundTaskStatus, NoticeKind,
};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{MonitorEndReason, MonitorEndedPayload, MonitorOutputPayload};
use craft_domain::state::ProcessStatus;
use craft_execution::StreamKind;
use tokio::time::Instant;

use super::{Inner, compile_filter, notice};

/// Output poll interval of a monitor.
const POLL: Duration = Duration::from_millis(100);
/// Most bytes read per poll.
const READ_BYTES: usize = 256 * 1024;
/// Longest line delivered; longer lines are cut (the log keeps them whole).
const MAX_LINE_CHARS: usize = 2000;

/// How a watched process ended.
enum End {
    /// Shutting down: record nothing.
    Shutdown,
    /// The manager reported the final record.
    Record(Box<craft_domain::entities::ProcessRecord>),
    /// The manager no longer knows the process.
    Unknown,
}

async fn wait_end(inner: &Inner, task: &BackgroundTask) -> End {
    tokio::select! {
        biased;
        () = inner.cancel.cancelled() => End::Shutdown,
        r = inner.manager.wait(task.process_id) => match r {
            Ok(rec) if inner.cancel.is_cancelled() => { let _ = rec; End::Shutdown }
            Ok(rec) => End::Record(Box::new(rec)),
            Err(_) => End::Unknown,
        },
    }
}

/// Watch a background shell (module docs).
pub(super) async fn shell(inner: Arc<Inner>, task: BackgroundTask) {
    let record = match wait_end(&inner, &task).await {
        End::Shutdown => return,
        End::Record(r) => Some(*r),
        End::Unknown => None,
    };
    // A detached process (shutdown policy `detach`) is still live: leave it
    // for the next start's lost pass.
    if record.as_ref().is_some_and(|r| r.status.is_live()) {
        return;
    }
    let requested = inner.stopping().remove(&task.process_id);
    let mut next = task.clone();
    let (status, outcome) = match &record {
        _ if requested => (BackgroundTaskStatus::Stopped, None),
        Some(r) if r.status == ProcessStatus::Exited => (
            BackgroundTaskStatus::Exited,
            Some(format!(
                "completed (exit code {})",
                r.exit_code
                    .map_or_else(|| "unknown".to_owned(), |c| c.to_string())
            )),
        ),
        Some(r) if r.status == ProcessStatus::Terminated => (
            BackgroundTaskStatus::Failed,
            Some(match r.signal {
                Some(s) => format!("was killed by signal {s}"),
                None => "was terminated".to_owned(),
            }),
        ),
        Some(_) => (
            BackgroundTaskStatus::Failed,
            Some("failed to run".to_owned()),
        ),
        None => (
            BackgroundTaskStatus::Failed,
            Some("ended, but its exit status is unknown".to_owned()),
        ),
    };
    next.status = status;
    next.exit_code = record.as_ref().and_then(|r| r.exit_code);
    let text = match &outcome {
        Some(outcome) => {
            let tail = inner
                .tail(task.process_id, inner.config.notice_tail_lines as usize)
                .await;
            notice::shell_finished(&task, outcome, &tail)
        }
        None => notice::stopped(&task),
    };
    next.end_message = Some(text.clone());
    // Stops are the caller's own decision: no wake-up.
    let wake = (outcome.is_some() && task.wake).then(|| {
        BackgroundNotice::pending(
            format!("exit:{}", task.process_id),
            task.session_id,
            task.process_id,
            NoticeKind::Exit,
            text,
            inner.ctx.now(),
        )
    });
    // The end and its notice settle together (one store write).
    let _ = inner.finish_task(next, wake).await;
}

/// Line batching state of one monitor.
struct Batcher {
    max_lines: usize,
    window: Duration,
    max_delay: Duration,
    lines: Vec<String>,
    truncated: u32,
    first_at: Option<Instant>,
    last_at: Option<Instant>,
}

impl Batcher {
    fn push(&mut self, line: String, now: Instant) {
        if self.lines.len() < self.max_lines {
            let line: String = line.chars().take(MAX_LINE_CHARS).collect();
            self.lines.push(line);
        } else {
            self.truncated = self.truncated.saturating_add(1);
        }
        self.first_at.get_or_insert(now);
        self.last_at = Some(now);
    }

    fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.truncated == 0
    }

    /// A burst ends after `window` of quiet, or `max_delay` after it began.
    fn ready(&self, now: Instant) -> bool {
        match (self.first_at, self.last_at) {
            (Some(first), Some(last)) => {
                now.duration_since(last) >= self.window
                    || now.duration_since(first) >= self.max_delay
            }
            _ => false,
        }
    }

    fn take(&mut self) -> (Vec<String>, u32) {
        self.first_at = None;
        self.last_at = None;
        (
            std::mem::take(&mut self.lines),
            std::mem::take(&mut self.truncated),
        )
    }
}

/// Splits stdout into lines.
#[derive(Default)]
struct Lines {
    partial: String,
}

impl Lines {
    fn feed(&mut self, text: &str, out: &mut Vec<String>) {
        self.partial.push_str(text);
        while let Some(pos) = self.partial.find('\n') {
            let mut line: String = self.partial.drain(..=pos).collect();
            line.pop();
            if line.ends_with('\r') {
                line.pop();
            }
            out.push(line);
        }
    }

    fn finish(&mut self, out: &mut Vec<String>) {
        if !self.partial.is_empty() {
            out.push(std::mem::take(&mut self.partial));
        }
    }
}

/// Watch a monitor (module docs).
#[allow(clippy::too_many_lines)]
pub(super) async fn monitor(inner: Arc<Inner>, task: BackgroundTask) {
    let c = &inner.config;
    let filter = task.filter.as_deref().and_then(|f| compile_filter(f).ok());
    let window = Duration::from_millis(c.monitor_batch_window_ms.max(1));
    let mut batcher = Batcher {
        max_lines: c.monitor_max_lines_per_event.max(1) as usize,
        window,
        max_delay: (window * 4).max(Duration::from_secs(2)),
        lines: Vec::new(),
        truncated: 0,
        first_at: None,
        last_at: None,
    };
    let timeout = Duration::from_millis(task.timeout_ms.unwrap_or(c.monitor_default_timeout_ms));
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let wait = inner.manager.wait(task.process_id);
    tokio::pin!(wait);
    let mut ticker = tokio::time::interval(POLL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut offset = 0u64;
    let mut lines = Lines::default();
    let mut current = task.clone();
    let mut expired = false;

    let record = loop {
        tokio::select! {
            biased;
            () = inner.cancel.cancelled() => return,
            r = &mut wait => {
                if inner.cancel.is_cancelled() {
                    return;
                }
                break r.ok();
            }
            () = &mut deadline, if !expired => {
                expired = true;
                // Stopping ends `wait` above; the output read below drains.
                let _ = inner.manager.stop(task.process_id, None).await;
            }
            _ = ticker.tick() => {
                offset = poll(&inner, &task, offset, &mut lines, filter.as_ref(), &mut batcher).await;
                let now = Instant::now();
                if batcher.ready(now) && inner.take_batch_slot(task.session_id, now) {
                    current = flush(&inner, current, &mut batcher).await;
                }
            }
        }
    };
    if record.as_ref().is_some_and(|r| r.status.is_live()) {
        return; // detached at shutdown
    }
    // Drain what is left and deliver it before the end notice.
    offset = poll(
        &inner,
        &task,
        offset,
        &mut lines,
        filter.as_ref(),
        &mut batcher,
    )
    .await;
    let _ = offset;
    let mut tail = Vec::new();
    lines.finish(&mut tail);
    let now = Instant::now();
    for line in tail {
        if filter.as_ref().is_none_or(|f| f.is_match(&line)) {
            batcher.push(line, now);
        }
    }
    if !batcher.is_empty() {
        current = flush(&inner, current, &mut batcher).await;
    }

    let requested = inner.stopping().remove(&task.process_id);
    let (reason, message) = if requested {
        (MonitorEndReason::Stopped, notice::stopped(&current))
    } else if expired {
        (
            MonitorEndReason::Expired,
            notice::monitor_expired(timeout.as_millis() as u64, current.events_delivered),
        )
    } else {
        match &record {
            Some(r) if r.status == ProcessStatus::Exited && r.exit_code == Some(0) => (
                MonitorEndReason::Exited,
                notice::monitor_stream_ended(&current),
            ),
            Some(r) if r.status == ProcessStatus::Exited => (
                MonitorEndReason::Failed,
                notice::monitor_failed(
                    &current,
                    &format!(
                        "exit {}",
                        r.exit_code
                            .map_or_else(|| "unknown".to_owned(), |c| c.to_string())
                    ),
                ),
            ),
            Some(r) if r.status == ProcessStatus::Terminated => (
                MonitorEndReason::Failed,
                notice::monitor_failed(
                    &current,
                    &r.signal.map_or_else(
                        || "terminated".to_owned(),
                        |s| format!("killed by signal {s}"),
                    ),
                ),
            ),
            _ => (
                MonitorEndReason::Failed,
                notice::monitor_failed(&current, "could not be supervised"),
            ),
        }
    };
    let mut next = current.clone();
    next.status = match reason {
        MonitorEndReason::Expired => BackgroundTaskStatus::Expired,
        MonitorEndReason::Exited => BackgroundTaskStatus::Exited,
        MonitorEndReason::Failed => BackgroundTaskStatus::Failed,
        MonitorEndReason::Stopped => BackgroundTaskStatus::Stopped,
        MonitorEndReason::Lost => BackgroundTaskStatus::Lost,
    };
    next.exit_code = record.as_ref().and_then(|r| r.exit_code);
    next.end_message = Some(message.clone());
    next.ended_at = Some(inner.ctx.now());
    // The durable event first (idempotent key), then the task and its notice
    // in one store write: a crash in between leaves the task `running`, so the
    // next start reports it lost (the event key is then already taken and the
    // event keeps the real end), and the session is always told.
    if let Err(e) = inner
        .append(
            next.session_id,
            format!("process:{}:monitor_ended", next.process_id),
            EventPayload::MonitorEnded(MonitorEndedPayload {
                process_id: next.process_id,
                reason,
                exit_code: next.exit_code,
                events_delivered: next.events_delivered,
                message: message.clone(),
            }),
        )
        .await
    {
        tracing::warn!(component = "daemon", process_id = %next.process_id, error = %e, "monitor.ended could not be appended");
    }
    let wake = (next.wake && reason != MonitorEndReason::Stopped).then(|| {
        BackgroundNotice::pending(
            format!("monend:{}", next.process_id),
            next.session_id,
            next.process_id,
            NoticeKind::MonitorEnded,
            message,
            inner.ctx.now(),
        )
    });
    let _ = inner.finish_task(next, wake).await;
}

/// Read new output since `offset`; feed stdout lines through the filter
/// into the batcher. Returns the next offset. Stderr is never delivered.
async fn poll(
    inner: &Inner,
    task: &BackgroundTask,
    offset: u64,
    lines: &mut Lines,
    filter: Option<&regex::Regex>,
    batcher: &mut Batcher,
) -> u64 {
    let Ok(read) = inner
        .manager
        .read_logs(task.process_id, offset, READ_BYTES, None)
        .await
    else {
        return offset;
    };
    let now = Instant::now();
    let mut out = Vec::new();
    if read.slice.missed_bytes > 0 {
        // Output was discarded by log retention before we read it.
        out.push(format!(
            "[{} bytes of output were not delivered]",
            read.slice.missed_bytes
        ));
    }
    for chunk in &read.slice.chunks {
        if chunk.stream == StreamKind::Stdout {
            lines.feed(&chunk.text, &mut out);
        }
    }
    for line in out {
        if filter.is_none_or(|f| f.is_match(&line)) {
            batcher.push(line, now);
        }
    }
    read.slice.next_offset.max(offset)
}

/// Deliver one batch: `monitor.output` event, notice, progress on the task.
async fn flush(inner: &Inner, task: BackgroundTask, batcher: &mut Batcher) -> BackgroundTask {
    let (lines, truncated) = batcher.take();
    if lines.is_empty() && truncated == 0 {
        return task;
    }
    let index = task.events_delivered + 1;
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    let text = inner.redact(&text);
    if let Err(e) = inner
        .append(
            task.session_id,
            format!("process:{}:monitor_output:{index}", task.process_id),
            EventPayload::MonitorOutput(MonitorOutputPayload {
                process_id: task.process_id,
                batch_index: index,
                line_count: u32::try_from(lines.len()).unwrap_or(u32::MAX),
                truncated_lines: truncated,
                text,
            }),
        )
        .await
    {
        tracing::warn!(component = "daemon", process_id = %task.process_id, error = %e, "monitor.output could not be appended");
    }
    let redacted: Vec<String> = lines.iter().map(|l| inner.redact(l)).collect();
    let wake = task.wake.then(|| {
        BackgroundNotice::pending(
            format!("mon:{}:{index}", task.process_id),
            task.session_id,
            task.process_id,
            NoticeKind::MonitorOutput,
            notice::monitor_event(&task, &redacted, truncated),
            inner.ctx.now(),
        )
    });
    let mut next = task.clone();
    next.events_delivered = index;
    // Progress and notice in one store write.
    match inner
        .store
        .settle_task(next.clone(), BackgroundTaskStatus::Running, wake)
        .await
    {
        Ok(recorded) => {
            if recorded {
                inner.notify.notify_one();
            }
        }
        Err(e) => {
            tracing::warn!(component = "daemon", process_id = %task.process_id, error = %e, "monitor progress could not be recorded");
        }
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_split_on_newlines_and_keep_partials() {
        let mut l = Lines::default();
        let mut out = Vec::new();
        l.feed("a\nb", &mut out);
        l.feed("c\r\nd", &mut out);
        assert_eq!(out, vec!["a".to_owned(), "bc".to_owned()]);
        l.finish(&mut out);
        assert_eq!(out.last().map(String::as_str), Some("d"));
    }

    #[tokio::test(start_paused = true)]
    async fn batcher_caps_lines_and_counts_the_rest() {
        let mut b = Batcher {
            max_lines: 2,
            window: Duration::from_millis(500),
            max_delay: Duration::from_secs(2),
            lines: Vec::new(),
            truncated: 0,
            first_at: None,
            last_at: None,
        };
        let now = Instant::now();
        for i in 0..5 {
            b.push(format!("l{i}"), now);
        }
        assert!(!b.ready(now));
        assert!(b.ready(now + Duration::from_millis(500)));
        let (lines, cut) = b.take();
        assert_eq!(lines, vec!["l0".to_owned(), "l1".to_owned()]);
        assert_eq!(cut, 3);
        assert!(b.is_empty());
    }
}
