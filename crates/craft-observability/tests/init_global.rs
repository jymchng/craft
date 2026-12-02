//! Installs the real global subscriber. Kept in its own test binary (one test)
//! because the global subscriber can only be set once per process.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use craft_config::{LogFormat, LogRotation, ObservabilityConfig};
use craft_observability::{InitOptions, TracingInitError, init_tracing_with};

#[test]
fn init_writes_redacted_json_to_a_rolling_file_and_rejects_double_init() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = ObservabilityConfig {
        log_format: LogFormat::Json,
        log_to_file: true,
        log_rotation: LogRotation::Never,
        log_level: "info".into(),
        ..ObservabilityConfig::default()
    };

    // File logging without any directory is a configuration error.
    let err = init_tracing_with(
        &cfg,
        InitOptions {
            disable_stderr: true,
            ..InitOptions::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, TracingInitError::MissingLogDir), "{err}");

    let guard = init_tracing_with(
        &cfg,
        InitOptions {
            default_log_dir: Some(dir.path().to_path_buf()),
            disable_stderr: true,
            filter_override: Some("info".into()),
            ..InitOptions::default()
        },
    )
    .unwrap();

    guard
        .redactor()
        .register_secret("runtime-loaded-credential");
    tracing::info!(
        component = "test",
        api_key = "abc123def456",
        "connecting with runtime-loaded-credential and password=hunter2xyz"
    );
    tracing::debug!("filtered out");

    // A second installation fails cleanly instead of panicking.
    let again = init_tracing_with(
        &cfg,
        InitOptions {
            disable_stderr: true,
            default_log_dir: Some(dir.path().to_path_buf()),
            ..InitOptions::default()
        },
    );
    assert!(matches!(again, Err(TracingInitError::AlreadyInitialized)));

    drop(guard); // flushes the non-blocking writer

    let mut contents = String::new();
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let path = entry.unwrap().path();
        assert!(
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("craft"),
            "{path:?}"
        );
        contents.push_str(&std::fs::read_to_string(path).unwrap());
    }
    assert!(!contents.is_empty(), "no log output was written");
    for leak in ["abc123def456", "runtime-loaded-credential", "hunter2xyz"] {
        assert!(!contents.contains(leak), "{leak} leaked:\n{contents}");
    }
    assert!(!contents.contains("filtered out"));
    let first: serde_json::Value = serde_json::from_str(contents.lines().next().unwrap()).unwrap();
    assert_eq!(first["fields"]["component"], "test");
}
