//! Semantic validation of a typed [`CraftConfig`]: value ranges and
//! cross-field constraints. Structural checks (unknown keys etc.) live in
//! [`crate::schema`].

use std::collections::HashSet;
use std::net::IpAddr;

use crate::diagnostic::Diagnostic;
use crate::model::*;

/// Whether `host` is a loopback address or the name `localhost`.
pub fn is_loopback_host(host: &str) -> bool {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']');
    if h.eq_ignore_ascii_case("localhost") {
        return true;
    }
    h.parse::<IpAddr>()
        .map(|ip| ip.to_canonical().is_loopback())
        .unwrap_or(false)
}

/// Whether `name` is a plausible environment variable name.
fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether `name` can name an MCP server: it becomes part of tool names.
fn valid_mcp_server_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && !name.contains("__")
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Whether `name` is a valid HTTP header field name (RFC 9110 token).
fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

fn check_credential(path: &str, cred: &CredentialRef, out: &mut Vec<Diagnostic>) {
    match cred {
        CredentialRef::Env(name) if !valid_env_name(name) => out.push(
            Diagnostic::error(
                format!("{path}.env"),
                format!("`{name}` is not a valid environment variable name"),
            )
            .with_hint("use letters, digits and underscores, e.g. ANTHROPIC_API_KEY"),
        ),
        CredentialRef::Keyring(r) if r.trim().is_empty() => {
            out.push(Diagnostic::error(
                format!("{path}.keyring"),
                "keyring reference must not be empty",
            ));
        }
        CredentialRef::File(p) if p.as_os_str().is_empty() => {
            out.push(Diagnostic::error(
                format!("{path}.file"),
                "file reference must not be empty",
            ));
        }
        _ => {}
    }
}

const LEVELS: [&str; 6] = ["off", "error", "warn", "info", "debug", "trace"];

fn check_log_level(spec: &str, out: &mut Vec<Diagnostic>) {
    let path = "observability.log_level";
    if spec.trim().is_empty() {
        out.push(
            Diagnostic::error(path, "log level must not be empty")
                .with_hint("e.g. \"info\" or \"info,craft_runtime=debug\""),
        );
        return;
    }
    for directive in spec.split(',').map(str::trim) {
        if directive.is_empty() {
            out.push(Diagnostic::error(path, "empty directive in log level list"));
            continue;
        }
        if directive.contains('[') {
            continue; // span/field directives: left to tracing-subscriber
        }
        if let Some((_, level)) = directive.rsplit_once('=')
            && !LEVELS.contains(&level.trim().to_ascii_lowercase().as_str())
        {
            out.push(
                Diagnostic::error(
                    path,
                    format!("invalid level `{level}` in directive `{directive}`"),
                )
                .with_hint("valid levels: off, error, warn, info, debug, trace"),
            );
        }
    }
}

fn check_http_url(path: &str, url: &str, out: &mut Vec<Diagnostic>) {
    let Some((scheme, rest)) = url.split_once("://") else {
        out.push(
            Diagnostic::error(path, format!("`{url}` is not a URL"))
                .with_hint("expected http:// or https://"),
        );
        return;
    };
    if scheme != "http" && scheme != "https" {
        out.push(
            Diagnostic::error(path, format!("unsupported URL scheme `{scheme}`"))
                .with_hint("expected http:// or https://"),
        );
        return;
    }
    if scheme == "http" {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let host = if host.starts_with('[') {
            host.split(']')
                .next()
                .unwrap_or(host)
                .trim_start_matches('[')
        } else {
            host.split(':').next().unwrap_or(host)
        };
        if !is_loopback_host(host) {
            out.push(
                Diagnostic::warning(
                    path,
                    "plain http to a non-loopback host transmits credentials unencrypted",
                )
                .with_hint("use https://"),
            );
        }
    }
}

