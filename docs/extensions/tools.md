# Tools

> Crate: `craft-tools`. Related: `docs/architecture/tool-execution.md`,
> `docs/architecture/permissions-and-approvals.md`, `docs/extensions/executors.md`; PRD 13, 34.5,
> 34.7; PRD 04 8.

A **tool** is a capability the model can call: read a file, run a command, fetch a URL. Built-in
tools, MCP tools and user-defined tools all implement one trait and register in one registry.
The runtime ([`ToolRuntime`](../architecture/tool-execution.md)) does everything that must be the
same for every tool, so a tool only describes itself, names the permission it needs, and does the
work.

## 1. What a tool is responsible for

| The tool | The runtime (never the tool) |
|---|---|
| declares identity, schema, permission categories, mode, timeout, side-effect class, replay policy (`ToolMeta`) | validates arguments (size, depth, JSON Schema) |
| maps **validated** arguments to one `ToolPermission` (category + path/command/URL) | calls `PermissionBroker::authorize`, handles Deny / Ask / approval |
| does the work through `ToolExecContext.executor` | persists the record and events, enforces timeout and cancellation |
| returns text/data in a `ToolOutput` | redacts, bounds, spills output to artifacts, stores the outcome |

## 2. The trait

```rust
#[async_trait]
pub trait Tool: Send + Sync + Debug {
    fn meta(&self) -> &ToolMeta;
    fn permission(&self, args: &Value, env: &PermissionEnv<'_>) -> Result<ToolPermission, ToolError>;
    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError>;
}
```

`ToolMeta` fields: `id: ToolId`, `name` (what the model calls; `[A-Za-z0-9_-]{1,64}`, unique),
`description`, `category: ToolCategory` (`Filesystem | Shell | Git | Search | Browser | Http | Mcp |
Agent | Custom`), `version`, `input_schema` (JSON Schema 2020-12), optional `output_schema`,
`permissions: Vec<PermissionCategory>`, `mode: ExecutionMode` (`Sync | LongRunning`), `timeout:
TimeoutPolicy { default, max }`, `side_effect: SideEffectClass`, `replay: ReplayPolicy`.

* **`permission()`** receives arguments that already passed the schema. It returns the *single*
  request the broker evaluates. The category must be one of `meta().permissions`; anything else is
  refused. Derive the target from the arguments (`Target::Path`, `Target::Command`,
  `Target::Network`, or `Target::None`). Use `PermissionEnv::resolve_path` for paths: it normalises
  lexically against the workspace root and rejects relative escapes, NUL and empty paths. Return an
  `Err(ToolError::InvalidArguments)` for arguments that are schema-valid but unusable; the call is
  rejected before any approval is requested.
* **`execute()`** runs only after authorization and after the durable `Running` record exists. Use
  `ctx.files()`, `ctx.commands()`, `ctx.exec_ctx(label)` and `ctx.resolve_path`. Honour
  `ctx.cancel`. Never use `std::fs`, `std::process`, `tokio::fs` or `tokio::process`.

## 3. Writing a tool

```rust
#[derive(Debug)]
struct WordCount { meta: ToolMeta }

impl WordCount {
    fn new() -> Result<Self, ValidationError> {
        let meta = ToolMeta::new(
            "word_count",
            ToolCategory::Custom,
            "Count the words in a workspace file.",
            json!({
                "type": "object",
                "properties": { "path": { "type": "string", "minLength": 1, "maxLength": 4096 } },
                "required": ["path"]
            }),
        )?
        .permissions([PermissionCategory::FilesystemRead])
        .side_effect(SideEffectClass::PureReadOnly)
        .replay(ReplayPolicy::ReplayRecordedResult);
        Ok(Self { meta })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args { path: String }

#[async_trait]
impl Tool for WordCount {
    fn meta(&self) -> &ToolMeta { &self.meta }

    fn permission(&self, args: &Value, env: &PermissionEnv<'_>) -> Result<ToolPermission, ToolError> {
        let a: Args = parse_args(args)?;
        let path = env.resolve_path(&a.path)?;
        Ok(ToolPermission::new(
            PermissionCategory::FilesystemRead,
            Target::Path(path.to_string_lossy().into_owned()),
        ))
    }

    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError> {
        let a: Args = parse_args(&args)?;
        let path = ctx.resolve_path(&a.path)?;
        let bytes = ctx
            .files()?
            .read_file(&path, Some(ctx.limits.max_read_bytes), &ctx.exec_ctx("word_count"))
            .await?;
        let words = String::from_utf8_lossy(&bytes).split_whitespace().count();
        Ok(ToolOutput::text(format!("{words} words")))
    }
}

registry.register(Arc::new(WordCount::new()?))?;
```

`ToolRegistry::register` compiles the schema, closes the top-level object
(`additionalProperties: false` unless you set it), and checks the metadata. It fails on duplicate
names/ids, bad names, empty descriptions or permission lists, zero timeouts, and replay policies
the side-effect class forbids. MCP and custom tools register through the same call, at any time
(MCP tools are registered and unregistered by `craft-mcp` as their servers come and go; see
[`mcp.md`](mcp.md)).

### Tool-level errors vs. host errors

Return `Ok(ToolOutput::error(..))` (or set `is_error`) when the tool ran and the *result* is an
error, such as a non-zero exit code. Return `Err(ToolError)` for failures of the operation
(`InvalidArguments`, `Execution`, `Git`, `Cancelled`, `TimedOut`, `Failed{code,message}`); each maps
to a model-visible outcome with a stable `error_code`. Neither is a host failure: the call is
recorded and the model sees the message. Do not put secrets in messages (the runtime redacts them
again, but do not rely on it).

