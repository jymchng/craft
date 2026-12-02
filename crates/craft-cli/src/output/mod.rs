//! Output: human text or machine JSON, on injectable writers.
//!
//! * Results go to **stdout**: rendered text, or with `--json` exactly one
//!   [`schema::Envelope`] (one-shot commands) or one [`schema::StreamLine`]
//!   per line (streaming commands, NDJSON).
//! * Notes, progress and errors go to **stderr**. `--quiet` drops notes.
//! * Colors are used only on a terminal, never with `--json`, `--no-color` or
//!   a non-empty `NO_COLOR`.

pub mod schema;
pub mod table;
pub mod time;

use std::io::Write;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;

use crate::error::{CliError, ExitCode};

/// Marker kind of the error produced when stdout was closed by the reader.
const BROKEN_PIPE: &str = "broken_pipe";

/// A cloneable in-memory writer for tests.
#[derive(Debug, Clone, Default)]
pub struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

impl SharedBuffer {
    /// Everything written so far, lossily decoded.
    #[must_use]
    pub fn contents(&self) -> String {
        let guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        String::from_utf8_lossy(&guard).into_owned()
    }
}

impl Write for SharedBuffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Decides whether ANSI colors may be used.
#[must_use]
pub fn color_enabled(
    no_color_flag: bool,
    no_color_env: Option<&str>,
    json: bool,
    tty: bool,
) -> bool {
    !no_color_flag && !json && tty && no_color_env.is_none_or(str::is_empty)
}

/// Where and how a command prints.
pub struct Output {
    json: bool,
    quiet: bool,
    color: bool,
    out: Box<dyn Write + Send>,
    err: Box<dyn Write + Send>,
}

impl std::fmt::Debug for Output {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Output")
            .field("json", &self.json)
            .field("quiet", &self.quiet)
            .field("color", &self.color)
            .finish_non_exhaustive()
    }
}

impl Output {
    /// Output on the process's stdout and stderr.
    #[must_use]
    pub fn stdio(json: bool, quiet: bool, color: bool) -> Self {
        Self {
            json,
            quiet,
            color,
            out: Box::new(std::io::stdout()),
            err: Box::new(std::io::stderr()),
        }
    }

    /// Output captured in memory: `(output, stdout, stderr)`.
    #[must_use]
    pub fn buffered(json: bool, quiet: bool) -> (Self, SharedBuffer, SharedBuffer) {
        let (out, err) = (SharedBuffer::default(), SharedBuffer::default());
        let output = Self {
            json,
            quiet,
            color: false,
            out: Box::new(out.clone()),
            err: Box::new(err.clone()),
        };
        (output, out, err)
    }

    /// True in `--json` mode.
    #[must_use]
    pub fn is_json(&self) -> bool {
        self.json
    }

    /// True when ANSI colors may be used.
    #[must_use]
    pub fn color(&self) -> bool {
        self.color
    }

    /// The reference time of relative timestamps.
    #[must_use]
    pub fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }

    fn write_out(&mut self, text: &str) -> Result<(), CliError> {
        let result = self
            .out
            .write_all(text.as_bytes())
            .and_then(|()| self.out.flush());
        result.map_err(|e| {
            let mut err = CliError::generic(format!("cannot write output: {e}"));
            if e.kind() == std::io::ErrorKind::BrokenPipe {
                err.kind = Some(BROKEN_PIPE.to_owned());
            }
            err
        })
    }

    /// Prints the result of a one-shot command: the JSON envelope with
    /// `--json`, otherwise the text produced by `human` from the same data
    /// viewed as JSON.
    pub fn emit<T: Serialize>(
        &mut self,
        command: &str,
        data: &T,
        human: impl FnOnce(&Value, &Self) -> String,
    ) -> Result<(), CliError> {
        let value = serde_json::to_value(data)
            .map_err(|e| CliError::generic(format!("cannot serialise output: {e}")))?;
        if self.json {
            let envelope = schema::Envelope {
                schema: schema::SCHEMA.to_owned(),
                command: command.to_owned(),
                data: value,
            };
            let mut line = serde_json::to_string(&envelope)
                .map_err(|e| CliError::generic(format!("cannot serialise output: {e}")))?;
            line.push('\n');
            self.write_out(&line)
        } else {
            let mut text = human(&value, self);
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            self.write_out(&text)
        }
    }

    /// Prints one item of a streaming command: an NDJSON line with `--json`,
    /// otherwise the text produced by `human` (nothing when it is empty).
    pub fn stream<T: Serialize>(
        &mut self,
        kind: &str,
        data: &T,
        human: impl FnOnce(&Value, &Self) -> String,
    ) -> Result<(), CliError> {
        let value = serde_json::to_value(data)
            .map_err(|e| CliError::generic(format!("cannot serialise output: {e}")))?;
        if self.json {
            let line = schema::StreamLine {
                kind: kind.to_owned(),
                data: value,
            };
            let mut text = serde_json::to_string(&line)
                .map_err(|e| CliError::generic(format!("cannot serialise output: {e}")))?;
            text.push('\n');
            self.write_out(&text)
        } else {
            let text = human(&value, self);
            if text.is_empty() {
                Ok(())
            } else {
                self.write_out(&text)
            }
        }
    }

    /// Writes text to stdout unchanged (log tails, completion scripts).
    pub fn raw(&mut self, text: &str) -> Result<(), CliError> {
        self.write_out(text)
    }

    /// Prints an informational message on stderr unless `--quiet`.
    pub fn note(&mut self, message: &str) {
        if !self.quiet {
            let _ = writeln!(self.err, "{message}");
        }
    }

    /// Prints supporting detail of a failure on stderr, in human mode only
    /// (with `--json` the detail travels in `error.details`) and also with
    /// `--quiet`, since it belongs to the error. `text` must already be
    /// sanitized.
    pub fn error_detail(&mut self, text: &str) {
        if !self.json {
            let _ = self.err.write_all(text.as_bytes());
            let _ = self.err.flush();
        }
    }

    /// Prints a failure on stderr: an [`schema::ErrorEnvelope`] line with
    /// `--json`, otherwise the message, the server's error kind and
    /// correlation id, and the hint.
    pub fn error(&mut self, error: &CliError) {
        if is_broken_pipe(error) {
            return;
        }
        if self.json {
            let envelope = schema::ErrorEnvelope {
                schema: schema::SCHEMA.to_owned(),
                error: schema::ErrorBody {
                    code: error.code.name().to_owned(),
                    exit_code: error.code.code(),
                    message: error.message.clone(),
                    kind: error.kind.clone(),
                    correlation_id: error.correlation_id.clone(),
                    hint: error.hint.clone(),
                    details: error.details.as_deref().cloned(),
                },
            };
            if let Ok(line) = serde_json::to_string(&envelope) {
                let _ = writeln!(self.err, "{line}");
            }
            return;
        }
        let label = table::bold("error:", self.color);
        let _ = writeln!(self.err, "{label} {}", table::sanitize(&error.message));
        if let Some(kind) = &error.kind {
            let _ = writeln!(self.err, "  kind: {kind}");
        }
        if let Some(id) = &error.correlation_id {
            let _ = writeln!(self.err, "  correlation id: {id}");
        }
        if let Some(hint) = &error.hint {
            let _ = writeln!(self.err, "  hint: {hint}");
        }
    }
}

