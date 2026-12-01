#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::sync::{Arc, Mutex};

use craft_config::{LogFormat, ObservabilityConfig};
use craft_observability::{LogContext, RedactingWriter, Redactor, build_subscriber, craft_span};
use tracing_subscriber::fmt::MakeWriter;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Capture {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

struct CaptureWriter(Arc<Mutex<Vec<u8>>>);

impl Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Capture {
    type Writer = CaptureWriter;
    fn make_writer(&'a self) -> Self::Writer {
        CaptureWriter(Arc::clone(&self.0))
    }
}

fn config(format: LogFormat, level: &str) -> ObservabilityConfig {
    ObservabilityConfig {
        log_format: format,
        log_level: level.to_owned(),
        ..ObservabilityConfig::default()
    }
}

fn capture_with<F: FnOnce()>(cfg: &ObservabilityConfig, redactor: Redactor, f: F) -> String {
    let cap = Capture::default();
    let sub = build_subscriber(cfg, Arc::new(redactor), cap.clone(), None).unwrap();
    tracing::subscriber::with_default(sub, f);
    cap.text()
}

#[test]
fn log_fields_and_messages_are_redacted_in_every_format() {
    for format in [LogFormat::Json, LogFormat::Compact, LogFormat::Pretty] {
        let out = capture_with(&config(format, "info"), Redactor::new().unwrap(), || {
            tracing::info!(
                password = "hunter2xyz",
                api_key = "abc123def456",
                concat!(
                    "login with token=tok_live_12345 and sk-ant",
                    "-api03-abcdEFGH1234567890abcdEFGH"
                )
            );
            tracing::warn!(
                url = "postgres://craft:s3cr3tpw@db/craft",
                max_tokens = 4096,
                "ok"
            );
        });
        for leak in [
            "hunter2xyz",
            "abc123def456",
            "tok_live_12345",
            "abcdEFGH1234567890",
            "s3cr3tpw",
        ] {
            assert!(!out.contains(leak), "{format:?}: {leak} leaked:\n{out}");
        }
        assert!(out.contains("REDACTED"), "{format:?}:\n{out}");
        assert!(
            out.contains("4096"),
            "{format:?}: token counts must survive:\n{out}"
        );
    }
}

#[test]
fn disabled_redactor_passes_through() {
    let out = capture_with(
        &config(LogFormat::Compact, "info"),
        Redactor::disabled(),
        || {
            tracing::info!(password = "hunter2xyz", "x");
        },
    );
    assert!(out.contains("hunter2xyz"));
}

#[test]
fn json_output_is_valid_json_with_conventional_fields() {
    let out = capture_with(
        &config(LogFormat::Json, "info"),
        Redactor::new().unwrap(),
        || {
            let ctx = LogContext::for_component("runtime")
                .session("sess-1")
                .turn("turn-2")
                .runtime("rt-3")
                .worker("w-4")
                .correlation("corr-5")
                .operation("submit_turn");
            let span = craft_span!("submit_turn", ctx);
            let _g = span.enter();
            tracing::info!("hello");
        },
    );
    let line = out.lines().next().unwrap();
    let v: serde_json::Value = serde_json::from_str(line).unwrap();
    assert_eq!(v["fields"]["message"], "hello");
    let span = &v["span"];
    assert_eq!(span["name"], "submit_turn");
    for (k, expect) in [
        ("component", "runtime"),
        ("session_id", "sess-1"),
        ("turn_id", "turn-2"),
        ("runtime_id", "rt-3"),
        ("worker_id", "w-4"),
        ("correlation_id", "corr-5"),
        ("operation", "submit_turn"),
    ] {
        assert_eq!(span[k], expect, "span field {k}: {span}");
    }
    assert!(v["timestamp"].is_string());
    assert_eq!(v["level"], "INFO");
}

#[test]
fn unset_context_fields_are_absent() {
    let out = capture_with(
        &config(LogFormat::Json, "info"),
        Redactor::new().unwrap(),
        || {
            let span = LogContext::for_component("server").span();
            let _g = span.enter();
            tracing::info!("x");
        },
    );
    let v: serde_json::Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    assert_eq!(v["span"]["component"], "server");
    assert!(v["span"].get("session_id").is_none(), "{v}");
}

#[test]
fn configured_level_filters_events() {
    let out = capture_with(
        &config(LogFormat::Compact, "warn,noisy=debug"),
        Redactor::new().unwrap(),
        || {
            tracing::info!("info-line");
            tracing::warn!("warn-line");
            tracing::debug!(target: "noisy", "noisy-debug-line");
            tracing::debug!(target: "other", "other-debug-line");
        },
    );
    assert!(!out.contains("info-line"));
    assert!(out.contains("warn-line"));
    assert!(out.contains("noisy-debug-line"));
    assert!(!out.contains("other-debug-line"));
}

#[test]
fn invalid_filter_is_an_error_not_a_panic() {
    let cfg = config(LogFormat::Compact, "info,=[[bad");
    let r = build_subscriber(
        &cfg,
        Arc::new(Redactor::new().unwrap()),
        Capture::default(),
        None,
    );
    assert!(r.is_err());
    // The override takes precedence over a bad config value.
    let ok = build_subscriber(
        &cfg,
        Arc::new(Redactor::new().unwrap()),
        Capture::default(),
        Some("debug"),
    );
    assert!(ok.is_ok());
}

#[test]
fn writer_redacts_across_chunked_writes() {
    let cap = Capture::default();
    let redactor = Arc::new(Redactor::new().unwrap());
    {
        let mut w = RedactingWriter::new(cap.make_writer(), redactor);
        // A private key block and a key=value pair split mid-token across writes.
        w.write_all(concat!("before -----", "BEGIN RSA PRIVATE KEY-----\nMIIEpAIB").as_bytes())
            .unwrap();
        w.write_all(b"AAKCAQEA\n-----END RSA PRIVATE KEY----- pass")
            .unwrap();
        w.write_all(b"word=hunter2xyz\n").unwrap();
        // Nothing is emitted before flush/drop.
        assert!(cap.text().is_empty());
    }
    let out = cap.text();
    assert!(
        !out.contains("MIIEpAIB") && !out.contains("hunter2xyz"),
        "{out}"
    );
    assert!(out.starts_with("before "));
    assert!(out.ends_with('\n'));
}

#[test]
fn writer_tolerates_invalid_utf8() {
    let cap = Capture::default();
    {
        let mut w = RedactingWriter::new(cap.make_writer(), Arc::new(Redactor::new().unwrap()));
        w.write_all(&[b'o', b'k', 0xff, 0xfe, b'\n']).unwrap();
    }
    assert!(cap.text().starts_with("ok"));
}
