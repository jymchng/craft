//! Structural validation of raw (merged) TOML: unknown keys with did-you-mean
//! suggestions, deprecated keys, literal secrets, and per-key type errors.
//!
//! The key schema below is hand-maintained; a unit test compares it against the
//! serialised shape of [`CraftConfig`] so the two cannot drift silently.

use toml::{Table, Value};

use crate::diagnostic::Diagnostic;
use crate::model::CraftConfig;

/// Shape of a configuration node.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Node {
    /// Scalar or array of scalars.
    Leaf,
    /// Table with a fixed key set.
    Table(&'static [(&'static str, Node)]),
    /// Array of tables sharing one fixed key set.
    TableArray(&'static [(&'static str, Node)]),
    /// Table with user-defined keys whose values are plain strings.
    StringMap,
    /// Table with user-defined keys whose values are credential references.
    CredentialMap,
}

const CRED_REF: &[(&str, Node)] = &[
    ("env", Node::Leaf),
    ("keyring", Node::Leaf),
    ("file", Node::Leaf),
];

const BACKGROUND: &[(&str, Node)] = &[
    ("enabled", Node::Leaf),
    ("heartbeat_interval_seconds", Node::Leaf),
    ("worker_shutdown_timeout_seconds", Node::Leaf),
    ("lease_ttl_seconds", Node::Leaf),
    ("missed_heartbeat_threshold", Node::Leaf),
];
const AUTH: &[(&str, Node)] = &[("mode", Node::Leaf), ("token", Node::Table(CRED_REF))];
const SERVER: &[(&str, Node)] = &[
    ("host", Node::Leaf),
    ("port", Node::Leaf),
    ("unix_socket", Node::Leaf),
    ("allow_remote", Node::Leaf),
    ("auth", Node::Table(AUTH)),
    ("background", Node::Table(BACKGROUND)),
];
const DATABASE: &[(&str, Node)] = &[
    ("backend", Node::Leaf),
    ("path", Node::Leaf),
    ("url", Node::Leaf),
    ("password", Node::Table(CRED_REF)),
];
const SESSION: &[(&str, Node)] = &[
    ("default_execution_mode", Node::Leaf),
    ("allow_multiple_attachments", Node::Leaf),
    ("max_concurrent_turns_per_session", Node::Leaf),
];
const DELEGATION: &[(&str, Node)] = &[
    ("max_depth", Node::Leaf),
    ("max_children", Node::Leaf),
    ("max_live_descendants", Node::Leaf),
    ("default_timeout_seconds", Node::Leaf),
    ("max_timeout_seconds", Node::Leaf),
    ("sweep_interval_seconds", Node::Leaf),
];
const DEFINITIONS: &[(&str, Node)] = &[
    ("enabled", Node::Leaf),
    ("user_dirs", Node::Leaf),
    ("trust_projects", Node::Leaf),
    ("trusted_workspaces", Node::Leaf),
];
const AGENT: &[(&str, Node)] = &[
    ("default_provider", Node::Leaf),
    ("default_model", Node::Leaf),
    ("default_reasoning_effort", Node::Leaf),
    ("delegation", Node::Table(DELEGATION)),
    ("definitions", Node::Table(DEFINITIONS)),
];
const WORKERS: &[(&str, Node)] = &[
    ("mode", Node::Leaf),
    ("count", Node::Leaf),
    ("capacity", Node::Leaf),
    ("restart_backoff_ms", Node::Leaf),
    ("reconnect_window_seconds", Node::Leaf),
    ("binary", Node::Leaf),
];
const EXECUTION_BACKGROUND: &[(&str, Node)] = &[
    ("max_tasks_per_session", Node::Leaf),
    ("max_tasks_global", Node::Leaf),
    ("max_log_bytes", Node::Leaf),
    ("log_retention_hours", Node::Leaf),
    ("max_notices_per_minute", Node::Leaf),
    ("max_wakes_per_minute", Node::Leaf),
    ("notice_tail_lines", Node::Leaf),
    ("monitor_max_lines_per_event", Node::Leaf),
    ("monitor_batch_window_ms", Node::Leaf),
    ("monitor_default_timeout_ms", Node::Leaf),
    ("monitor_max_timeout_ms", Node::Leaf),
    ("wake_on_exit", Node::Leaf),
];
const EXECUTION: &[(&str, Node)] = &[
    ("default_executor", Node::Leaf),
    ("command_timeout_seconds", Node::Leaf),
    ("env_passthrough", Node::Leaf),
    ("workers", Node::Table(WORKERS)),
    ("background", Node::Table(EXECUTION_BACKGROUND)),
];
const EVENTS: &[(&str, Node)] = &[
    ("retention_days", Node::Leaf),
    ("snapshot_interval", Node::Leaf),
];
const PERMISSION_RULE: &[(&str, Node)] = &[
    ("category", Node::Leaf),
    ("tool", Node::Leaf),
    ("effect", Node::Leaf),
];
const PERMISSIONS: &[(&str, Node)] = &[
    ("default_policy", Node::Leaf),
    ("rules", Node::TableArray(PERMISSION_RULE)),
    ("allow_bypass_mode", Node::Leaf),
    ("default_mode", Node::Leaf),
];
const REDACTION: &[(&str, Node)] = &[("enabled", Node::Leaf), ("extra_patterns", Node::Leaf)];
const OBSERVABILITY: &[(&str, Node)] = &[
    ("log_level", Node::Leaf),
    ("log_format", Node::Leaf),
    ("log_to_file", Node::Leaf),
    ("log_dir", Node::Leaf),
    ("log_rotation", Node::Leaf),
    ("tracing_enabled", Node::Leaf),
    ("metrics_enabled", Node::Leaf),
    ("redaction", Node::Table(REDACTION)),
];
const PROVIDER: &[(&str, Node)] = &[
    ("name", Node::Leaf),
    ("kind", Node::Leaf),
    ("base_url", Node::Leaf),
    ("api_key", Node::Table(CRED_REF)),
    ("default_model", Node::Leaf),
    ("request_timeout_seconds", Node::Leaf),
    ("enabled", Node::Leaf),
];
const MCP_SERVER: &[(&str, Node)] = &[
    ("name", Node::Leaf),
    ("transport", Node::Leaf),
    ("command", Node::Leaf),
    ("args", Node::Leaf),
    ("cwd", Node::Leaf),
    ("url", Node::Leaf),
    ("env", Node::StringMap),
    ("env_refs", Node::CredentialMap),
    ("env_passthrough", Node::Leaf),
    ("headers", Node::StringMap),
    ("header_refs", Node::CredentialMap),
    ("bearer_token", Node::Table(CRED_REF)),
    ("enabled", Node::Leaf),
    ("connect", Node::Leaf),
    ("startup_timeout_seconds", Node::Leaf),
    ("request_timeout_seconds", Node::Leaf),
    ("tool_timeout_seconds", Node::Leaf),
    ("max_restarts", Node::Leaf),
    ("allow_tools", Node::Leaf),
    ("deny_tools", Node::Leaf),
    ("read_only_tools", Node::Leaf),
    ("trust", Node::Leaf),
];
const MCP: &[(&str, Node)] = &[("servers", Node::TableArray(MCP_SERVER))];
const RETRY: &[(&str, Node)] = &[
    ("max_attempts", Node::Leaf),
    ("initial_backoff_ms", Node::Leaf),
    ("max_backoff_ms", Node::Leaf),
    ("multiplier", Node::Leaf),
    ("jitter", Node::Leaf),
    ("budget_max_tokens", Node::Leaf),
    ("budget_token_ratio", Node::Leaf),
];
const CIRCUIT_BREAKER: &[(&str, Node)] = &[
    ("failure_threshold", Node::Leaf),
    ("success_threshold", Node::Leaf),
    ("open_duration_seconds", Node::Leaf),
    ("half_open_max_calls", Node::Leaf),
];
const SHUTDOWN: &[(&str, Node)] = &[
    ("deadline_seconds", Node::Leaf),
    ("connection_drain_seconds", Node::Leaf),
    ("process_policy", Node::Leaf),
];

