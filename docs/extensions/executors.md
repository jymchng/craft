# Executors

> Crate: `craft-execution`. Related: ADR 0004, `docs/architecture/execution-architecture.md`,
> `docs/architecture/security.md`; PRD 7.6, 15, 34.7, 34.8; AGENTS 10; CLAUDE 8, 12.

An **executor** is an execution backend: the thing that runs commands, touches files and
supervises processes for a session. Tools never call `std::fs`, `std::process` or
`tokio::process` for workspace work. They receive an `Executor` (usually through the
`ExecutorRegistry`) and use the capabilities it declares. A new backend that implements the
trait works with every existing tool unchanged (AC-016).

## 1. Capability model

```rust
#[async_trait]
pub trait Executor: Send + Sync + Debug {
    fn id(&self) -> &ExecutorId;
    fn kind(&self) -> ExecutorKind;                // Local | Container | Remote | Custom
    fn capabilities(&self) -> ExecutorCapabilities;
    fn commands(&self)   -> Option<&dyn CommandExecutor>        { None }
    fn files(&self)      -> Option<&dyn FileSystem>             { None }
    fn processes(&self)  -> Option<&dyn ProcessBackend>         { None }
    fn workspaces(&self) -> Option<&dyn WorkspaceProvisioner>   { None }
    fn snapshots(&self)  -> Option<&dyn Snapshotter>            { None }
    fn check_consistency(&self) -> Result<()>;     // declared flags == accessors
    async fn shutdown(&self) -> Result<()>;        // idempotent resource release
}
```

Each accessor returns `None` when the backend does not provide the group. Callers that need a
group use `ExecutorExt::require_commands()` and friends, which turn `None` into
`ExecutionError::Unsupported { capability }`. **A backend never pretends**: it does not emulate
a missing group, and an individual unsupported operation returns `Unsupported` as well.

`ExecutorCapabilities` also records behavioural properties that tools and the runtime adapt
to:

| Flag | Meaning |
|---|---|
| `commands`, `files`, `processes`, `workspaces`, `snapshots` | The five groups above; must match the accessors (checked at registration). |
| `pipes` | Separate stdout/stderr pipes. |
| `pty` | Pseudo-terminals. **A distinct capability** (AGENTS 10.1): no backend in this crate implements it. |
| `process_tree_kill` | Timeout/cancel terminates the whole tree, not just the leader. |
| `survives_daemon_restart` | Managed processes can be re-adopted after a restart. `false` everywhere today, so recovery marks them `lost`. |
| `resource_limits`, `network_policy`, `filesystem_isolation` | What the backend can enforce. |
| `sandboxed` | A security boundary. **`false` for the local executor.** |

Support matrix (what is implemented and tested in this crate):

| | Local | Container (docker CLI) | SSH |
|---|---|---|---|
| Commands (argv, explicit shell) | yes | yes | yes |
| Files (policy checked) | yes | yes (via `exec`) | yes (via `ssh`) |
| Managed processes | yes | no (`Unsupported`) | no (`Unsupported`) |
| Workspaces | yes (directories) | yes (container lifecycle) | no (`Unsupported`) |
| Snapshots | yes, if a snapshot dir is configured (file copy) | no | no |
| Process-tree kill | Unix: process groups; Windows: best effort | see section 6 | no (see section 7) |
| Resource limits | timeout, output, concurrency only | memory, cpus, pids (runtime-enforced) | no |
| Sandboxed | **no** | no claim made (see section 6) | no |

## 2. Operations

