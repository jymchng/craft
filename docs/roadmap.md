# Implementation roadmap (waves)

Derived from `prds/01-initial-full-prd.md` section 28. Each wave ends with a merged,
tested, documented state on `main`. The detailed plan (exit criteria, acceptance-criteria
mapping, sequencing refinements, critical path) and the risk register live in
`docs/research/architectural-decisions.md`; crate boundaries are fixed by
`docs/adr/0007-crate-boundaries-and-dependency-direction.md`.

| Wave | Scope | PRD phases |
|---|---|---|
| 1 | Contracts: `craft-domain`, `craft-protocol`, `craft-config`, `craft-observability`, research/ADR docs, `Makefile` and `scripts/check-crate-deps.sh` | 0, 1 (domain) |
| 2 | Ports + persistence + leaf infrastructure: `craft-application` ports, `craft-storage` (SQLite), `craft-provider`, `craft-execution`, `craft-git`, `craft-permissions` | 1, 3 (provider), 5, 7 |
| 3 | Services + server: session/event/approval services, `craft-server` (HTTP, WS, JSON-RPC, SSE, unix socket, auth), `craft-client` SDK; walking-skeleton end-to-end with mock provider | 2 |
| 4 | Runtime: `craft-tools`, `craft-runtime` (agent loop, context engine, supervisor, scheduler, worker host, recovery, orchestrator), `craft-worker`. Suggested split: 4a loop + embedded worker, 4b leases + recovery + out-of-process worker, 4c approvals end to end + orchestration | 3, 4, 5, 6 |
| 5 | Clients: CLI (`craft`), TUI, daemon management, diagnostics | 8, 18 |
| 6 | Extensibility + hardening: MCP, skills, workflows, container/SSH/worker-proxy executors, diagnostics, benchmarks, fault injection, CI, packaging, docs | 9, 10 |

## Wave exit gates (summary)

| Wave | Gate |
|---|---|
| 1 | Crates compile with unit tests; protocol golden fixtures; dependency check script green; docs reconciled with code |
| 2 | Session lifecycle works without an LLM on SQLite; migration tests (fresh and N-1); adapter contract suites; event-writer benchmark |
| 3 | Standalone client creates sessions, multiple clients subscribe, replay after reconnect works; replay-to-live property tests; no TUI dependency |
| 4 | PRD phase 4 scenario with the real client process killed; approval resolved by a second client; restart recovery table covered by fault injection; child sessions within limits |
| 5 | TUI uses only `craft-client` and `craft-protocol`; reconnect recovers state |
| 6 | All acceptance criteria (PRD 29) pass; final scenario (PRD 36) automated; release builds reproducible |

Quality gates for every wave (AGENTS 19): `cargo fmt --all -- --check`,
`cargo clippy --workspace --all-targets --all-features -- -D warnings`,
`cargo test --workspace --all-features`, `cargo check --workspace --all-targets --all-features`,
exposed as `make` targets (ADR 0009).
