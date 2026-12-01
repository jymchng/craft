# ADR 0005: Client-server protocol

- Status: Proposed
- Date: 2026-12-01
- Related: ADR 0003, 0007, 0008; PRD 9, 10, 16.5; AGENTS 2.4, 11; CLAUDE 10;
  `docs/architecture/protocol-architecture.md`, `multi-client-architecture.md`

## Context

The protocol is the product boundary (AGENTS 2.4). Codex uses JSON-RPC without the `jsonrpc`
header over stdio/WS/Unix socket with server-initiated approval requests (Verified);
OpenCode V2 uses REST with a generated OpenAPI 3.1 document (195 operations, Verified) and SSE.
PRD 9.5 prefers JSON-RPC for the interactive API and 9.2 requires HTTP, WebSocket, Unix
socket and (on Windows) named pipe, without requiring WebSocket for every operation.

## Decision

1. **Command model is transport-independent.** A command is `(method, params)` with typed
   result and typed error. The application layer exposes services; transports map to them.
2. **Primary interactive transport: strict JSON-RPC 2.0** (with `"jsonrpc":"2.0"`), carried
   as one message per WebSocket text frame (TCP or Unix socket via HTTP upgrade). Windows
   named pipe uses newline-delimited JSON frames of the same messages.
3. **HTTP mapping**: the same methods are reachable as `POST /rpc/{method}` (request/response
   only) and an SSE endpoint for event streams, so simple clients and `curl` work without
   WebSocket. Behaviour is defined once; transport adapters are thin.
4. **Namespaces** follow PRD 9.3 (`system.*`, `session.*`, `turn.*`, `permission.*`, ...). One
   addition is proposed: `worker.*` for the privileged worker gateway (ADR 0004), served on a
   separate listener/auth scope and excluded from the public SDK surface.
5. **Envelope and wire types live in `craft-protocol`**, which has no `craft-*` dependencies
   (ADR 0007). The JSON-RPC envelope is implemented by hand (about a few hundred lines)
   rather than adopting a framework (ADR 0008).
6. **Handshake**: transport authentication first, then `system.initialize` carrying client
   info, supported protocol versions, and capabilities; server replies with the selected
   version, server capabilities, limits, and `client_id`. Other methods before initialization
   return `not_initialized`.
7. **Server-to-client messages**: notifications for events (`event.notify`) and
   ephemeral presence; server-to-client **requests** are supported by the envelope but are
   used only for connection-scoped interactions (liveness `client.ping`, capability probes).
   **Approvals are durable resources** resolved by client requests (`permission.approve`,
   `permission.reject`), announced by `permission.requested` events. A server MAY additionally
   send a `permission.prompt` request to a connection that advertised `interactive_approval`
   as a convenience; the response is just another idempotent decision and the request is never
   the source of truth.
8. **Idempotency and concurrency**: mutating methods accept `idempotency_key`; shared
   resource updates accept `expected_version`. Responses to replayed keys are identical.
9. **Versioning**: protocol `major.minor`; additive changes in minor versions; unknown
   fields ignored by clients; unknown event types surfaced as opaque events; deprecation
   window documented. Event payloads carry `schema_version`. Experimental methods are
   behind an `experimental` capability, as Codex does with `experimentalApi` (Verified).
10. **Schema artifacts**: JSON Schema (and later OpenAPI for the HTTP mapping) are generated
    from `craft-protocol` in CI; compatibility tests replay recorded fixtures from older
    versions.
11. **Errors**: JSON-RPC error codes plus a stable `data.code` string and `data.retryable`
    flag. Required codes are listed in `protocol-architecture.md`, including overload
    (`overloaded`) and shutdown (`shutting_down`), mirroring the explicit codes Codex documents.
12. **Security**: auth precedes `initialize` on every transport; Unix socket uses file
    permissions and peer credentials; network listeners require tokens and TLS or an
    explicit loopback-only bind; no unauthenticated non-loopback default.

## Consequences

- Positive: any JSON-RPC library or hand-written client can talk to the daemon; the same
  semantic API serves TUI, CLI, web (WS), and scripts (HTTP).
- Positive: durable approvals decouple decisions from connections (any authorised client).
- Negative: maintaining two transport surfaces (WS and HTTP) requires a shared contract test
  suite so behaviour cannot drift.
- Negative: strict JSON-RPC needs batch/notification edge cases handled; we accept the
  cost to avoid a private dialect.
- Negative: clients must implement cursor handling and idempotency keys.

## Alternatives considered

| Alternative | Why rejected |
|---|---|
| REST + SSE only (OpenCode style) | Awkward for server-initiated interactions and bidirectional streaming; request/response approvals need extra routes; acceptable as the secondary mapping |
| gRPC | Browser and mobile friction without a proxy; not required by PRD; harder to hand-debug locally |
| "JSON-RPC lite" without the version field (Codex) | A private dialect defeats off-the-shelf clients; saving one field is not worth it |
| Server-initiated requests as the approval mechanism (Codex) | Ties decision to one connection; needs replay logic to approximate durability |
| GraphQL | No streaming story fit; schema complexity for little gain |
| Hand-rolled custom binary framing | No benefit at this scale; poor debuggability |
