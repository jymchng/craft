//! Shared pieces of the streaming commands: rendering one event per line and
//! following a session subscription until a condition or Ctrl-C.

use std::time::Duration;

use craft_client::{SessionEvent, SessionSubscription};
use futures::StreamExt;
use serde_json::{Value, json};

use crate::context::Ctx;
use crate::error::{CliError, ExitCode};
use crate::output::Output;
use crate::output::table::{lookup, sanitize, text_of, truncate};

/// Event types that end a turn.
pub const TURN_FINAL_EVENTS: [&str; 4] = [
    "turn.completed",
    "turn.failed",
    "turn.interrupted",
    "turn.cancelled",
];

/// A one-line gist of an event payload: the first of a few well-known
/// members that is present. Unknown event types simply have no gist.
#[must_use]
pub fn payload_gist(payload: &Value) -> String {
    const PATHS: [&str; 12] = [
        "delta.text",
        "delta",
        "text",
        "summary",
        "message",
        "error.message",
        "reason",
        "status",
        "turn.status",
        "item.kind",
        "approval.action_description",
        "process.command",
    ];
    PATHS
        .iter()
        .filter_map(|path| lookup(payload, path))
        .find(|value| !value.is_object())
        .map(|value| truncate(&sanitize(&text_of(value)), 100))
        .unwrap_or_default()
}

/// One human line for an event envelope: sequence, time, type, ids, gist.
#[must_use]
pub fn event_line(event: &Value, _out: &Output) -> String {
    let sequence = lookup(event, "sequence").map(text_of).unwrap_or_default();
    let time = lookup(event, "timestamp")
        .map(text_of)
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(&t).ok())
        .map(|t| t.format("%H:%M:%S").to_string())
        .unwrap_or_default();
    let kind = lookup(event, "event_type").map(text_of).unwrap_or_default();
    let turn = lookup(event, "turn_id").map(text_of).unwrap_or_default();
    let gist = lookup(event, "payload")
        .map(payload_gist)
        .unwrap_or_default();
    let mut line = format!("{sequence:>6}  {time}  {:<28}", sanitize(&kind));
    for part in [turn, gist] {
        if !part.is_empty() {
            line.push_str("  ");
            line.push_str(&part);
        }
    }
    line.push('\n');
    line
}

/// Why [`follow`] stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FollowEnd {
    /// The stop condition matched this event type.
    Matched(String),
    /// The replay finished and the caller asked to stop at the live marker.
    CaughtUp,
    /// The user pressed Ctrl-C.
    Interrupted,
    /// The deadline elapsed.
    TimedOut,
    /// The subscription ended without an error (the client closed).
    Ended,
}

/// What [`follow`] stops on, besides Ctrl-C and errors.
#[derive(Debug, Clone, Default)]
pub struct FollowUntil {
    /// Stop when the replay phase ends (the `live` marker).
    pub live_marker: bool,
    /// Stop on a final event of this turn.
    pub turn_final: Option<String>,
    /// Stop after this long.
    pub deadline: Option<Duration>,
}

/// Prints the subscription's items until a stop condition, Ctrl-C or an
/// error. Events are `event` lines; connection changes are reported as
/// `reconnecting` / `reconnected` / `resynced` lines so a consumer always
/// knows the stream was interrupted. Never sends anything that affects the
/// session.
pub async fn follow(
    ctx: &mut Ctx,
    sub: &mut SessionSubscription,
    until: &FollowUntil,
) -> Result<FollowEnd, CliError> {
    let deadline = async {
        match until.deadline {
            Some(after) => tokio::time::sleep(after).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(deadline);
    let interrupt = super::interrupted();
    tokio::pin!(interrupt);

    loop {
        let item = tokio::select! {
            biased;
            () = &mut interrupt => return Ok(FollowEnd::Interrupted),
            () = &mut deadline => return Ok(FollowEnd::TimedOut),
            item = sub.next() => item,
        };
        let Some(item) = item else {
            return Ok(FollowEnd::Ended);
        };
        match item? {
            SessionEvent::Event(event) => {
                let is_final = until.turn_final.as_deref().is_some_and(|turn| {
                    event.turn_id.as_ref().is_some_and(|id| id.as_str() == turn)
                        && TURN_FINAL_EVENTS.contains(&event.event_type.as_str())
                });
                ctx.out.stream("event", &event, event_line)?;
                if is_final {
                    return Ok(FollowEnd::Matched(event.event_type));
                }
            }
            SessionEvent::Live { head_sequence } => {
                ctx.out
                    .stream("live", &json!({"head_sequence": head_sequence}), |_, _| {
                        String::new()
                    })?;
                if until.live_marker {
                    return Ok(FollowEnd::CaughtUp);
                }
            }
            SessionEvent::Reconnecting { attempt, cause } => {
                ctx.out.stream(
                    "reconnecting",
                    &json!({"attempt": attempt, "cause": cause}),
                    |_, _| String::new(),
                )?;
                ctx.out.note(&format!(
                    "connection lost ({cause}); reconnecting (attempt {attempt})"
                ));
            }
            SessionEvent::Reconnected { resumed_after } => {
                ctx.out.stream(
                    "reconnected",
                    &json!({"resumed_after": resumed_after}),
                    |_, _| String::new(),
                )?;
                ctx.out.note(&format!(
                    "reconnected; resuming after sequence {resumed_after}"
                ));
            }
            SessionEvent::Resynced { snapshot, .. } => {
                let through = snapshot.last_event_sequence;
                ctx.out.stream(
                    "resynced",
                    &json!({"last_event_sequence": through}),
                    |_, _| String::new(),
                )?;
                ctx.out.note(&format!(
                    "history before sequence {through} is no longer replayable; continuing after it"
                ));
            }
            _ => {}
        }
    }
}

/// The error for a wait that hit its deadline.
#[must_use]
pub fn wait_timeout_error(what: &str) -> CliError {
    CliError::new(
        ExitCode::Timeout,
        format!("gave up waiting for {what}; it keeps running in the daemon"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gist_prefers_text_and_ignores_objects() {
        assert_eq!(payload_gist(&json!({"delta": {"text": "hello"}})), "hello");
        assert_eq!(
            payload_gist(&json!({"turn": {"status": "running"}})),
            "running"
        );
        assert_eq!(payload_gist(&json!({"unknown": 1})), "");
        assert_eq!(payload_gist(&json!({"text": "a\u{1b}[31mb"})), "a [31mb");
    }

    #[test]
    fn event_line_is_stable() {
        let (out, _, _) = Output::buffered(false, false);
        let event = json!({
            "sequence": 102, "timestamp": "2026-12-01T10:00:00Z", "event_type": "turn.started",
            "turn_id": "trn_1", "payload": {"turn": {"status": "running"}}
        });
        assert_eq!(
            event_line(&event, &out),
            "   102  10:00:00  turn.started                  trn_1  running\n"
        );
    }
}
