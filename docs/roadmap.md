# Implementation roadmap (waves)

Derived from `prds/01-initial-full-prd.md` section 28. Each wave ends with a merged,
tested, documented state on `master`.

| Wave | Scope | PRD phases |
|---|---|---|
| 1 | Contracts: `craft-domain`, `craft-protocol`, `craft-config`, `craft-observability`, research/ADR docs | 0, 1 (domain) |
| 2 | Ports + persistence + leaf infrastructure: `craft-application` ports, `craft-storage` (SQLite), `craft-provider`, `craft-execution`, `craft-git`, `craft-permissions` | 1, 3 (provider), 5, 7 |
| 3 | Services + server: session/event/approval services, `craft-server` (HTTP, WS, JSON-RPC, unix socket, auth), `craft-client` SDK | 2 |
| 4 | Runtime: agent loop, context engine, tools, supervisor, worker, recovery, orchestration | 3, 4, 6 |
| 5 | Clients: CLI (`craft`), TUI, daemon management | 8, 18 |
| 6 | Extensibility + hardening: MCP, skills, workflows, diagnostics, benchmarks, fault injection, CI, packaging, docs | 9, 10 |