* `CommandExecutor::execute_command(CommandSpec, &ExecContext) -> CommandOutput`.
  * `CommandSpec` carries an `Invocation`: **`Argv`** (default; every element reaches the OS
    verbatim, so model-generated text cannot become shell syntax) or the explicit **`Shell`**
    opt-in (`/bin/sh -c`, `cmd /C`). The tool layer must treat `Shell` as shell execution for
    permission purposes. Policy can forbid it (`allow_shell(false)`).
  * Also: cwd, env, stdin, timeout, per-stream output cap.
  * `CommandOutput`: bounded `stdout`/`stderr` with `*_truncated` flags and exact
    `*_total_bytes`, exit code or signal, duration and a `Termination` (`Exited`, `TimedOut`,
    `Cancelled`). Timeouts and cancellation return partial output as `Ok`; a non-zero exit is not
    an error.
  * `ExecContext` has the `CancellationToken`, the `Actor` (session/runtime/label recorded in
    audit) and an optional bounded live-output channel (`try_send`; the captured output is
    authoritative, the live stream may drop chunks under back-pressure).
* `FileSystem`: `read_file` (size cap, never silently truncates), `write_file` (atomic), `list_files`,
  `stat`, `remove`, `create_dir`. Every path is validated.
* `ProcessBackend`: spawn a process and return a `ProcessHandle` (pid, output pipes, `wait`,
  `signal`, `terminate(grace)`, `detach`). Output retention, records and events belong to
  `ProcessManager`, which owns handles.
* `WorkspaceProvisioner`: create / inspect / destroy. Destroying a workspace with content needs
  `DestroyOptions { force: true }`.
* `Snapshotter`: snapshot / restore. The local implementation is a plain file copy; git
  workspaces should use `craft-git`, which understands history.

## 3. Policy (`ExecutionPolicy`)

`ExecutionPolicy::builder(roots)` configures everything an executor decides:

* **Workspace roots and path resolution.** Paths are resolved component by component:
  `..` pops the already symlink-free prefix, symlinks (including dangling ones) are expanded in
  place with a hop limit, non-existent components are kept so new files can be created, and the
  result must lie inside a root. Both `../x` and a symlink pointing outside are denied for read,
  write, list, stat, remove and mkdir. `remove` deletes a symlink itself, never its target, and
  refuses workspace roots.
* **Sensitive paths.** A default denylist (`.ssh`, `.gnupg`, `.aws`, `.azure`, `.kube`,
  `.config/gcloud`, `.config/gh`, `.docker/config.json`, `.git/config`, `.git-credentials`,
  `.netrc`, `.npmrc`, private key file names, `.env*` except `.env.example/.sample/.template/.dist`,
  `*.pfx/*.p12/*.keystore`; `.git/hooks` is write-denied). Matching is on the resolved path
  relative to its root, case-insensitive. Listings hide sensitive entries. Override explicitly
  with `SensitivePaths::allow_path(resolved_prefix)`.
* **Environment.** The child environment is built, never inherited: default allowlist (`PATH`,
  `LANG`, `LC_*`, `TERM`, `TZ`, `TMPDIR`, `USER`, ...), `HOME` only when configured
  (`EnvPolicy::home`), caller-requested variables on top. Secret-looking names (`*_TOKEN`,
  `*_KEY`, `*PASSWORD*`, ... using `craft_observability::is_sensitive_key`) are stripped unless
  explicitly granted (`EnvPolicy::grant`, mirroring `execution.env_passthrough`); granted values
  are registered with the `Redactor`. Code-loading variables (`LD_PRELOAD`, `DYLD_*`,
  `BASH_ENV`, ...) are always stripped unless allowed. Stripped names are reported in audit
  (names only).
* **Limits.** `ProcessLimits`: default/max timeout, default/max output bytes, max concurrent
  processes (fail-fast `LimitExceeded`), max file read size, kill grace.
* **Audit.** Every command, file mutation, process start, workspace/snapshot operation and every
  policy denial emits an `AuditRecord` (who, what, where, outcome, duration; env **names** only;
  free text redacted) to an `AuditSink` (`ChannelAuditSink` is bounded and drops-and-counts;
  `MemoryAuditSink` for tests). File contents never enter audit.
* `ExecutionPolicy` is built from configuration with `config::policy_builder(&ExecutionConfig,
  roots)` (`command_timeout_seconds`, `env_passthrough`) and `config::shutdown_settings`.

