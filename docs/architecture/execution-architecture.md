# Execution architecture

> Target design; `craft-execution`, `craft-git`, `craft-tools` and `craft-permissions` are
> **planned**. Related: ADR 0004; PRD 7.6, 15, 16, 34.5, 34.7, 34.8; AGENTS 10; CLAUDE 12.
> Background execution and recovery sequences are in `runtime-lifecycle.md`.

## 1. Principles

1. **Nothing assumes execution is local.** All filesystem, process and command operations
   from tools go through the `Executor` abstraction (PRD 34.7). Tools never call `std::fs`,
   `std::process` or `tokio::process` for workspace work.
2. **Nothing bypasses the broker.** Tools request permission through the tool context before
   effects (PRD 34.5). The local executor is **not** a security sandbox (PRD 15.5).
3. **Capabilities, not a lowest common denominator.** Backends declare what they support; the
   runtime adapts or refuses.
4. **The execution plane does not own durable state.** Process and tool records are written
   through the fenced gateway (ADR 0004).
5. **No command is assumed safe to retry** (PRD 34.8); retry policy is a property of the tool.

## 2. Structure

```mermaid
flowchart TB
    subgraph TOOLS["craft-tools (planned)"]
        TR["Tool registry and ToolContext"]
        BT["Built-in tools: read, write, edit, search, shell, git, process"]
    end
    BRK["craft-permissions broker (planned)"]
    subgraph EXEC["craft-execution (planned)"]
        TRAIT["Executor trait and capability set"]
        PM["Process manager: spawn, stream, limits, tree termination"]
        LOC["Local adapter"]
        CON["Container adapter (Docker-compatible CLI or API)"]
        SSH["SSH adapter (extension point, not claimed until implemented)"]
        RMT["Worker-proxy adapter (future): executes via a remote craft-worker"]
    end
    GITM["craft-git: workspace manager and git CLI wrapper (planned)"]
    GW["WorkerGateway: persist tool executions, processes, events (fenced)"]

    TR --> BRK
    BT --> TR
    BT --> TRAIT
    BT --> GITM
    GITM --> TRAIT
    TRAIT --> PM
    PM --> LOC
    PM --> CON
    PM --> SSH
    PM --> RMT
    TR --> GW
    PM --> GW
```

## 3. Executor abstraction

Conceptual interface (from PRD 15.1). This is a design sketch, not final signatures.

| Operation | Purpose | Notes |
|---|---|---|
| `create_workspace`, `destroy_workspace`, `inspect_workspace` | Provision and describe a workspace root on this backend | Destroy requires an explicit flag if dirty |
| `execute_command` | Run a bounded command to completion (timeout, output cap) | Argument vector, not a shell string, unless a shell is explicitly requested |
| `start_process`, `inspect_process`, `terminate_process`, `capture_output` | Long-running processes | Output offsets for replay |
| `read_file`, `write_file`, `list_files` | File operations confined to workspace roots | Size limits; atomic writes where possible |
| `snapshot_workspace` | Capture state for restore (git stash/worktree copy/container commit) | Optional capability |

Capability set declared by each backend:

| Capability | Local | Container | SSH / remote worker |
|---|---|---|---|
| `pipes` (stdout/stderr separate) | yes | yes | yes |
| `pty` (distinct from pipes; AGENTS 10.1) | yes (portable PTY) | yes | maybe |
| `process_tree_kill` | Unix: process groups; Windows: job objects | via container runtime | depends |
| `survives_daemon_restart` (re-adoption) | no by default | yes if container keeps running | depends on remote agent |
| `resource_limits` | limited (rlimits, timeouts) | yes (cgroups via runtime) | remote policy |
| `network_policy` | no (host network) | yes (none/limited/host) | remote policy |
| `filesystem_isolation` | no | yes (mount only workspace) | remote host boundary |
| `workspace_snapshot` | via git | via commit or volume snapshot | via git |

Pipes and PTYs are separate execution modes with different semantics (no merged interleaving
guarantees, terminal sizing, signals) and must not be treated as interchangeable.

## 4. Process management

State machine for a managed process:

```mermaid
stateDiagram-v2
    [*] --> Starting: start_process
    Starting --> Running: spawn succeeded
    Starting --> Failed: spawn error
    Running --> Exited: process exits
    Running --> Terminating: stop or signal requested
    Terminating --> Terminated: exited after signal
    Terminating --> Terminated: forced kill after stop_grace
    Running --> Lost: daemon restart and backend cannot re-adopt
    Exited --> [*]
    Terminated --> [*]
    Failed --> [*]
    Lost --> [*]
```

| Aspect | Design |
|---|---|
| Record | `process_id`, `runtime_id`, `session_id`, command, args, cwd, environment reference (names only, never values), pid, `executor_id`, `started_at`, status, `exit_code` (PRD 7.6) |
| Ownership | The process manager owns child handles and a supervising task per process, registered in a task registry with cancellation tokens |
| Output | Separate stdout/stderr streams; bounded in-memory ring for live tail; persisted in chunked process logs by byte offset; truncation recorded explicitly |
| Timeouts | Per call: hard timeout (execute_command), optional idle timeout; configurable defaults |
| Termination | Graceful signal, wait `stop_grace`, then forced kill of the process tree |
| Disconnect | Client disconnect never terminates a process (PRD 7.6) |
| Recovery | If the backend declares `survives_daemon_restart`, re-adopt by id; otherwise mark `lost` and emit `process.failed` with reason (never pretend it survived) |
| Limits | Max concurrent processes per runtime/session/global; output bytes; CPU/memory where supported |

## 5. Workspaces and git

The workspace manager (in `craft-git`) coordinates, through the Executor:

