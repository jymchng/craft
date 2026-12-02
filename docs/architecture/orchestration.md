# Agent orchestration

> Related: PRD 14, 34.6; AGENTS 9; ADR 0002, 0004. Domain-level definitions of agents and
> delegations belong to `domain-model.md` (maintained elsewhere); this document defines
> behaviour and limits. Section 0 describes what is **implemented**; sections 1-9 are the
> target design and differ where section 0 says so.

## 0. Implemented behaviour

Code: `craft-application::services::orchestration` (+ `orchestration/report.rs`),
`services::settlement` (the reactor), `craft-tools::delegation` (model-facing tools),
`craft-daemon::adapters::delegation` (tools over the services),
`craft-server` `agent.*` handlers.

### 0.1 Delegations and delivery modes

A delegation records the task, the output contract, a **delivery mode** and, once
terminal, the **result** (`result_summary`, `result_structured` validated against the
contract's schema, `result_artifact_ids` = diff artifacts of the delegated turn,
`result_error`). Every delegation attempt runs exactly one child turn (idempotency key
`delegation-turn:{delegation}:{attempt}`).

| Delivery | Who uses it | Parent receives |
|---|---|---|
| `notify` | `agent.spawn`, `agent.delegate` without `resume_parent` | only `agent.completed` / `agent.failed` |
| `wake_parent` | `agent.delegate` with `resume_parent`; the `delegate` tool in the background (default, `run_in_background` omitted or `true`) | the event **and** a new parent turn whose input is an `agent_result` item |
| `await_in_turn` | the `delegate` tool in the foreground (`run_in_background: false`) | the event; the waiting tool call returns the final report. If the delegating turn ended before the report was consumed (wait timeout, interrupt, crash), the parent is woken like `wake_parent` |

### 0.2 Resume model for parents

The parent is resumed with a **new turn** (the existing turn model: turns run to
completion, no turn is parked on children). The wake turn's input is an `AgentResult`
item, rendered to the model as a user-role message that frames the child's report as
untrusted data. It is queued like any turn (behind an executing one, regardless of the
queue policy, because it is system-initiated) and handed to the scheduler. A cancelled
or archived parent is not woken; it still gets the event.

### 0.3 Result reporting and exactly-once

```mermaid
sequenceDiagram
    participant W as Worker (child turn)
    participant DB as Store + outbox
    participant R as Relay
    participant SR as SettlementReactor
    participant O as OrchestrationService
    W->>DB: turn.completed (child), in the outbox
    R->>DB: fetch undelivered
    R->>R: hub fan-out (clients)
    R->>SR: same batch
    SR->>O: report_child(child)
    O->>O: derive outcome from the delegated turn (durable)
    O->>DB: 1. agent.completed on parent (idempotent key)
    O->>DB: 2. wake turn (idempotent key), if the delivery says so
    O->>DB: 3. CAS delegation running -> completed + result
    R->>DB: mark batch delivered (only after the reactor accepted it)
```

* The trigger is the **outbox**, not an in-memory callback: the relay marks a batch
  delivered only after the reactor applied it, so a crash replays it after the restart.
* Each step is idempotent and the CAS is last: a crash before it leaves the delegation
  active and the next trigger (or the startup scan
  `reconcile_active_delegations`) repeats steps 1-2 as no-ops.
* `await_in_turn` arbitration: one durable claim per delegation attempt
  (`delegation-delivery:{delegation}:{attempt}` in the idempotency store, 30 days). The
  waiting tool claims with fingerprint `in_turn`, the wake path with `wake`; the loser
  sees a fingerprint mismatch. The reporter checks "has the delegating turn ended?" after
  the child's outcome is durable, and `parent_turn_ended` checks "is the child's outcome
  final?" after the parent turn end is durable, so one of them always delivers.
* Transient reactor failures fail the relay batch (retried); permanent ones are logged
  and left to the startup scan, so a bad delegation can never block event delivery.