### What is **not** enforced (read this)

* **The local executor is not a security sandbox.** Commands run as the daemon's user. The
  policy confines the working directory and the file operations performed through `FileSystem`,
  filters the environment and bounds time, output and concurrency. A command that was
  permitted can still read any file the user can read and use the network. Use the container
  executor (or an external sandbox) for isolation.
* **No rlimits on the local backend.** The crate forbids `unsafe`, and `setrlimit` between
  `fork` and `exec` needs it. CPU time, memory, open files and pids are therefore not limited
  locally (`resource_limits = false`). Timeout, output size, concurrency and tree termination
  are enforced.
* **TOCTOU.** Resolution and use are separate steps. The local file system opens files with
  `O_NOFOLLOW` on the final component, creates temporary files with `O_EXCL`, and on Linux
  re-verifies the opened descriptor through `/proc/self/fd` before reading or writing. Swapping
  an *intermediate* directory for a symlink between check and use is not closed without
  `openat2(RESOLVE_BENEATH)`. Do not run the local executor against workspaces that a hostile
  process can modify concurrently; use the container executor.
* **No PTY.** Pipes and PTYs are different capabilities; interactive programs that need a
  terminal are not supported.

## 4. Local executor and platform notes

* **Unix.** Every command and managed process leads its own process group
  (`CommandExt::process_group(0)`, no `unsafe`). On cancel or timeout the group receives
  `SIGTERM`, then `SIGKILL` after `kill_grace`; after the leader exits the group is swept once
  more so descendants cannot leak, and the leader is always reaped (no zombies, also when the
  calling future is dropped). Signals are delivered with `nix` (safe wrappers; added to the
  workspace dependencies).
* **Windows (limited, untested here).** There are no process groups or signals. Termination
  runs `taskkill /T /F /PID <pid>`: it is forceful (no grace phase), is not a job object (a
  descendant that detaches from the tree survives), and only `Terminate`/`Kill` signals exist.
  Path resolution uses the same algorithm but TOCTOU re-verification is skipped. The Windows
  code paths were written to the documented APIs but have not been compiled or run in CI.
* **Output.** stdout and stderr are drained continuously regardless of the cap; a
  descendant outside the process group (for example one that called `setsid`) that keeps the
  pipes open delays return by at most one second.

## 5. Managed processes (`ProcessManager`)

Dev servers and watchers outlive a tool call. `ProcessManager` owns them:

* `start`, `stop(grace)`, `restart` (creates a **new** record), `signal`, `inspect`, `list`,
  `wait`, `logs_since(offset)`, `logs_tail`, `subscribe`, `reconcile`, `shutdown(deadline)`.
* Records are `craft_domain::entities::ProcessRecord` driven by the `ProcessStatus` state
  machine. The manager emits `ProcessEvent` (`Started`, `Output`, `Exited`, `Terminated`,
  `Failed`) to a `ProcessEventSink`; the application layer persists them (the execution plane
  does not own durable state).
* Output: line-assembled, redacted, stored in a byte-bounded ring buffer per process, broadcast
  live on a bounded `tokio::sync::broadcast` (a slow subscriber gets `Lagged(n)` and
  resynchronises with `logs_since`, which reports `missed_bytes`), and optionally spilled to
  `<spill_dir>/<process-id>.log`. Nothing ever blocks the process on a slow consumer.
* Ownership: supervisors live in a `JoinSet` under one `CancellationToken`. **No client
  reference exists in the manager**, so a disconnecting client cannot kill a process.
* Shutdown: `shutdown(deadline)` rejects new starts and cancels supervisors; each process is
  terminated (`OnShutdown::Terminate`, grace clamped to the remaining deadline) or detached
  (`OnShutdown::Detach`). Detaching a local process closes its output pipes (it may get
  `SIGPIPE`) and it cannot be re-adopted. Dropping the manager applies the same policies.
