# Agent runtime: the loop and the context engine

> Crate: `craft-runtime` (`agent/`, `context/`). Related: ADR 0001, 0002, 0004, 0010;
> `runtime-lifecycle.md`, `tool-execution.md`, `session-lifecycle.md`, `event-model.md`;
> `docs/extensions/providers.md`, `docs/extensions/tools.md`, `docs/extensions/skills-hook.md`;
> PRD 01 §7.4-7.5, §11, §12, §13.2, §34; PRD 04 §3.4-3.8, §5.3, §6.2-6.3, §7, §10, §15.1.

The agent runtime lives in the **execution plane**. It never owns durable session state: it reads
the session through a `ConversationSource`, writes only through the fenced `WorkerGateway`, and
sees providers and tools only as `dyn Provider` and `dyn ToolHost`. It depends on no client.

```text
supervisor / worker host ──TurnAssignment──▶ AgentRunner (impl TurnRunner) ──▶ TurnEnd
                                              │   │   │
                         ConversationSource ◀─┘   │   └──▶ ToolHost (begin / resume)
                         (read-only)              ▼
                                           WorkerGateway (fenced writes)  ◀── Provider (router)
```

`AgentRunner` is cheap and stateless between calls: every `run` keeps its state on its own stack,
spawns no task and can serve many sessions concurrently.

## 1. Public API

| Item | Role |
|---|---|
| `agent::AgentRunner::builder()` | required: `provider`, `tools`, `conversation_source`, `config`. Optional: `context`, `agents`, `clock`, `id_generator`, `redactor`, `usage_sink`, `cost_estimator`, `payload_capture`, `metrics` |
| `agent::RunnerConfig` | `default_model`, `max_iterations` (50), `max_tool_calls_per_response` (16), `max_parallel_tools` (4), `max_identical_tool_call_batches` (3), `tool_result_max_chars`, `provider_call_timeout` (10 min), `flush: FlushPolicy`, `checkpoint: CheckpointPolicy`, `retry: RetryPolicy`, `cancel_grace` (5 s), `tool_batch_timeout` (15 min), `fallback_context_window` |
| `agent::AgentProfile` / `AgentRegistry` | id, name, instructions, tool allow-list, model/provider override, reasoning effort, budgets, `max_delegation_depth`, skills. In-memory, id-ordered |
| `agent::CostEstimator`, `PayloadCapture` | optional hooks (cost budget, artifact capture) |
| `context::ConversationSource` | read-only session access (see §2) |
| `context::ContextEngine`, `TokenCounter`, `ContextContributor`, `SkillProvider`, `Summarizer` | the context engine (see §7) |

## 2. What the loop reads and writes

Reads (`ConversationSource`): `session_info` (config, capture and partial-stream policy,
approval terms), `items` (the whole transcript in ordinal order, loaded **once per turn** and
mirrored locally: the lease holder is the single writer), `head_sequence`, `provider_invocations`
of the turn (resume), `read_project_file` (workspace-relative, through the executor). The
daemon implements it over the repositories (`craft_daemon::adapters::RepoConversationSource`);
`InMemoryConversationSource` is the test impl.

Writes (`WorkerGateway`, every call carries the fencing token):

| Gateway call | What |
|---|---|
| `put_item` | user-visible transcript items: assistant message (create, snapshot, finalize, interrupt, fail), `ToolCall`, `ToolResult`, compaction summary |
| `put_provider_invocation` | one record per provider **attempt** |
| `publish_events` | `item.*`, `message.*`, `provider.*`, `checkpoint.created`, `context.compacted` |
| `save_checkpoint` | sealed `CheckpointPayload` checkpoints |
| `load_resume_context` | on resume only |

Not written by the loop: `turn.*`, `session.status.changed` and `runtime.*` (the worker host
turns `TurnEnd` into `finish_turn`), `tool.execution.*` and the durable `ToolExecution` record
(the tool host), `permission.*` (the broker / `ApprovalSink`).

State and events are two gateway calls, in this order: item first, event second. A crash between
them leaves an item without its event; recovery reconstructs from items, and events carry no
state that is not also in an item or record.

## 3. The loop

