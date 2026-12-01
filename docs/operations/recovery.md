# Recovery (operations)

How the daemon behaves when workers, the daemon or the host fail, what it records, and what an
operator has to do. Design: `docs/architecture/runtime-supervision.md`. Decisions: ADR 0004.

## 1. The guarantee, and its limits

* A session is a durable record. A runtime, a worker or a daemon process is replaceable machinery.
  Losing machinery never completes, fails or cancels a session by itself.
* Everything that happened is in the event log. After any recovery the history of the session is
  unchanged and only extended.
* A pending approval is a database row. It stays pending through restarts and is decided by
  whichever client gets to it first.
* An operation that may have changed the outside world and has no recorded outcome is **never
  repeated automatically**. The session stops in `interrupted` and waits for a human.
* Operating-system processes are not resurrected. After a daemon or host restart a process the
  previous daemon started is marked `lost`; recovery is re-planning from durable state.

## 2. Failure classes

| What failed | Detected by | What the daemon does |
|---|---|---|
| Worker stops heartbeating but is alive | monitor: runtime silent for more than `heartbeat_interval x missed_heartbeat_threshold` | `runtime.stalled`; a heartbeat un-stalls it. Nothing else changes |
| Worker dies or hangs | monitor: lease expired (`now >= expires_at`), or worker `offline` | Worker marked offline. `worker.lost`, `worker.lease.expired`, `runtime.recovering`; the old token is fenced; the session is resumed on another worker with a higher generation (`runtime.restarted`, `worker.recovered`, `execution.recovered`) |
| Worker lost its lease and noticed | the worker's own heartbeat is refused ("fenced") | The worker cancels the turn immediately and writes nothing more; the daemon recovers the runtime as above |
| A `craft-worker` process exits (crash, `kill -9`; `mode = "process"`) | the daemon's worker pool sees the child exit | Its slot is revoked, the worker marked offline, every turn it held goes through the same recovery at once (`worker.lost` with reason `persist_failed`); safe work resumes on a worker, a possibly side-effecting tool makes the session `interrupted`. The process is restarted after `restart_backoff_ms` ([workers](../deployment/workers.md)) |
| Turn runner panics | worker task supervision | That turn fails (`runtime.failed`, `turn.failed`, error code `runtime.panic`). Other sessions and the worker are unaffected |
| Retryable turn failure | runner reports `retryable` | Rescheduled up to `max_turn_attempts` (default 3), each attempt a new generation. Then `turn.failed` |
| Daemon crash or restart | startup pass | See section 3 |
| Graceful daemon shutdown | signal | Running turns are stopped, runtimes and sessions are marked `recovering`, leases handed back. The next start resumes them |
| Database unavailable | storage errors | Fail closed: no new leases are granted; the scheduler pushes back; queued turns stay `queued` in the database |

## 3. What happens at daemon start

`RuntimeSupervisor::recover_on_startup` runs before the daemon serves traffic for affected
sessions. It is idempotent: running it twice changes nothing the second time.

1. Runtimes that belonged to workers of the previous incarnation are fenced: `worker.lost`, the
   lease is released, the worker is recorded as `offline`.
2. Managed process records that were `running` are reconciled: marked `lost` (`failed` if they
   never got a pid). The daemon reports whether an orphan may still be running; it does **not**
   kill anything.
3. In-flight operations are classified (`classify_incomplete`):

   | In flight at the crash | Class | Result |
   |---|---|---|
   | Provider request | safely retryable | recorded, re-issued by the resumed runner |
   | Tool not yet started | reconstructable | runs after resume |
   | Tool `running`, read-only / deterministic | safely retryable | resumed, may run again |
   | Tool `running`, side effects possible or unknown | requires intervention | session `interrupted` (section 4) |
   | Tool `completed` | reconstructable | result reused; never executed again |
   | Process alive | cannot resume | marked `lost`; session `interrupted` |
   | Approval pending | reconstructable | stays pending; session stays `waiting_for_approval` |

4. Sessions that can resume get a new runtime generation on a worker with capacity and the
   assignment says `resume = true`. If no worker has capacity the session stays `recovering` and
   is retried whenever capacity appears.
