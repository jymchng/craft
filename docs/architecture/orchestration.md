# Agent orchestration

> Target design; the orchestrator (`craft-runtime::control::orchestrator`) is **planned**.
> Related: PRD 14, 34.6; AGENTS 9; ADR 0002, 0004. Domain-level definitions of agents and
> delegations belong to `domain-model.md` (maintained elsewhere); this document defines
> behaviour and limits.

## 1. Model

A child agent is a **genuine durable session** with its own identity, event log, runtime,
lease, permissions and budget, linked to its parent through a delegation record (PRD 14.1,
34.6). It is not a message in the parent conversation and not an untracked Tokio task.

| Concept | Definition |
|---|---|
| Parent session | The session whose agent decides to delegate |
| Child session | New session with `parent_session_id`, `root_session_id`, `depth = parent.depth + 1`, `delegation_id` |
| Delegation | Durable record: `delegation_id`, `parent_session_id`, `child_session_id`, `assigned_agent_id`, `task_description`, `input_context`, `output_contract`, `status`, `budget`, `created_at`, `completed_at`, `retry_of` |
| Agent definition | Named configuration (instructions, model, tool set, default permissions) from the agent registry |
| Result | Output delivered to the parent according to the `output_contract` |

Comparison with upstream (from `docs/research/`): OpenCode V2 runs subagents as child sessions
in the background that report to the parent, and its `general` subagent cannot launch further
subagents (both Verified). Codex archives "spawned descendant" thread logs together with the
parent (Verified), implying descendants are persisted threads. `craft` adds explicit
delegation records, budgets and depth/fan-out limits.

## 2. Delegation flow

```mermaid
sequenceDiagram
    participant P as Parent agent loop (worker)
    participant G as WorkerGateway
    participant O as Orchestrator
    participant DB as Database
    participant SCH as Scheduler
    participant CW as Child worker and agent loop
    participant CL as Clients

    P->>G: tool call agent.delegate (agent_id, task, input_context, output_contract, budget)
    G->>O: delegate (fenced)
    O->>O: check permission AgentDelegation, depth, fan-out
    O->>DB: tx: create child session, delegation row, append agent.spawned to parent log and session.created to child log
    O-->>G: delegation_id, child_session_id
    alt await pattern
        G-->>P: tool result pending, parent parks (WaitingForChildren), lease released
    else detached pattern
        G-->>P: tool result with handles, parent continues
    end
    SCH->>CW: schedule child runtime (own lease, worktree, permissions)
    CW->>G: child events appended to child log (fenced by child lease)
    G->>DB: tx: child events, agent.progress summary pointer in parent log
    G-->>CL: notifications for parent and child subscribers
    CW->>G: complete child turn with result
    G->>O: delegation completed
    O->>DB: tx: delegation completed, store result, append agent.completed in parent log
    O->>SCH: wake parent
    SCH->>P: resume parent (new runtime if needed) with child result as tool result or system item
```

### 2.1 Waiting patterns

| Pattern | Parent behaviour | Use |
|---|---|---|
| `await` (default for dependent work) | The tool call stays open; the parent turn is **parked** in state `WaitingForChildren`, its runtime lease released so it consumes no worker; woken by child completion events | Researcher then implementer |
| `detached` | Tool call returns handles immediately; the parent continues and later collects results with `agent.inspect`, or receives a system item when each child completes | Parallel fan-out |

`WaitingForChildren` is proposed here as a waiting reason; AGENTS 6.1 lists only
`WaitingForInput` and `WaitingForApproval`, so it may instead be modelled as `WaitingForInput`
with reason `children` when reconciled with `session-lifecycle.md`.

The parent never needs to stay active while children work (PRD 14.4). Parking and waking are
supervisor operations driven by persisted delegation state, so they survive restarts.

## 3. Delegation state machine

```mermaid
stateDiagram-v2
    [*] --> Pending: delegation created, child session created
    Pending --> Running: child runtime started
    Pending --> Cancelled: parent cancelled before start
    Running --> Completed: child turn completed with result
    Running --> Failed: child failed, budget exhausted, or lease unrecoverable
    Running --> Cancelled: cancelled by parent or user
    Running --> TimedOut: wall-clock limit exceeded
    Running --> NeedsInput: child waiting for approval or input
    NeedsInput --> Running: input or approval resolved
    Failed --> [*]
    Completed --> [*]
    Cancelled --> [*]
    TimedOut --> [*]
```

`NeedsInput` is visible to the parent and to every attachment of the root session, so a human
can resolve a child's approval from any client attached to the tree.

## 4. Isolation and configuration of children

A child session is configurable independently (PRD 14.3). Every session is equivalent to every
other session: a child inherits each setting it does not set, and keeps each setting it sets
itself. A child's settings are never intersected with, narrowed by or clamped to the parent's.

