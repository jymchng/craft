//! The texts of background notices, following Claude Code's wording where
//! one was observed (`docs/tui/claude-code-hands-on-journal.md`, T-BG-01,
//! T-MON-01..06). Every text is built from redacted output and a bounded,
//! redacted description; the model reads it as data inside
//! `<background-notices>`.

use craft_application::ports::BackgroundTask;
use craft_domain::ids::ProcessId;

/// Longest description quoted in a notice.
const DESCRIPTION_CHARS: usize = 120;

/// The description as quoted in notices.
pub(crate) fn label(task: &BackgroundTask) -> String {
    let d: String = task.description.chars().take(DESCRIPTION_CHARS).collect();
    if d.is_empty() {
        task.command.chars().take(DESCRIPTION_CHARS).collect()
    } else {
        d
    }
}

/// How to read more of a process's output.
pub(crate) fn more_pointer(process: &ProcessId) -> String {
    format!("Read the full output with process_output {{\"process_id\": \"{process}\"}}.")
}

/// A background shell finished on its own.
pub(crate) fn shell_finished(task: &BackgroundTask, outcome: &str, tail: &str) -> String {
    let mut text = format!(
        "Background command \"{}\" {outcome} (process {}).",
        label(task),
        task.process_id
    );
    if !tail.trim().is_empty() {
        text.push_str("\nLast lines of output:\n");
        text.push_str(tail.trim_end());
    }
    text.push('\n');
    text.push_str(&more_pointer(&task.process_id));
    text
}

/// One monitor batch.
pub(crate) fn monitor_event(task: &BackgroundTask, lines: &[String], truncated: u32) -> String {
    let mut text = format!(
        "Monitor event: \"{}\" (process {})\n",
        label(task),
        task.process_id
    );
    for line in lines {
        text.push_str(line);
        text.push('\n');
    }
    if truncated > 0 {
        text.push_str(&format!(
            "...(truncated {truncated} more lines; {})",
            more_pointer(&task.process_id)
        ));
    }
    text.trim_end().to_owned()
}

/// A monitor's deadline passed.
pub(crate) fn monitor_expired(timeout_ms: u64, events: u64) -> String {
    format!(
        "[Monitor expired after {}s with {events} events delivered. Re-arm it if you still \
         need the watch.]",
        timeout_ms / 1000
    )
}

/// A monitor's command exited 0.
pub(crate) fn monitor_stream_ended(task: &BackgroundTask) -> String {
    format!("Monitor \"{}\" stream ended", label(task))
}

/// A monitor's command failed.
pub(crate) fn monitor_failed(task: &BackgroundTask, why: &str) -> String {
    format!("Monitor \"{}\" script failed ({why})", label(task))
}

/// Stopped by a client or the model.
pub(crate) fn stopped(task: &BackgroundTask) -> String {
    match task.kind {
        craft_application::ports::BackgroundTaskKind::Monitor => {
            format!("Monitor \"{}\" was stopped", label(task))
        }
        craft_application::ports::BackgroundTaskKind::Shell => {
            format!("Background command \"{}\" was stopped", label(task))
        }
    }
}

/// Lost by a daemon restart.
pub(crate) fn lost(task: &BackgroundTask) -> String {
    let what = match task.kind {
        craft_application::ports::BackgroundTaskKind::Monitor => "Monitor",
        craft_application::ports::BackgroundTaskKind::Shell => "Background command",
    };
    format!(
        "{what} \"{}\" (process {}) did not finish before the daemon restarted. It is marked \
         lost: Craft does not re-adopt operating-system processes, so it may still be running \
         as an orphan or may have been killed. Its output up to the restart is still readable \
         with process_output. Start it again if you still need it.",
        label(task),
        task.process_id
    )
}

/// The last `n` lines of `text`.
pub(crate) fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_lines_keeps_the_tail() {
        assert_eq!(last_lines("a\nb\nc\n", 2), "b\nc");
        assert_eq!(last_lines("a", 5), "a");
        assert_eq!(last_lines("", 5), "");
    }

    #[test]
    fn expiry_wording_matches_claude_code() {
        assert_eq!(
            monitor_expired(20_000, 5),
            "[Monitor expired after 20s with 5 events delivered. Re-arm it if you still need the watch.]"
        );
    }
}
