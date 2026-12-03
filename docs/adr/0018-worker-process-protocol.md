# ADR 0018: Worker processes and the worker channel

- Status: Accepted
- Date: 2026-12-01
- Related: ADR 0004 (execution supervision), 0007 (crate boundaries), 0015 (ephemeral stream
  delivery); PRD 01 §3.2, §6.1, §7, §33, AC-007; `docs/architecture/runtime-supervision.md`,
  `docs/deployment/workers.md`

## Context

The daemon ran exactly one in-process `WorkerHost`. The supervisor already spoke to it only
through the transport-agnostic `WorkerEndpoint`, and the host reached durable state only
through the fenced `WorkerGateway`, both designed for this step. PRD 01 §33 requires a separate
`craft-worker` executable, and AC-007 requires that a worker that dies is recovered safely,
without blind re-execution.

Running the agent loop in another process raises four questions: how the two processes talk,
who may write what, how the worker is built (the agent stack is not small), and what happens
when either side dies.

## Decision

### 1. An internal, versioned channel (not the public protocol)

The daemon owns a unix socket, `<runtime_dir>/workers.sock` (mode 0600 in the 0700 runtime
directory). Frames are a 4-byte big-endian length plus one UTF-8 JSON message, at most 16 MiB
(4 MiB during the handshake); the length is checked before anything is allocated, a zero
length, an oversized length or an undecodable body closes the connection.

```text
worker                                  daemon
  | Hello{protocol min..max, slot, secret, resume?} |
  |------------------------------------------------>|  peer uid == daemon uid, slot known,
  |             Welcome{protocol, settings} or       |  secret matches (constant time),
  |<------------------------------------------------|  one live connection per slot
  | Request{id, body} / Response{id, ok|error}      |  both directions, concurrent
  | Notice{body}                                    |  fire-and-forget, droppable
```