/// True for the error produced when the reader of stdout went away
/// (`craft ... | head`); such a command ends quietly with exit code 0.
#[must_use]
pub fn is_broken_pipe(error: &CliError) -> bool {
    error.kind.as_deref() == Some(BROKEN_PIPE) && error.code == ExitCode::Generic
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn colors_need_a_terminal_and_no_opt_out() {
        assert!(color_enabled(false, None, false, true));
        assert!(color_enabled(false, Some(""), false, true));
        assert!(!color_enabled(true, None, false, true));
        assert!(!color_enabled(false, Some("1"), false, true));
        assert!(!color_enabled(false, None, true, true));
        assert!(!color_enabled(false, None, false, false));
    }

    #[test]
    fn json_mode_prints_one_envelope() {
        let (mut out, stdout, stderr) = Output::buffered(true, false);
        let emitted = out.emit("session.list", &json!({"items": []}), |_, _| "human".into());
        assert!(emitted.is_ok());
        let text = stdout.contents();
        assert_eq!(text.lines().count(), 1);
        let parsed: schema::Envelope<Value> = serde_json::from_str(&text).unwrap_or_else(|e| {
            panic!("envelope must parse: {e}");
        });
        assert_eq!(parsed.schema, schema::SCHEMA);
        assert_eq!(parsed.command, "session.list");
        assert_eq!(parsed.data, json!({"items": []}));
        assert!(stderr.contents().is_empty());
    }

    #[test]
    fn human_mode_prints_rendered_text() {
        let (mut out, stdout, _) = Output::buffered(false, false);
        let emitted = out.emit("x", &json!({"a": 1}), |v, _| format!("a={}", v["a"]));
        assert!(emitted.is_ok());
        assert_eq!(stdout.contents(), "a=1\n");
    }

    #[test]
    fn stream_lines_are_ndjson() {
        let (mut out, stdout, _) = Output::buffered(true, false);
        for seq in 1..=2 {
            let r = out.stream("event", &json!({"sequence": seq}), |_, _| String::new());
            assert!(r.is_ok());
        }
        let text = stdout.contents();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], r#"{"type":"event","data":{"sequence":1}}"#);
    }

    #[test]
    fn quiet_drops_notes_but_not_errors() {
        let (mut out, _, stderr) = Output::buffered(false, true);
        out.note("starting");
        assert!(stderr.contents().is_empty());
        let mut error = CliError::connection("cannot reach the daemon");
        error.kind = Some("unavailable".into());
        error.correlation_id = Some("cor-1".into());
        out.error(&error);
        let text = stderr.contents();
        assert!(text.contains("error: cannot reach the daemon"));
        assert!(text.contains("kind: unavailable"));
        assert!(text.contains("correlation id: cor-1"));
        assert!(text.contains("hint: start the daemon with: craft daemon start"));
    }

    #[test]
    fn json_errors_are_one_envelope_on_stderr() {
        let (mut out, stdout, stderr) = Output::buffered(true, false);
        out.error(&CliError::new(ExitCode::NotFound, "no such session"));
        assert!(stdout.contents().is_empty());
        let parsed: schema::ErrorEnvelope = serde_json::from_str(&stderr.contents())
            .unwrap_or_else(|e| panic!("error envelope must parse: {e}"));
        assert_eq!(parsed.error.code, "not_found");
        assert_eq!(parsed.error.exit_code, 5);
    }
}
