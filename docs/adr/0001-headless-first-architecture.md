# ADR 0001: Headless-first modular monolith

- Status: Proposed
- Date: 2026-12-01
- Deciders: architecture owner
- Related: ADR 0002, 0004, 0005, 0007; PRD 1.2, 3.1, 34.1, 34.10; AGENTS 2.2, 2.4

## Context

`craft` must keep working when any client (TUI, browser tab, phone, IDE) disappears, and must
let a different client resume the same work. Both reference systems converge on a
harness/client split (Codex app-server, OpenCode server; see `docs/research/`), but both
retain couplings we must avoid: Codex's stdio child-process mode ties server lifetime to a
parent client (Inferred), and OpenCode's `interrupt` acts only on agents "running in this
server process" (Verified). PRD 34.10 forbids distributed infrastructure without a
demonstrated need.

## Decision

1. `craft` is a **headless daemon first**. The agent runtime, scheduler, persistence and
   permission broker run in the daemon (`craft-server`) with no dependency on any UI crate.
2. All clients, including the first-party TUI and CLI, use one public protocol
   (`craft-protocol`) through the Rust SDK (`craft-client`). No client links `craft-runtime`,
   `craft-storage` or `craft-application`.
3. The deployment is a **modular monolith**: one daemon process, one database, an embedded
   worker by default, optional out-of-process `craft-worker` processes. Process boundaries
   are introduced only for execution isolation, resource management, remote execution, and
   fault containment (AGENTS 2.2).
4. The system is split into a **control plane** (sessions, scheduling, leases, approvals,
   events, recovery) and an **execution plane** (agent loop, tool execution, processes,
   repositories). The execution plane never owns durable session state; it mutates state only
   through a fenced gateway (ADR 0004).
5. `craft daemon start` launches the daemon as a separate process; clients never host it.
   A private, ephemeral in-process server entry point exists for tests and embedding, using the
   same service wiring and no listener.

## Consequences

- Positive: any client can be killed without affecting execution; new clients (web, mobile,
  IDE) need no runtime changes; the TUI is a protocol test consumer among several.
- Positive: crate boundaries can later become process boundaries without redesign.
- Negative: even a single-user local session pays a protocol hop (Unix socket) and needs
  daemon lifecycle management (lock files, stale-daemon detection; PRD 7.7).
- Negative: first-run experience requires auto-starting the daemon from `craft`; this
  must be explicit, visible and reversible (CLAUDE 7.4 "avoid hidden behavior").
- Risk: composition root (`craft-server`) can grow into a god crate; see risk register R6.

## Alternatives considered

| Alternative | Why rejected |
|---|---|
| TUI hosts the agent loop in-process (original Codex TUI style, per S1) | Violates PRD 1.2 and acceptance criteria AC-001/002/017; session dies with the terminal |
| Microservices from day one (separate session, event, scheduler, worker services) | Operational cost without demonstrated need (PRD 34.10); still possible later given crate boundaries |
| Per-client embedded server (OpenCode `--standalone`/SDK in-process mode as the default) | Fine for tests; as default it again ties execution to a client process |
| Actor-framework-based single binary with no explicit protocol | Hides the public surface; the protocol must be a first-class product (AGENTS 2.4) |
