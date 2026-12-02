# Background work: background shells, promoted calls and monitors

> Crates: `craft-daemon` (`background/`: owner, watchers, dispatcher, recovery),
> `craft-application` (`ports::BackgroundStore`, `services::NoticeDispatcher`),
> `craft-tools` (`BackgroundHost` seam, `PromotionRegistry`, `shell_run`,
> `monitor`, `process_output`, `process_stop`), `craft-execution`
> (`ProcessManager`, durable output log), `craft-storage` (migration 0010),
> `craft-server` (`monitor.*`, `tool.background`, `process.logs`).
> Related: ADR 0024, `tool-execution.md`, `daemon.md`, `orchestration.md`,
> `docs/tui/claude-code-parity.md` (WP5), `docs/tui/claude-code-hands-on-journal.md`
> (T-BG-*, T-MON-*).

Background work is a managed process that belongs to its **session**, not to the
turn or tool call that started it. Three ways to create it:

| Origin | How | Tool result |
|---|---|---|
| Background shell | `shell_run` with `run_in_background: true` | "Command running in the background with process id X" at once |
| Promoted call | `tool.background {session_id, tool_execution_id}` on a running foreground `shell_run` (the TUI's Ctrl+B) | the call returns "moved to the background ... process X" |
| Monitor | the `monitor` tool | "Monitor started · process X · timeout Ns" at once |

The process keeps running after the turn ends (Claude Code's observed behaviour,
T-BG-03/04, and Craft's rule that only an explicit stop, a shutdown or the
process itself ends a managed process). When something happens that the model
must know about, the session receives a **notice**, and an idle session is
**woken with a new turn** whose input quotes the notices.

## 1. Components

```mermaid
flowchart LR
    T[shell_run / monitor<br/>tool bodies] -- BackgroundHost --> BW[BackgroundWork<br/>craft-daemon]
    C[clients] -- monitor.*, tool.background,<br/>process.logs --> S[server handlers]
    S -- BackgroundControl / ProcessControl --> BW
    BW -- start / stop / wait / read_logs --> PM[ProcessManager<br/>execution plane]
    PM -- framed log --> L[(process-logs/&lt;id&gt;/seg-*.jsonl)]
    BW -- tasks, notices --> DB[(background_tasks<br/>background_notices)]
    BW -- process.backgrounded,<br/>monitor.* --> EV[(event log)]
    BW --> W[watchers: one per task]
    W -- notices --> DB
    D[dispatcher task] -- NoticeDispatcher --> DB
    D -- wake turn --> TS[turn + item + events<br/>UnitOfWork] --> SCH[TurnScheduler]
```

| Piece | Owner | Role |
|---|---|---|
| `ProcessManager` | execution plane | spawns, supervises, signals, terminates; keeps the in-memory ring and the durable output log |
| `BackgroundWork` | daemon composition | durable task records, events, limits, watchers, dispatcher, recovery, log retention |
| `BackgroundStore` | application port (SQLite, memory) | `background_tasks` and `background_notices` |
| `NoticeDispatcher` | application service | turns pending notices into exactly one wake turn per batch |
| `PromotionRegistry` | `craft-tools` (in-process) | delivers a promotion request to the one tool body waiting on that call |

## 2. Output storage: the durable per-process log (`process.logs`)

**Choice: a bounded on-disk ring file per process, written by the execution
plane.** Persisting chunks as events or rows was rejected: one chatty process
would flood the session's event log and the database (that is why
`process.output` is an ephemeral-stream type and is not persisted).

* Layout: `<data_dir>/process-logs/<process-id>/seg-<start offset>.jsonl`, each
  line one chunk `{"o": offset, "s": "stdout"|"stderr", "t": text}`. Directory
  `0700`, files `0600`. Text is redacted before it is written.
* Offsets count bytes of stored text over both streams (one offset space, the
  same as the in-memory `LogBuffer` and the `process.output` chunks), so a
  reader resumes with `next_offset` and application is idempotent.
* Bound: two segments of `max_log_bytes / 2`; when the current one is full the
  oldest is deleted. A read that starts before the oldest retained byte reports
  `missed_bytes` (new additive field of `process.logs`).
* Both streams are written by one writer in offset order (see
  `craft-execution::process::log_file`).