| Setting | Default | Notes |
|---|---|---|
| Workspace | Same project; **new git worktree and branch** when the child may write | Read-only children (research) may share the parent's workspace read-only |
| Model and provider | Inherited unless the delegation or agent definition sets it | Capability checked against the task |
| Tool permissions | Inherited unless the delegation or agent definition sets them | Settings the child sets are used as written; an agent definition's own tool set applies to that agent type |
| Permission mode | Inherited unless the delegation or agent definition sets it | A user-chosen mode (for example plan) applies to the session it was chosen for |
| Execution backend | Inherited | Can be set to a container for riskier work |
| Context | Only `input_context` supplied by the parent (fresh context), not the parent's whole history | Matches OpenCode's fresh child context (Verified) |
| Budget | Inherited unless the delegation sets one | Not clamped to the parent's remaining budget; see section 5 |

Child permission requests are **not** auto-approved by the parent agent. They create approvals
in the child's session, surfaced to the root session's approvers.

## 5. Limits and budgets

Uncontrolled recursion and unbounded resource use are explicit risks (PRD 14, AGENTS 9). Limits
are configuration with safe defaults (values tentative):

| Limit | Default | Enforced by |
|---|---|---|
| Maximum depth | 2 below the root (root = 0) | Orchestrator on `delegate` |
| Maximum direct children per parent | 8 | Orchestrator |
| Maximum live descendants per root session | 16 | Orchestrator |
| Maximum concurrent child runtimes (global) | From scheduler capacity | Scheduler |
| Token and cost budget | The child's own budget (inherited unless the delegation sets one) | Resource manager |
| Wall-clock budget | The child's own deadline (inherited unless the delegation sets one) | Supervisor timers |
| Tool-call budget | Per delegation | Agent loop + gateway |

Exceeding a limit returns a typed error to the parent's tool call (`delegation_limit_exceeded`)
and appends an event; the parent decides what to do. Budget accounting records usage per
session, with roll-up queries by root.

## 6. Returning results

| Output contract | Delivery |
|---|---|
| `text` | Child's final assistant message becomes the parent's tool result (size-capped) |
| `structured` | JSON validated against a schema in `output_contract`; invalid output fails the delegation with a retryable error |
| `artifacts` | References to artifacts (patches, reports, files); large outputs are always references |
| `diff` | Summary of changes in the child's worktree and a branch name; merging is a separate, permissioned action |

Results are stored on the delegation row and as items in the child's log. The parent receives
a bounded summary plus handles; the full child history stays in the child session and is
reachable through `agent.inspect` and `session.subscribe` on the child.

## 7. Failure and cancellation semantics

| Event | Behaviour |
|---|---|
| Child fails | Delegation becomes `Failed`; parent receives a failure result; parent state is untouched (PRD Phase 6 exit criteria) |
| Retry | Parent (or user) calls `agent.delegate` with `retry_of`; a new child session is created, or the old one resumed if the agent definition allows it |
| Parent turn cancelled or interrupted | Children of that turn are cancelled by default (`cascade = true`); an explicit `detach` policy keeps them running but they remain tracked |
| Parent session terminated or archived | All non-terminal descendants are cancelled; they never become orphans without a tracked owner |
| Child worker crash | Normal runtime recovery for the child (ADR 0004); the delegation remains `Running` |
| Daemon restart | Delegation and child sessions are rows; the scheduler resumes eligible runtimes; parked parents are woken when children finish |
| Child stuck | Budget wall-clock timeout, then `TimedOut` |
| Cascading cancellation | Orchestrator walks the tree depth-first, issuing idempotent cancels; partial failure is recorded and retried |

## 8. Visibility to clients

The protocol exposes hierarchy as data so any client can render a session tree (PRD 14.5):
`session.list` and `session.get` include `parent_session_id`, `root_session_id`, `depth` and
child summaries (`delegation_id`, `status`, agent, task title); `agent.list` and
`agent.inspect` return the tree below a session; `session.subscribe` on a root can request
aggregated summary events (`agent.*`) from descendants, while full child events are consumed by
subscribing to the child. Attaching to a child is a normal `session.attach` governed by the same
authorisation as the root.

## 9. Test obligations

| Test | Acceptance |
|---|---|
| Parent spawns several children; they execute independently and in separate worktrees | AC-012, AC-020 |
| Child failure does not corrupt parent state | AC-012 |
| Depth and fan-out limits enforced; a child inherits unset permissions and budgets and keeps the ones it sets (never clamped to the parent's) | AC-012, AC-018 |
| Cascading cancellation and parent termination leave no untracked descendants | AC-012 |
| Daemon restart while a parent is parked: parent resumes after child completes | AC-008, AC-012 |
| Final scenario (PRD 36): researcher and implementer children with approvals and restart | AC-012, plus PRD 36 |
