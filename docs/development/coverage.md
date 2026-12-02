# Test coverage

Line coverage is measured with [`cargo-tarpaulin`](https://github.com/xd009642/tarpaulin)
(0.35.4) using its LLVM engine (`-Cinstrument-coverage`). The configuration lives in
[`tarpaulin.toml`](../../tarpaulin.toml) at the repository root; the per-crate summary and the
floor check are done by [`scripts/coverage-check.py`](../../scripts/coverage-check.py) with the
floors in [`scripts/coverage-floors.toml`](../../scripts/coverage-floors.toml).

Coverage is a map of what the tests do not reach, not a quality score. A covered line was
executed by some test; it was not necessarily *checked*. The floors below exist to catch
regressions (a module whose tests were deleted or stopped running), not to be chased.

## Running it

Install once (the version matters only for reproducibility):

```bash
cargo install cargo-tarpaulin --version 0.35.4 --locked
```

All commands run from the repository root; tarpaulin picks up `tarpaulin.toml` automatically.
Set `CARGO_INCREMENTAL=0`: incremental artefacts of instrumented builds are large (7 GB for the
workspace on the measurement machine) and buy little, because coverage builds are not edited and
rebuilt in a loop.

```bash
export CARGO_INCREMENTAL=0

# One crate, counting only that crate's own tests (unit + integration):
cargo tarpaulin -p craft-domain \
  --include-files 'crates/craft-domain/*' \
  --output-dir target/coverage/craft-domain

# Every workspace member in one run (what CI does):
cargo tarpaulin --workspace

# Per-crate table and least-covered files from a report:
python3 scripts/coverage-check.py summary
python3 scripts/coverage-check.py worst --crate craft-storage --limit 10
python3 scripts/coverage-check.py --report target/coverage/craft-domain/tarpaulin-report.json summary

# Compare with the floors (exit code 1 if a measured crate is below its floor):
python3 scripts/coverage-check.py check
```

Notes on the per-crate command:

* `--include-files 'crates/<crate>/*'` keeps the headline percentage tarpaulin prints about the
  crate. Without it, tarpaulin also lists (unexecuted) source files of other workspace crates it
  analysed, and the printed total is meaningless. `coverage-check.py` groups by crate, so its
  numbers are right either way.
* `--output-dir target/coverage/<crate>` keeps one report per crate instead of overwriting
  `target/coverage/`.
* A per-crate number credits **only that crate's tests**. Code that is exercised by another
  crate's tests (for example `craft-domain` entities driven by `craft-application` service tests,
  or `craft-daemon` composition driven by the end-to-end suites) counts as uncovered in the
  per-crate run and as covered in the workspace run. The per-crate number is the stricter one and
  the one the floors use.

What the configuration does (see the comments in `tarpaulin.toml`):

