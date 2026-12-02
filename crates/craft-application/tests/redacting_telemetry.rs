//! `RedactingTelemetrySink` (feature `observability`): the last line of
//! defence that keeps secrets out of exported telemetry.
#![cfg(feature = "observability")]
#![allow(clippy::unwrap_used, clippy::expect_used)] // test helpers outside #[test] fns

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use craft_application::ports::{
    RedactingTelemetrySink, TelemetryKind, TelemetryRecord, TelemetrySink,
};
use craft_observability::{REDACTED, Redactor};

/// Captures what reaches the exporter.
#[derive(Debug, Default, Clone)]
struct Capture {
    records: Arc<Mutex<Vec<TelemetryRecord>>>,
    flushed: Arc<Mutex<Vec<Duration>>>,
}

#[async_trait]
impl TelemetrySink for Capture {
    fn record(&self, record: TelemetryRecord) {
        self.records.lock().unwrap().push(record);
    }

    fn dropped(&self) -> u64 {
        7
    }

    async fn flush(&self, deadline: Duration) {
        self.flushed.lock().unwrap().push(deadline);
    }
}

fn token_like() -> String {
    // Assembled at runtime so the source contains no secret-shaped literal.
    format!("{}_{}", "ghp", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8")
}

#[tokio::test]
async fn sensitive_keys_and_secret_values_are_scrubbed_before_export() {
    let capture = Capture::default();
    let sink = RedactingTelemetrySink::new(capture.clone(), Redactor::new().unwrap());
    let at = Utc.with_ymd_and_hms(2026, 12, 1, 10, 0, 0).unwrap();
    let token = token_like();
    sink.record(
        TelemetryRecord::new("tool.duration", TelemetryKind::Histogram, 1.5, at)
            .label("tool", "fs.read")
            .label("api_key", "plain-but-sensitive-by-name")
            .attribute("password", "hunter2")
            .attribute("message", format!("pushed with {token} ok"))
            .attribute("max_tokens", "4096"),
    );

    let records = capture.records.lock().unwrap();
    assert_eq!(records.len(), 1);
    let r = &records[0];
    assert_eq!(r.name, "tool.duration");
    assert_eq!(r.kind, TelemetryKind::Histogram);
    let get = |pairs: &[(String, String)], key: &str| {
        pairs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .unwrap()
    };
    // Benign values pass through untouched.
    assert_eq!(get(&r.labels, "tool"), "fs.read");
    assert_eq!(get(&r.attributes, "max_tokens"), "4096");
    // Sensitive key names hide the whole value.
    assert_eq!(get(&r.labels, "api_key"), REDACTED);
    assert_eq!(get(&r.attributes, "password"), REDACTED);
    // Secret-shaped substrings in free text are redacted in place.
    let message = get(&r.attributes, "message");
    assert!(!message.contains(&token), "{message}");
    // Format rules leave a typed marker (`[REDACTED:<rule>]`) in place.
    assert_eq!(message, "pushed with [REDACTED:github_token] ok");
}

#[tokio::test]
async fn dropped_count_and_flush_are_delegated() {
    let capture = Capture::default();
    let sink = RedactingTelemetrySink::new(capture.clone(), Redactor::new().unwrap());
    assert_eq!(sink.dropped(), 7);
    sink.flush(Duration::from_millis(250)).await;
    assert_eq!(
        *capture.flushed.lock().unwrap(),
        vec![Duration::from_millis(250)]
    );
}
