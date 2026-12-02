# Tool execution

> Crates: `craft-tools` (implementation), `craft-application` (the `ToolHost` port),
> `craft-permissions`, `craft-execution`, `craft-git`. Related: ADR 0004, ADR 0007, ADR 0011,
> `docs/architecture/permissions-and-approvals.md`, `docs/architecture/execution-architecture.md`,
> `docs/extensions/tools.md`; PRD 13, 15.5, 16, 34.5, 34.7, 34.8; PRD 04 3.8, 8.

Tools are the main attack surface of the platform: the model chooses their arguments, and the
content they return is data the model (and an attacker steering it) will read. This document
describes how a tool call is validated, authorized, persisted, executed and recovered, and why
each step exists.

## 1. The seam: `ToolHost`

The agent runtime never talks to a tool, the permission broker, an executor or a registry. It holds
an `Arc<dyn ToolHost>` (defined in `craft-application::ports::tool_host`) and uses three methods:

```rust
trait ToolHost {
    fn definitions(&self, scope: &ToolScope) -> Vec<ToolSpec>;          // what the model may call
    async fn begin(&self, call: ToolCallRequest, ctx: ToolInvocationContext)
        -> Result<ToolDisposition, ToolHostError>;                       // start a call
    async fn resume(&self, id: ToolExecutionId, ctx: ToolInvocationContext)
        -> Result<ToolDisposition, ToolHostError>;                       // continue / re-read a call
}

enum ToolDisposition {
    Completed(ToolOutcome),                                // ran (or the stored outcome); see status
    AwaitingApproval { tool_execution_id, approval_id },   // durable; resume after the decision
    Rejected(ToolOutcome),                                 // body never ran (denied/invalid/unknown)
    NeedsIntervention { tool_execution_id, reason },       // interrupted side-effecting work
}
```

`craft-tools::ToolRuntime` is the implementation. Two phases exist so that a pending approval is a
**durable state, not a suspended future** (CLAUDE.md 6.3): `begin` commits "waiting for approval"
and returns; the runtime records that its turn is waiting; later (minutes, days, after a daemon
restart) it calls `resume`. `resume` is idempotent per `ToolExecutionId` and never blocks.

`ToolCallRequest::tool_execution_id` lets the runtime allocate the identity first, persist it in its
own state, and then call `begin`. If it crashes in between, calling `begin` again finds the existing
record and behaves like `resume` instead of creating a duplicate.

## 2. Lifecycle

```mermaid
flowchart TD
    A[begin: ToolCallRequest] --> B{tool in registry<br/>and visible to agent/session?}
    B -- no --> R0[Rejected: tool.unknown<br/>nothing persisted]
    B -- yes --> C[validate: size, depth,<br/>JSON Schema, unknown fields]
    C -- invalid --> R1[record Failed + events<br/>Rejected: tool.invalid_arguments]
    C -- ok --> D[tool.permission: category + target<br/>from VALIDATED args]
    D -- error --> R1
    D --> E[PermissionBroker::authorize]
    E -- Deny --> R2[record Denied + events<br/>Rejected: permission.denied]
    E -- Pending --> W[record AwaitingApproval + events<br/>AwaitingApproval]
    E -- Granted + permit --> G[permit.validate req]
    G --> H[commit record Running + tool.execution.started]
    H --> X[run body: timeout, cancel,<br/>panic isolation, live output]
    X --> O[redact, bound, spill to artifact]
    O --> T[commit terminal record + completed/failed/cancelled]
    T --> C1[Completed outcome]
    W -. approval decided / restart .-> RS[resume]
    RS --> E2{approval status}
    E2 -- pending --> W
    E2 -- approved --> G
    E2 -- rejected / expired / cancelled --> R2
```

State of the durable `ToolExecution` (`craft-domain`): `Requested -> AwaitingApproval -> Running ->
Completed | Failed | Cancelled`, with `Denied` reachable before `Running`. The state machine forbids
`Denied -> Running`, so a denied call cannot run even through a bug in this crate.

Every step that changes the record commits the record **and** its events in one
`UnitOfWork` batch (ADR 0011). Events per call:

| Event | When |
|---|---|
| `tool.execution.started` | the record is first persisted (input summary: redacted, 240 bytes) |
| `permission.evaluated` | the broker answered (category, decision, policy id, risk, reason *kind*; never the target) |
| `tool.execution.output` | long-running tools only; coalesced, redacted, at most 256 per call (ephemeral stream) |
| `tool.execution.completed` | success; duration, truncated flag, outcome artifact |
| `tool.execution.failed` | failure, timeout, denial, invalid input (`error.code` tells which) |
| `tool.execution.cancelled` | cancelled |

`permission.requested` / `permission.approved` / ... are emitted by the approval sink owner
(control plane), not by the tool layer.

## 3. Guarantees and how they are enforced