| Setting | Value | Why |
|---|---|---|
| `engine` | `Llvm` | Source-based coverage on stable Rust; no ptrace, follows workspace binaries that tests spawn (profraw files), much faster than ptrace on a loaded machine. ptrace was not needed. |
| `all-features` | `true` | Same feature set as `cargo test --workspace --all-features`. |
| `target-dir` | `target/tarpaulin` | Instrumented builds use different `RUSTFLAGS`; a separate directory keeps them from invalidating `target/debug`. |
| `skip-clean` | `true` | Incremental re-runs; the first run of a crate compiles its dependency tree once. |
| `no-dead-code` | `true` | Skips `-Clink-dead-code`. LLVM coverage maps still record never-called functions (they count as uncovered), and linking is much faster. |
| `timeout` | `900s` | Per test binary, without output. Generous for shared, heavily loaded machines; tests keep their own shorter timeouts. |
| `out` / `output-dir` | Html, Lcov, Json into `target/coverage/` | HTML to browse, `lcov.info` for editors and CI services, JSON for `coverage-check.py`. |
| `exclude-files` | see [Exclusions](#exclusions) | Test support is not product code. |
| `args` | `[]` | No test is skipped under coverage (see [Skipped under coverage](#skipped-under-coverage)). |

Live tests stay `#[ignore]` and are not run (`ignored` is not set); they also need their
`CRAFT_LIVE_*` endpoint variables (see [`live-testing.md`](live-testing.md)).

### Reading the outputs

* `target/coverage/<crate>/tarpaulin-report.html`: open in a browser. Files are listed with
  covered/coverable lines; uncovered lines are highlighted in the source view.
* `target/coverage/<crate>/lcov.info`: load into an editor coverage gutter (for example the
  "Coverage Gutters" VS Code extension) or a coverage service.
* `target/coverage/<crate>/tarpaulin-report.json`: per-file line traces. `coverage-check.py`
  reads it; `traces[].stats.Line` is the hit count of a line.

A line is "coverable" when LLVM emitted a counter region for it. Declarations, `use` lines,
attributes and `#[cfg(test)]` code are not coverable. Derived impls are generally not reported;
hand-written `Debug`/`Display` impls are, which is why small value-type modules often show
glue lines as uncovered.

## Current numbers

Per-crate runs (each crate's own tests only), measured 2026-12-02. "Before" is the source of
`main` at `bdfbddf`; "after" adds the tests of this pass (branch commit `c83d026`; production code
unchanged). Only the four crates that received tests have two columns.

| Crate | Lines covered / total | % | Before | Date | Commit |
|---|---|---|---|---|---|
| craft-domain | 2431 / 2514 | 96.70 | 2312 / 2514 (91.96) | 2026-12-02 | c83d026 |
| craft-protocol | 1288 / 1400 | 92.00 | 1166 / 1400 (83.29) | 2026-12-02 | c83d026 |
| craft-application | 3608 / 4004 | 90.11 | 3542 / 4004 (88.46) | 2026-12-02 | c83d026 |
| craft-storage | 2306 / 2555 | 90.25 | 2204 / 2555 (86.26) | 2026-12-02 | c83d026 |
| craft-config | 1092 / 1338 | 81.61 | | 2026-12-02 | bdfbddf |
| craft-observability | 798 / 880 | 90.68 | | 2026-12-02 | bdfbddf |
| craft-tools | 1610 / 1828 | 88.07 | | 2026-12-02 | bdfbddf |
| craft-provider | 2494 / 2788 | 89.45 | | 2026-12-02 | bdfbddf |
| craft-mcp | 1531 / 1786 | 85.72 | | 2026-12-02 | bdfbddf |
| craft-client | 1562 / 1943 | 80.39 | | 2026-12-02 | bdfbddf |
| craft-runtime | 3874 / 4498 | 86.13 | | 2026-12-02 | bdfbddf |
| craft-server | 5307 / 6436 | 82.46 | | 2026-12-02 | bdfbddf |
| craft-tui | 8121 / 9516 | 85.34 | | 2026-12-02 | bdfbddf |
| craft-daemon | 1339 / 1574 | 85.07 | | 2026-12-02 | bdfbddf |
| **Sum of the per-crate runs** | **37361 / 43060** | **86.76** | 36952 / 43060 (85.82) | | |

The sum is not a workspace run: a single `cargo tarpaulin --workspace` also credits cross-crate
tests and would report a higher number. It was not run on the measurement machine (see
[Cost](#cost-on-a-loaded-machine)); CI runs it.

Not measured in this pass: `craft-artifacts`, `craft-cli`, `craft-execution`, `craft-git`,
`craft-permissions` (they have no floor yet; `coverage-check.py` reports them as `info`).
`craft-provider-testing` is excluded entirely (test support).

Every test passed under instrumentation in every run; no test had to be skipped.

### Tests added in this pass

| Crate | File | Covers |
|---|---|---|
| craft-domain | `tests/value_types.rs` | Prefixed ids, names, idempotency keys, W3C trace ids, redaction targets: conversions and every rejection path |
| craft-domain | `tests/item_runtime_lifecycle.rs` | Redaction of every item kind (no content survives serialization, identifiers kept); payload kind and serde tag; runtime recovery edges and fencing |
| craft-protocol | `tests/item_payloads.rs` | Typed item payload decode/encode for every kind, malformed payloads, unknown kinds kept verbatim |
| craft-protocol | `tests/server_messages.rs` | Server requests and notifications: methods, capability gating, parse errors and JSON-RPC codes |
| craft-protocol | `tests/method_specs.rs` | `MethodSpec` consistency for every method, typed request/response envelopes |
| craft-protocol | `tests/auth_secrets.rs` | Secrets serialize transparently but never appear in `Debug`/`Display` |
| craft-application | `tests/service_errors.rs` | Error-kind wire names, retry semantics, mapping of every `PortError`/`DomainError` variant, race flag |
| craft-application | `tests/redacting_telemetry.rs` | Sensitive keys and secret-shaped values are scrubbed before telemetry export |
| craft-application | `tests/services_projects.rs` | Project listing scope, every patch field, invalid updates persist nothing, workspaces hidden from strangers |
| craft-storage | `src/error.rs` (unit) | SQLite error classes from a real database, mapped without leaking SQL, names or values |
| craft-storage | `src/config.rs`, `src/codec.rs` (unit) | Config validation; id, timestamp, document and column codecs |
| craft-storage | `tests/artifacts.rs` | Artifact metadata put/get/list/pagination; artifact redaction withdraws name, hash and storage key |
| craft-storage | `tests/uow_ops.rs` | A stale runtime generation fails a whole unit of work (item rolled back); current generation passes |

## Least-covered modules

The ten least-covered files with at least 10 coverable lines, per crate, from the per-crate runs.
Classification:

* **logic**: untested decision logic (the cheapest and most valuable gaps to close);
* **error**: error/edge paths (failure mapping, limits, rejected input);
* **glue**: builders, accessors, hand-written `Debug`/`Display`, wiring;
* **e2e**: exercised only by end-to-end or live suites in other crates (covered in a workspace
  run, uncovered per crate).

### craft-domain (92.0% before this pass, 96.7% after)

| File | Before | % | After | % | Class | Notes |
|---|---|---|---|---|---|---|
| `idempotency.rs` | 17/25 | 68.0 | 25/25 | 100.0 | glue | `Display`/`Debug`/`FromStr`, serde validation; now covered by `tests/value_types.rs` |
| `entities/item.rs` | 127/182 | 69.8 | 182/182 | 100.0 | logic | Redaction scrub of 16 of 17 payload kinds was untested (the existing test only checked user messages); now `tests/item_runtime_lifecycle.rs` redacts every kind and asserts no content survives serialization |
| `trace.rs` | 42/57 | 73.7 | 57/57 | 100.0 | error | All-zero ids, upper-case hex, serde |
| `names.rs` | 31/41 | 75.6 | 41/41 | 100.0 | glue | Conversions; alphabet and length limits |
| `entities/redaction.rs` | 27/35 | 77.1 | 35/35 | 100.0 | glue | Target kind names and id strings |
| `ids.rs` | 30/38 | 78.9 | 36/38 | 94.7 | error | Wrong prefix, non-canonical UUID spelling |
| `entities/runtime.rs` | 87/105 | 82.9 | 104/105 | 99.0 | logic | Recovery edges: unrecoverable straight from `Running`, externally scheduled recovery, inconsistent persisted records, generation overflow, `mark_failed` |
| `errors.rs` | 10/12 | 83.3 | 10/12 | 83.3 | glue | Category names of two error classes |
| `entities/snapshot.rs` | 34/38 | 89.5 | 34/38 | 89.5 | error | Rejection of non-active delegations/processes in a snapshot |
| `entities/permission.rs` | 44/49 | 89.8 | 44/49 | 89.8 | logic | Scope specificity for project/workspace/tool/command scopes and workspace-scoped policy matching (follow-up) |

### craft-protocol (83.3% before, 92.0% after)

| File | Before | % | After | % | Class | Notes |
|---|---|---|---|---|---|---|
| `dto/item.rs` | 41/101 | 40.6 | 101/101 | 100.0 | logic | `ItemPayload::decode/encode/kind` for every kind, unknown-kind passthrough (`tests/item_payloads.rs`) |
| `events/server.rs` | 34/65 | 52.3 | 62/65 | 95.4 | logic | Server requests/notifications: parse, capability gating, JSON-RPC error codes (`tests/server_messages.rs`) |
| `methods/auth.rs` | 7/13 | 53.8 | 13/13 | 100.0 | glue | Redacting `Debug`/`Display` of `Secret` and `Credentials` (`tests/auth_secrets.rs`) |
| `methods/mod.rs` | 61/89 | 68.5 | 86/89 | 96.6 | glue | `MethodSpec` names, idempotency classes, typed envelope helpers (`tests/method_specs.rs`) |
| `ids.rs` | 48/61 | 78.7 | 49/61 | 80.3 | error | Empty/invalid-character ids, `into_string`/`Display` |
| `dto/governance.rs` | 34/43 | 79.1 | 34/43 | 79.1 | glue | Serde defaults, `CapturePolicy::standard` |
| `events/mod.rs` | 8/10 | 80.0 | 8/10 | 80.0 | glue | Serde default |
| `dto/artifact_ref.rs` | 9/11 | 81.8 | 9/11 | 81.8 | glue | Serde default |
| `jsonrpc.rs` | 172/204 | 84.3 | 174/204 | 85.3 | error | Rare envelope shapes, `Display` of ids |
| `events/subscribe.rs` | 44/50 | 88.0 | 44/50 | 88.0 | logic | `SubscribeFilter::matches` with a turn restriction (follow-up; the server applies it) |

### craft-application (88.5% before, 90.1% after; test doubles excluded)

| File | Before | % | After | % | Class | Notes |
|---|---|---|---|---|---|---|
| `ports/transcript.rs` | 0/10 | 0.0 | 0/10 | 0.0 | glue | Small filter/anchor helpers |
| `ports/tool_host.rs` | 9/20 | 45.0 | 9/20 | 45.0 | glue | `ToolCallRequest::new`, redacting `Debug` of the invocation context |
| `ports/session.rs` | 27/45 | 60.0 | 27/45 | 60.0 | glue | Provided `archive`/`unarchive` trait methods. The session contract suite calls them for both backends, yet tarpaulin reports the default bodies unexecuted; this looks like an attribution artefact of generic `async_trait` default methods. Check before writing tests for it |
| `ports/telemetry.rs` | 28/44 | 63.6 | 43/44 | 97.7 | logic | `RedactingTelemetrySink` (secret scrubbing of labels and attributes before export) was untested; now `tests/redacting_telemetry.rs` |
| `ports/artifact.rs` | 13/19 | 68.4 | 13/19 | 68.4 | glue | `ContentHash` accessors, provided `exists` |
| `services/facade.rs` | 14/18 | 77.8 | 14/18 | 77.8 | glue / e2e | Starting the relay and approval sweeper (done by the daemon) |
| `ports/event_store.rs` | 25/32 | 78.1 | 25/32 | 78.1 | glue | Provided trait methods (same attribution caveat as above) |
| `services/error.rs` | 108/136 | 79.4 | 133/136 | 97.8 | error | Wire names of every error kind, retry semantics, mapping of every `PortError`/`DomainError` variant (`tests/service_errors.rs`) |
| `services/recovery.rs` | 195/233 | 83.7 | 195/233 | 83.7 | logic | Restart recovery of **running executions**, live processes and incomplete provider invocations of a lost runtime; process marking (`mark_process`). Worth a focused test in `services_recovery_flow.rs` |
| `services/project.rs` | 170/201 | 84.6 | 196/201 | 97.5 | logic | Project listing, every patch field, workspace visibility (`tests/services_projects.rs`); the compensating directory removal when the workspace record cannot be stored is still uncovered (error path) |

### craft-storage (86.3% before, 90.3% after)

| File | Before | % | After | % | Class | Notes |
|---|---|---|---|---|---|---|
| `error.rs` | 17/36 | 47.2 | 35/36 | 97.2 | error | SQLite error-class mapping (unique, FK, not-null, check, append-only trigger, read-only, opaque codes) against a real in-memory database, and the guarantee that no SQL, table name or value leaks into the message (unit tests in `src/error.rs`) |
| `uow.rs` | 23/43 | 53.5 | 31/43 | 72.1 | logic | Generation-fenced runtime writes inside a unit of work now covered (`tests/uow_ops.rs`); tool-execution, execution, provider-invocation and approval ops of a batch still are not |
| `recovery.rs` | 99/152 | 65.1 | 130/152 | 85.5 | logic | Artifact redaction scrub now covered (`tests/artifacts.rs`); tool-I/O and raw-provider-payload scrubs and duplicate redaction ids are not |
| `approvals.rs` | 79/100 | 79.0 | 79/100 | 79.0 | logic | `put_approval` with an expected status (compare-and-set used by batches) |
| `codec.rs` | 60/75 | 80.0 | 68/75 | 90.7 | error | Out-of-range timestamps, document size bound, undecodable documents (unit tests in `src/codec.rs`) |
| `config.rs` | 27/33 | 81.8 | 33/33 | 100.0 | error | Rejection of unusable limits (unit tests in `src/config.rs`) |
| `execution.rs` | 77/90 | 85.6 | 77/90 | 85.6 | error | Parent execution of another session; terminal tool executions refusing a status change |
| `store.rs` | 241/278 | 86.7 | 241/278 | 86.7 | error | Open failures (`open_err`), `Debug` |
| `misc.rs` | 161/184 | 87.5 | 182/184 | 98.9 | logic | Artifact metadata put/get/list was entirely untested (`tests/artifacts.rs`) |
| `turns.rs` | 210/240 | 87.5 | 210/240 | 87.5 | error | Turn preconditions (`MustNotExist` on an existing turn, revision mismatch), turn of an unknown session |

### craft-config (81.6%)

| File | Lines | % | Class | What is uncovered |
|---|---|---|---|---|
| `diagnostic.rs` | 14/24 | 58.3 | glue | `Display` of severities and diagnostics |
| `validate.rs` | 335/469 | 71.4 | error | Diagnostics for malformed values: empty keyring/file credential refs, non-http(s) URLs, **plain-http-to-non-loopback warning**, empty redaction patterns, duplicate/empty provider names |
| `paths.rs` | 135/161 | 83.9 | glue | Platform detection from the real environment (macOS/Windows branches) |
| `merge.rs` | 64/75 | 85.3 | glue | Provenance queries (`origin_below`, `iter`) |
| `schema.rs` | 166/192 | 86.5 | error | Schema rejection paths |
| `model.rs` | 47/53 | 88.7 | glue | Defaults/accessors |
| `migrate.rs` | 85/94 | 90.4 | error | Unsupported-version and malformed-input paths |
| `loader.rs` | 246/270 | 91.1 | error | I/O and parse failures of config files |

Cheap follow-up: table-driven tests of `validate.rs` (one invalid config per diagnostic), in
particular the URL checks, which are security-relevant.

### craft-observability (90.7%)

| File | Lines | % | Class | What is uncovered |
|---|---|---|---|---|
| `logging.rs` | 77/92 | 83.7 | glue | Global subscriber installation (`init_tracing`), file-appender wiring |
| `resilience.rs` | 221/262 | 84.4 | error | Retry budget exhaustion and circuit-breaker edge transitions, `Debug` impls |
| `secret.rs` | 19/21 | 90.5 | glue | Conversions |
| `metrics.rs` | 231/247 | 93.5 | error | Registry conflicts (same name, different kind/labels) |
| `redaction.rs` | 228/236 | 96.6 | error | Invalid extra patterns |

### craft-tools (88.1%)

| File | Lines | % | Class | What is uncovered |
|---|---|---|---|---|
| `builtin/git_runner.rs` | 8/20 | 40.0 | error | Mapping of executor errors (path denied, cancelled, unsupported) onto `GitError` |
| `error.rs` | 18/28 | 64.3 | error | Outcome status and error codes of cancelled/timed-out/limit errors |
| `runtime/telemetry.rs` | 12/18 | 66.7 | glue | Metric recording when a registry is attached |
| `runtime/mod.rs` | 53/67 | 79.1 | glue | `Debug`, accessors, `ToolRuntime::new` shortcut |
| `builtin/http.rs` | 144/174 | 82.8 | logic | **SSRF guard branches** not hit: IPv6 literals, Teredo/6to4/discard ranges, DNS failure/timeout mapping |
| `tool.rs` | 122/147 | 83.0 | glue | Spec builders, `ExecutionMode` conversion |
| `runtime/persist.rs` | 148/175 | 84.6 | error | Unreadable/unavailable stored outcomes on replay, trace propagation |
| `schema.rs` | 44/52 | 84.6 | error | "further violations omitted" cap, `empty_object_schema` |
| `runtime/stream.rs` | 37/43 | 86.0 | error | Dropped live-output chunks under backpressure |
| `runtime/outcome.rs` | 58/67 | 86.6 | error | Artifact store failure falling back to a preview; oversized structured output |

Cheap follow-up: the `http.rs` address classification is pure and security-relevant; a
table-driven test per blocked range would close it.

### craft-provider (89.5%)

| File | Lines | % | Class | What is uncovered |
|---|---|---|---|---|
| `adapters/anthropic/mod.rs` | 93/119 | 78.2 | glue | Builder setters (`id`, `api_key_secret`, `header`, `timeouts`) |
| `router/estimate.rs` | 23/29 | 79.3 | logic | Size estimates for tool-call, tool-result, image and reasoning blocks |
| `transport/reqwest_transport.rs` | 76/95 | 80.0 | glue | Builder setters |
| `context.rs` | 33/41 | 80.5 | glue | Builders, `Default` |
| `adapters/openai_compatible/mod.rs` | 96/117 | 82.1 | glue | Builder setters |
| `credentials.rs` | 57/67 | 85.1 | error | Keyring/file conversions, file read failures |
| `router/routed_stream.rs` | 50/58 | 86.2 | error | Stream ending without a finish event; tool-call delta accounting |
| `adapters/anthropic/stream.rs` | 114/132 | 86.4 | logic | Redacted-thinking and citation deltas |
| `adapters/openai_compatible/wire.rs` | 241/279 | 86.4 | error | Request validation (images outside user messages, tool calls outside assistant messages), reasoning-effort names |
| `error.rs` | 149/171 | 87.1 | glue | Kind names and messages of rarer error kinds |

The live suites (`#[ignore]`, see `live-testing.md`) are not run under coverage.

### craft-mcp (85.7%)

| File | Lines | % | Class | What is uncovered |
|---|---|---|---|---|
| `error.rs` | 2/19 | 10.5 | glue | Stable error codes (`McpError::code`) |
| `transport/http.rs` | 217/301 | 72.1 | error | **Response body size limit** violations, invalid server messages, `Debug` |
| `transport/mod.rs` | 10/12 | 83.3 | glue | Default `pid()` |
| `client.rs` | 249/297 | 83.8 | error | Failed notifications/replies to server-initiated requests |
| `manager.rs` | 365/428 | 85.3 | glue | State `Display`, unavailable errors, child kill on shutdown |
| `spec.rs` | 97/110 | 88.2 | error | Invalid patterns/URLs, stdio without a command, secret headers |
| `transport/stdio.rs` | 136/147 | 92.5 | error | Over-long lines, empty command, missing pipes |
| `bridge.rs` | 80/86 | 93.0 | error | Timeout and generic error mapping to tool errors |
| `content.rs` | 58/62 | 93.5 | glue | Resource-link rendering |
| `naming.rs` | 46/48 | 95.8 | glue | — |

### craft-client (80.4%)

| File | Lines | % | Class | What is uncovered |
|---|---|---|---|---|
| `transport/mod.rs` | 10/19 | 52.6 | glue | Default `keepalive`, `Debug` |
| `transport/line.rs` | 28/50 | 56.0 | e2e | Line-framed (stdio/UDS) transport; framing errors |
| `transport/ws.rs` | 25/44 | 56.8 | e2e | WebSocket transport; builder |
| `server_requests.rs` | 13/21 | 61.9 | glue | Accessors of server-initiated requests |
| `api.rs` | 29/46 | 63.0 | glue | `ApiCall` accessors, `Debug` |
| `util.rs` | 38/60 | 63.3 | logic | Full/equal jitter of the reconnect backoff |
| `transport/uds.rs` | 7/11 | 63.6 | e2e | Unix-socket transport |
| `transport/http.rs` | 47/73 | 64.4 | e2e | HTTP transport, redacted `Debug` |
| `secret.rs` | 10/14 | 71.4 | glue | Conversions |
| `transport/memory.rs` | 19/26 | 73.1 | glue | Typed send/recv helpers |

The real transports are driven by the `craft-daemon` end-to-end suites; per crate only the
in-memory transport runs.

### craft-runtime (86.1%)

| File | Lines | % | Class | What is uncovered |
|---|---|---|---|---|
| `seam.rs` | 8/15 | 53.3 | glue | Steering channel helpers |
| `context/source.rs` | 24/43 | 55.8 | glue | In-memory context source setters |
| `supervisor/control.rs` | 82/137 | 59.9 | error | Turn/session mismatch, shutting-down and queue-full rejections, terminate of an absent runtime |
| `supervisor/mod.rs` | 76/113 | 67.3 | glue | `Debug`, accessors |
| `agent/runner.rs` | 63/93 | 67.7 | glue | `Debug`, builder |
| `agent/profile.rs` | 34/49 | 69.4 | glue | Builders |
| `context/contributors.rs` | 30/40 | 75.0 | glue | Builders, names |
| `worker/envelope.rs` | 13/17 | 76.5 | glue | `Debug`, accessors |
| `supervisor/settle.rs` | 91/116 | 78.4 | error | Settling a turn whose runtime already moved on |
| `context/tokens.rs` | 52/66 | 78.8 | logic | Token estimates for tool-call, image and reasoning blocks |

### craft-tui (85.3%)

| File | Lines | % | Class | What is uncovered |
|---|---|---|---|---|
| `lib.rs` | 9/55 | 16.4 | glue | Builder and terminal entry point (`run`) |
| `events/mod.rs` | 10/24 | 41.7 | glue | Event categories |
| `terminal/mod.rs` | 53/122 | 43.4 | e2e | Real terminal setup, colour-depth detection from the environment |
| `screens/conversation/blocks.rs` | 347/591 | 58.7 | logic | Rendering of pending/cancelled activity states and rarer block kinds |
| `screens/info.rs` | 78/131 | 59.5 | logic | Session info screen with a loaded session |
| `client/request.rs` | 19/31 | 61.3 | glue | Request names |
| `state/activity.rs` | 65/106 | 61.3 | logic | Activity labels/transitions |
| `extensions/mod.rs` | 65/92 | 70.7 | glue | Extension registrars |
| `screens/sessions.rs` | 100/140 | 71.4 | logic | Session list rows with attachments/approvals/child agents |
| `client/intake.rs` | 13/18 | 72.2 | logic | Stream `item.delta` intake |

No tests were added to `craft-tui`, `craft-runtime`, `craft-server` or `craft-daemon` in this pass
(they are under active change); the gaps above are the backlog.

### craft-server (82.5%)

| File | Lines | % | Class | What is uncovered |
|---|---|---|---|---|
| `mapping/transcript.rs` | 37/169 | 21.9 | logic / e2e | Domain-to-wire mapping of transcript content parts (structured, artifact, tool parts) |
| `dispatch/handlers/agent.rs` | 25/82 | 30.5 | e2e | `agent.*` handlers (delegation lookup, parent resolution) |
| `mapping/diagnostics.rs` | 34/94 | 36.2 | logic | Diagnostics/bundle mapping (severities, checks) |
| `mapping/item.rs` | 53/134 | 39.6 | logic | Item status and payload mapping for most item kinds |
| `dispatch/handlers/transcript.rs` | 65/136 | 47.8 | error | Invalid transcript cursors, paging edges |
| `mapping/checkpoint.rs` | 28/51 | 54.9 | logic | Checkpoint triggers and incomplete-operation mapping |
| `mapping/agent.rs` | 84/137 | 61.3 | error | Validation of agent requests, archived sessions |
| `mapping/runtime.rs` | 28/42 | 66.7 | logic | Runtime status mapping (starting/stalled/recovering) |
| `mapping/invocation.rs` | 134/190 | 70.5 | logic | Provider-invocation status and finish-reason mapping |
| `transport/unix.rs` | 89/123 | 72.4 | error | Socket path errors (no parent, permissions, stale socket) |

The `mapping/*` modules are pure functions from domain types to `craft-protocol` DTOs; they are
the cheapest server gap to close (one round-trip test per enum variant) once the handlers settle.
Much of the rest is reached by the `craft-daemon` end-to-end suites.

### craft-daemon (85.1%)

Measured last and time-boxed to two hours; it finished in 42 minutes. Its integration tests start
the real `craft-daemon` binary; the LLVM engine collects the child's profile data too, so the
composition code reached only through a running daemon is counted.

| File | Lines | % | Class | What is uncovered |
|---|---|---|---|---|
| `adapters/conversation.rs` | 10/18 | 55.6 | glue | `Debug`, accessors |
| `adapters/workspace_ops.rs` | 11/19 | 57.9 | error | Mapping of git errors onto port errors |
| `adapters/usage.rs` | 6/10 | 60.0 | glue | `Debug` |
| `adapters/admission.rs` | 17/26 | 65.4 | error | Unusable workspace directories |
| `adapters/process.rs` | 108/148 | 73.0 | error | Process event stream closing early, task abort on shutdown |
| `lifecycle/socket.rs` | 16/21 | 76.2 | error | Socket path inspection failures, stale-socket classification |
| `main.rs` | 10/13 | 76.9 | error | Tokio runtime construction failure |
| `adapters/artifact_store.rs` | 63/77 | 81.8 | error | Artifact index read/write failures, temp-file cleanup |
| `compose/mcp.rs` | 10/12 | 83.3 | glue | Credential resolution for MCP servers |
| `compose/providers.rs` | 98/116 | 84.5 | error | Skipped/unconfigured providers when construction fails |

## Exclusions

Removed from the denominator by `exclude-files` in `tarpaulin.toml` (and again by
`coverage-check.py`, so old reports summarise consistently):

| Pattern | What it is | Why excluded |
|---|---|---|
| `crates/*/tests/*` | Integration tests and their shared helpers (`tests/support`, `tests/common`, ...). | Test code. Unit-test modules (`#[cfg(test)]`) are excluded by tarpaulin itself. |
| `crates/*/benches/*`, `crates/*/examples/*` | Benchmarks and examples. | Not run by `cargo test`. |
| `crates/craft-provider-testing/*` | Fake provider servers, mocked transports, recorded cassettes. | Test-support crate; it is a harness for other crates' tests. |
| `crates/craft-mcp/src/bin/fake_server.rs`, `crates/craft-mcp/src/testing/*` | The scriptable fake MCP server (feature `testing`). | Never enabled in production builds. |
| `crates/craft-application/src/memory/*` | `MemoryStore`, the in-memory implementation of every port (feature `memory`). | Test double ("never by production wiring"); it is exercised by every service, server and runtime test. |
| `crates/craft-application/src/contract/*` | Backend-independent contract suites (feature `contract-tests`). | Test code shipped as a library so `craft-storage` can run it. |
| `crates/craft-application/src/services/testing.rs` | Recording fakes and the service `Harness`. | Test support. |
| `crates/*/build.rs` | Build scripts. | Not runtime code. |

Not excluded on purpose: `craft-tui/src/testing` (headless rendering is a public, non-interactive
output mode) and all production adapters, even those only reachable from end-to-end tests.

## Skipped under coverage

None. Every test that passes under `cargo test` also passed under tarpaulin on the measurement
machine, including the wall-clock-sensitive ones, thanks to the generous `timeout`. If a timing
test ever fails only under instrumentation, add it to `args` in `tarpaulin.toml` as
`"--skip", "<exact test name>"` with a comment, list it here with the reason, and do not weaken
the test itself.

## Floors

`scripts/coverage-floors.toml` holds one floor per measured crate: today's per-crate number,
rounded down, minus about two points of headroom for scheduling-dependent paths (retry, timeout,
reconnect branches). They are realistic regression guards, not targets.

| Crate | Today | Floor |
|---|---|---|
| craft-domain | 96.70 | 94 |
| craft-protocol | 92.00 | 90 |
| craft-application | 90.11 | 88 |
| craft-storage | 90.25 | 88 |
| craft-config | 81.61 | 79 |
| craft-observability | 90.68 | 88 |
| craft-tools | 88.07 | 86 |
| craft-provider | 89.45 | 87 |
| craft-mcp | 85.72 | 83 |
| craft-client | 80.39 | 78 |
| craft-runtime | 86.13 | 84 |
| craft-server | 82.46 | 80 |
| craft-tui | 85.34 | 83 |
| craft-daemon | 85.07 | 83 |

Raise a floor when a crate's number rises durably. Lowering one needs a reason in the pull
request (for example, a large new module that is covered only end to end).

## CI

`.github/workflows/coverage.yml` runs `cargo tarpaulin --workspace` on pushes to `main`, pull
requests and manual dispatch, prints the per-crate summary, runs
`scripts/coverage-check.py check` against the floors and uploads `target/coverage/` as the
`coverage-<sha>` artifact. The job is `continue-on-error: true`: a regression or a tarpaulin
failure is visible but does not block a merge until the owners decide to make it binding. To make
it binding, remove `continue-on-error` from the job.

The workspace run credits cross-crate tests, so in CI every crate's number is at least its
per-crate number; the floors (taken from per-crate runs) are therefore conservative there.

## Cost on a loaded machine

Measured on an 8-core machine shared with about a dozen other builds (load average 40 to 60).
Times include building the instrumented test binaries; the first run also builds the shared
dependency tree.

| Crate | Wall time |
|---|---|
| craft-domain | 14m41s (first run, cold dependency tree); 4m56s again later |
| craft-protocol | 12m (10m25s again later) |
| craft-application | 32m53s (8m43s again later) |
| craft-storage | 46m20s (26m24s again later) |
| craft-config | 1m56s |
| craft-observability | 4m55s |
| craft-tools | 17m31s |
| craft-provider | 10m56s |
| craft-mcp | 6m46s |
| craft-client | 4m36s |
| craft-runtime | 9m40s |
| craft-server | 12m18s |
| craft-tui | 6m44s |
| craft-daemon | 41m49s |

Disk: `target/tarpaulin` grew to 27 GB (20 GB `deps`, 7 GB incremental) before
`CARGO_INCREMENTAL=0`; deleting the instrumented test executables between runs keeps it under
10 GB. Two runs failed with "No space left on device" on the shared disk and were repeated; no
test failed under instrumentation.

Build scripts compiled with instrumentation write `build_rs_cov.profraw` into the working
directory; `*.profraw` is ignored by git.