* Reads go through `ProcessManager::read_logs`, which reads the files when
  spilling is configured (also for processes the manager forgot and after a
  restart) and the memory ring otherwise.
* Retention: at startup the daemon deletes log directories older than
  `log_retention_hours` (default 72) that do not belong to a running task.

`process.logs {process_id, offset?, limit_bytes?, stream?}` is authorized like
`process.get` (observer on the owning session; another principal's process is
`not_found`), clamps `limit_bytes` to 256 KiB and returns `chunks`,
`next_offset`, `has_more`, `status` and `missed_bytes`. The model reads the
same log with `process_output`, which is restricted to the calling session.

## 3. Records

`background_tasks` (one row per background process, key = process id):
kind (`shell`/`monitor`), description, command (both redacted, bounded),
originating `tool_execution_id` (unique), `promoted`, status, exit code,
`wake`, monitor `timeout_ms` / `deadline_at` / `filter`, `events_delivered`,
timestamps and the end message. Status: `running` → `exited` | `failed` |
`stopped` | `expired` | `lost`, never back; updates are compare-and-set on the
status.

`background_notices` (the wake-up outbox): a deterministic id
(`exit:<process>`, `mon:<process>:<n>`, `monend:<process>`, `lost:<process>`),
session, process, kind, text, state `pending` → `claimed` (batch id) →
`delivered` (turn id) or `dropped`.

Migration `0010_background_work.sql` creates both. It is numbered 10, not 2,
because migrations 0002/0003 are in flight on other branches; sqlx applies any
unapplied version regardless of order (see `persistence.md`).

## 4. Events

| Event | When | Notes |
|---|---|---|
| `process.backgrounded` | a shell became background work | `promoted` tells `tool.background` from `run_in_background` |
| `process.started/exited/terminated/failed` | as for every managed process | persisted by the process event recorder |
| `monitor.started` | a monitor began | deadline, filter, `wake` |
| `monitor.output` | one delivered batch | durable, rate-limited, at most `monitor_max_lines_per_event` lines plus `truncated_lines` |
| `monitor.ended` | `expired`, `exited`, `failed`, `stopped` or `lost` | carries the end notice text |
| `turn.created` / `item.created` / `turn.queued` | a wake turn | the input item is the notice text |

All are durable and appended with idempotency keys
(`process:<id>:backgrounded`, `process:<id>:monitor_output:<n>`, ...), so a
retried write never duplicates them.

## 5. Wake semantics (Claude Code parity)

Claude Code starts a model turn for every Monitor event and every background
completion (`UserPromptSubmit` fires; T-MON-07, T-BG-01), and answers events
that arrive while the model is busy together in the next turn (T-MON-01).
Craft does the same, durably:

1. A watcher **settles** what happened together with its **notice** in one
   atomic store write (`BackgroundStore::settle_task`: the compare-and-set of
   the task's status or progress plus the notice insert, one SQLite
   transaction). A finished task therefore always has the notice that tells
   its session, even if the daemon dies right after; the notice id is
   deterministic, so settling twice is a no-op. Then it wakes the dispatcher.
2. The dispatcher (`NoticeDispatcher::dispatch`, one daemon task, polling every
   500 ms and on every new notice) handles one session at a time:
   * a batch left `claimed` by a crash is finished first;
   * a cancelled or archived session drops its notices;
   * a session with an executing or queued turn is **busy**: notices wait;
   * at most `max_wakes_per_minute` wake turns per session; more notices wait
     and are delivered together;
   * otherwise **every** pending notice is claimed as one batch, one turn is
     created (idempotency key `bg-wake:<batch>`) whose input is
     `<background-notices>…</background-notices>` (bounded to 64 KiB), the
     batch is marked delivered and the turn is handed to the scheduler.
3. Exactly once: claim pins the batch's members and the batch id determines the
   turn key, so a crash after the claim, after the turn commit, or a second
   dispatcher converge on the same single turn (tested in
   `craft-application/tests/services_background.rs`). The wake turn bypasses
   the queue policy (it is a system continuation) but is only created when the
   session is idle.

The input item is a `UserMessage` whose text starts with
`<background-notices>`; there is no dedicated system item kind yet. Clients
should render such input as a system notice (TUI follow-up).

Notice texts follow Claude Code's wording:

