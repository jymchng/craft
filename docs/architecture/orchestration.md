# Agent orchestration

> Related: PRD 14, 34.6; AGENTS 9; ADR 0002, 0004. Domain-level definitions of agents and
> delegations belong to `domain-model.md` (maintained elsewhere); this document defines
> behaviour and limits. Section 0 describes what is **implemented**; sections 1-9 are the
> target design and differ where section 0 says so.

## 0. Implemented behaviour

Code: `craft-application::services::orchestration` (+ `orchestration/report.rs`,
`activity.rs`, `timeout.rs`), `services::agent_catalog` (the definitions port),
`services::settlement` (the reactor), `craft-tools::delegation` (model-facing tools),
`craft-daemon::adapters::delegation` (tools over the services),
`craft-daemon::agent_definitions` (the `.claude/agents` loader), `craft-server` `agent.*`
handlers.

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
| `delegate` | `prompt` (required), `description` (3-5 word label = child title), `subagent_type`, `model`, `isolation: "worktree"` (+ `branch`), `budget` (the child's own), `output_schema`, `expected_output`, `run_in_background`, `wait_timeout_secs`, `timeout_secs` (hard limit, see 0.9) | background by default (Claude Code parity): returns the ids at once and the report arrives as a wake turn; `run_in_background: false` waits (<= 1500 s) and returns the final report |
| `delegation_status` | `delegation_id?` | status, usage (tokens, cost) and final report of one or all children |
| `delegation_message` | `delegation_id`, `message` | two explicit outcomes: `queued` (working child: a durable `message` item, read at its next tool round) or `resumed` (finished child: a new `wake_parent` delegation whose input is the message). A cancelled child, or one a person stopped, is refused. Never recorded as a user message of the child (WP11) |
| `send_message`, `list_agents` | see `messaging.md` | messages to any visible session (parent, children, siblings, peers) and discovery |

Agent types: `default`, the built-ins `general-purpose`, `explore` and `plan`
(read-only tool allow-lists) and the **custom definitions** of the parent's workspace
(`.agents/agents/*.md`, `.claude/agents/*.md`, `~/.agents/agents`, `~/.claude/agents`; user
guide `docs/extensions/agents.md`), resolved through the `AgentCatalog` port at call time
(exact name, else a unique case-insensitive match); unknown types are rejected with the list
of valid ones. The resolved `AgentDefinition` is **snapshotted** onto the child
(`SessionConfig.agent_definition`): the runtime builds the child's profile from it (prompt,
`tools` / `disallowedTools`, model, effort, `maxTurns`), so the child keeps the definition of
its first run across edits and restarts (Claude Code A42) and remote workers never read agent
files. The child sees only its prompt (context
isolation), runs with its type's instructions and tools and its own budget (never clamped to
the parent's), within the depth / fan-out / live-descendant limits of `DelegationLimits`.
All three tools need the `AgentDelegation` permission (approval per configuration).
A repeated `delegate` call (same tool execution) returns the existing delegation.

### 0.7 What clients get to render a child