```text
setup: session info, agent profile, model + window (provider.model_metadata), transcript, head
resume? -> recover()                     (§5)        else checkpoint BeforeTurn
loop
  cancelled?                           -> Interrupted
  guards: iterations, token/cost/duration budget      -> Failed (non-retryable)
  context = ContextEngine.build(...)     persist any new compaction (§7)
  response = call_model(...)             streaming by default, retry, attempt records (§4)
  checkpoint AfterModelResponse
  no tool calls: text -> checkpoint AfterTurn -> Completed ; empty -> Failed(empty_response, retryable)
  persist ToolCall items (durable BEFORE anything runs), guard repeated batch
  checkpoint BeforeTool
  run tool batch                         (§6) -> results appended in call order, checkpoint AfterTool each
end loop
```

* **Streaming is the default**; models without streaming use `complete`.
* **One row per item.** The assistant message is created once; text is coalesced into
  ephemeral `item.delta` batches (delivered live through the gateway's `EphemeralSink`, never
  appended to the event log: ADR 0015) by size (`flush.max_chars`) and age (`flush.max_interval`), never per
  token; the session's `PartialStreamPolicy` decides when a snapshot (`put_item` +
  `message.updated`) is persisted; completion persists the authoritative final text. A response
  with tool calls persists the finalized assistant message, **then** one `ToolCall` item per
  call, then runs the tools.
* **Call ids.** The model's own call id is not stored (the item payload has no field for it).
  The durable `ToolExecutionId` is used as the call id everywhere: in the history sent to the
  provider and in `ToolCallRequest.call_id`. It is 40 characters of `[a-z0-9_-]`.
* **Reasoning.** Raw model reasoning is never persisted (domain rule). Providers that require
  signed thinking blocks to be echoed back during tool use are a known gap (§10).

### 3.1 Steering (`turn.steer`)

Steering is user input for the turn that is **already running**. It is durable before it is
delivered, and delivery is only a wake-up hint:

