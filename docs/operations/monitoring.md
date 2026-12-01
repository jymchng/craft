# Monitoring and logging

The `craft-observability` crate provides structured logging, secret redaction,
an in-process metrics registry, and the retry / circuit-breaker primitives used
to keep failing dependencies from degrading the platform.

## Structured logging

`init_tracing(&config.observability)` installs the global `tracing` subscriber
and returns a `TracingGuard`; keep the guard alive for the life of the process
(dropping it flushes file output). Installing twice returns
`TracingInitError::AlreadyInitialized` rather than panicking.

| Setting | Effect |
|---------|--------|
| `observability.log_level` | `tracing` env-filter directives (`info`, `warn,craft_runtime=debug`). |
| `CRAFT_LOG`, then `RUST_LOG` | Environment override of the filter; takes precedence over the config. |
| `observability.log_format` | `pretty`, `compact` (default) or `json` (one object per line). |
| `observability.log_to_file` | Adds a non-blocking rolling file (`craft.<date>.log` in `log_dir`). Under back-pressure, log lines are dropped rather than blocking the runtime. |
| `observability.log_rotation` | `daily`, `hourly` or `never`. |

Output goes to stderr and, optionally, the file. Both paths pass through the
redactor (see [Secrets and redaction](../architecture/security.md#secrets-and-redaction)).
ANSI colour is always off: escape sequences between a key and its value would
defeat key-based redaction.

File logging is behind the `file-appender` cargo feature (enabled by default).
Without it, requesting file logging is an error.

### Field conventions

Every record about a session, turn, runtime or worker carries these fields
(PRD 22.1). `timestamp`, `level`, `target` and `message` come from the
formatter; the rest are attached to spans so every event inside inherits them.

| Field | Meaning | Constant |
|-------|---------|----------|
| `component` | Emitting subsystem (`server`, `runtime`, `scheduler`, `provider`, `tool`, `storage`, ...) | `fields::COMPONENT` |
| `session_id` | Durable session identifier | `SESSION_ID` |
| `turn_id` | Turn identifier | `TURN_ID` |
| `runtime_id` | Runtime (lease holder) identifier | `RUNTIME_ID` |
| `worker_id` | Worker identifier | `WORKER_ID` |
| `correlation_id` | Ties a client command to everything it causes | `CORRELATION_ID` |
| `operation` | Operation name (`submit_turn`, `lease_renew`, ...) | `OPERATION` |

Build spans with `LogContext`:

```rust
use craft_observability::{craft_span, LogContext};

let ctx = LogContext::for_component("runtime")
    .session(session_id)
    .turn(turn_id)
    .correlation(correlation_id)
    .operation("submit_turn");
let span = craft_span!("submit_turn", ctx);   // or ctx.span() for the default name
let _guard = span.enter();                    // or `.instrument(span)` for async code
tracing::info!("turn accepted");
```

Unset fields are omitted from the output. Use `.instrument(span)` rather than
holding `enter()` guards across `.await` points.

With `log_format = "json"` a record looks like:

```json
{"timestamp":"2026-01-01T00:00:00.000000Z","level":"INFO","fields":{"message":"turn accepted"},"target":"craft_runtime","span":{"component":"runtime","session_id":"s-1","turn_id":"t-7","correlation_id":"c-9","operation":"submit_turn","name":"submit_turn"},"spans":[...]}
```

Guidelines:

* Log identifiers, never content. Do not log prompts, file contents or tool
  output at `info` or above.
* Use structured fields (`tracing::info!(tokens = n, "...")`) instead of
  interpolating values into messages.
* Never log credentials. Redaction is a safety net, not permission.

## Metrics

`MetricsRegistry` is an in-process registry of counters, gauges and histograms
with labels. It has no global instance: the daemon creates one
(`MetricsRegistry::with_catalog()`) and passes clones (cheap, shared storage) to
the components that need it. Handles (`Counter`, `Gauge`, `Histogram`) are
lock-free atomics; cache them on hot paths.

```rust
use craft_observability::{metric_catalog as m, MetricsRegistry};

let metrics = MetricsRegistry::with_catalog();
metrics.counter(&m::PROVIDER_REQUESTS_TOTAL, &["anthropic", "model-x"])?.inc();
let timer = metrics.histogram(&m::TOOL_EXECUTION_DURATION_SECONDS, &["shell"])?;
timer.observe_duration(elapsed);
let text = metrics.render_prometheus();   // serve at /metrics
```

`render_prometheus()` produces the Prometheus text exposition format (0.0.4),
sorted deterministically. Labelled metrics appear once a series exists;
unlabelled metrics render as zero from the start. There is no built-in HTTP
exporter: the server crate serves the text.

Safeguards: label sets per metric are capped at 10,000. Beyond that, updates are
accepted but not exported and `craft_metrics_series_overflow_total` counts the
dropped label sets. Do not use unbounded values (session ids, paths, error
messages) as label values.

### Catalog (PRD 22.2)

Counters end in `_total`; durations are in seconds; `latency` buckets are
0.005 s to 60 s, `long` buckets are 1 s to 1 h.

**Sessions**

| Metric | Type | Labels | Description |
|--------|------|--------|-------------|
| `craft_sessions_created_total` | counter | | Sessions created |
| `craft_sessions_active` | gauge | | Sessions currently active |
| `craft_sessions_background` | gauge | | Sessions running in the background |
| `craft_sessions_queued` | gauge | | Sessions queued for a worker |
| `craft_sessions_failed_total` | counter | | Sessions that failed |
| `craft_sessions_completed_total` | counter | | Sessions that completed |

**Runtime**

| Metric | Type | Labels | Description |
|--------|------|--------|-------------|
| `craft_workers_active` | gauge | | Workers currently active |
| `craft_worker_restarts_total` | counter | `reason` | Worker restarts |
| `craft_runtime_recoveries_total` | counter | `outcome` | Runtime recovery attempts |
| `craft_runtime_execution_duration_seconds` | histogram (long) | | Runtime execution duration |
| `craft_heartbeat_failures_total` | counter | | Missed or failed worker heartbeats |
| `craft_queue_latency_seconds` | histogram (latency) | | Time from queueing to start of execution |

**Providers**

| Metric | Type | Labels | Description |
|--------|------|--------|-------------|
| `craft_provider_requests_total` | counter | `provider`, `model` | Requests |
| `craft_provider_request_duration_seconds` | histogram (latency) | `provider`, `model` | Request latency |
| `craft_provider_tokens_total` | counter | `provider`, `model`, `direction` | Tokens (`direction` = `input` or `output`) |
| `craft_provider_failures_total` | counter | `provider`, `reason` | Request failures |
| `craft_provider_retries_total` | counter | `provider` | Retries |
| `craft_provider_estimated_cost_usd_total` | counter | `provider`, `model` | Estimated cost in USD |

**Tools**

| Metric | Type | Labels | Description |
|--------|------|--------|-------------|
| `craft_tool_invocations_total` | counter | `tool` | Invocations |
| `craft_tool_execution_duration_seconds` | histogram (latency) | `tool` | Execution duration |
| `craft_tool_failures_total` | counter | `tool` | Failures |
| `craft_permission_denials_total` | counter | `tool` | Permission denials |
| `craft_approval_latency_seconds` | histogram (long) | | Approval request to decision |

**Processes**

| Metric | Type | Labels | Description |
|--------|------|--------|-------------|
| `craft_processes_active` | gauge | | Execution processes running |
| `craft_process_failures_total` | counter | | Execution processes that failed |
| `craft_process_cpu_seconds_total` | counter | | CPU seconds consumed |
| `craft_process_memory_bytes` | gauge | | Resident memory of execution processes |

Custom metrics can be declared with a `MetricDef` (static name, help, kind,
label names, buckets) and `register`; conflicting redefinitions are rejected.

## Resilience primitives

### Retry

`RetryPolicy` (built from `[retry]` via `RetryPolicy::from_config`) and
`retry_async` implement explicit retries (PRD 24.2):

* Exponential backoff capped at `max_backoff_ms`, with `none`, `full` or `equal`
  jitter. Randomness (`JitterSource`) and time are injectable, so tests are
  deterministic (`FixedJitter`, `SplitMix64::from_seed`, tokio's paused clock).
* The caller classifies each error into a `RetryDecision`: `Stop`, `Retry`,
  `RetryAfter(duration)` (server hint, capped at the maximum backoff) or
  `RetrySafe`.
* The caller declares `Idempotency`. For `NonIdempotent` operations (shell
  commands, file writes) only `RetrySafe` is honoured: use it solely for
  failures known to occur before any side effect, such as connection refused.
* An optional shared `RetryBudget` (token bucket refilled by successes) stops
  retry storms during an outage.
* A `CancellationToken` interrupts both a running attempt and the backoff sleep.

Failures are returned as `RetryError::{NonRetryable, Exhausted, BudgetExhausted,
Cancelled}`, each carrying the attempt count and the last error.

### Circuit breaker

`CircuitBreaker` (PRD 24.3, built from `[circuit_breaker]`) is
closed / open / half-open:

* Closed: `failure_threshold` consecutive failures open the circuit.
* Open: calls are rejected with `CircuitOpen { retry_after }` for
  `open_duration_seconds`.
* Half-open: up to `half_open_max_calls` probes are allowed; `success_threshold`
  successes close it, any failure re-opens it and restarts the timer.

Use `breaker.call(is_failure, || async { ... })`, or `try_acquire()` for manual
control. A call that is cancelled (future dropped) is neutral: it neither counts
as success nor failure and releases its probe slot. Results from a previous
state epoch are ignored, so slow stragglers cannot close a re-opened circuit.

Compose them by calling the breaker inside the retry closure and classifying
`CircuitOpen` as `Stop` (or `RetryAfter(retry_after)`) so retries do not pile up
on an open circuit.