* `AgentNode.activity` (`agent.list`, `agent.get`, `agent.spawn`, `agent.delegate`,
  `agent.inspect`), computed by `OrchestrationService::child_activity` from durable state:
  `description` (child title), `agent_type`, `model`, `depth`, `run` (delegation attempt),
  `total_tokens` / `cost_micro_usd` (sum over the child's turns), `tree_total_tokens` /
  `tree_cost_micro_usd` (the child **and all its descendants**), `descendants` /
  `active_descendants`, `tool_call_count` (durable `tool.execution.started` count),
  `last_tool`, `last_activity_text` (first line of the child's last assistant message,
  sanitized, at most 160 characters), `color` (definition), `deadline` (timeout),
  `started_at`, `last_activity_at`, `worktree {path, branch}`, `active_children`. All
  optional; older servers omit the member.
* `SessionSummary.child_count` / `active_children` on `agent.*` nodes and `session.tree`
  nodes; `session.usage { include_children: true }` adds `children {total_tokens,
  cost_micros, sessions, active_sessions}` (the session's own totals never include them).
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

### 0.8 `agent.progress`: explicitly ephemeral, sequenced per delegation

`agent.progress` stays an **ephemeral** stream update (ADR 0015, `stream.notify`), produced by
the control plane: when a child's durable `tool.execution.started` leaves the outbox, the
settlement sink offers `agent.progress {delegation_id, message, tool_call_count, last_tool}` to
the live watchers of the **parent** session. Its per-delegation `stream_seq` is the child's
durable count of started tool calls, so it is monotonic, gap-free while a watcher keeps up,
identical for a redelivered outbox batch (receivers drop the duplicate) and stable across daemon
restarts. A client that sees a gap, or reconnects, re-reads `agent.list`, whose `activity` is
derived from the same durable state. Justification: a durable progress event per child tool
call would multiply the parent's event log by the fan-out; durable lifecycle facts already are
events (`agent.delegated`, `agent.completed`, `agent.failed`).

### 0.9 Limits and timeouts

`[agent.delegation]` (validated by `craft-config`): `max_depth` (default 3: three layers of
children, depth 4 is refused), `max_children` (20 live direct children), `max_live_descendants`
(20 live sessions in the whole tree of a root; the spawn transaction touches the root's
revision so the check is race-free), `default_timeout_seconds`, `max_timeout_seconds`,
`sweep_interval_seconds`. Refusals are `delegation_limit_exceeded` conflicts whose message
tells the model not to retry (Claude Code A34).

A delegation may carry `timeout_secs` (the `delegate` tool's `timeout_secs`, `agent.spawn` /
`agent.delegate` `timeout_secs`, the child budget's `max_duration_secs`, or the configured
default, capped by the maximum). Its deadline is fixed when the attempt starts running and
stored on the delegation. The daemon's `DelegationSweeper` times out overdue delegations:
it cancels the child session (and asks its runtime to stop), then settles the delegation; a
cancelled child whose attempt is overdue derives the outcome `timed_out`, so the parent gets
`agent.failed` with code `delegation.timed_out`, a wake turn (or the waiting `delegate` call)
gets an `agent_result` with status `timed_out`. Both steps are idempotent.

### 0.10 Steering authors

A steering item records its author (`UserMessage.author`, wire `UserMessagePayload.author`):
`user {user_id}` for `turn.steer`, `system` for a background-work notice, and
`agent {session_id, delegation_id}` for an agent steering through `TurnService::steer_as`.

The parent agent's `delegation_message` does not steer: since WP11 (ADR 0023, `messaging.md`) it
sends a `message` item through `MessagingService`, which names its sender itself and is never
recorded as user input of the child.

### 0.11 Known gaps (remaining work)

* Forked children (`fork: true`: a child that starts with a copy of the parent's transcript,
  Claude Code A37) are not offered: the session fork machinery records lineage only
  (`metadata.forked_from`) and no reader resolves a transcript through it, so a fork child
  would need item copying or a lineage-aware context source.
* `permissionMode` of a definition is recorded and listed but not applied; `hooks`,
  `mcpServers`, `memory`, `background`, `initialPrompt` and similar fields are ignored.
* A definition's `model` alias (`sonnet`) is passed as a model id; it is not resolved through
  the model catalog.
* Child counts are on `SessionSummary` (tree and agent nodes), not on the full `Session` of
  `session.list`; the hub needs `session.tree` or `agent.list` for them.
* A foreground `delegate` call whose parent worker crashes is classified like any
  side-effecting tool call (requires intervention); the child keeps running and its
  report wakes the parent.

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
    O->>O: check permission AgentDelegation, depth, fan-out, live descendants
    O->>DB: tx: create child session (its own budget), delegation row, append agent.spawned to parent log and session.created to child log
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

A child session is an **equivalent session** (owner decision): it is configured independently
(PRD 14.3), inherits every setting it does not set itself, and is **never clamped or narrowed
against its parent**. The only things bounded by the tree are the resource limits of section 5
(depth, fan-out, live descendants).

| Setting | Default | Notes |
|---|---|---|
| Workspace | Same project; a **new git worktree and branch** on request or when the agent definition says `isolation: worktree` | Otherwise the parent's workspace |
| Model and provider | The request's, else the agent definition's, else inherited from the parent | Capability checked against the task |
| Tool permissions | The child's own configuration if it sets one, else inherited from the parent | Not intersected with the parent's. An agent definition's `tools` / `disallowedTools` (and the read-only `explore` / `plan` built-ins) are that agent type's own tool set, applied by the runtime from the snapshot |
| Execution backend | The child's own if set, else inherited | |
| Context | Only `input_context` supplied by the parent (fresh context), not the parent's whole history | Matches OpenCode's fresh child context (Verified) |
| Budget | The child's own (the `delegate` tool's `budget`, or `configuration` of `agent.spawn`); each unset dimension inherits the parent's configured value | Never clamped to the parent's configured or remaining budget |

Child permission requests are **not** auto-approved by the parent agent. They create approvals
in the child's session, surfaced to the root session's approvers.

## 5. Limits and budgets

Uncontrolled recursion and unbounded resource use are explicit risks (PRD 14, AGENTS 9). Limits
are configuration with safe defaults (values tentative):

| Limit | Default | Enforced by |
|---|---|---|
| Maximum depth | 3 below the root (root = 0) | Orchestrator on `delegate` |
| Maximum direct children per parent | 20 | Orchestrator |
| Maximum live descendants per root session | 20 | Orchestrator |
| Maximum concurrent child runtimes (global) | From scheduler capacity | Scheduler |
| Token and cost budget | The child's own budget (inherits unset dimensions from the parent); not carved from the parent | Agent loop of the child |
| Wall-clock limit of a delegation | `timeout_secs` of the request / the child's `max_duration_secs` / `[agent.delegation] default_timeout_seconds`, capped by `max_timeout_seconds` | Control plane (`DelegationSweeper`) |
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
| Depth, fan-out and live-descendant limits enforced; a child keeps exactly the budget and tool permissions it asked for | AC-012, AC-018 |
| Cascading cancellation and parent termination leave no untracked descendants | AC-012 |
| Daemon restart while a parent is parked: parent resumes after child completes | AC-008, AC-012 |
| Final scenario (PRD 36): researcher and implementer children with approvals and restart | AC-012, plus PRD 36 |