| Situation | Notice |
|---|---|
| shell exited | `Background command "<desc>" completed (exit code N) (process X).` + last `notice_tail_lines` lines + pointer to `process_output` |
| shell killed by a signal it did not request / failed to run | `... was killed by signal S` / `... failed to run` |
| monitor batch | `Monitor event: "<desc>" (process X)` + lines + `...(truncated N more lines; ...)` |
| monitor deadline | `[Monitor expired after Ns with K events delivered. Re-arm it if you still need the watch.]` |
| monitor exit 0 | `Monitor "<desc>" stream ended` |
| monitor exit ≠ 0 | `Monitor "<desc>" script failed (exit N)` |
| restart | `... did not finish before the daemon restarted. It is marked lost ...` |

An explicit stop (`process_stop`, `monitor.stop`, `process.stop`) records the
end (`stopped`) but does **not** wake the session: the caller already knows.
`process.stop` reaches the background bookkeeping through
`ManagedProcessControl::with_background`; a stop that fails leaves the task
as it was. A signal sent with `process.signal` is not a stop: a task killed
that way ends `failed` ("was killed by signal S") and wakes the session.
`wake: false` on a monitor (or `wake_on_exit = false` for shells) keeps the
durable events and suppresses the notices.

## 6. Monitors

* Permission: exactly the foreground shell permission (`ShellExecution` on the
  canonical command line, same risk classification): watching a command is
  running it.
* Deadline: `timeout_ms` (default `monitor_default_timeout_ms` = 5 min, clamped
  to `monitor_max_timeout_ms` = 30 min, minimum 1 s). At the deadline the process
  is stopped and the monitor ends `expired`.
* Batching: the watcher reads the log every 100 ms. A burst ends after
  `monitor_batch_window_ms` (200 ms) of quiet, or 4 windows (at least 2 s) after
  it began; one batch is one `monitor.output` event and one notice, capped at
  `monitor_max_lines_per_event` (200) lines, the rest counted in
  `truncated_lines` (Claude Code delivered a 300-line burst as one event of
  about 200 lines, T-MON-04). Lines longer than 2000 characters are cut in the
  notice (the log keeps them).
* Filter: an optional regular expression (≤ 512 characters, compiled size
  bounded); only matching stdout lines are delivered.
* **Stderr is never delivered** to the model (Claude Code, T-MON-05); it stays
  in the process log (`process.logs` with `stream: "stderr"`).
* Notice rate: at most `max_notices_per_minute` monitor batches per session
  in a rolling minute, counted whether or not they wake the session (so a
  `wake: false` monitor cannot flood the event log either). A batch over the
  limit is held and merged with the next one (lines beyond the cap are counted
  as truncated); the batch drained when the monitor ends is always delivered.
  The window is in memory: monitors never survive a restart (they are
  reported lost), so neither does their rate window.

## 7. Promotion (`tool.background`, Ctrl+B)

When the daemon has a background host and a process manager, a foreground
`shell_run` runs as a managed process; its body waits on four things: exit,
cancellation, its timeout, and a **promotion slot** registered for its
`ToolExecutionId` in the `PromotionRegistry`. `tool.background`:

1. authorizes `editor` on the session; the tool execution must belong to it
   (`not_found` otherwise);
2. if a task already exists for that call, answers it with
   `already_backgrounded: true` (idempotent);
3. refuses tools that cannot be backgrounded (`unsupported_capability`, detail
   `reason: not_backgroundable`) and calls that are not `running`
   (`session_conflict`);
4. sends the request to the slot. Only the waiting body holds it (fencing): it
   checks the limits, records the task (`process.backgrounded`, `promoted:
   true`), answers with the process id and returns
   "moved to the background ... process X" to the model. The process continues;
   its completion wakes the session like any background shell.

A call whose body is not waiting (finished, not yet started, another daemon)
has no slot and is refused with `session_conflict` (`reason: not_promotable`);
nothing changes. A body that cannot hand over (limit reached) answers with the
reason and keeps waiting in the foreground.

When the manager is at its live-process limit, `shell_run` falls back to the
direct executor path; such a call cannot be promoted.

## 8. Recovery and shutdown

The PRD rule applies: Craft does not promise to recover arbitrary OS processes.