* Recovery: local processes cannot be re-adopted, so `reconcile(known_records)` marks live
  records the manager does not supervise as `Lost` (or `Failed` if they never ran), emits a
  `Failed` event with the reason, and reports whether an orphan may still be running (pid alive;
  on Linux the kernel start time is compared with `started_at` to detect pid reuse). Nothing is
  signalled.

## 6. Container executor

`ContainerExecutor` drives the Docker-compatible CLI (`docker` by default; `cli` is
configurable, so `podman` can be named, but only docker was exercised) through argv-only
invocations built by pure, unit-tested functions (`container::argv`). There is no daemon API
dependency.

* **Lifecycle is explicit.** `create_workspace` runs `docker run -d` (the workspace path must
  resolve inside the policy roots and is bind-mounted read-write at `workdir`, default
  `/workspace`); commands and file operations before that fail with `InvalidState`.
  `destroy_workspace` and `shutdown()` run `docker rm -f` (idempotent); `Drop` is only a
  best-effort safety net that logs a warning. `cleanup_orphans(cli, executor_id)` removes
  containers by the labels `craft.executor=<id>` / `craft.managed=true`.
* **Hardening flags** (all individually unit-tested): `--memory`, `--cpus`, `--pids-limit`,
  `--network none|bridge|host|<name>`, `--user`, `--cap-drop ALL`,
  `--security-opt no-new-privileges`, `--read-only` (+ `--tmpfs /tmp`), `--init` (reaps
  zombies, which also keeps the group-kill wait loop honest).
* **No injection.** Every flag and value is its own argv element; image, container, network,
  user and memory values and the mount path are validated against allowlists; hostile values
  are rejected rather than escaped. Environment values travel as `-e NAME` with the value in
  the docker client's environment, so secrets never appear in argv or `ps`.
* **Commands** use `docker exec` through `runner::run_command`. Killing the `docker exec`
  client does *not* kill the in-container process, so each command runs under a wrapper that
  records its process-group id in a pid file under `/tmp`; on timeout or cancellation a second
  `docker exec` sends `kill -TERM -<pgid>`, waits `kill_grace`, then `kill -KILL -<pgid>`.
  Residual limits: a descendant that leaves the process group or session escapes, and if
  `/tmp` is not writable (read-only rootfs without tmpfs) only the client is killed.
  **Destroying the container is the real cleanup.** A missing program surfaces as shell exit
  status 126/127 rather than a `Spawn` error.
* **File operations** run fixed `sh` scripts with paths as positional parameters (never
  interpolated). The image needs `sh`, `stat`, `head`, `od`, `tr`, `find`, `mktemp`, `mv`, `rm`,
  `rmdir`, `mkdir`, `dirname`, `chmod`, `cat` (BusyBox has them; distroless images do not).
  Path checks are lexical plus the sensitive-path denylist, because the container filesystem is
  the isolation boundary; `..` cannot leave `workdir`. Reads travel as hex so binary survives
  the text channel. `stat` reports a final symlink itself rather than following it.
* **Capabilities.** `commands`, `files`, `workspaces`, `filesystem_isolation`,
  `network_policy` and best-effort `process_tree_kill` are declared; `resource_limits` only
  when limits are configured. Managed processes, snapshots and PTYs are `Unsupported`.
  `sandboxed` is deliberately `false`: the flags above reduce the blast radius but this crate
  does not claim a security boundary (the daemon user must be able to talk to the container
  runtime, and image and kernel hardening are out of scope).
* **Tests.** The integration suite (`tests/container_docker.rs`) runs against a real daemon
  when `docker info` succeeds and an already-present `alpine` image exists; otherwise each test
  prints `SKIPPED: <reason>`. Images are never pulled.

## 7. SSH executor