const TUI_KEYBINDING: &[(&str, Node)] = &[
    ("scope", Node::Leaf),
    ("chord", Node::Leaf),
    ("command", Node::Leaf),
];
const TUI_THEME: &[(&str, Node)] = &[
    ("id", Node::Leaf),
    ("base", Node::Leaf),
    ("tokens", Node::StringMap),
];
const TUI: &[(&str, Node)] = &[
    ("theme", Node::Leaf),
    ("animations", Node::Leaf),
    ("reduced_motion", Node::Leaf),
    ("mouse", Node::Leaf),
    ("bell", Node::Leaf),
    ("status_line", Node::Leaf),
    ("default_screen", Node::Leaf),
    ("ascii", Node::Leaf),
    ("color", Node::Leaf),
    ("toast_secs", Node::Leaf),
    ("refresh_secs", Node::Leaf),
    ("markdown", Node::Leaf),
    ("syntax_highlighting", Node::Leaf),
    ("expand_tool_output", Node::Leaf),
    ("tool_preview_lines", Node::Leaf),
    ("text_measure", Node::Leaf),
    ("composer_max_rows", Node::Leaf),
    ("paste_collapse_lines", Node::Leaf),
    ("alternate_screen", Node::Leaf),
    ("keyboard_enhancement", Node::Leaf),
    ("editor_mode", Node::Leaf),
    ("left_opens_hub", Node::Leaf),
    ("hub_refresh_secs", Node::Leaf),
    ("hub_pins", Node::Leaf),
    ("keybindings", Node::TableArray(TUI_KEYBINDING)),
    ("themes", Node::TableArray(TUI_THEME)),
];
const CHECKPOINTS: &[(&str, Node)] = &[
    ("enabled", Node::Leaf),
    ("max_file_bytes", Node::Leaf),
    ("keep_turns", Node::Leaf),
    ("max_session_bytes", Node::Leaf),
    ("skip_binary", Node::Leaf),
    ("ignored_dirs", Node::Leaf),
];