* **Shutdown**: `BackgroundWork::shutdown` runs before the supervisor shuts the
  process manager down; watchers stop first, so a process terminated (or
  detached) by the shutdown is never reported as finished. Its task stays
  `running`.
* **Startup** (`BackgroundWork::recover`, before the supervisor's recovery):
  for every `running` task, in this order: its process record is moved to
  `lost` if still live (so the recovery pass does not treat it as in-flight
  work of a turn and does not mark the session as needing intervention), a
  durable event is appended (`monitor.ended` reason `lost`; `process.failed`
  with code `process.lost` for a shell; idempotency key
  `process:<id>:monitor_ended` / `process:<id>:failed`), and finally the task
  is settled `lost` together with its `lost:<id>` notice. Every step is
  idempotent and the settlement comes last, so a crash during recovery
  repeats the pass at the next start; store failures stop the daemon from
  starting. A lost task is never reported as completed. The output up to the
  restart stays readable.
* A monitor's `monitor.ended` event is appended **before** its settlement: if
  the daemon dies in between, the next start reports the task lost, and the
  `monitor.ended` key is already taken by the event that recorded the real
  end (the event log keeps the truth, the task record says `lost`).
* Notices and claimed batches are rows, so a crash between a notice and its
  wake turn delivers it after the restart; exactly once as in section 5.

## 9. Limits (`[execution.background]`)

| Key | Default | Enforced by |
|---|---|---|
| `max_tasks_per_session` | 8 | `BackgroundWork` (admission + atomic re-check before the record) |
| `max_tasks_global` | 32 | same; the process manager's live limit is this + 32 for foreground calls |
| `max_log_bytes` | 8 MiB | durable log ring |
| `log_retention_hours` | 72 | startup sweep |
| `max_notices_per_minute` | 30 | monitor watchers (every batch of the session, in memory) |
| `max_wakes_per_minute` | 6 | `NoticeDispatcher` |
| `notice_tail_lines` | 20 | exit notices |
| `monitor_max_lines_per_event` | 200 | monitor batching |
| `monitor_batch_window_ms` | 200 | monitor batching (Claude Code batches lines within 200 ms) |
| `monitor_default_timeout_ms` / `monitor_max_timeout_ms` | 300000 / 1800000 | `start_monitor` (Claude Code: 5 min default, 30 min cap) |
| `wake_on_exit` | true | shell exit notices |

A refused start is a model-visible tool error `background.limit_exceeded`
(`rate_limited` on the protocol).

## 10. Security

* Authorization: every protocol method checks the owning session; tool calls
  only see processes of their own session (`process.not_found` otherwise), so a
  session cannot read or stop another session's work by guessing ids.
* Commands, descriptions and output are redacted before they are stored,
  delivered or logged; notice texts are data inside `<background-notices>`.
* Monitor filters are size-bounded regular expressions (no backtracking engine).
* Resource exhaustion: task limits, log ring, notice and wake rates, bounded
  wake input, bounded lines.

## 11. Known limitations

* The wake input is a `UserMessage` item, not a dedicated system item kind.
* Background work is **in-process only**. The background tools
  (`run_in_background`, `monitor`, `process_output`, `process_stop`) and
  `tool.background` promotion are registered on the daemon's in-process tool
  runtime; a `craft-worker` process (`[execution.workers] mode = "process"`)
  builds its stack without a process manager or background host and does not
  offer them. Supporting worker processes needs background-host and promotion
  requests on the worker channel.
* The notice outbox is separate from the orchestration `SettlementReactor`
  (ADR 0024, "Alternatives considered"): watchers settle notices atomically
  with their task; the reactor follows committed events.
* Monitors and background shells are not re-armed after a restart (they are
  reported lost; T-MON-06 parity, honestly reported).
* `process.list` still lists only the session's current runtime's processes;
  `monitor.list` lists monitors; there is no combined `task.list` yet.
* Open investigation: two `run_in_background` calls of one model reply that
  both pass admission race; the loser stops its process and returns
  `background.limit_exceeded`. On a heavily loaded host its result commit
  was seen to wait for the single SQLite writer until `acquire_timeout`
  while the pool reported the writer idle (sqlx 0.9 pool). The turn then
  ends with "tool call did not complete" and recovers; the daemon stays
  consistent. Not yet root-caused (storage layer, not background work).