## 4. Permission and replay metadata

Pick the class by what the tool does to the *outside world*:

| Class | Use for | Default replay policy | After a crash while `Running` |
|---|---|---|---|
| `PureReadOnly` | reads only | `ReexecuteReadOnly` | re-run after re-authorization |
| `Deterministic` | pure computation | `ReexecuteReadOnly` | re-run after re-authorization |
| `Recordable` | no external effect, output varies (network read) | `ReplayRecordedResult` | re-run after re-authorization |
| `SideEffecting` | changes files, processes, network state | `ReexecuteWithApproval` | **`NeedsIntervention`** |
| `Irreversible` | cannot be undone (publish, delete, send) | `NeverReexecute` | **`NeedsIntervention`** |
| `Unknown` (default) | unclassified | `ReplayRecordedResult` | **`NeedsIntervention`** |

`ToolMeta::side_effect(class)` also resets `replay` to the class default; call
`.replay(policy)` afterwards to override (for example reads use `ReplayRecordedResult` because file
content changes and replay should reuse what the model saw). When unsure, leave the class
`Unknown`: that is conservative everywhere.

## 5. Execution mode and live output

`ExecutionMode::LongRunning` marks tools that stream output or outlive the call. Their live output
(`ctx.output.emit(StreamKind::Stdout, text)`, or an executor command given
`ctx.exec_ctx(..)`, which forwards its output) is published as coalesced, redacted
`tool.execution.output` events. The final result is always the returned `ToolOutput`.

## 6. Lifecycle (summary)

```mermaid
sequenceDiagram
    participant R as Agent runtime
    participant H as ToolRuntime (ToolHost)
    participant B as PermissionBroker
    participant S as Stores (UnitOfWork)
    participant T as Tool body
    R->>H: begin(call, ctx)
    H->>H: validate args, tool.permission()
    H->>B: authorize(request)
    alt allowed
        B-->>H: Granted(permit)
        H->>S: commit(record Running + started)
        H->>T: execute(args, ctx)
        T-->>H: ToolOutput
        H->>S: commit(record terminal + completed)
        H-->>R: Completed(outcome)
    else needs approval
        B-->>H: Pending(approval)
        H->>S: commit(record AwaitingApproval)
        H-->>R: AwaitingApproval
        Note over R,B: client approves via broker.resolve
        R->>H: resume(id, ctx)
        H->>B: peek approval
        B-->>H: Granted(permit)
        H->>T: execute(...)
        H-->>R: Completed(outcome)
    else denied
        B-->>H: Denied
        H->>S: commit(record Denied)
        H-->>R: Rejected(outcome)
    end
```

Crash semantics are in `docs/architecture/tool-execution.md` section 4.

## 7. Built-in tools

| Tool | Arguments | Permission | Notes |
|---|---|---|---|
| `fs_read` | `path`, `offset?`, `limit?` | `FilesystemRead` | 2 MiB cap, binary detection, line ranges |
| `fs_write` | `path`, `content`, `create_dirs?`, `overwrite?` | `FilesystemWrite` | atomic via the executor |
| `fs_edit` | `path`, `old_string`, `new_string`, `replace_all?` | `FilesystemWrite` | unique match required; returns a unified diff |
| `fs_list` | `path?`, `recursive?`, `max_entries?` | `FilesystemRead` | hides `.git`; symlinks listed, not followed |
| `fs_glob` | `pattern`, `path?` | `FilesystemRead` | no `..`; bare patterns match at any depth |
| `fs_grep` | `pattern`, `path?`, `glob?`, `case_insensitive?`, `fixed_string?`, `max_results?` | `FilesystemRead` | linear-time regex, size-limited program, bounded files/bytes/results |
| `shell_run` | `argv` or `command`, `cwd?`, `timeout_secs?` | `ShellExecution` | argv preferred; shell strings opt-in via `ShellPolicy`; risk raised for privileged/destructive commands |
| `shell_bg_start` / `_logs` / `_stop` | command, `process_id`, ... | `ShellExecution` / `ProcessManagement` | needs a `ProcessManager` (`ToolRuntime::register_process_manager`); session-scoped |
| `git_status` / `git_diff` / `git_log` | see schema | `FilesystemRead` | hardened `craft-git` client over the executor |
| `git_commit` | `message`, `paths?`, `all?` | `GitMutation` | hooks off; no destructive operations exist |
| `http_fetch` | `url`, `max_bytes?`, `timeout_secs?` | `NetworkAccess` | SSRF policy; GET only; no custom headers |

Register them with `register_builtins(&registry, &BuiltinConfig::default())`; `BuiltinConfig`
selects the shell policy, git identity and whether/how `http_fetch` is offered
(`HttpFetchConfig`: scheme allow-list, redirect limit, resolver, per-address exemptions;
`allow_private_networks` exists for tests and air-gapped setups only).

## 8. Testing a tool

Use `tempfile` + `LocalExecutor` for the executor, `MemoryStore` (feature `memory` of
`craft-application`) for persistence, `InMemoryApprovalSink` and `PermissionBroker` for permissions,
and build a `ToolRuntime`. The test harness in `crates/craft-tools/tests/common` shows the wiring.
Cover at least: invalid arguments, deny and ask paths (the body must not run), output bounds,
and cancellation.