const MESSAGING: &[(&str, Node)] = &[
    ("max_body_bytes", Node::Leaf),
    ("rate_limit", Node::Leaf),
    ("rate_window_secs", Node::Leaf),
    ("duplicate_window_secs", Node::Leaf),
    ("max_hops", Node::Leaf),
    ("queue_cap", Node::Leaf),
    ("idle_watch_ttl_secs", Node::Leaf),
    ("max_idle_watches", Node::Leaf),
];

const INSTRUCTIONS: &[(&str, Node)] = &[
    ("enabled", Node::Leaf),
    ("sources", Node::Leaf),
    ("exclude", Node::Leaf),
    ("max_file_bytes", Node::Leaf),
    ("on_demand_max_chars", Node::Leaf),
    ("max_total_bytes", Node::Leaf),
    ("managed_files", Node::Leaf),
];

pub(crate) const ROOT: &[(&str, Node)] = &[
    ("config_version", Node::Leaf),
    ("default_profile", Node::Leaf),
    ("server", Node::Table(SERVER)),
    ("database", Node::Table(DATABASE)),
    ("session", Node::Table(SESSION)),
    ("agent", Node::Table(AGENT)),
    ("execution", Node::Table(EXECUTION)),
    ("events", Node::Table(EVENTS)),
    ("permissions", Node::Table(PERMISSIONS)),
    ("observability", Node::Table(OBSERVABILITY)),
    ("providers", Node::TableArray(PROVIDER)),
    ("mcp", Node::Table(MCP)),
    ("retry", Node::Table(RETRY)),
    ("circuit_breaker", Node::Table(CIRCUIT_BREAKER)),
    ("shutdown", Node::Table(SHUTDOWN)),
    ("tui", Node::Table(TUI)),
    ("checkpoints", Node::Table(CHECKPOINTS)),
    ("messaging", Node::Table(MESSAGING)),
    ("instructions", Node::Table(INSTRUCTIONS)),
];