1. `TurnService::steer` records a completed `UserMessage` item **attached to the active turn**
   plus `item.created`, in one batch (ordinal collisions with the runner's own items are retried).
   Every attached client sees it through its subscription like any other item.
2. It then sends `SteerMessage::Input` to the turn's bounded `SteerInbox` through
   supervisor -> worker host (`turn.steer` result: `delivered`). A full inbox or a missing runtime
   loses only the hint, never the input.
3. The loop (`agent/steer.rs`, `AgentRunner::run_with_inbox`) consumes input only at **safe
   boundaries**, never between persisting tool calls and their results:
   * the top of every iteration (before the first model call, after each **completed** tool
     batch): if the inbox announced input, the transcript is re-read and user messages of this
     turn that the loop has not seen are appended to its view;
   * the final text-only answer: the loop always re-reads once (this covers a dropped hint or a
     runner started after the input was recorded) and, if input arrived, makes **one more model
     call in the same turn** instead of completing. This is subject to the normal iteration and
     budget limits.

   The loop's view keeps the order in which the model saw items, so input recorded while the
   model was answering follows that answer. A transcript reloaded in ordinal order (restart) can
   place a steer item between a tool call and its result; the context view (`build_groups`)
   defers a user message of the same turn until the open response (assistant text, calls and all
   their results) is closed, so the provider never receives input inside a tool exchange.
4. **The turn ended before it consumed the input** (recorded after the loop's last re-read, e.g.
   while the final answer was still being persisted). Input is *consumed* when a completed
   assistant message or tool call of the same turn has a higher ordinal.
   `TurnService::follow_up_steers(turn_id)` then queues a **follow-up turn** whose input item is
   the last unconsumed steer item (idempotency key `steer-followup:<item id>`, bypassing the
   queue policy because the input was already accepted). Both `steer` (re-reads the turn after
   recording; a turn that is no longer executing triggers the check) and the control plane's
   turn-end reaction call it; whichever observes the other's write creates the turn, the key
   makes a double observation harmless. No follow-up is created when another turn is already
   executing or queued (it sees the input), for a cancelled or archived session, or when the
   turn did not complete: an **interrupted** turn sees the input when it is resumed (the resumed
   loop reloads the transcript); a **failed or cancelled** turn leaves it in the transcript,
   where the next turn sees it.
5. **No active turn**: `turn.steer` answers `session_conflict` ("no active turn to steer"); the
   input is not recorded, so nothing is silently dropped. Use `turn.start` (optionally queued).
6. **Daemon restart**: the item is already durable. A turn that was running is resumed by
   recovery and its loop reloads the transcript, so the input is seen; a turn that completed is
   covered by step 4.

Attribution: the item and its `item.created` event carry the command's correlation id; the
domain item and envelope have no author field, so the sending user or client is only recorded in
the request's trace (a known gap).

## 4. Provider attempts (PRD 04 §3.7, §7.4)

Every attempt is its own `ProviderInvocation`, created *before* the request is sent (status
`Sent`), so a crash leaves an identifiable in-flight attempt. A retry is a new record
(`attempt + 1`, `original_invocation_id`, `RetryInfo{reason, policy, backoff_ms,
previous_invocation_id}`); failed attempts are never overwritten.

| Event | When |
|---|---|
| `provider.invocation.started`, `provider.request.prepared`, `provider.request.sent` | attempt start |
| `provider.first_token` | first content delta (also sets `time_to_first_token_ms`) |
| `provider.invocation.completed` / `failed` / `cancelled` | terminal |
| `provider.retry.scheduled` | before the backoff sleep |

* **Retry.** `RunnerConfig.retry` (a `craft_observability::RetryPolicy`) governs retries of
  retryable errors (rate limit, 5xx, network, timeout, interrupted stream, garbled response).
  Backoff honours `retry_after`; the sleep is cancellable. If the provider is a `ProviderRouter`
  with its own retry policy, configure the runner with `RetryPolicy::none()` or retries multiply.
* **Usage.** Reported usage is stored as `reported`; if the provider reports none, an estimate is
  stored as `estimated` (`usage.is_estimate()`). Reported input tokens calibrate the token
  counter. Usage goes to `ProviderUsageSink` when configured; the turn's usage drives the budgets.
  `TurnEnd::Completed` carries no usage and the worker host finishes the turn with none; in the
  daemon the `UsageAccountingGateway` decorator fills it in from the turn's usage records.
* **Capture policy.** `Minimal`: no content references, the hook is never called. `Standard`:
  normalized request/response artifacts through `PayloadCapture`. `Diagnostic`: additionally
  `raw_request`/`raw_response` references. Without a hook no reference is ever recorded. Bodies
  are redacted before they reach the hook.
* **Observability.** Spans `agent.turn` > `agent.iteration` > `provider.call`, with session, turn,
  execution, runtime and invocation ids; metrics from the craft-observability catalog
  (`craft_provider_*`, `craft_tool_*`) when a `MetricsRegistry` is supplied. The correlation id and
  trace id of the turn are stamped on every event and passed to the provider (`CallContext`) and
  the tool host (`ToolInvocationContext`).

## 5. Resume matrix (PRD 01 §7.4)

`assignment.resume == true` rebuilds state from the transcript and the tool host, never from
memory (`agent/resume.rs`).

| Found after a crash / approval wait | Action |
|---|---|
| assistant item `Created`/`InProgress` | mark `Interrupted` (partial text kept); issue a **new** request (streaming responses are not resumable) |
| provider attempt not terminal | close as failed `provider.interrupted`; the next attempt is its retry (separate record, retry chain) |
| `ToolCall` item without `ToolResult` | `ToolHost::resume(id)`: stored outcome of a completed call is reused (never run twice); a running side-effecting call is `NeedsIntervention` (the turn stops, **never** re-executed); a pending approval is `AwaitingApproval` again; a call the host never saw is started (`begin` is idempotent per id) |
| last item is a completed assistant message and the last attempt did not end in `tool_calls` | the turn is finished |
| last attempt ended in `tool_calls` but no call item exists | the response was lost: new request |
| last item is a user message / tool result | continue with a model request |

Tool results are appended in call order. If call 0 waits for approval and call 1 finished, call
1's result is not appended until call 0 has one; on resume the host returns call 1's stored
outcome.

## 6. Tool batches, approvals, intervention

Calls of one response run concurrently (bounded by `max_parallel_tools`), each with a child
cancellation token. While the runner appends the results that are in order, it keeps driving
the calls still running: a call may be suspended inside a store transaction (the SQLite store
has one writer connection), and an append that waits for that writer while the call is not
polled would never finish. Dispositions:

| `ToolDisposition` | Loop |
|---|---|
| `Completed` / `Rejected` | result persisted (`is_error` from the outcome), next call |
| `AwaitingApproval` | the batch finishes the other calls, a checkpoint with pending `ApprovalWait` + `ToolExecution` work is written, the loop returns `TurnEnd::AwaitingApproval`. The worker host records `WaitingForApproval`. After the decision the supervisor re-runs the turn with `resume = true`: `ToolHost::resume` runs the tool once |
| `NeedsIntervention` | `TurnEnd::NeedsIntervention`; nothing is re-run |
| host `Err` | `Failed{tool_host_error, retryable}`: the call's state is unknown, never assumed |

A tool name that is not in this turn's offered set (profile allow-list, session allow/deny) is
**not sent to the host**: the model gets an error result `tool.not_available`.

Guards: `max_iterations`, token / cost / duration budgets (`SessionConfig.budgets` clamped by the
profile; session usage so far comes from `ProviderUsageSink::session_totals`), the same batch of
calls issued `max_identical_tool_call_batches` times in a row, and `max_tool_calls_per_response`.
All end in `Failed` with a stable, non-retryable code (`iteration_limit_exceeded`,
`budget_exceeded.{tokens,cost,duration}`, `repeated_tool_call`, `too_many_tool_calls`).
Without a `CostEstimator` the cost budget is not enforced.

## 7. Context engine (PRD 01 §11.5)

`ContextEngine::build(input, summarizer, now, cancel)` turns durable items into
`system + messages + tools` within the model's window. The input budget is
`min(window, session cap) − output reserve − 2 % margin − system prompt − tool definitions`.

1. **Groups.** Items fold into atomic groups: user message, assistant message, *exchange*
   (assistant message + its tool calls + their results) and summary. Every strategy works on
   groups, so a tool call is never separated from its result. A call without a result (its turn
   was interrupted) gets a synthetic error result. Non-completed assistant items (partial, failed,
   interrupted) and metadata items are never shown to the model. Tool results are only ever
   `ToolResult` content blocks, never system or developer text.
2. **Pruning.** Above `compaction_threshold` (80 %): old, large tool results become stable
   placeholders that keep the call/result pairing, the error flag and the artifact reference. The
   newest exchanges stay intact.
3. **Compaction** (`CompactionStrategy::Summarize`): the oldest span (never the first user message,
   never the newest groups, never an unresolved exchange) is summarized through the provider
   (chunked to fit) into a `CompactionRecord`. The record is a **new** transcript item (a completed
   `status_update` item whose message ends in a machine-readable marker) plus a
   `context.compacted` event naming the covered ordinal range. **The covered items are never
   deleted or mutated**; `build_groups` just hides them in the *model view* and places the summary
   at the start of the range. Later builds reuse the persisted summary. A new summary can cover
   an older one.
   Every record carries `trigger` (`automatic` here) and the estimated conversation tokens
   before and after (`tokens_before`, `tokens_after`), also published in `context.compacted`.
   **Manual compaction** (`session.compact`) arrives as a *compaction turn* whose input item is a
   `CompactionRequest` marker: `TurnRun::drive` detects it and calls
   `ContextEngine::compact_now` instead of the loop. It summarizes regardless of the threshold and
   of the session strategy, keeps only `manual_keep_recent_groups` (2) newest groups verbatim, passes
   the user's instructions to the summarizer as a `<summary_focus>` block (data, like the
   transcript), persists the record (`trigger: "manual"`) through the same path, and completes the
   turn. Nothing to summarize: a `context.compaction_skipped` event, turn completed. On resume a
   summary already written by the turn ends it (no second summary). No checkpoint is taken.