Outcome derivation: delegated turn `completed` -> `completed` (summary = final assistant
message, capped at 16 KiB; structured = whole text, last ```` ```json ```` block or
outermost `{...}`, validated against the schema's `required` keys, else
`failed`/`delegation.invalid_output`); `failed` -> `failed` with the turn's error;
`cancelled` or child session cancelled -> `cancelled`; `interrupted`, queued or running
-> not final (an interrupted child is resumable).

### 0.4 Child failure isolation (AC-012)

A child's failure, cancellation or interruption writes only the child and the
delegation. The parent receives exactly the explicit events above and, for wake
deliveries, a new turn; its status, turns and items are otherwise untouched.

### 0.5 Parent coordination

| Need | How |
|---|---|
| Spawn | `agent.spawn` (protocol), `delegate` tool (agent), `agent.delegate` (new or existing child) |
| Inspect | `agent.get`, `agent.inspect` (recent items, events, pending approvals), `delegation_status` tool |
| List children with status | `agent.list` (`status` filter, `recursive`), `session.tree` |
| Subscribe | `session.subscribe` on the child (ids come from `agent.list` / `session.tree`); the parent log carries `agent.delegated` / `agent.completed` / `agent.failed` |
| Send instructions | a `message` (`session.message.send` / the `send_message` tool, `messaging.md`): queued for a working child, a new `wake_parent` delegation on an idle one; the `delegation_message` tool does the same by delegation id. A client typing into the child uses `turn.start` / `turn.steer` (user input) |
| Child to parent | the child's `send_message` with `to: "parent"`: queued in a working parent, a new turn for an idle one (it wakes it) |
| Interrupt | `turn.interrupt` on the child (an interrupted child keeps its delegation running) |
| Cancel | `agent.cancel`; **cascade**: cancelling the parent session cancels all its active delegations (each child's cancellation cascades further); cancelling the parent *turn* cancels the delegations that turn created; interrupting it does not |
| Collect results | `AgentDelegation.result`, the parent's events, wake turns, the foreground tool result |
| Retry | `OrchestrationService::retry_delegation` (same child, attempt + 1) |

### 0.6 The model-facing tools (Claude Code parity)

| Tool | Arguments | Behaviour |
|---|---|---|
| `delegate` | `prompt` (required), `description` (3-5 word label = child title), `subagent_type`, `model`, `isolation: "worktree"` (+ `branch`), `budget`, `output_schema`, `expected_output`, `run_in_background`, `wait_timeout_secs` | background by default (Claude Code parity): returns the ids at once and the report arrives as a wake turn; `run_in_background: false` waits (<= 1500 s) and returns the final report |
| `delegation_status` | `delegation_id?` | status, usage (tokens, cost) and final report of one or all children |
| `delegation_message` | `delegation_id`, `message` | two explicit outcomes: `queued` (working child: a durable `message` item, read at its next tool round) or `resumed` (finished child: a new `wake_parent` delegation whose input is the message). A cancelled child, or one a person stopped, is refused. Never recorded as a user message of the child (WP11) |
| `send_message`, `list_agents` | see `messaging.md` | messages to any visible session (parent, children, siblings, peers) and discovery |

Agent types: `default` plus the built-ins `general-purpose`, `explore` and `plan`
(read-only tool allow-lists) from `AgentRegistry::builtin_agent_types`; unknown types
are rejected with the list of valid ones. The child sees only its prompt (context
isolation), runs with its type's instructions and tools, a budget clamped to the
parent's **remaining** budget, and the depth / fan-out limits of `DelegationLimits`.
All three tools need the `AgentDelegation` permission (approval per configuration).
A repeated `delegate` call (same tool execution) returns the existing delegation.

### 0.7 What clients get to render a child

* `AgentNode.activity` (`agent.list`, `agent.get`, `agent.spawn`, `agent.delegate`,
  `agent.inspect`): `description` (child title), `agent_type`, `model`, `depth`, `run`
  (delegation attempt), `total_tokens` / `cost_micro_usd` (sum over the child's turns),
  `started_at`, `last_activity_at`, `worktree {path, branch}`, `active_children`. All
  optional; older servers omit the member.
* `AgentDelegation.status` is reported as `needs_input` while the delegation runs and
  the child session waits for an approval or input (the stored status stays `running`;
  the `agent.list` status filter matches stored statuses). Older clients read `unknown`.
* A message never approves anything (MSG-15): approvals are decided only by client
  principals (`permission.approve` / `permission.reject`, ADR 0014); a message saying
  "approve" leaves a pending approval pending (`services_messaging.rs`).
* Child reports are **scanned** before any model reads them: text imitating harness
  tags (`<system-reminder>`, `<system>`, `<instructions>`) or conversation turns
  (`Human:`, `Assistant:`, `User:`, `System:` at a line start) gets a backslash and a
  `[harness: delegated agent output matched instruction-shaped pattern(s): ...]` line
  is prepended. The wake turn's input is an `agent_result` **item** (system origin, not
  a user message), rendered to the model in the `session-message` envelope
  (`type="result"`, `relation="child"`) under a header that says the report is data
  without authority; forged envelope tags in it are neutralised too.

### 0.8 Known gaps (remaining work)

* Custom agent definitions from `.claude/agents/*.md` and `.agents/` (frontmatter
  `name`, `description`, `tools`, `model`) are not loaded yet: `AgentDefinition` and
  `AgentProfile::from(&AgentDefinition)` exist, the loader and its registration in
  both the runner's registry and the tool's agent types do not.
* `DelegationLimits` (depth 2, fan-out 8, 16 live descendants) are `ServiceLimits`
  defaults, not yet exposed in `craft-config` (Claude Code: depth 3, 20 concurrent,
  both configurable); there is no global cap on concurrent child runtimes beyond worker
  capacity.
* Per-child usage is in `activity` and `delegation_status`; there is no roll-up of all
  descendants' tokens / cost onto the parent (`SessionSummary` has no usage and no
  child counts).
* `activity` has no tool-call count, last tool name or model-written progress line;
  `agent.progress` is still an unsequenced stream update. Clients subscribe to the
  child for live detail.
* `timed_out` exists on the wire but nothing enforces a delegation wall-clock limit
  yet; `needs_input` is derived, not stored.
* A foreground `delegate` call whose parent worker crashes is classified like any
  side-effecting tool call (requires intervention); the child keeps running and its
  report wakes the parent.
* Forked children (child that sees the parent transcript) are not offered.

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
    O->>O: check permission AgentDelegation, depth, fan-out, budget reservation
    O->>DB: tx: create child session, delegation row, reserve budget, append agent.spawned to parent log and session.created to child log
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
    O->>DB: tx: delegation completed, store result, release unused budget, append agent.completed in parent log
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

A child session is configurable independently (PRD 14.3):

| Setting | Default | Notes |
|---|---|---|
| Workspace | Same project; **new git worktree and branch** when the child may write | Read-only children (research) may share the parent's workspace read-only |
| Model and provider | Inherited unless the agent definition overrides | Capability checked against the task |
| Tool permissions | **Subset of the parent's effective permissions** (attenuation only) | A child can never gain a permission its parent lacks; `AgentDelegation` for the child is off by default |
| Execution backend | Inherited | Can be set to a container for riskier work |
| Context | Only `input_context` supplied by the parent (fresh context), not the parent's whole history | Matches OpenCode's fresh child context (Verified) |
| Budget | Reserved from the parent's remaining budget | See section 5 |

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
| Token and cost budget | Carved from the parent's remaining budget; unused part refunded on completion | Resource manager |
| Wall-clock budget | Child deadline = min(parent deadline, requested) | Supervisor timers |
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
| Depth, fan-out and budget limits enforced; attenuation of permissions verified | AC-012, AC-018 |
| Cascading cancellation and parent termination leave no untracked descendants | AC-012 |
| Daemon restart while a parent is parked: parent resumes after child completes | AC-008, AC-012 |
| Final scenario (PRD 36): researcher and implementer children with approvals and restart | AC-012, plus PRD 36 |