/// A deprecated configuration key.
#[derive(Debug, Clone)]
pub struct DeprecatedKey {
    /// Dotted path of the deprecated key.
    pub path: String,
    /// Replacement path, if any.
    pub replacement: Option<String>,
    /// Extra explanation.
    pub note: Option<String>,
}

/// Rules consulted by structural validation.
#[derive(Debug, Clone, Default)]
pub struct ValidationRules {
    /// Deprecated keys. They are accepted (not reported as unknown) but warned about.
    pub deprecated: Vec<DeprecatedKey>,
}

/// Runs structural checks on a merged raw table. `origin_of` annotates
/// diagnostics with the layer that set the key (see [`crate::Provenance`]).
pub fn check_structure(
    table: &Table,
    rules: &ValidationRules,
    origin_of: &dyn Fn(&str) -> Option<String>,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    walk_table(table, ROOT, "", rules, origin_of, &mut out);
    out
}

fn join(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_owned()
    } else {
        format!("{prefix}.{key}")
    }
}

fn annotate(
    mut d: Diagnostic,
    path: &str,
    origin_of: &dyn Fn(&str) -> Option<String>,
) -> Diagnostic {
    if let Some(o) = origin_of(path) {
        d.message = format!("{} (set by {o})", d.message);
    }
    d
}

fn walk_table(
    table: &Table,
    spec: &'static [(&'static str, Node)],
    prefix: &str,
    rules: &ValidationRules,
    origin_of: &dyn Fn(&str) -> Option<String>,
    out: &mut Vec<Diagnostic>,
) {
    for (key, value) in table {
        let path = join(prefix, key);
        if let Some(dep) = rules.deprecated.iter().find(|d| d.path == path) {
            let mut msg = format!("`{path}` is deprecated");
            if let Some(n) = &dep.note {
                msg.push_str(": ");
                msg.push_str(n);
            }
            let mut d = Diagnostic::warning(&path, msg);
            if let Some(r) = &dep.replacement {
                d = d.with_hint(format!("use `{r}` instead"));
            }
            out.push(annotate(d, &path, origin_of));
            continue;
        }
        match spec.iter().find(|(k, _)| k == key) {
            None => {
                let mut d = Diagnostic::error(&path, format!("unknown configuration key `{key}`"));
                let candidates: Vec<&str> = spec.iter().map(|(k, _)| *k).collect();
                let mut hint = suggest(key, &candidates)
                    .map(|s| format!("did you mean `{}`?", join(prefix, s)));
                if looks_like_secret_key(key) {
                    let extra = "credentials must be referenced, not embedded: use { env = \"VAR\" }, { keyring = \"service/account\" } or { file = \"/path\" }";
                    hint = Some(match hint {
                        Some(h) => format!("{h} {extra}"),
                        None => extra.to_owned(),
                    });
                }
                d.hint = hint;
                out.push(annotate(d, &path, origin_of));
            }
            Some((_, node)) => walk_value(value, *node, &path, rules, origin_of, out),
        }
    }
}

