# ADR 0008: Technology choices

- Status: Proposed
- Date: 2026-12-01
- Related: ADR 0003, 0005, 0006; PRD 4.2; AGENTS 3, 14; workspace `Cargo.toml`

## Context

PRD 4.1 requires technology choices to be evaluated and documented before implementation. The
workspace `Cargo.toml` (edition 2024, `rust-version = 1.90`) already pins a baseline. This ADR
records why each choice stands and when to revisit it. Third-party versions are the ones
declared in the workspace manifest; their availability is confirmed by Cargo at build time,
not by this document. Where a statement about a third-party library below goes beyond the
Codex/OpenCode research, it reflects general knowledge and must be re-verified when the
dependency is first adopted.

## Decision

| Area | Choice | Rationale | Revisit when |
|---|---|---|---|
| Language | Rust stable, edition 2024, `unsafe_code = "forbid"` at workspace level | Concurrency safety, single static binaries, PRD 4.1 | Never for core; FFI crates would need a scoped exception ADR |
| Async runtime | **Tokio** (+ `tokio-util` `CancellationToken`/`TaskTracker`, `tokio-stream`) | De-facto standard; required by axum, sqlx, reqwest, tungstenite; structured cancellation primitives. Codex also builds on Tokio (Verified, S8) | Never |
| HTTP/WS server | **Axum** 0.8 + `tower`/`tower-http` | Tokio-native, WebSocket and SSE built in, composes with Unix-socket listeners and tower middleware (auth, limits, tracing). Codex lists axum in its workspace (Verified, S8) | If Unix-socket/named-pipe serving needs a lower-level `hyper` setup |
| WebSocket client | `tokio-tungstenite` | Used by `craft-client`, `craft-worker`; also Codex's choice (Verified, S8; they patch a fork, a maintenance signal to watch) | Fork dependence appears necessary |
| HTTP client (providers) | `reqwest` with `rustls`, `stream` | Streaming SSE from model APIs; no OpenSSL requirement | Provider needs HTTP/3 or unusual TLS |
| Persistence | **SQLx** + SQLite, Postgres adapter later | ADR 0006; Codex uses sqlx with SQLite (Verified, S8) | Write benchmarks fail targets (R2) |
| Serialization | `serde`, `serde_json`; TOML for config | PRD 4.2 | None |
| JSON-RPC | **Hand-rolled envelope in `craft-protocol`** | See 8.1 | An established library offers transport-agnostic envelope types without owning the server; or protocol complexity grows (batching, cancellation) |
| IDs | **UUID v7** (`uuid` with `v7`), stored as 16-byte blobs | See 8.2 | A requirement for shorter public IDs |
| Event broker | **None** (database event table + in-process broadcast) | PRD 8.1/34.10; ADR 0003 | Multi-node deployment with demonstrated cross-node fan-out need |
| TUI | **Ratatui** 0.30 + Crossterm | PRD 4.2; Codex uses ratatui (Verified, S8) | None |
| CLI | `clap` derive | Standard | None |
| Errors | `thiserror` in libraries, `anyhow` in binaries | AGENTS 13.2 | None |
| Observability | `tracing`, `tracing-subscriber` (env-filter, json); OpenTelemetry exporter behind a feature | PRD 22 | Metrics volume needs a dedicated crate |
| Async traits | Native `async fn` in traits where static dispatch suffices; `async-trait` only for trait objects (`Provider`, `Executor`, ports held as `dyn`) | AGENTS 3.1 "only where genuinely needed" | Language stabilises dyn-compatible async traits ergonomically |
| Testing | `cargo test`, `tokio::test`, `proptest`, `tempfile`; Criterion for benchmarks; fault injection in-crate | PRD 25 | None |
| Schema generation | JSON Schema generated from `craft-protocol` types (crate chosen when implemented) | Codex generates per-version schemas (Verified, S2) | None |

### 8.1 JSON-RPC: hand-rolled versus a library

The envelope is small: request (`id`, `method`, `params`), response (`id`, `result` | `error`),
notification, standard error codes, plus a few batching rules. Reasons to write it ourselves in
`craft-protocol`:

1. Server-initiated requests, per-connection state (`initialize`, capabilities), transport
   independence (WebSocket, Unix socket, named pipe, HTTP) and a custom event-subscription flow
   all sit **outside** what a typical "register methods and serve" JSON-RPC framework gives;
   adopting a framework that owns its server loop would conflict with the axum composition.
   (General knowledge about such frameworks; re-verify before final rejection.)
2. `craft-protocol` must have no `craft-*` dependencies and few third-party ones, so SDKs and
   generated clients stay light.
3. Codex wrote its own envelope types (Verified, S7); the cost is low and the code is simple to
   fuzz and property-test.

Mitigation: keep the envelope module self-contained, implement the full JSON-RPC 2.0 spec
(including batch and `-326xx` errors), add conformance tests against the spec's examples, and
isolate it so a library can replace it without touching service code.

### 8.2 IDs: UUID v7

- Time-ordered, which keeps B-tree primary keys and recent-first listings efficient, while
  remaining a standard UUID (RFC 9562) with native types in PostgreSQL.
- Generated client-side or server-side without coordination; useful for idempotency keys.
- **Not an ordering guarantee for events.** Event order is the per-session `sequence`
  (ADR 0003); UUID ordering within the same millisecond is not relied upon.
- ULID was considered: similar properties but not a UUID, so no native PG type and a less
  standard encoding. Prefixed typed IDs (for readability) are provided at the API edge as
  newtypes (`SessionId`), not as part of the stored value.
- IDs are opaque to clients.

### 8.3 No external message broker

SQLite or Postgres plus an in-process broadcast satisfies the delivery requirements
(ADR 0003). Adding Kafka, NATS or Redis would add an operational dependency to a local-first
tool for no demonstrated need (PRD 8.1, 34.10). The `EventStore` port and the notifier
abstraction in `craft-application` allow replacing the in-process notifier (for example with
Postgres `LISTEN/NOTIFY`) without altering semantics.

## Consequences

- Positive: a mainstream, single-language stack; most dependencies are shared with Codex's
  workspace, giving a reference for patterns (not code reuse).
- Negative: maintaining the JSON-RPC envelope ourselves is a small, permanent responsibility.
- Negative: the dependency set is large (tokio, axum, sqlx, reqwest, ratatui); compile times
  must be managed by crate layering and feature flags (adapters feature-gated).
- Negative: `sqlx` and `tokio-tungstenite` major-version churn; Codex patches forks of both,
  which suggests a maintenance risk to monitor.

## Alternatives considered

| Area | Alternative | Why not chosen |
|---|---|---|
| HTTP | actix-web, warp, hyper directly | Axum fits tower middleware and WS/SSE with least code |
| DB | rusqlite, diesel, sea-orm | ADR 0006 |
| IDs | Auto-increment integers | Not safe to expose, hard to generate offline, merge-unfriendly |
| IDs | ULID, KSUID, nanoid | Not a UUID type; less standard; nanoid has no time order |
| JSON-RPC | `jsonrpsee` or similar frameworks | See 8.1; may be revisited |
| Broker | Kafka, NATS, Redis | Section 8.3 |
| Async runtime | async-std, smol | Ecosystem alignment with axum/sqlx/reqwest |
| TUI | cursive, tui-realm | PRD 4.2 names Ratatui; ecosystem momentum |