| Operation | Behaviour |
|---|---|
| Repository detection | Locate repo root, current branch, HEAD, dirty state |
| Clone | Into a managed directory; credentials via explicit, scoped helper, never embedded in URLs or logs |
| Branch | Create branch from a base ref with a deterministic name (e.g. `craft/<session-short-id>`) |
| Worktree | `git worktree add` per session (and per child session when isolation is requested) under a managed root; recorded as a workspace entity bound to the session so recovery preserves workspace identity |
| Status, diff, log | Read-only inspection used by tools and clients (`workspace.*`) |
| Commit | Only when authorised (`GitMutation` category) |
| Cleanup | Removing a worktree with uncommitted changes needs explicit approval; destructive commands (`reset --hard`, `clean -fd`, force push, branch deletion) are never issued without an approval |
| Snapshot and restore | Via git objects (stash or temporary commit refs) for local; backend-specific otherwise |

Security hazards specific to git on **untrusted repositories** (to be handled in
implementation and covered by tests): repository-local configuration and hooks can cause command
execution (for example hooks, `core.fsmonitor`, textconv/external diff drivers, `core.sshCommand`).
Read-only inspection commands run with hardened `-c` overrides and a scrubbed environment;
commands that may trigger hooks are treated as shell execution for permission purposes. Prompting
for credentials is disabled (`GIT_TERMINAL_PROMPT=0`).

Concurrency rule: one session per worktree writer. Parallel child sessions get separate
worktrees (and branches) so concurrent tasks do not collide (PRD Phase 7 exit criteria).

## 6. Security boundaries

| Control | Mechanism | Residual risk |
|---|---|---|
| Permission policy | Broker evaluates category (`FilesystemRead/Write`, `ShellExecution`, `NetworkAccess`, `GitMutation`, `PackageInstallation`, `ProcessManagement`, `ContainerManagement`, `RemoteExecution`, `CredentialAccess`, `AgentDelegation`) x scope x resource before the effect | Policy bugs; mitigated by deny precedence and tests (AC-018) |
| Workspace confinement | Canonicalise paths and require containment within declared roots; reject `..` and absolute escapes; resolve symlinks and re-check; refuse writes through symlinks leaving the root | TOCTOU between check and use on the local backend; stronger on container (mount-only) |
| Environment filtering | Allowlist of inherited variables; secrets are injected only for specific tools; never logged or persisted in events | Tool misuse of injected secrets |
| Sensitive files | Default deny or ask for patterns such as `.env*`, private keys, credential stores (idea consistent with OpenCode's default `.env` rule, Verified) | Pattern gaps |
| Command construction | Argument vectors; no string interpolation of model output into shells; where a shell is required, it is a distinct `ShellExecution` request showing the full command | Shell semantics |
| Resource limits | Timeouts, output caps, process counts, concurrent-runtime caps | Local backend has weak enforcement |
| Network | Policy per session; container backend can disable network | Local backend cannot enforce |
| Audit | Every approval, denial and tool execution recorded with actor, input summary and result | Log volume |
| Output handling | Tool and model output is untrusted data: escaped for terminals (strip control sequences in the TUI), never treated as instructions about permissions | Prompt injection through repository content |

**Statement of limits:** the local executor runs commands as the daemon's user. It provides
policy checks and bounded resource use, not isolation. Users who need isolation must use the
container executor or an external sandbox. Documentation must say this plainly (PRD 15.5).

## 7. Tool lifecycle

```mermaid
stateDiagram-v2
    [*] --> Requested
    Requested --> AwaitingApproval: policy says ask
    Requested --> Approved: policy says allow
    Requested --> Failed: policy says deny
    AwaitingApproval --> Approved: approval granted
    AwaitingApproval --> Failed: rejected or expired (reason recorded)
    AwaitingApproval --> Cancelled: turn cancelled
    Approved --> Running: effect starts
    Running --> Completed
    Running --> Failed
    Running --> Cancelled
    Running --> NeedsIntervention: crash, side effects possible
    Completed --> [*]
    Failed --> [*]
    Cancelled --> [*]
    NeedsIntervention --> [*]
```

A `needs_intervention` execution is terminal; a human resolution (retry, skip, abort) creates a
new tool execution or ends the turn. Each transition is persisted via the gateway before the effect (for `running`) and after it
(for terminal states), with matching `tool.execution.*` and `item.*` events. A tool declares
`idempotent: bool`, timeout policy, cancellation behaviour, and permission requirements in its
definition; the runtime enforces them (ADR 0004 recovery table).

## 8. Remote execution

The remote executor is an extension point. Two designs are compatible with the architecture:

1. **Worker-proxy**: run a `craft-worker` on the remote host, which exposes an executor locally
   and connects out to the daemon (`worker.*` over TLS WebSocket). This reuses the lease and
   fencing machinery. Codex's `exec-server`, a standalone JSON-RPC subprocess server with a Rust
   client, is a precedent for a process-control server (Verified, README read partially).
2. **SSH adapter**: the daemon opens SSH sessions and runs the same operations remotely.

Neither is claimed as supported until implemented and tested (PRD 15.2).

## 9. Test obligations

| Test | Acceptance |
|---|---|
| Local executor: cwd, env, output capture, cancellation, timeout, process-tree kill | AC-016 |
| Same tool test suite passes against local and container executors (capability-gated cases skipped explicitly) | AC-016 |
| Path traversal and symlink escape attempts rejected | AC-018, AC-020 |
| Worktrees isolate two concurrent sessions | AC-020 |
| Process continues after client disconnect; marked `lost` after daemon restart if not re-adoptable | AC-006, AC-008 |
| Hostile repository (malicious hooks/config) does not execute during read-only inspection | AC-018 |