| Guarantee | Mechanism |
|---|---|
| A tool body never runs without permission | `run_granted` is the only caller of `Tool::execute`; it requires an `ExecutionPermit`, which only `Authorization::Granted` carries and which cannot be constructed outside `craft-permissions`. Deny, pending, rejected, expired, cancelled: no permit, no body. Broker errors fail closed. |
| The permit is for *this* call | `permit.validate(&request, now)` before running: session, category, tool, target fingerprint, expiry. Defeats confused-deputy reuse. |
| Model arguments are not trusted | size limit (256 KiB), nesting limit (32), JSON Schema with `additionalProperties:false` forced on the top level, then the tool derives the permission target from the *validated* value. Validation messages name pointers and keywords, never values. |
| One completed call is one execution | per-`ToolExecutionId` async lock + durable state re-read under the lock. 32 concurrent `resume`s: one executes, the others read the stored outcome. Across processes the session execution lease (fencing token on every append) stops a stale worker. |
| Interrupted side effects are never repeated | see section 4. |
| Output is data | redacted, bounded, spilled to the artifact store beyond `inline_output_bytes` (32 KiB), wrapped as a tool result; nothing is parsed or acted upon. |
| Panics do not escape | the body runs under `catch_unwind`; a panic becomes a `Failed` outcome (`tool.panicked`). |
| Timeouts and cancellation reach the body | the body gets a child `CancellationToken` that fires on timeout, cancel or deadline; executors kill the process tree. A body that ignores it is dropped after `cancel_grace`. |
| Secrets stay out of records | arguments are stored as a redacted copy; if redaction changed anything the original goes to the artifact store (`input_artifact`) so an approved call can still run after a restart. Outputs, messages and live chunks are redacted. Approval descriptions are redacted by the broker. |

## 4. Crash semantics (PRD 01 7.4, 34.8)

The `Running` state is committed *before* the body starts. If the process dies after that, the
record is `Running` with no recorded result and nobody knows how far the body got.

`resume` for such a record:

| `SideEffectClass` | Result |
|---|---|
| `SideEffecting`, `Irreversible`, `Unknown` | `NeedsIntervention`. **Never re-executed.** The record stays `Running`; repeated `resume` calls return the same answer. A human or an explicit recovery policy decides. |
| `PureReadOnly`, `Deterministic`, `Recordable` | Re-authorized through the broker (a fresh permit; approvals are found by tool execution id), then re-run. If re-authorization is not a grant the record is failed with `permission.reauthorization_failed`. |

A record that is already terminal returns its **stored outcome** (read from the artifact store; if
the blob is missing a minimal outcome is rebuilt from the record's status and error), so a
completed call whose result was never delivered is delivered, not repeated.

The window "terminal state could not be committed after the body ran" is handled by retrying the
commit (`commit_attempts`, default 3). If it still fails the call surfaces `Err(Port(..))` and the
record stays `Running`, which resumes as `NeedsIntervention` for anything that may have effects.
The tool layer trades a rare manual decision for never repeating a side effect.

## 5. Replay metadata (PRD 04 8.3)

Each tool declares a `SideEffectClass` and a `ReplayPolicy` in its `ToolMeta`; the runtime copies
both onto every record. The registry refuses a policy the class forbids
(`SideEffectClass::validate_policy`): classes that may have external effects can never re-execute
without approval, and `Irreversible` tools never re-execute.

| Tool | Class | Replay policy |
|---|---|---|
| `fs_read`, `fs_list`, `fs_glob`, `fs_grep`, `git_status`, `git_diff`, `git_log` | `PureReadOnly` | `ReplayRecordedResult` (file contents change; replay reuses what the model saw) |
| `fs_write` | `SideEffecting` | `ReexecuteWithApproval` (idempotent overwrite) |
| `fs_edit`, `git_commit`, `shell_bg_start`, `shell_bg_stop`, `monitor`, `process_stop` | `SideEffecting` | `NeverReexecute` |
| `shell_run` | `Unknown` | `ReplayRecordedResult` |
| `shell_bg_logs`, `process_output`, `http_fetch` | `Recordable` | `ReplayRecordedResult` |

## 6. Execution plane

Tool bodies get a `ToolExecContext` with an `Arc<dyn Executor>`, the workspace root, limits, a
cancellation token, an output sink and (for background tools) the executor's `ProcessManager`.
The executor is resolved **per call** from the `ExecutorRegistry` (`ctx.workspace.executor_id`, else
the default), so an executor registered after the runtime was built works with every tool unchanged
(AC-016). No tool uses `std::fs` or `std::process`; a crate-local `clippy.toml` forbids them.

Path handling: tools normalise paths **lexically** against the workspace root (`.`, `..`, empty
segments; a relative path that climbs out is rejected; NUL, empty and over-long paths are
rejected). The result is both the permission target and the path handed to the executor, so what was
authorized is what is accessed. The executor's `PathGuard` then enforces roots, symlink resolution
and sensitive-path rules; symlinks that point outside the workspace are refused there.

Git runs through `ExecutorGitRunner` (a `GitCommandRunner` over `CommandExecutor`), on top of
`craft-git`'s hardened client (hooks disabled, executable repository config neutralised,
validated revisions, argv only). Limitation: `GitRepo::discover` resolves the root on the daemon
host, so git tools need a workspace path that exists locally (local executor, or a bind-mounted
container).

