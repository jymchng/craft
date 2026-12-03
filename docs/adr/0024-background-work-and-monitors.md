# ADR 0024: Background work, monitors and wake-up turns

* Status: accepted
* Date: 2026-12-02
* Context: WP5 of `docs/tui/claude-code-parity.md`; PRD 01 §7.6 (managed
  processes), §34.8 (durability); ADR 0004 (execution supervision), ADR 0011
  (unit of work), ADR 0015 (ephemeral stream delivery).
* Numbering: written as 0022; renumbered to 0024 at integration wave 2
  because 0022 (daemon-wide feed ordering) and 0023 (messaging) were taken.

## Context

Claude Code lets the model start commands in the background
(`run_in_background`), move a running command to the background (Ctrl+B) and
watch a command's output (Monitor). Every completion and every monitor event
starts a new model turn; events that arrive while the model is busy are
answered together; stderr is not delivered; a 300-line burst arrives as one
event of about 200 lines; deadlines produce an expiry notice; nothing survives
a restart (`docs/tui/claude-code-hands-on-journal.md`, T-BG-*, T-MON-*).

Craft's daemon already owns managed processes (`ProcessManager`), but a tool
call's output was the only way the model heard about them, a process's output
lived only in a 256 KiB memory ring, and `process.logs` was not implemented.

## Decision

1. **Background work belongs to the session.** A durable
   `background_tasks` record (keyed by the process id) marks a managed process
   as background work; the process outlives the turn. The control plane
   (`craft-daemon::background::BackgroundWork`) owns the records, the watchers
   and the wake-ups; the execution plane keeps owning the process.
2. **Output is a bounded on-disk ring per process**, written by the execution
   plane (framed JSON lines with offsets and stream, two segments of
   `max_log_bytes / 2`), read by offset for `process.logs` and the
   `process_output` tool, retained `log_retention_hours`. Output is never
   persisted as events or rows.
3. **Notices are an outbox; wake-up turns are its reactor.** Watchers settle a
   task's end (or a monitor batch's progress) and its notice in **one atomic
   store write** (`BackgroundStore::settle_task`), so a finished task always
   has the notice that tells its session; notices have deterministic ids. A dispatcher claims every pending notice of
   an *idle* session as one batch and creates one turn whose input quotes them,
   with the idempotency key `bg-wake:<batch>`. Claim, turn and delivery are
   separate writes made convergent by the batch id: a crash or a concurrent
   dispatcher never produces a second turn and never loses a notice. Busy
   sessions wait (events during a turn are answered together, as in Claude
   Code); a per-session wake rate bounds model cost.
4. **Monitor semantics follow Claude Code where observed**: stdout only, bursts
   batched with a per-event line cap and a truncation note, deadline with the
   same expiry wording, `script failed (exit N)`, `stream ended`. A monitor is a
   background task of kind `monitor` with durable `monitor.started`,
   `monitor.output` (a batch) and `monitor.ended` events. Its permission is the
   foreground shell permission.
5. **Promotion is fenced by the waiting body.** A foreground `shell_run` runs as
   a managed process and registers a slot for its tool execution id;
   `tool.background` can only reach that slot. The body records the task and
   returns "moved to the background". Idempotent through the task's unique
   `tool_execution_id`; other tools are refused.
6. **Recovery is honest.** At startup every task left `running` is marked
   `lost` (durable event + notice + process record), before the supervisor's
   recovery so that its processes are not taken for in-flight work of a turn.
   Nothing is re-adopted and nothing is reported as completed. Watchers stop
   before the process manager at shutdown so a shutdown is never reported as
   a task's end.
7. **Limits are configuration** (`[execution.background]`): tasks per session
   and global, log size and retention, notice and wake rates, monitor caps and
   deadlines. The notice rate counts every monitor batch of a session (also
   those that do not wake it) in an in-memory rolling minute: monitors never
   outlive the daemon, so neither does their window.
8. **Migration 0010** creates the two tables; the number leaves room for
   0002/0003 landing from other branches.

## Consequences

* The model can run long commands without blocking its turn and is told when
  they end, also after a daemon restart (as "lost"), which Claude Code cannot
  do (T-MON-06).
* Every client gets the same semantics through the protocol (`monitor.list`,
  `monitor.stop`, `tool.background`, `process.logs`, the events); the TUI's
  `/tasks`, Ctrl+B and footer pill are presentation only.
* Wake turns are `UserMessage` items wrapped in `<background-notices>`; a
  dedicated system item kind would be cleaner and is a follow-up.
* Promotion is in-process, and so is background work as a whole: the
  background tools are registered on the daemon's in-process tool runtime
  only. A `craft-worker` process builds its stack without a process manager,
  so `run_in_background`, `monitor` and `tool.background` are not offered with
  `[execution.workers] mode = "process"`; that needs a promotion and
  background-host request on the worker channel (follow-up).
* Foreground shell calls now run through the process manager when background
  work is configured; the direct executor path remains the fallback (and the
  path when no manager is configured).

## Alternatives considered

* **Persist output chunks as events or rows**: rejected (flooding, ADR 0015).
* **Wake the session from the outbox relay's sink** (like the orchestration
  `SettlementReactor`): the notice table is a narrower, dedicated outbox that
  does not depend on relay sink composition and carries batch membership,
  which event replay alone cannot. Re-checked at integration wave 2, when the
  reactor became available on the same base: the two stay separate. Notices
  are produced by daemon-local watchers (not by committed events) and are
  settled atomically with the task row, so routing them through the reactor
  would add an event per notice without changing the guarantee. Exactly-once
  wake-ups come from the claim and the `bg-wake:<batch>` idempotency key;
  the reactor's follow-ups (child settlement, late steers) are keyed by their
  own idempotency keys, so a steering follow-up turn and a wake turn for the
  same session never merge or duplicate: the dispatcher waits while the
  session is busy.
* **Inject notices as steering input into a running turn**: rejected; it would
  change a turn the model is in the middle of, and Claude Code answers in the
  next turn.
* **Kill background processes when the turn ends**: rejected; neither Claude
  Code (T-BG-03/04) nor Craft's process model does that.