5. Queued turns are offered to the scheduler again.

## 4. A session is `interrupted` with "needs intervention"

Evidence in the event log: `tool.execution.failed`/the tool record with code
`recovery.requires_intervention`, `turn.interrupted` (reason "recovery: needs intervention"),
`session.status.changed` to `interrupted`, and `runtime.failed` with the same code.

What to do:

1. Inspect the session (`session.inspect` / the diagnostics findings) and the failed tool call.
2. Check the workspace: did the operation take effect (a half-applied migration, a partial
   deploy, a commit)? The daemon cannot know.
3. Fix or revert by hand if needed, then resume the session (`session.resume` re-queues the
   interrupted turn) or start a new turn that describes the state. The runner starts from the
   durable history, including the failed record, so it does not repeat the operation blindly.

## 5. Approvals across restarts

* Pending approvals stay pending. They expire only at their own deadline, and an expired approval
  is a denial, never an approval.
* Any authorized client can decide, including one that attached after the restart. The turn
  resumes on a fresh runtime without the client that started it.
* A decision taken while the daemon was down is applied by the next start (the follow-up event
  and the session transition are reconciled), and the turn then resumes exactly once.

## 6. Configuration (`[server.background]`, `[shutdown]`)

| Key | Default | Effect |
|---|---|---|
| `heartbeat_interval_seconds` | 10 | Worker heartbeat period and monitor period |
| `missed_heartbeat_threshold` | 3 | Intervals of silence before a runtime is `stalled` and a worker `unhealthy` (twice that: `offline`) |
| `lease_ttl_seconds` | 45 | Lease lifetime from the last renewal; must exceed the heartbeat interval. Expiry triggers recovery |
| `worker_shutdown_timeout_seconds` | 30 | How long a worker may take to stop its turns at shutdown |
| `shutdown.deadline_seconds` | 60 | Hard upper bound for the whole shutdown |
| `shutdown.process_policy` | `terminate` | What to do with managed processes still running |

Supervisor limits not (yet) in the file: `max_concurrent_runtimes` (64), `max_queued` (1024),
`max_turn_attempts` (3), `retry_delay` (0). Queue and capacity limits push back (`unavailable`)
instead of growing.

Lease expiry is evaluated with the daemon's clock, never a worker's. A worker that cannot renew
for `lease_ttl_seconds` stops its own turn (self-fencing) even before it is told.

## 7. Metrics and logs

| Metric | Meaning |
|---|---|
| `craft_workers_active` | registered, schedulable workers |
| `craft_sessions_active`, `craft_sessions_queued` | runtimes handed to workers, turns waiting |
| `craft_worker_restarts_total{reason}` | runtimes recovered, by reason (`lease_expired`, `worker_offline`, `lease_lost`, `panic`, ...) |
| `craft_runtime_recoveries_total{outcome}` | `resumed`, `retry`, `requires_intervention`, `parked`, `marked_for_recovery` |
| `craft_heartbeat_failures_total` | missed intervals and stalls |
| `craft_queue_latency_seconds` | time from queued to started |
| `craft_runtime_execution_duration_seconds` | time a runtime held a worker |

Log fields on supervisor and worker spans: `session_id`, `runtime_id`, `worker_id`, `turn_id`,
`generation`. Heartbeats are never events in the log.

## 8. Troubleshooting

| Symptom | Likely cause | Check |
|---|---|---|
| Sessions stay `recovering` | no worker has free capacity, or all are `offline` | `craft_workers_active`, worker status, `max_concurrent_runtimes` |
| Turn stays `queued` | queue full (`unavailable`), no ready worker, or another turn of the session is executing | `craft_sessions_queued`, session `active_turn` |
| Frequent `runtime.stalled` then recovery | heartbeat interval or lease TTL too tight for the host load | raise `lease_ttl_seconds`; keep it well above the interval |
| `worker.lost` right after restart | expected: workers of the previous daemon are fenced at start | none |
| A worker's writes fail with a fenced error | its generation was replaced or its lease expired | expected; the worker stops the turn |