### File snapshots (checkpoints and rewind)

`Tool::file_effect(args, workspace_root)` says what a validated call does to workspace files:
`fs_write` and `fs_edit` return the path they change, `shell_run` and `shell_bg_start` return
`Unrestorable`, every other tool `None` (the default). When the runtime was built with
`ToolRuntimeBuilder::file_mutation_hook`, `run_granted` calls the hook's `before_mutation` right
before the body and `after_mutation` right after it, whatever the outcome. This is the single
pre-image hook of the file-mutation path; the hook is fail-open and never changes the call's
outcome. The daemon installs `FileSnapshotRecorder`; see `checkpoints-and-rewind.md` and ADR 0021.


## 6a. Background work (WP5)

Tools that create or inspect work outliving their call go through the control
plane's `BackgroundHost` (`ToolExecContext::background`), never through durable
state of their own (see `background-work.md`):

| Tool / argument | Behaviour |
|---|---|
| `shell_run` + `run_in_background: true` | starts a managed process, hands it to the host (`process.backgrounded`), returns the process id at once; the session is woken when it ends. Same permission request as the foreground command. |
| `shell_run` (foreground) | when a background host and a process manager are configured, runs as a managed process and registers a promotion slot in the `PromotionRegistry`; `tool.background` makes the body hand the process to the host and return "moved to the background". Otherwise (or at the manager's live limit) runs through `CommandExecutor` as before. Timeout and cancellation stop the process; live output is forwarded to the call's output sink. |
| `monitor` | `ShellExecution` permission on the canonical command line (= shell permission); the host starts the process and a watcher that delivers stdout bursts as notices until the deadline, exit or stop |
| `process_output` | reads the durable per-process log (`ProcessManagement`); only the caller's session |
| `process_stop` | stops a background task or managed process of the caller's session (`ProcessManagement`) |

Crash semantics are unchanged: `shell_run` stays `Unknown` (never re-executed
after a crash once `Running`); a background process is a separate durable task
whose loss at a restart is reported, never re-run.

Background tools are registered on the daemon's **in-process** tool runtime only.
A `craft-worker` process (`[execution.workers] mode = "process"`) builds its
stack without a process manager and without a background host, so
`run_in_background`, `monitor` and `tool.background` promotion are not offered
there (ADR 0024).

## 7. Threat notes

| Threat | Mitigation |
|---|---|
| Prompt injection via tool output | Output is stored and returned as data in a tool result; no code path parses it. `http_fetch` and file reads label nothing as instructions. |
| Command injection | `shell_run` takes `argv` (no shell) by default; a shell string is opt-in, can be disabled (`ShellPolicy`), and is evaluated by the hazard-aware tokenizer (compound/obfuscated lines default to `Ask`). argv is permission-checked as its canonical quoted form, which round-trips. The model cannot set environment variables. |
| Path traversal / symlinks | Lexical normalisation + executor `PathGuard`; escapes are tested for relative, absolute and symlinked paths. |
| SSRF | `http_fetch`: scheme allow-list, no credentials, address policy (loopback, private, link-local/metadata, CGNAT, multicast, reserved, IPv4-in-IPv6), every resolved address checked and the connection pinned to them (DNS rebinding), redirects re-validated per hop, proxies ignored. |
| Environment leakage | The executor's environment policy filters what commands see; outputs are redacted; the tool layer never prints the environment. |
| Resource exhaustion | Argument, file, output, result-count, regex-size and HTTP-body limits; per-call timeouts; bounded live-output events; executor concurrency limits. |
| Cross-session access | Background processes, monitors and their logs are checked against the caller's session; `tool.background` only reaches the waiting body of a call of the same session; approvals are bound to the request fingerprint. |
| Stale workers | Event appends carry the fencing token; stores reject stale writers atomically with the state change. |

## 8. Observability

`tracing` spans `tool.begin` / `tool.resume` carry the tool name, session, turn and execution ids;
no arguments or outputs are logged. With a `MetricsRegistry` the runtime records
`craft_tool_invocations_total`, `craft_tool_execution_duration_seconds`,
`craft_tool_failures_total` and `craft_permission_denials_total` labelled by registered tool name
(never by model-supplied text).

## 9. Known limitations

* The outcome artifact reference (`ArtifactRef`) has a fresh `artifact_id` and a pinned content
  hash; the metadata record for it (`Artifact` entity) is created by the control plane when it
  ingests the outcome, because `craft-application` has no artifact-metadata port yet. The blob is
  always retrievable by hash.
* `permission.requested` events come from the approval sink implementation.
* Cross-process exclusion relies on the execution lease/fencing of the stores, not on a
  distributed lock in this crate.
* Git tools require a locally resolvable workspace (see section 6).
* MCP tools live in `craft-mcp` (`McpTool`, see `docs/extensions/mcp.md`); they register through
  `ToolRegistry::register` while their server is ready and run through this same lifecycle.