4. **Pinned facts.** Extracted deterministically from the covered items and carried into the
   summarization prompt **and** appended verbatim to the stored summary: tool failures, files
   changed, approvals denied, user constraints ("never", "must not", "only", ...), capped per
   category.
5. **Truncation** (`Truncate`, or fallback when summarization fails): drop the oldest unpinned
   groups (pinned: summaries and the first user message) until the budget fits.
   `CompactionStrategy::None` fails the turn with `context_overflow` instead of dropping context.
   If even the pinned minimum does not fit, `ContextError::DoesNotFit` becomes
   `Failed{context_overflow}`.
6. **Contributors.** `ContextContributor` / `SkillProvider` add snippets to the system prompt.
   They are sorted deterministically, size-capped per snippet and in total, and rendered in a block
   that says they are user-authored and cannot grant permissions (`docs/extensions/skills-hook.md`).
   `ProjectInstructions` reads `AGENTS.md`, `CLAUDE.md` and `.craft/instructions.md` through the
   `ConversationSource`.
   The daemon's `SkillProvider` serves Agent Skills (`craft-skills`): an always-on catalog plus
   the bodies of skills activated for the turn (`TurnAssignment::activated_skills`) or by the
   profile; activated skills' `allowed-tools` can only narrow `tool_specs` (fixed at turn start).
   See `docs/extensions/skills.md`.
   **Order of the block** (snippet kind, then priority, source, title): project instructions,
   skills, relevant files, then the **memory index** and **recalled memories** (WP12,
   `docs/architecture/memory.md` §12), then anything else. Memory snippets use their own
   34 KiB budget on top of the 48 KiB contribution cap, so instructions cannot crowd the index
   out. Contributors run for **every model request** of a turn (not once per turn or session):
   a memory saved by a tool call earlier in the same turn, by a child agent or by another client
   is in the next request. Time-relative text uses `ContributionContext::turn_started_at` (the
   index's age buckets), never the clock, so the requests of a turn and its retries are
   byte-identical while nothing changed. Every session of a project, delegated children, forks
   and teammates included, gets the same memory index and the same `memory` tool.

Token counting is a trait (`TokenCounter`): `chars / 4` by default, wrapped by
`CalibratedCounter` which learns the ratio from provider-reported input tokens.

## 8. Cancellation (PRD 01 §11.4)

The `CancellationToken` of `run` is propagated into: the provider call (`CallContext.cancel`; a
stream is dropped, which closes the connection), each tool call (`ToolInvocationContext.cancel`,
a child token), context summarization, and every backoff sleep.

On cancel: streamed text is flushed and the assistant item persisted as `Interrupted` (partial
content kept, not finalized), the attempt is recorded `Cancelled`, and `TurnEnd::Interrupted` is
returned. **Forced termination is bounded**: after the token fired, a provider call or tool
batch that has not returned within `cancel_grace` (default 5 s) is dropped. A tool batch that
exceeds `tool_batch_timeout` is cancelled and, if it does not stop, the turn ends
`NeedsIntervention` (the loop cannot know how far it got). The loop cannot distinguish
"interrupt" from "cancel" (one token), so it always reports `Interrupted`.

## 9. Fencing and failure isolation

Every write carries the fencing token. The first `PortError::Conflict` from the gateway latches
`fenced`: from then on **no call reaches the gateway** and the loop returns
`Failed{code: "fenced", retryable: false}`. A stale worker therefore goes quiet instead of racing
its successor. Other persistence errors end the turn `Failed{persistence_error}` (retryable only
for `Unavailable`). Panic isolation and process-level supervision belong to the worker host.

## 10. Security notes and limitations

* Model output and tool output are untrusted. Neither can change the offered tool list, the
  allow-list or any permission: those come from the profile, the session config and the tool
  host/broker. Arguments are validated by the tool host, not here. The repeated-call guard and the
  not-offered check are defence in depth.
* The `Redactor` is applied to assistant text, tool results fed back and persisted, tool call
  arguments persisted in the transcript (the host still receives the originals), captured
  payloads, summaries and error messages. Streaming redaction is per chunk (best effort) with the
  authoritative final text redacted as a whole.
* A call whose persisted arguments were redacted and whose record the host never saw cannot be
  re-run after a restart (`tool.arguments_unavailable`).
* Limitations: signed reasoning blocks are not replayed; `TurnEnd::Completed` carries no usage;
  `ProviderRouter`-internal attempts are not merged into the runner's attempt records (use one
  retry layer); a completed `ProviderInvocation` is recorded before the `ToolCall` items, which
  the resume matrix accounts for; the `context.compacted` event and the summary item use
  extension representations until the domain gains a first-class `ContextSummary` item kind and
  event type.