impl CraftConfig {
    /// Validates value ranges and cross-field constraints.
    ///
    /// Structural problems in the raw TOML (unknown keys, type errors, literal
    /// secrets) are reported earlier by the loader; see [`crate::ConfigLoader`].
    pub fn validate(&self) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        self.validate_version(&mut out);
        self.validate_server(&mut out);
        self.validate_database(&mut out);
        self.validate_session_agent_execution_events(&mut out);
        self.validate_observability(&mut out);
        self.validate_providers(&mut out);
        self.validate_mcp(&mut out);
        self.validate_resilience(&mut out);
        out
    }

    fn validate_version(&self, out: &mut Vec<Diagnostic>) {
        if self.config_version > CURRENT_CONFIG_VERSION {
            out.push(
                Diagnostic::error(
                    "config_version",
                    format!(
                        "configuration version {} is newer than the supported version {CURRENT_CONFIG_VERSION}",
                        self.config_version
                    ),
                )
                .with_hint("upgrade craft or lower config_version"),
            );
        } else if self.config_version < CURRENT_CONFIG_VERSION {
            out.push(
                Diagnostic::warning(
                    "config_version",
                    format!("configuration version {} is outdated", self.config_version),
                )
                .with_hint("run the configuration migration"),
            );
        }
    }

    fn validate_server(&self, out: &mut Vec<Diagnostic>) {
        let s = &self.server;
        if s.host.trim().is_empty() {
            out.push(Diagnostic::error("server.host", "host must not be empty"));
        }
        let loopback = is_loopback_host(&s.host);
        if !loopback && !s.allow_remote {
            out.push(
                Diagnostic::error(
                    "server.host",
                    format!(
                        "`{}` is not a loopback address; remote access requires explicit opt-in",
                        s.host
                    ),
                )
                .with_hint(
                    "set server.allow_remote = true and configure server.auth, or bind 127.0.0.1",
                ),
            );
        }
        if s.allow_remote && s.auth.mode == AuthMode::None {
            out.push(
                Diagnostic::error("server.auth.mode", "remote access is enabled but authentication is disabled")
                    .with_hint("set server.auth.mode = \"token\" and server.auth.token = { env = \"CRAFT_TOKEN\" }"),
            );
        }
        if s.allow_remote && loopback {
            out.push(Diagnostic::warning(
                "server.allow_remote",
                "allow_remote has no effect for a loopback host",
            ));
        }
        if s.allow_remote && !loopback {
            out.push(
                Diagnostic::warning("server.host", "remote listener has no built-in TLS; terminate TLS in front of it or use a tunnel")
                    .with_hint("do not expose the plain listener to untrusted networks"),
            );
        }
        match (&s.auth.mode, &s.auth.token) {
            (AuthMode::Token, None) if s.allow_remote => out.push(
                Diagnostic::error(
                    "server.auth.token",
                    "token authentication requires a token reference",
                )
                .with_hint("e.g. token = { env = \"CRAFT_TOKEN\" }"),
            ),
            (AuthMode::None, Some(_)) => out.push(Diagnostic::warning(
                "server.auth.token",
                "a token is configured but authentication mode is \"none\"",
            )),
            _ => {}
        }
        if let Some(t) = &s.auth.token {
            check_credential("server.auth.token", t, out);
        }
        if let Some(sock) = &s.unix_socket {
            if sock.as_os_str().is_empty() {
                out.push(Diagnostic::error(
                    "server.unix_socket",
                    "socket path must not be empty",
                ));
            } else if sock.as_os_str().len() > 100 {
                out.push(
                    Diagnostic::warning(
                        "server.unix_socket",
                        "path exceeds the ~104 byte unix socket limit on some platforms",
                    )
                    .with_hint("use a shorter path"),
                );
            }
        }

        let b = &s.background;
        if b.heartbeat_interval_seconds == 0 {
            out.push(Diagnostic::error(
                "server.background.heartbeat_interval_seconds",
                "must be at least 1",
            ));
        }
        if b.missed_heartbeat_threshold == 0 {
            out.push(Diagnostic::error(
                "server.background.missed_heartbeat_threshold",
                "must be at least 1",
            ));
        }
        if b.lease_ttl_seconds <= b.heartbeat_interval_seconds {
            out.push(
                Diagnostic::error(
                    "server.background.lease_ttl_seconds",
                    format!(
                        "lease_ttl_seconds ({}) must be greater than heartbeat_interval_seconds ({})",
                        b.lease_ttl_seconds, b.heartbeat_interval_seconds
                    ),
                )
                .with_hint("a healthy worker would otherwise lose its lease between heartbeats"),
            );
        } else if b.lease_ttl_seconds
            < b.heartbeat_interval_seconds
                .saturating_mul(u64::from(b.missed_heartbeat_threshold))
        {
            out.push(
                Diagnostic::warning(
                    "server.background.lease_ttl_seconds",
                    "lease expires before missed_heartbeat_threshold heartbeats can be missed",
                )
                .with_hint("set lease_ttl_seconds >= heartbeat_interval_seconds * missed_heartbeat_threshold"),
            );
        }
        if b.worker_shutdown_timeout_seconds > self.shutdown.deadline_seconds {
            out.push(
                Diagnostic::error(
                    "server.background.worker_shutdown_timeout_seconds",
                    format!(
                        "worker shutdown timeout ({}s) exceeds the daemon shutdown deadline ({}s)",
                        b.worker_shutdown_timeout_seconds, self.shutdown.deadline_seconds
                    ),
                )
                .with_hint("raise shutdown.deadline_seconds or lower the worker timeout"),
            );
        }
    }

    fn validate_database(&self, out: &mut Vec<Diagnostic>) {
        let d = &self.database;
        match d.backend {
            DatabaseBackend::Sqlite => {
                if d.url.is_some() {
                    out.push(Diagnostic::warning(
                        "database.url",
                        "ignored for the sqlite backend",
                    ));
                }
                if d.password.is_some() {
                    out.push(Diagnostic::warning(
                        "database.password",
                        "ignored for the sqlite backend",
                    ));
                }
                if d.path.as_ref().is_some_and(|p| p.as_os_str().is_empty()) {
                    out.push(Diagnostic::error("database.path", "path must not be empty"));
                }
            }
            DatabaseBackend::Postgres => {
                match &d.url {
                    None => out.push(
                        Diagnostic::error(
                            "database.url",
                            "the postgres backend requires a connection URL",
                        )
                        .with_hint("e.g. url = \"postgres://craft@localhost/craft\""),
                    ),
                    Some(u)
                        if !(u.starts_with("postgres://") || u.starts_with("postgresql://")) =>
                    {
                        out.push(Diagnostic::error(
                            "database.url",
                            "URL must start with postgres:// or postgresql://",
                        ));
                    }
                    Some(_) => {}
                }
                if d.path.is_some() {
                    out.push(Diagnostic::warning(
                        "database.path",
                        "ignored for the postgres backend",
                    ));
                }
            }
        }
        if let Some(p) = &d.password {
            check_credential("database.password", p, out);
        }
    }

    fn validate_workers(&self, out: &mut Vec<Diagnostic>) {
        let w = &self.execution.workers;
        if !(1..=64).contains(&w.count) {
            out.push(Diagnostic::error(
                "execution.workers.count",
                "must be between 1 and 64",
            ));
        }
        if !(1..=256).contains(&w.capacity) {
            out.push(Diagnostic::error(
                "execution.workers.capacity",
                "must be between 1 and 256",
            ));
        }
        if !(10..=300_000).contains(&w.restart_backoff_ms) {
            out.push(Diagnostic::error(
                "execution.workers.restart_backoff_ms",
                "must be between 10 and 300000",
            ));
        }
        if !(1..=3600).contains(&w.reconnect_window_seconds) {
            out.push(Diagnostic::error(
                "execution.workers.reconnect_window_seconds",
                "must be between 1 and 3600",
            ));
        }
        if let Some(binary) = &w.binary
            && !binary.is_absolute()
        {
            out.push(
                Diagnostic::error("execution.workers.binary", "must be an absolute path")
                    .with_hint("workers are spawned without a shell or PATH lookup"),
            );
        }
    }

    fn validate_delegation(&self, out: &mut Vec<Diagnostic>) {
        let d = &self.agent.delegation;
        if d.max_depth == 0 || d.max_depth > 16 {
            out.push(
                Diagnostic::error("agent.delegation.max_depth", "must be within 1..=16")
                    .with_hint("3 (the default) allows three layers of children below the root"),
            );
        }
        if d.max_children == 0 {
            out.push(Diagnostic::error(
                "agent.delegation.max_children",
                "must be at least 1",
            ));
        }
        if d.max_live_descendants == 0 {
            out.push(Diagnostic::error(
                "agent.delegation.max_live_descendants",
                "must be at least 1",
            ));
        }
        if d.max_children > d.max_live_descendants {
            out.push(Diagnostic::warning(
                "agent.delegation.max_children",
                "is larger than max_live_descendants, which caps it anyway",
            ));
        }
        if d.sweep_interval_seconds == 0 {
            out.push(Diagnostic::error(
                "agent.delegation.sweep_interval_seconds",
                "must be at least 1",
            ));
        }
        if d.max_timeout_seconds > 0 && d.default_timeout_seconds > d.max_timeout_seconds {
            out.push(Diagnostic::error(
                "agent.delegation.default_timeout_seconds",
                "must not exceed max_timeout_seconds",
            ));
        }
        for (i, w) in self.agent.definitions.trusted_workspaces.iter().enumerate() {
            if !w.is_absolute() {
                out.push(Diagnostic::error(
                    format!("agent.definitions.trusted_workspaces[{i}]"),
                    "must be an absolute path",
                ));
            }
        }
    }

    fn validate_background_work(&self, out: &mut Vec<Diagnostic>) {
        let b = &self.execution.background;
        for (name, v) in [
            ("max_tasks_per_session", u64::from(b.max_tasks_per_session)),
            ("max_tasks_global", u64::from(b.max_tasks_global)),
            (
                "max_notices_per_minute",
                u64::from(b.max_notices_per_minute),
            ),
            ("max_wakes_per_minute", u64::from(b.max_wakes_per_minute)),
            (
                "monitor_max_lines_per_event",
                u64::from(b.monitor_max_lines_per_event),
            ),
            ("monitor_batch_window_ms", b.monitor_batch_window_ms),
            ("monitor_default_timeout_ms", b.monitor_default_timeout_ms),
            ("monitor_max_timeout_ms", b.monitor_max_timeout_ms),
        ] {
            if v == 0 {
                out.push(Diagnostic::error(
                    format!("execution.background.{name}"),
                    "must be at least 1",
                ));
            }
        }
        if b.max_tasks_per_session > b.max_tasks_global {
            out.push(Diagnostic::error(
                "execution.background.max_tasks_per_session",
                "exceeds execution.background.max_tasks_global",
            ));
        }
        if b.max_log_bytes < 4096 {
            out.push(Diagnostic::error(
                "execution.background.max_log_bytes",
                "must be at least 4096",
            ));
        }
        if b.monitor_default_timeout_ms > b.monitor_max_timeout_ms {
            out.push(Diagnostic::error(
                "execution.background.monitor_default_timeout_ms",
                "exceeds execution.background.monitor_max_timeout_ms",
            ));
        }
    }

    fn validate_session_agent_execution_events(&self, out: &mut Vec<Diagnostic>) {
        self.validate_background_work(out);
        if self.session.max_concurrent_turns_per_session == 0 {
            out.push(Diagnostic::error(
                "session.max_concurrent_turns_per_session",
                "must be at least 1",
            ));
        }
        if self.session.default_execution_mode == ExecutionMode::Background
            && !self.server.background.enabled
        {
            out.push(
                Diagnostic::error(
                    "session.default_execution_mode",
                    "default mode is \"background\" but server.background.enabled is false",
                )
                .with_hint("enable server.background or use \"foreground\""),
            );
        }
        if self.agent.default_model.is_some() && self.agent.default_provider.is_none() {
            out.push(Diagnostic::warning(
                "agent.default_model",
                "default_model is set without agent.default_provider",
            ));
        }
        if let Some(p) = &self.agent.default_provider
            && !self.providers.is_empty()
            && !self.providers.iter().any(|c| &c.name == p)
        {
            out.push(
                Diagnostic::warning(
                    "agent.default_provider",
                    format!("provider `{p}` is not defined under [[providers]]"),
                )
                .with_hint("add a [[providers]] entry with this name"),
            );
        }
        self.validate_delegation(out);
        if self.execution.command_timeout_seconds == 0 {
            out.push(Diagnostic::error(
                "execution.command_timeout_seconds",
                "must be at least 1",
            ));
        }
        for (i, name) in self.execution.env_passthrough.iter().enumerate() {
            if !valid_env_name(name) {
                out.push(Diagnostic::error(
                    format!("execution.env_passthrough[{i}]"),
                    format!("`{name}` is not a valid environment variable name"),
                ));
            }
        }
        self.validate_workers(out);
        if self.events.snapshot_interval == 0 {
            out.push(Diagnostic::error(
                "events.snapshot_interval",
                "must be at least 1",
            ));
        }
        if self.permissions.default_policy == PermissionPolicy::Allow {
            out.push(
                Diagnostic::warning(
                    "permissions.default_policy",
                    "\"allow\" runs unmatched operations without asking",
                )
                .with_hint("prefer \"ask\" and add explicit allow rules"),
            );
        }
        if self.permissions.allow_bypass_mode {
            out.push(
                Diagnostic::warning(
                    "permissions.allow_bypass_mode",
                    "sessions may switch to the `bypass` permission mode, which runs every action \
                     policy would ask about without approval",
                )
                .with_hint("keep it off unless the daemon runs in a disposable sandbox"),
            );
        }
        for (i, rule) in self.permissions.rules.iter().enumerate() {
            let base = format!("permissions.rules[{i}]");
            let tool = rule.tool.as_deref().map(str::trim);
            if rule.category.is_none() && tool.is_none() {
                out.push(
                    Diagnostic::error(
                        base.clone(),
                        "a rule needs `category` or `tool` (a rule without either would match everything)",
                    )
                    .with_hint("use permissions.default_policy for the catch-all"),
                );
            }
            if let Some(category) = &rule.category
                && !crate::model::PERMISSION_CATEGORIES.contains(&category.as_str())
            {
                out.push(
                    Diagnostic::error(
                        format!("{base}.category"),
                        format!("unknown permission category `{category}`"),
                    )
                    .with_hint(format!(
                        "one of: {}",
                        crate::model::PERMISSION_CATEGORIES.join(", ")
                    )),
                );
            }
            if tool.is_some_and(str::is_empty) {
                out.push(Diagnostic::error(
                    format!("{base}.tool"),
                    "tool name must not be empty",
                ));
            }
        }
    }

    fn validate_observability(&self, out: &mut Vec<Diagnostic>) {
        check_log_level(&self.observability.log_level, out);
        if !self.observability.redaction.enabled {
            out.push(
                Diagnostic::warning(
                    "observability.redaction.enabled",
                    "log redaction is disabled; secrets may reach logs",
                )
                .with_hint("leave redaction enabled outside controlled debugging"),
            );
        }
        for (i, pat) in self
            .observability
            .redaction
            .extra_patterns
            .iter()
            .enumerate()
        {
            if pat.is_empty() {
                out.push(Diagnostic::error(
                    format!("observability.redaction.extra_patterns[{i}]"),
                    "pattern must not be empty (it would match everywhere)",
                ));
            }
        }
        if self
            .observability
            .log_dir
            .as_ref()
            .is_some_and(|p| p.as_os_str().is_empty())
        {
            out.push(Diagnostic::error(
                "observability.log_dir",
                "path must not be empty",
            ));
        }
    }

    fn validate_providers(&self, out: &mut Vec<Diagnostic>) {
        let mut seen = HashSet::new();
        for (i, p) in self.providers.iter().enumerate() {
            let base = format!("providers[{i}]");
            if p.name.trim().is_empty() {
                out.push(Diagnostic::error(
                    format!("{base}.name"),
                    "provider name must not be empty",
                ));
            } else if !seen.insert(p.name.as_str()) {
                out.push(Diagnostic::error(
                    format!("{base}.name"),
                    format!("duplicate provider name `{}`", p.name),
                ));
            }
            if p.kind.trim().is_empty() {
                out.push(Diagnostic::error(
                    format!("{base}.kind"),
                    "provider kind must not be empty",
                ));
            }
            if let Some(url) = &p.base_url {
                check_http_url(&format!("{base}.base_url"), url, out);
            }
            if let Some(k) = &p.api_key {
                check_credential(&format!("{base}.api_key"), k, out);
            }
            if p.request_timeout_seconds == 0 {
                out.push(Diagnostic::error(
                    format!("{base}.request_timeout_seconds"),
                    "must be at least 1",
                ));
            }
        }
    }

    fn validate_mcp(&self, out: &mut Vec<Diagnostic>) {
        let mut seen = HashSet::new();
        for (i, s) in self.mcp.servers.iter().enumerate() {
            let base = format!("mcp.servers[{i}]");
            if s.name.trim().is_empty() {
                out.push(Diagnostic::error(
                    format!("{base}.name"),
                    "server name must not be empty",
                ));
            } else if !valid_mcp_server_name(&s.name) {
                out.push(
                    Diagnostic::error(
                        format!("{base}.name"),
                        format!("invalid MCP server name `{}`", s.name),
                    )
                    .with_hint(
                        "use 1-32 letters, digits, `-` or `_` (no `__`); it becomes part of tool names (`mcp__<server>__<tool>`)",
                    ),
                );
            } else if !seen.insert(s.name.as_str()) {
                out.push(Diagnostic::error(
                    format!("{base}.name"),
                    format!("duplicate MCP server name `{}`", s.name),
                ));
            }
            match s.transport {
                McpTransport::Stdio => {
                    if s.command.as_deref().is_none_or(|c| c.trim().is_empty()) {
                        out.push(Diagnostic::error(
                            format!("{base}.command"),
                            "stdio transport requires a command",
                        ));
                    }
                    if s.url.is_some() {
                        out.push(Diagnostic::warning(
                            format!("{base}.url"),
                            "ignored for the stdio transport",
                        ));
                    }
                }
                McpTransport::Http => {
                    match &s.url {
                        None => out.push(Diagnostic::error(
                            format!("{base}.url"),
                            "http transport requires a url",
                        )),
                        Some(u) => check_http_url(&format!("{base}.url"), u, out),
                    }
                    if s.command.is_some() {
                        out.push(Diagnostic::warning(
                            format!("{base}.command"),
                            "ignored for the http transport",
                        ));
                    }
                }
            }
            for (k, r) in &s.env_refs {
                check_credential(&format!("{base}.env_refs.{k}"), r, out);
            }
            Self::validate_mcp_server_extras(&base, s, out);
        }
    }

    fn validate_mcp_server_extras(base: &str, s: &McpServerConfig, out: &mut Vec<Diagnostic>) {
        let stdio = s.transport == McpTransport::Stdio;
        for k in s.env.keys().chain(s.env_refs.keys()) {
            if !valid_env_name(k) {
                out.push(Diagnostic::error(
                    format!("{base}.env.{k}"),
                    format!("`{k}` is not a valid environment variable name"),
                ));
            }
        }
        for (i, k) in s.env_passthrough.iter().enumerate() {
            if !valid_env_name(k) {
                out.push(Diagnostic::error(
                    format!("{base}.env_passthrough[{i}]"),
                    format!("`{k}` is not a valid environment variable name"),
                ));
            }
        }
        for k in s.headers.keys().chain(s.header_refs.keys()) {
            if !valid_header_name(k) {
                out.push(Diagnostic::error(
                    format!("{base}.headers.{k}"),
                    format!("`{k}` is not a valid HTTP header name"),
                ));
            }
        }
        for (k, r) in &s.header_refs {
            check_credential(&format!("{base}.header_refs.{k}"), r, out);
        }
        if let Some(r) = &s.bearer_token {
            check_credential(&format!("{base}.bearer_token"), r, out);
        }
        let http_only =
            !s.headers.is_empty() || !s.header_refs.is_empty() || s.bearer_token.is_some();
        if stdio && http_only {
            out.push(Diagnostic::warning(
                format!("{base}.headers"),
                "headers and bearer_token are ignored for the stdio transport",
            ));
        }
        let stdio_only = s.cwd.is_some()
            || !s.args.is_empty()
            || !s.env.is_empty()
            || !s.env_refs.is_empty()
            || !s.env_passthrough.is_empty();
        if !stdio && stdio_only {
            out.push(Diagnostic::warning(
                format!("{base}.args"),
                "args, cwd and environment settings are ignored for the http transport",
            ));
        }
        if let Some(cwd) = &s.cwd
            && !cwd.is_absolute()
        {
            out.push(Diagnostic::error(
                format!("{base}.cwd"),
                "the working directory must be an absolute path",
            ));
        }
        for (field, value) in [
            ("startup_timeout_seconds", s.startup_timeout_seconds),
            ("request_timeout_seconds", s.request_timeout_seconds),
            ("tool_timeout_seconds", s.tool_timeout_seconds),
        ] {
            if value == 0 {
                out.push(Diagnostic::error(
                    format!("{base}.{field}"),
                    "must be at least 1",
                ));
            }
        }
        for (field, globs) in [
            ("allow_tools", &s.allow_tools),
            ("deny_tools", &s.deny_tools),
            ("read_only_tools", &s.read_only_tools),
        ] {
            for (i, g) in globs.iter().enumerate() {
                if g.trim().is_empty() || g.len() > 256 || g.chars().any(char::is_control) {
                    out.push(Diagnostic::error(
                        format!("{base}.{field}[{i}]"),
                        "a tool pattern must be 1-256 printable characters",
                    ));
                }
            }
        }
    }

    fn validate_resilience(&self, out: &mut Vec<Diagnostic>) {
        let r = &self.retry;
        if r.max_attempts == 0 {
            out.push(Diagnostic::error(
                "retry.max_attempts",
                "must be at least 1 (1 disables retries)",
            ));
        }
        if r.initial_backoff_ms > r.max_backoff_ms {
            out.push(Diagnostic::error(
                "retry.initial_backoff_ms",
                format!(
                    "initial backoff ({}ms) exceeds max_backoff_ms ({}ms)",
                    r.initial_backoff_ms, r.max_backoff_ms
                ),
            ));
        }
        if !r.multiplier.is_finite() || r.multiplier < 1.0 {
            out.push(Diagnostic::error(
                "retry.multiplier",
                "must be a finite number >= 1.0",
            ));
        }
        if !r.budget_token_ratio.is_finite() || !(0.0..=1.0).contains(&r.budget_token_ratio) {
            out.push(Diagnostic::error(
                "retry.budget_token_ratio",
                "must be between 0.0 and 1.0",
            ));
        }
        let c = &self.circuit_breaker;
        for (name, v) in [
            ("failure_threshold", c.failure_threshold),
            ("success_threshold", c.success_threshold),
            ("half_open_max_calls", c.half_open_max_calls),
        ] {
            if v == 0 {
                out.push(Diagnostic::error(
                    format!("circuit_breaker.{name}"),
                    "must be at least 1",
                ));
            }
        }
        if c.open_duration_seconds == 0 {
            out.push(Diagnostic::error(
                "circuit_breaker.open_duration_seconds",
                "must be at least 1",
            ));
        }
        let s = &self.shutdown;
        if s.deadline_seconds == 0 {
            out.push(Diagnostic::error(
                "shutdown.deadline_seconds",
                "must be at least 1: shutdown must have a deadline",
            ));
        }
        if s.connection_drain_seconds > s.deadline_seconds {
            out.push(Diagnostic::error(
                "shutdown.connection_drain_seconds",
                "connection drain time exceeds the shutdown deadline",
            ));
        }
        let cp = &self.checkpoints;
        for (name, v) in [
            ("max_file_bytes", cp.max_file_bytes),
            ("keep_turns", u64::from(cp.keep_turns)),
            ("max_session_bytes", cp.max_session_bytes),
        ] {
            if v == 0 {
                out.push(Diagnostic::error(
                    format!("checkpoints.{name}"),
                    "must be at least 1",
                ));
            }
        }
        let sc = &self.scratch;
        if !(1..=8760).contains(&sc.orphan_retention_hours) {
            out.push(Diagnostic::error(
                "scratch.orphan_retention_hours",
                "must be between 1 and 8760",
            ));
        }
        if !(60..=86_400).contains(&sc.sweep_interval_seconds) {
            out.push(Diagnostic::error(
                "scratch.sweep_interval_seconds",
                "must be between 60 and 86400",
            ));
        }
        let m = &self.messaging;
        if m.max_body_bytes == 0 || m.max_body_bytes > 256 * 1024 {
            out.push(Diagnostic::error(
                "messaging.max_body_bytes",
                "must be between 1 and 262144",
            ));
        }
        for (name, v) in [
            ("rate_window_secs", m.rate_window_secs),
            ("max_hops", u64::from(m.max_hops)),
            ("queue_cap", u64::from(m.queue_cap)),
            ("idle_watch_ttl_secs", m.idle_watch_ttl_secs),
            ("max_idle_watches", u64::from(m.max_idle_watches)),
        ] {
            if v == 0 {
                out.push(Diagnostic::error(
                    format!("messaging.{name}"),
                    "must be at least 1",
                ));
            }
        }
        let ins = &self.instructions;
        for (name, v) in [
            ("max_file_bytes", ins.max_file_bytes),
            ("on_demand_max_chars", ins.on_demand_max_chars),
            ("max_total_bytes", ins.max_total_bytes),
        ] {
            if v == 0 {
                out.push(Diagnostic::error(
                    format!("instructions.{name}"),
                    "must be at least 1",
                ));
            }
        }
        for (i, f) in ins.managed_files.iter().enumerate() {
            if !f.starts_with('/') {
                out.push(Diagnostic::error(
                    format!("instructions.managed_files[{i}]"),
                    "must be an absolute path",
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Severity;

    fn errors(c: &CraftConfig) -> Vec<Diagnostic> {
        c.validate()
            .into_iter()
            .filter(|d| d.severity == Severity::Error)
            .collect()
    }

    #[test]
    fn background_work_limits_are_validated() {
        let mut c = CraftConfig::default();
        c.execution.background.max_tasks_per_session = 0;
        c.execution.background.max_log_bytes = 10;
        c.execution.background.monitor_default_timeout_ms = 10;
        c.execution.background.monitor_max_timeout_ms = 5;
        let paths: Vec<String> = errors(&c).into_iter().map(|d| d.path).collect();
        for p in [
            "execution.background.max_tasks_per_session",
            "execution.background.max_log_bytes",
            "execution.background.monitor_default_timeout_ms",
        ] {
            assert!(paths.iter().any(|x| x == p), "{p} in {paths:?}");
        }
        c.execution.background = BackgroundWorkConfig {
            max_tasks_per_session: 40,
            ..BackgroundWorkConfig::default()
        };
        assert!(
            errors(&c)
                .iter()
                .any(|d| d.path == "execution.background.max_tasks_per_session")
        );
    }

    #[test]
    fn scratch_ranges_are_validated() {
        let mut c = CraftConfig::default();
        c.scratch.orphan_retention_hours = 0;
        c.scratch.sweep_interval_seconds = 5;
        let paths: Vec<String> = errors(&c).into_iter().map(|d| d.path).collect();
        assert!(paths.contains(&"scratch.orphan_retention_hours".to_owned()));
        assert!(paths.contains(&"scratch.sweep_interval_seconds".to_owned()));
        c.scratch = ScratchConfig {
            orphan_retention_hours: 8760,
            sweep_interval_seconds: 86_400,
            warn_bytes: 0,
            ..ScratchConfig::default()
        };
        assert!(errors(&c).is_empty());
    }

    #[test]
    fn scratch_section_parses_and_rejects_unknown_modes() {
        let c: CraftConfig = toml::from_str(
            "[scratch]\nenabled = false\nauto_approve = \"files\"\norphan_retention_hours = 24\n",
        )
        .unwrap();
        assert!(!c.scratch.enabled);
        assert_eq!(c.scratch.auto_approve, ScratchAutoApprove::Files);
        assert_eq!(c.scratch.orphan_retention_hours, 24);
        assert_eq!(c.scratch.sweep_interval_seconds, 3600);
        assert!(
            toml::from_str::<CraftConfig>("[scratch]\nauto_approve = \"everything\"\n").is_err()
        );
        let d = ScratchConfig::default();
        assert!(d.enabled);
        assert_eq!(d.auto_approve, ScratchAutoApprove::FilesAndShell);
    }

    #[test]
    fn default_config_is_valid_and_quiet() {
        assert_eq!(CraftConfig::default().validate(), vec![]);
    }

    #[test]
    fn loopback_detection() {
        for h in [
            "127.0.0.1",
            "::1",
            "[::1]",
            "localhost",
            "LOCALHOST",
            "127.5.5.5",
            "::ffff:127.0.0.1",
        ] {
            assert!(is_loopback_host(h), "{h}");
        }
        for h in [
            "0.0.0.0",
            "::",
            "192.168.1.2",
            "example.com",
            "",
            "10.0.0.1",
        ] {
            assert!(!is_loopback_host(h), "{h}");
        }
    }

    #[test]
    fn remote_bind_requires_opt_in_and_auth() {
        let mut c = CraftConfig::default();
        c.server.host = "0.0.0.0".into();
        let e = errors(&c);
        assert!(
            e.iter()
                .any(|d| d.path == "server.host" && d.message.contains("explicit opt-in"))
        );

        c.server.allow_remote = true;
        let e = errors(&c);
        assert!(e.iter().any(|d| d.path == "server.auth.mode"));

        c.server.auth.mode = AuthMode::Token;
        let e = errors(&c);
        assert!(e.iter().any(|d| d.path == "server.auth.token"));

        c.server.auth.token = Some(CredentialRef::Env("CRAFT_TOKEN".into()));
        assert!(errors(&c).is_empty());
    }

    #[test]
    fn worker_pool_settings_are_bounded() {
        let mut c = CraftConfig::default();
        assert_eq!(c.execution.workers.mode, crate::WorkerMode::InProcess);
        c.execution.workers.mode = crate::WorkerMode::Process;
        assert!(errors(&c).is_empty(), "process mode with defaults is valid");
        c.execution.workers.count = 0;
        c.execution.workers.capacity = 0;
        c.execution.workers.restart_backoff_ms = 1;
        c.execution.workers.reconnect_window_seconds = 0;
        c.execution.workers.binary = Some("craft-worker".into());
        let paths: Vec<String> = errors(&c).into_iter().map(|d| d.path).collect();
        for p in [
            "execution.workers.count",
            "execution.workers.capacity",
            "execution.workers.restart_backoff_ms",
            "execution.workers.reconnect_window_seconds",
            "execution.workers.binary",
        ] {
            assert!(paths.iter().any(|x| x == p), "{p} not reported: {paths:?}");
        }
        let toml = "[execution.workers]\nmode = \"process\"\ncount = 3\n";
        let parsed: CraftConfig = toml::from_str(toml).unwrap();
        assert_eq!(parsed.execution.workers.mode, crate::WorkerMode::Process);
        assert_eq!(parsed.execution.workers.count, 3);
        assert!(
            toml::from_str::<CraftConfig>("[execution.workers]\nmode = \"threads\"\n").is_err()
        );
    }

    #[test]
    fn heartbeat_must_be_below_lease_ttl() {
        let mut c = CraftConfig::default();
        c.server.background.heartbeat_interval_seconds = 30;
        c.server.background.lease_ttl_seconds = 30;
        let e = errors(&c);
        assert!(
            e.iter()
                .any(|d| d.path == "server.background.lease_ttl_seconds")
        );
    }

    #[test]
    fn short_lease_warns() {
        let mut c = CraftConfig::default();
        c.server.background.heartbeat_interval_seconds = 10;
        c.server.background.lease_ttl_seconds = 15;
        let d = c.validate();
        assert!(
            d.iter().any(|d| d.severity == Severity::Warning
                && d.path == "server.background.lease_ttl_seconds")
        );
        assert!(!crate::has_errors(&d));
    }

    #[test]
    fn worker_timeout_bounded_by_shutdown_deadline() {
        let mut c = CraftConfig::default();
        c.shutdown.deadline_seconds = 10;
        assert!(
            errors(&c)
                .iter()
                .any(|d| d.path.ends_with("worker_shutdown_timeout_seconds"))
        );
    }

    #[test]
    fn database_rules() {
        let mut c = CraftConfig::default();
        c.database.backend = DatabaseBackend::Postgres;
        assert!(errors(&c).iter().any(|d| d.path == "database.url"));
        c.database.url = Some("mysql://x".into());
        assert!(errors(&c).iter().any(|d| d.path == "database.url"));
        c.database.url = Some("postgres://craft@localhost/craft".into());
        c.database.password = Some(CredentialRef::Env("PGPASSWORD".into()));
        assert!(errors(&c).is_empty());
    }

    #[test]
    fn credential_refs_are_checked() {
        let mut c = CraftConfig::default();
        c.providers.push(ProviderConfig {
            name: "a".into(),
            kind: "k".into(),
            api_key: Some(CredentialRef::Env("not valid!".into())),
            ..Default::default()
        });
        assert!(
            errors(&c)
                .iter()
                .any(|d| d.path == "providers[0].api_key.env")
        );
    }

    #[test]
    fn delegation_limits_are_validated() {
        let mut c = CraftConfig::default();
        assert_eq!(c.agent.delegation.max_depth, 3);
        assert_eq!(c.agent.delegation.max_live_descendants, 20);
        assert!(
            !c.validate()
                .iter()
                .any(|d| d.path.starts_with("agent.delegation"))
        );
        c.agent.delegation.max_depth = 0;
        c.agent.delegation.max_live_descendants = 0;
        c.agent.delegation.default_timeout_seconds = 100;
        c.agent.delegation.max_timeout_seconds = 10;
        c.agent.definitions.trusted_workspaces = vec!["relative".into()];
        let paths: Vec<_> = c.validate().into_iter().map(|d| d.path).collect();
        for p in [
            "agent.delegation.max_depth",
            "agent.delegation.max_live_descendants",
            "agent.delegation.default_timeout_seconds",
            "agent.definitions.trusted_workspaces[0]",
        ] {
            assert!(paths.iter().any(|x| x == p), "{p} missing in {paths:?}");
        }
    }

    #[test]
    fn providers_and_agent_cross_checks() {
        let mut c = CraftConfig::default();
        c.providers.push(ProviderConfig {
            name: "a".into(),
            kind: "k".into(),
            ..Default::default()
        });
        c.providers.push(ProviderConfig {
            name: "a".into(),
            kind: "k".into(),
            ..Default::default()
        });
        assert!(
            errors(&c)
                .iter()
                .any(|d| d.message.contains("duplicate provider"))
        );
        c.providers.pop();
        c.agent.default_provider = Some("missing".into());
        assert!(
            c.validate()
                .iter()
                .any(|d| d.path == "agent.default_provider")
        );
        c.agent.default_provider = Some("a".into());
        assert!(c.validate().is_empty());
    }

    #[test]
    fn mcp_transport_requirements() {
        let mut c = CraftConfig::default();
        c.mcp.servers.push(McpServerConfig {
            name: "s".into(),
            ..Default::default()
        });
        assert!(
            errors(&c)
                .iter()
                .any(|d| d.path == "mcp.servers[0].command")
        );
        c.mcp.servers[0].transport = McpTransport::Http;
        assert!(errors(&c).iter().any(|d| d.path == "mcp.servers[0].url"));
        c.mcp.servers[0].url = Some("https://mcp.example/".into());
        assert!(errors(&c).is_empty());
    }

    #[test]
    fn mcp_server_names_headers_env_and_limits() {
        let mut c = CraftConfig::default();
        c.mcp.servers.push(McpServerConfig {
            name: "bad name".into(),
            command: Some("srv".into()),
            cwd: Some("relative/dir".into()),
            env_passthrough: vec!["NOT VALID".into()],
            tool_timeout_seconds: 0,
            deny_tools: vec![String::new()],
            ..Default::default()
        });
        c.mcp.servers[0].env.insert("1BAD".into(), "x".into());
        let paths: Vec<String> = errors(&c).into_iter().map(|d| d.path).collect();
        for expected in [
            "mcp.servers[0].name",
            "mcp.servers[0].cwd",
            "mcp.servers[0].env_passthrough[0]",
            "mcp.servers[0].tool_timeout_seconds",
            "mcp.servers[0].deny_tools[0]",
            "mcp.servers[0].env.1BAD",
        ] {
            assert!(
                paths.iter().any(|p| p == expected),
                "{expected} not in {paths:?}"
            );
        }
        let mut c = CraftConfig::default();
        c.mcp.servers.push(McpServerConfig {
            name: "a__b".into(),
            transport: McpTransport::Http,
            url: Some("https://mcp.example/".into()),
            bearer_token: Some(CredentialRef::Env("MCP_TOKEN".into())),
            ..Default::default()
        });
        c.mcp.servers[0]
            .headers
            .insert("bad header".into(), "v".into());
        let paths: Vec<String> = errors(&c).into_iter().map(|d| d.path).collect();
        assert!(
            paths.contains(&"mcp.servers[0].name".to_owned()),
            "{paths:?}"
        );
        assert!(
            paths.contains(&"mcp.servers[0].headers.bad header".to_owned()),
            "{paths:?}"
        );
        c.mcp.servers[0].name = "github-2".into();
        c.mcp.servers[0].headers.clear();
        c.mcp.servers[0]
            .headers
            .insert("X-Client".into(), "craft".into());
        assert!(errors(&c).is_empty(), "{:?}", errors(&c));
    }

    #[test]
    fn log_level_validation() {
        let mut c = CraftConfig::default();
        c.observability.log_level = "info,craft_runtime=debug".into();
        assert!(c.validate().is_empty());
        c.observability.log_level = "craft=loud".into();
        assert!(
            errors(&c)
                .iter()
                .any(|d| d.path == "observability.log_level")
        );
        c.observability.log_level = String::new();
        assert!(!errors(&c).is_empty());
    }

    #[test]
    fn retry_and_breaker_ranges() {
        let mut c = CraftConfig::default();
        c.retry.max_attempts = 0;
        c.retry.initial_backoff_ms = 10_000;
        c.retry.max_backoff_ms = 1_000;
        c.retry.multiplier = 0.5;
        c.circuit_breaker.failure_threshold = 0;
        let paths: Vec<_> = errors(&c).into_iter().map(|d| d.path).collect();
        for p in [
            "retry.max_attempts",
            "retry.initial_backoff_ms",
            "retry.multiplier",
            "circuit_breaker.failure_threshold",
        ] {
            assert!(paths.iter().any(|x| x == p), "missing {p} in {paths:?}");
        }
    }

    #[test]
    fn permission_rules_are_validated() {
        use crate::model::PermissionRuleConfig;
        let mut c = CraftConfig::default();
        c.permissions.rules = vec![
            PermissionRuleConfig {
                tool: Some("fs_read".into()),
                effect: PermissionPolicy::Allow,
                ..PermissionRuleConfig::default()
            },
            PermissionRuleConfig {
                category: Some("shell_execution".into()),
                ..PermissionRuleConfig::default()
            },
        ];
        assert!(
            !c.validate()
                .iter()
                .any(|d| d.path.starts_with("permissions.rules")),
            "valid rules must not produce diagnostics"
        );

        c.permissions.rules = vec![
            PermissionRuleConfig::default(),
            PermissionRuleConfig {
                category: Some("teleportation".into()),
                ..PermissionRuleConfig::default()
            },
            PermissionRuleConfig {
                tool: Some("  ".into()),
                ..PermissionRuleConfig::default()
            },
        ];
        let paths: Vec<_> = c
            .validate()
            .into_iter()
            .filter(|d| d.severity == Severity::Error)
            .map(|d| d.path)
            .collect();
        assert!(
            paths.contains(&"permissions.rules[0]".to_owned()),
            "{paths:?}"
        );
        assert!(paths.contains(&"permissions.rules[1].category".to_owned()));
        assert!(paths.contains(&"permissions.rules[2].tool".to_owned()));
    }

    #[test]
    fn permission_rules_parse_from_toml() {
        let c: CraftConfig = toml::from_str(
            r#"
            [permissions]
            default_policy = "ask"

            [[permissions.rules]]
            tool = "fs_read"
            effect = "allow"

            [[permissions.rules]]
            category = "shell_execution"
            effect = "deny"
            "#,
        )
        .unwrap();
        assert_eq!(c.permissions.rules.len(), 2);
        assert_eq!(c.permissions.rules[0].tool.as_deref(), Some("fs_read"));
        assert_eq!(c.permissions.rules[0].effect, PermissionPolicy::Allow);
        assert_eq!(c.permissions.rules[1].effect, PermissionPolicy::Deny);
    }

    #[test]
    fn permissive_defaults_warn() {
        let mut c = CraftConfig::default();
        c.permissions.default_policy = PermissionPolicy::Allow;
        c.observability.redaction.enabled = false;
        let w: Vec<_> = c.validate().into_iter().map(|d| d.path).collect();
        assert!(w.contains(&"permissions.default_policy".to_owned()));
        assert!(w.contains(&"observability.redaction.enabled".to_owned()));
    }

    #[test]
    fn version_checks() {
        let c = CraftConfig {
            config_version: 99,
            ..CraftConfig::default()
        };
        assert!(errors(&c).iter().any(|d| d.path == "config_version"));
    }
}
