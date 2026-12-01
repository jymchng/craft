//! Building policy and executors from `craft_config` types.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::time::Duration;

use craft_config::{ExecutionConfig, ProcessShutdownPolicy, ShutdownConfig};
use craft_execution::config::{
    build_default_executor, default_executor_kind, policy_builder, shutdown_settings,
};
use craft_execution::{ExecutionError, ExecutorKind, HostEnv, OnShutdown};

#[test]
fn policy_uses_timeout_and_env_passthrough_from_config() {
    let dir = tempfile::tempdir().unwrap();
    let config = ExecutionConfig {
        command_timeout_seconds: 90,
        env_passthrough: vec!["DEPLOY_TOKEN".to_owned()],
        ..ExecutionConfig::default()
    };
    let host: BTreeMap<String, String> = [
        ("PATH", "/usr/bin"),
        ("DEPLOY_TOKEN", "dummy-passthrough-value"),
        ("OTHER_TOKEN", "dummy-other-value"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    let policy = policy_builder(&config, [dir.path().to_path_buf()])
        .host_env(HostEnv::Fixed(host))
        .build()
        .unwrap();
    assert_eq!(policy.limits().default_timeout, Duration::from_secs(90));
    assert!(policy.limits().max_timeout >= Duration::from_secs(90));
    let env = policy.build_env(&BTreeMap::new());
    assert!(env.vars.contains_key("DEPLOY_TOKEN"), "granted by config");
    assert!(!env.vars.contains_key("OTHER_TOKEN"));
    assert!(env.vars.contains_key("PATH"));
}

#[test]
fn default_executor_is_built_only_for_local() {
    let dir = tempfile::tempdir().unwrap();
    let local = ExecutionConfig::default();
    assert_eq!(default_executor_kind(&local), ExecutorKind::Local);
    let exec = build_default_executor(&local, [dir.path().to_path_buf()]).unwrap();
    assert_eq!(exec.kind(), ExecutorKind::Local);
    exec.check_consistency().unwrap();

    let container = ExecutionConfig {
        default_executor: craft_config::ExecutorKind::Container,
        ..ExecutionConfig::default()
    };
    assert_eq!(default_executor_kind(&container), ExecutorKind::Container);
    assert!(matches!(
        build_default_executor(&container, [dir.path().to_path_buf()]),
        Err(ExecutionError::InvalidInput(_))
    ));
}

#[test]
fn shutdown_settings_map_deadline_and_policy() {
    let (deadline, policy) = shutdown_settings(&ShutdownConfig::default());
    assert_eq!(deadline, Duration::from_secs(60));
    assert_eq!(policy, OnShutdown::Terminate);
    let detach = ShutdownConfig {
        process_policy: ProcessShutdownPolicy::Detach,
        deadline_seconds: 5,
        ..ShutdownConfig::default()
    };
    let (deadline, policy) = shutdown_settings(&detach);
    assert_eq!(deadline, Duration::from_secs(5));
    assert_eq!(policy, OnShutdown::Detach);
}