fn walk_value(
    value: &Value,
    node: Node,
    path: &str,
    rules: &ValidationRules,
    origin_of: &dyn Fn(&str) -> Option<String>,
    out: &mut Vec<Diagnostic>,
) {
    match (node, value) {
        (Node::Table(spec), Value::Table(t)) => walk_table(t, spec, path, rules, origin_of, out),
        (Node::TableArray(spec), Value::Array(items)) => {
            for (i, item) in items.iter().enumerate() {
                if let Value::Table(t) = item {
                    walk_table(t, spec, &format!("{path}[{i}]"), rules, origin_of, out);
                }
            }
        }
        (Node::StringMap, Value::Table(t)) => {
            for (k, v) in t {
                let p = join(path, k);
                if let Value::String(s) = v {
                    if looks_like_secret_key(k) && !s.is_empty() {
                        out.push(annotate(
                            Diagnostic::error(
                                &p,
                                format!("`{k}` looks like a secret but a literal value is configured"),
                            )
                            .with_hint(format!("move it to the matching credential map, e.g. `{k} = {{ env = \"VAR\" }}` under `{}`", match path.rsplit('.').next() { Some("headers") => "header_refs", _ => "env_refs" })),
                            &p,
                            origin_of,
                        ));
                    } else if let Some(kind) = detect_literal_secret(s) {
                        out.push(secret_diag(&p, kind, origin_of));
                    }
                }
            }
        }
        (Node::CredentialMap, Value::Table(t)) => {
            for (k, v) in t {
                if let Value::Table(ct) = v {
                    walk_table(ct, CRED_REF, &join(path, k), rules, origin_of, out);
                }
            }
        }
        (Node::Leaf, Value::String(s)) => {
            if let Some(kind) = detect_literal_secret(s) {
                out.push(secret_diag(path, kind, origin_of));
            }
        }
        (Node::Leaf, Value::Array(items)) => {
            for (i, item) in items.iter().enumerate() {
                if let Value::String(s) = item
                    && let Some(kind) = detect_literal_secret(s)
                {
                    out.push(secret_diag(&format!("{path}[{i}]"), kind, origin_of));
                }
            }
        }
        // Shape mismatches are reported by `find_type_errors`.
        _ => {}
    }
}

fn secret_diag(path: &str, kind: &str, origin_of: &dyn Fn(&str) -> Option<String>) -> Diagnostic {
    annotate(
        Diagnostic::error(path, format!("value looks like a literal secret ({kind})"))
            .with_hint(
                "never store secrets in configuration; reference them with { env = \"VAR\" }, { keyring = \"service/account\" } or { file = \"/path\" }",
            ),
        path,
        origin_of,
    )
}

/// Heuristic: does this key name suggest it holds a secret?
pub(crate) fn looks_like_secret_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    [
        "password",
        "passwd",
        "secret",
        "token",
        "api_key",
        "apikey",
        "api-key",
        "private_key",
        "credential",
        "authorization",
        "cookie",
    ]
    .iter()
    .any(|needle| k.contains(needle))
}

/// Heuristic detection of common literal credential formats.
pub(crate) fn detect_literal_secret(s: &str) -> Option<&'static str> {
    let t = s.trim();
    if t.contains("-----BEGIN") && t.contains("PRIVATE KEY") {
        return Some("private key block");
    }
    if t.starts_with("sk-") && t.len() >= 20 && !t.contains(char::is_whitespace) {
        return Some("API key");
    }
    if ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"]
        .iter()
        .any(|p| t.starts_with(p))
        && t.len() >= 30
    {
        return Some("GitHub token");
    }
    if t.starts_with("github_pat_") && t.len() >= 30 {
        return Some("GitHub token");
    }
    if t.len() > 10
        && t.starts_with("xox")
        && t.as_bytes().get(3).is_some_and(|b| b"abprs".contains(b))
        && t.as_bytes().get(4) == Some(&b'-')
    {
        return Some("Slack token");
    }
    if t.len() == 20
        && (t.starts_with("AKIA") || t.starts_with("ASIA"))
        && t.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return Some("AWS access key id");
    }
    if t.starts_with("AIza") && t.len() == 39 {
        return Some("Google API key");
    }
    if t.starts_with("eyJ") && t.matches('.').count() == 2 && t.len() > 30 {
        return Some("JWT");
    }
    if let Some(idx) = t.find("://") {
        let rest = &t[idx + 3..];
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if let Some((userinfo, _host)) = authority.rsplit_once('@')
            && let Some((_user, pass)) = userinfo.split_once(':')
            && !pass.is_empty()
            && !pass.starts_with("${")
        {
            return Some("URL with embedded password");
        }
    }
    None
}

