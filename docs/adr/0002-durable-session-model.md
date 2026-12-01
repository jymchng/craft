# ADR 0002: Durable session model with three independent lifecycles

- Status: Proposed
- Date: 2026-12-01
- Related: ADR 0001, 0003, 0004; PRD 3.2, 5, 6.6, 7.4, 16.7; AGENTS 2.3, 5, 6;
  `docs/architecture/domain-model.md` and `session-lifecycle.md` (owned by other authors)

## Context

Tokio tasks, WebSocket connections and subprocesses are not durable. OpenCode V1 held pending
permissions in memory and rejected them on instance disposal; V2 cancels them on reload
(Verified, `docs/research/opencode-architecture.md` section 6). Codex keeps live turn state in
a loaded thread inside the app-server process; whether pending approvals survive a process
restart is Unverified. `craft` must not equate any of these with a session.

## Decision

Model three entities with independent identity, state and storage:

| Entity | Meaning | Owned by | Survives |
|---|---|---|---|
| **Session** | Durable conversation and work context: project, workspace, turns, items, config, parent link, status | control plane (database) | everything, including daemon restarts |
| **Runtime** | One execution instance for a session: runtime id, `generation`, worker id, lease, heartbeat, recovery metadata | supervisor | replaceable; a new generation replaces a failed one |
| **Attachment** | Temporary client association: client id, connection id, mode, last acknowledged sequence | server | per-connection; destroying it never affects session or runtime |

Rules (these restate PRD 3.2 invariants as design constraints):

1. **Server is authoritative.** Clients hold projections only (PRD 34.9).
2. **Single active turn per session** by default, enforced by a **turn execution lease**
   row (`session_id`, `runtime_id`, `generation`, `lease_epoch`, `expires_at`). Acquisition is a
   conditional transactional update. The pair (`generation`, `lease_epoch`) is the **fencing
   token**; every worker write carries it and is rejected if stale.
3. **State transition and event append commit in one transaction.** There is no window in which
   state changed but no event exists, or vice versa (ADR 0003, 0006).
4. **Commands are idempotent**: mutating requests carry a client-generated `idempotency_key`;
   the server records `(principal, key) -> result` for a bounded window. Session mutations
   that edit shared fields carry `expected_version` (optimistic concurrency).
5. **Tool executions are state machines persisted before and after side effects**:
   `requested -> awaiting_approval (optional) -> approved -> running -> completed | failed |
   cancelled | needs_intervention` (denied or expired approvals end in `failed` or `cancelled`
   as defined in `execution-architecture.md`). A tool execution
   found `running` after a crash is never re-executed automatically unless its tool declares
   it idempotent; otherwise it becomes `needs_intervention` (PRD 7.4, 34.8).
6. **Pending approvals are rows**, not promises. They survive client disconnects, daemon
   restarts and worker restarts; expiry transitions them to `expired`, never `approved`
   (PRD 16.7).
7. **Session status is derived from durable facts**, with explicit allowed transitions
   (`session-lifecycle.md`). Status never changes because a connection closed.
8. A session with zero attachments keeps running (PRD 6.5).

## Consequences

- Positive: recovery logic has one input, the database. Clients reconstruct from snapshot +
  events (ADR 0003).
- Positive: forking, archiving and child sessions are database operations, independent of live
  processes (forking never duplicates a live runtime; PRD 6.4).
- Negative: more tables and transitions (runtimes, leases, tool executions, approvals) and
  more transactional code than an in-memory design.
- Negative: write amplification, since every tool-state transition writes a row and an event
  (mitigated by batching; risk register R2).
- Honest limit: operating-system processes do not survive daemon or host restart unless an
  execution backend supports it; recovery re-plans from durable state (ADR 0004).

## Alternatives considered

| Alternative | Why rejected |
|---|---|
| Session = in-memory actor persisted by periodic snapshot | A crash between snapshots loses facts; violates AGENTS 2.3 |
| Full event sourcing only (no relational state tables) | Every read becomes a fold; operational complexity. We keep relational state plus an append-only event table, written together |
| Runtime and session as one entity | Cannot replace a failed runtime without changing session identity (PRD invariant 3) |
| Distributed lock service for leases | Unneeded; database-conditional updates give leases in a single-node deployment; revisit for Postgres multi-worker |