`SshExecutor` runs commands and file operations through the system `ssh` binary (no `scp`)
with argv-only invocation: `-o BatchMode=yes -o StrictHostKeyChecking=yes -o ForwardAgent=no
-o ForwardX11=no -o ClearAllForwardings=yes -o PasswordAuthentication=no
-o KbdInteractiveAuthentication=no -o ConnectTimeout=N`, optional `-o UserKnownHostsFile=`,
`-o IdentitiesOnly=yes -i <key file path>` (a path reference, never key material) and `-p`,
then `--` and the destination. There is no pty.

* ssh joins the remote command into **one string for the remote login shell**, so injection
  safety rests on a single POSIX single-quote function (`remote::argv::shell_quote`): the command
  is `cd '<cwd>' && exec env -- 'NAME=value'... 'prog' 'arg'...` with every element quoted
  (tests round-trip hostile strings through a real `/bin/sh`). The remote login shell must be
  POSIX (fish and csh are unsupported). Environment values appear in the remote `ps`; only
  variables the caller requested and the policy allowed are forwarded.
* File operations are fixed helper scripts with quoted positional arguments (atomic writes via
  `mktemp` + `mv`, hex-encoded reads with a size cap). The remote needs `realpath -m`, `od`,
  `find`, `stat -c`, `mktemp`, `head -c` (GNU coreutils or BusyBox; stock macOS lacks
  `realpath -m`). Paths are validated lexically against `remote_roots` and the sensitive
  denylist, then re-checked after a remote `realpath -m`; the window between that check and
  the operation remains (documented TOCTOU).
* Process, workspace and snapshot operations return `Unsupported`. Killing the local `ssh`
  client does not reliably kill the remote process tree, so `process_tree_kill` is `false`.
  Exit status 255 is ssh's own failure code and is indistinguishable from a remote 255.
* **Tested without a live host.** An attempt to connect to the local sshd failed host-key
  verification, so no live test exists and none is claimed. Tests cover argv construction,
  quoting, validation, policy denial before any spawn, and an end-to-end run against a fake
  `ssh` shim that executes the remote command locally with `/bin/sh`. That proves quoting,
  helper scripts and parsing, not real transport or host-key handling.

## 8. Adding an executor

1. Create a type implementing `Executor` (`id`, `kind` (`Custom` for extensions),
   `capabilities`). Implement only the sub-traits the backend can truly support and return them
   from the accessors; set the matching capability flags. `check_consistency` (run by
   `ExecutorRegistry::register`) rejects a mismatch.
2. Route every operation through an `ExecutionPolicy`:
   `check_invocation`, `build_env`, `effective_timeout`, `effective_output_limit`, and the
   `PathGuard` (or an equivalent lexical/remote check) for **every** path. Emit audit records
   with `policy.emit` / `policy.audit_error`. Never log secrets.
3. Honour cancellation (`ExecContext::cancel`) and timeouts, and kill the whole tree where the
   backend allows it; if it cannot, set `process_tree_kill = false` and document the limit.
4. Do not pretend: return `ExecutionError::Unsupported { capability }` for anything missing.
   Set `sandboxed` to `true` only if the backend really is a security boundary.
5. Reuse `craft_execution::runner::run_command` when the backend ultimately spawns a host
   process (docker, ssh): it provides the environment, process-group, bounded-output and
   no-zombie guarantees.
6. Implement `shutdown()` idempotently for anything that holds resources.
7. Register it: `registry.register(Arc::new(my_executor))`. Tools written against
   `&dyn Executor` work unchanged; `tests/registry.rs` demonstrates this with an in-memory
   executor.
8. Test it with the same contract the built-in executors satisfy: capability consistency,
   traversal and symlink denial, output truncation, timeout and cancellation, audit redaction.

## 9. Security checklist for executor authors

Path traversal and symlink escape; command injection (argv only, quote everything that reaches
a remote shell); environment leakage (build, never inherit); credential exposure (names in
audit, values only through the redactor); workspace boundary; approval bypass (the broker runs
before the executor, never inside it); malicious tool output (treated as data); resource
exhaustion (timeouts, output and process caps); stale ownership (executors never own durable
state).