/// Returns the candidate closest to `input` if it is plausibly a typo.
pub(crate) fn suggest<'a>(input: &str, candidates: &[&'a str]) -> Option<&'a str> {
    let input_l = input.to_ascii_lowercase();
    candidates
        .iter()
        .map(|c| (levenshtein(&input_l, &c.to_ascii_lowercase()), *c))
        .filter(|(d, c)| *d <= (c.len() / 3).max(2))
        .min_by_key(|(d, _)| *d)
        .map(|(_, c)| c)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur.push((prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Locates the most specific keys whose values cannot be deserialised into
/// [`CraftConfig`], so errors carry a path rather than a bare TOML message.
pub fn find_type_errors(table: &Table) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    probe_table(table, &mut Vec::new(), &mut out);
    out
}

fn nest(path: &[String], leaf: Value) -> Table {
    let mut value = leaf;
    for key in path.iter().rev() {
        let mut t = Table::new();
        t.insert(key.clone(), value);
        value = Value::Table(t);
    }
    match value {
        Value::Table(t) => t,
        _ => Table::new(),
    }
}

fn deserializes(path: &[String], value: &Value) -> Result<(), String> {
    nest(path, value.clone())
        .try_into::<CraftConfig>()
        .map(|_| ())
        .map_err(|e| {
            // Keep only the first line: toml's span rendering refers to a synthetic document.
            e.message().to_owned()
        })
}

fn probe_table(table: &Table, path: &mut Vec<String>, out: &mut Vec<Diagnostic>) {
    for (key, value) in table {
        path.push(key.clone());
        // Unknown keys are reported by `check_structure`; only probe known shapes.
        if let Err(msg) = deserializes(path, value) {
            match value {
                Value::Table(t) if !is_unprobeable(path) => {
                    let before = out.len();
                    probe_table(t, path, out);
                    if out.len() == before {
                        out.push(type_diag(path, &msg));
                    }
                }
                Value::Array(items) if items.iter().any(Value::is_table) => {
                    let mut found = false;
                    for (i, item) in items.iter().enumerate() {
                        if let Err(m) = deserializes(path, &Value::Array(vec![item.clone()])) {
                            let mut p = path.clone();
                            if let Some(last) = p.last_mut() {
                                *last = format!("{last}[{i}]");
                            }
                            out.push(type_diag(&p, &m));
                            found = true;
                        }
                    }
                    if !found {
                        out.push(type_diag(path, &msg));
                    }
                }
                _ => out.push(type_diag(path, &msg)),
            }
        }
        path.pop();
    }
}

/// Paths whose children are not independently deserialisable.
fn is_unprobeable(path: &[String]) -> bool {
    matches!(
        path.last().map(String::as_str),
        Some("token" | "password" | "api_key")
    )
}

fn type_diag(path: &[String], msg: &str) -> Diagnostic {
    Diagnostic::error(path.join("."), format!("invalid value: {msg}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Table {
        toml::from_str(s).unwrap()
    }

    fn structure(s: &str) -> Vec<Diagnostic> {
        check_structure(&parse(s), &ValidationRules::default(), &|_| None)
    }

    /// Collects every dotted key path of a JSON value, descending into objects
    /// and the first element of arrays (as `path[]`).
    fn json_paths(v: &serde_json::Value, prefix: &str, out: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(m) => {
                for (k, v) in m {
                    let p = join(prefix, k);
                    out.push(p.clone());
                    json_paths(v, &p, out);
                }
            }
            serde_json::Value::Array(a) => {
                if let Some(first) = a.first() {
                    json_paths(first, &format!("{prefix}[]"), out);
                }
            }
            _ => {}
        }
    }

    fn schema_paths(spec: &[(&str, Node)], prefix: &str, out: &mut Vec<String>) {
        for (k, node) in spec {
            let p = join(prefix, k);
            out.push(p.clone());
            match node {
                Node::Table(s) => schema_paths(s, &p, out),
                Node::TableArray(s) => schema_paths(s, &format!("{p}[]"), out),
                _ => {}
            }
        }
    }

    #[test]
    fn schema_matches_model() {
        use crate::model::*;
        let mut cfg = CraftConfig::default();
        cfg.server.unix_socket = Some("/s".into());
        cfg.server.auth.token = Some(CredentialRef::Env("T".into()));
        cfg.database.path = Some("/p".into());
        cfg.database.url = Some("postgres://h/db".into());
        cfg.database.password = Some(CredentialRef::Env("P".into()));
        cfg.agent.default_provider = Some("p".into());
        cfg.agent.default_model = Some("m".into());
        cfg.agent.default_reasoning_effort = Some(ReasoningEffortSetting::Low);
        cfg.permissions.default_mode = Some(PermissionModeSetting::Plan);
        cfg.default_profile = Some("work".into());
        cfg.observability.log_dir = Some("/l".into());
        cfg.execution.workers.binary = Some("/w".into());
        cfg.providers.push(ProviderConfig {
            base_url: Some("u".into()),
            api_key: Some(CredentialRef::Env("K".into())),
            default_model: Some("m".into()),
            ..Default::default()
        });
        cfg.mcp.servers.push(McpServerConfig {
            command: Some("c".into()),
            cwd: Some("/w".into()),
            url: Some("u".into()),
            bearer_token: Some(CredentialRef::Env("B".into())),
            ..Default::default()
        });
        cfg.permissions.rules.push(PermissionRuleConfig {
            category: Some("shell_execution".into()),
            tool: Some("shell_run".into()),
            ..Default::default()
        });
        cfg.tui = TuiSettings {
            theme: Some("dark".into()),
            animations: Some("full".into()),
            reduced_motion: Some(false),
            mouse: Some(false),
            bell: Some(false),
            status_line: Some(vec!["state".into()]),
            default_screen: Some("conversation".into()),
            ascii: Some(false),
            color: Some(true),
            toast_secs: Some(4),
            refresh_secs: Some(5),
            markdown: Some(true),
            syntax_highlighting: Some(true),
            expand_tool_output: Some(false),
            tool_preview_lines: Some(3),
            text_measure: Some(100),
            composer_max_rows: Some(8),
            paste_collapse_lines: Some(8),
            alternate_screen: Some(true),
            keyboard_enhancement: Some(true),
            editor_mode: Some("normal".into()),
            left_opens_hub: Some(true),
            hub_refresh_secs: Some(2),
            hub_pins: vec!["ses_00000000-0000-7000-8000-000000000000".into()],
            keybindings: vec![TuiKeybinding::default()],
            themes: vec![TuiTheme {
                base: Some("dark".into()),
                ..Default::default()
            }],
        };

        let json = serde_json::to_value(&cfg).unwrap();
        let mut model = Vec::new();
        json_paths(&json, "", &mut model);
        // Credential refs serialise as a single-key externally tagged object;
        // the schema lists all three variants, so drop the variant keys here.
        model.retain(|p| {
            !(p.ends_with(".token.env")
                || p.ends_with(".bearer_token.env")
                || p.ends_with(".password.env")
                || p.ends_with(".api_key.env"))
        });
        // Free-form maps are empty in the sample; nothing to drop for them.
        let mut schema = Vec::new();
        schema_paths(ROOT, "", &mut schema);
        schema.retain(|p| {
            !(p.contains(".token.")
                || p.contains(".bearer_token.")
                || p.contains(".password.")
                || p.contains(".api_key."))
        });
        model.sort();
        schema.sort();
        assert_eq!(model, schema, "schema.rs is out of sync with model.rs");
    }

    #[test]
    fn unknown_key_with_suggestion() {
        let d = structure("[server.background]\nheartbeat_interval_secnds = 5\n");
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].path, "server.background.heartbeat_interval_secnds");
        assert!(
            d[0].hint
                .as_deref()
                .unwrap()
                .contains("server.background.heartbeat_interval_seconds")
        );
    }

    #[test]
    fn unknown_section_and_array_element_keys() {
        let d = structure("[serverr]\nport = 1\n\n[[providers]]\nname = \"a\"\nkindd = \"x\"\n");
        let paths: Vec<_> = d.iter().map(|d| d.path.as_str()).collect();
        assert!(paths.contains(&"serverr"));
        assert!(paths.contains(&"providers[0].kindd"));
        assert!(
            d.iter()
                .find(|d| d.path == "serverr")
                .unwrap()
                .hint
                .as_ref()
                .unwrap()
                .contains("`server`")
        );
    }

    #[test]
    fn embedded_api_key_key_hints_at_credential_refs() {
        let d = structure("[[providers]]\nname = \"a\"\napi_secret = \"x\"\n");
        assert!(d[0].hint.as_deref().unwrap().contains("env ="));
    }

    #[test]
    fn literal_secrets_are_rejected_wherever_they_appear() {
        let d = structure("[agent]\ndefault_model = \"sk-abcdefghijklmnopqrstuvwxyz\"\n");
        assert!(
            d.iter()
                .any(|d| d.path == "agent.default_model" && d.message.contains("literal secret"))
        );
        let d = structure("[database]\nurl = \"postgres://bob:hunter2@db/craft\"\n");
        assert!(d.iter().any(|d| d.message.contains("embedded password")));
        let d = structure(
            "[[mcp.servers]]\nname=\"m\"\n[mcp.servers.env]\nGITHUB_TOKEN = \"abc\"\nPLAIN = \"ok\"\n",
        );
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].path, "mcp.servers[0].env.GITHUB_TOKEN");
        let d = structure(
            "[[mcp.servers]]\nname=\"m\"\n[mcp.servers.headers]\nAuthorization = \"Bearer abc\"\nX-Client = \"ok\"\n",
        );
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].path, "mcp.servers[0].headers.Authorization");
        assert!(d[0].hint.as_deref().unwrap().contains("header_refs"));
    }

    #[test]
    fn credential_references_are_fine() {
        let d = structure(
            "[[providers]]\nname=\"a\"\napi_key = { env = \"ANTHROPIC_API_KEY\" }\n[database]\nurl = \"postgres://bob@db/craft\"\n",
        );
        assert!(d.is_empty(), "{d:?}");
    }

    #[test]
    fn deprecated_keys_warn_and_are_not_unknown() {
        let rules = ValidationRules {
            deprecated: vec![DeprecatedKey {
                path: "server.bind".into(),
                replacement: Some("server.host".into()),
                note: None,
            }],
        };
        let d = check_structure(&parse("[server]\nbind = \"x\"\n"), &rules, &|_| None);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].severity, crate::Severity::Warning);
        assert!(d[0].hint.as_deref().unwrap().contains("server.host"));
    }

    #[test]
    fn origin_is_appended() {
        let d = check_structure(&parse("bogus = 1\n"), &ValidationRules::default(), &|p| {
            (p == "bogus").then(|| "user layer".to_owned())
        });
        assert!(d[0].message.ends_with("(set by user layer)"));
    }

    #[test]
    fn type_errors_have_paths() {
        let d = find_type_errors(&parse(
            "[server]\nport = \"abc\"\n[server.background]\nenabled = 3\n",
        ));
        let paths: Vec<_> = d.iter().map(|d| d.path.as_str()).collect();
        assert_eq!(paths, vec!["server.background.enabled", "server.port"]);
        let d = find_type_errors(&parse("[observability]\nlog_format = \"loud\"\n"));
        assert_eq!(d[0].path, "observability.log_format");
        let d = find_type_errors(&parse("[[providers]]\nname = 1\n"));
        assert_eq!(d[0].path, "providers[0]");
    }

    #[test]
    fn valid_config_has_no_type_errors() {
        assert!(
            find_type_errors(&parse(
                "[server]\nport = 1\n[database]\nbackend = \"postgres\"\n"
            ))
            .is_empty()
        );
    }

    #[test]
    fn suggestions() {
        assert_eq!(suggest("hots", &["host", "port"]), Some("host"));
        assert_eq!(suggest("zzzzzz", &["host", "port"]), None);
    }
}