Bodies are typed per direction: `WorkerRequest` (every `WorkerGateway` method, the
`WorkerDirectory`, turn reports, and the reads/writes the execution stack needs: conversation
reads, tool-record commits, artifacts, the broker's approval sink and policy reads including the
session's permission mode, usage, workspace lookup, tool span records, replay plans and records,
the delegation tools' backend calls and the checkpoint file-mutation announcements), `DaemonRequest` (`assign`, `stop`, `shutdown`), `WorkerNotice::Stream`
(ephemeral frames, ADR 0015) and `DaemonNotice::Deliver` (steering hints). Domain records travel
in their serde form; port-level types without one (`AppendOptions`, `TurnOutcome`,
`ResumeContext`, `NewApprovalRequest`, `Settlement`, ...) have mirrors in `wire.rs`.

Versioning: each side states the range it speaks; the daemon picks the highest common version
or refuses with `version_mismatch`. Version 2 (the integration of approvals, skills,
orchestration, replay, server hardening and rewind) added the permission-mode read, span
records, replay reads, the delegation calls, the file-mutation announcements and the skills
configuration in the handshake settings (the messaging tools later added `message_send` and
`message_list_agents` within version 2: same-build peers only, see below); version 1 is refused
because such a worker would evaluate permissions without the session's permission mode. This protocol is internal: a daemon only talks to workers it
spawned from the same build, so there is no compatibility promise beyond "a mismatch fails at
the handshake".

Errors are typed (`WireError`). A fenced refusal stays a `PortError::Conflict` with the fencing
entity on the worker side, so `is_fenced` answers the same in both processes; timeouts and a
closed channel become `PortError::Unavailable` (transient: the worker never abandons a turn
because the channel hiccuped; it self-fences after the lease TTL instead).

### 2. Authority stays in the control plane

A worker process holds **no** storage handle. Every port it uses is a remote proxy
(`RemoteGateway`, `RemoteToolCommits`, ...), and the control plane validates every call:

1. **connection**: same uid (`SO_PEERCRED`) and the per-spawn secret of a live slot;
2. **identity**: the first `register` binds the slot to the worker id the directory assigns;
   every token, heartbeat or report must name that id, otherwise it is refused as fenced;
3. **turn scope**: gateway writes are fenced by the `StoreGateway` (lease, generation, worker,
   session) exactly as for the in-process worker; reads and tool commits are allowed only for
   sessions currently handed to this worker, and tool commits carry a token validated against
   the lease and runtime (with the event append re-validated inside the commit);
4. **no control-plane decisions**: a worker cannot decide or sweep approvals, add policy rules,
   delete artifacts, or write any record other than its tool executions and their events.

The secret is written to the child's stdin and never appears in argv or the environment.

### 3. Shared composition, `craft-worker` as a second composition root

The execution stack (permission broker, tool registry and runtime, provider router, context
engine, agent runner with workspace admission) is built by `craft_daemon::compose::stack` from a
`StackPorts` bundle. The daemon passes its store-backed ports; the worker passes the remote ones.
The worker process logic is `craft_daemon::worker_process`; the `craft-worker` crate is the
binary plus argument parsing.

Alternatives considered: moving the adapters (`WorkspaceExecutor`, admission, providers
composition) into a new shared crate would have moved several hundred lines other workstreams
edit concurrently, for no change in the dependency graph's meaning. Duplicating the composition
in the worker would let the two stacks drift. So `craft-worker` depends on `craft-daemon`, the
only crate allowed to. ADR 0007's rule "nothing depends on `craft-daemon`" is amended to
"no **library** depends on `craft-daemon`": a second composition root (an executable at the top
of the graph) may share its composition code. The graph stays acyclic and no client depends on
any runtime crate.

The daemon hands the worker its effective configuration in the handshake, so both processes are
built from **the same configuration** (credential *references* only; the worker resolves them
itself, with the variables they name in its environment).

### 4. Lifecycle and crash semantics

- `[execution.workers] mode = "in-process"` (default, unchanged) or `"process"` with `count`
  workers. The daemon's `WorkerPool` spawns each `craft-worker` argv-only, with a minimal
  environment, in its own process group, with `kill_on_drop`, restarts it with exponential
  backoff (`restart_backoff_ms`, doubling to 30 s, reset after a minute of stable running).
- **A worker process exits** (crash, `kill -9`, OOM): its slot is revoked (secret dead),
  the worker is unscheduled and marked offline, and every turn it held is reported as
  `PersistFailed`; the supervisor fences (releases the lease; the resume bumps the generation)
  and runs recovery: an operation with unknown side effects makes the session need
  intervention, safe work resumes on another (or the restarted) worker. Nothing is re-run.
- **A worker is alive but silent** (hung, stopped): heartbeats stop, the lease expires, the
  monitor fences and recovers exactly as for the in-process worker. If it wakes up, the old
  token fails every write (lease replaced, generation bumped); its heartbeat sees the fenced
  answer and it goes quiet.
- **The channel drops** (daemon alive): the worker reconnects with the same identity within
  `reconnect_window_seconds`; afterwards it stops its turns (writing nothing) and exits. The
  pool kills a live worker that stayed disconnected past the window.
- **The daemon dies**: workers cannot authenticate to the next daemon (new secrets), stop their
  turns at the end of the window and exit; the next daemon's startup pass fences their runtimes.
- **Daemon shutdown**: the supervisor asks every worker to shut down (turns park for recovery,
  reports are delivered first); the daemon closes each channel, the workers exit, and the pool
  kills whatever is still alive at the deadline.

## Consequences

- AC-007 holds for worker processes, proven end to end with the real binary
  (`crates/craft-worker/tests/e2e_worker_process.rs`).
- Every turn-scoped write costs one local socket round trip. Ephemeral stream frames are
  notices, bounded and droppable on both ends, so streaming never waits on the channel.
- Managed background processes are not offered inside worker processes (the daemon could not
  control or reconcile them); those tools report the process manager as unavailable there.
- The worker channel is single-host: remote or multi-host workers need a different transport
  and authentication (mutual TLS, worker credentials) and are out of scope.
- A same-uid worker could, in principle, open the database file itself; the channel's
  authorization is an architectural boundary and a correctness guarantee (fencing), not a
  sandbox against a malicious local process of the same user.
