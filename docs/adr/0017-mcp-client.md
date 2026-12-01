# ADR 0017: MCP client — in-crate implementation, protocol revision, trust model

- Status: Accepted
- Date: 2026-12-01
- Related: PRD 01 §13.1, §13.2, §13.4, §34.5, §34.7; ADR 0004, 0007, 0014;
  `docs/extensions/mcp.md`, `docs/extensions/tools.md`, `docs/architecture/tool-execution.md`

## Context

craft needs an MCP client (PRD §13.4): server registration and configuration, connection
lifecycle, tool discovery and invocation, resource and prompt discovery, authentication,
timeouts and failure handling. MCP tools must go through the same permission and execution
lifecycle as native tools (§13.4, §34.5).

Two questions had to be answered first:

1. **Which protocol revision?** The specification's *current* revision is **2026-07-28**, which
   replaced the `initialize` handshake with per-request version metadata (`_meta`,
   `server/discover`, `UnsupportedProtocolVersionError`). The previous revisions
   (**2025-11-25** and earlier) are handshake-based ("legacy" in the 2026 terminology). Servers
   in the field today are overwhelmingly legacy or dual-era; a legacy client works against
   legacy and dual-era servers, a modern-only client fails against legacy servers.
2. **Official SDK (`rmcp`) or an in-crate client?**

### `rmcp` evaluation (crates.io, December 2026)

| Criterion | Finding |
|---|---|
| Maintenance | Active, official (modelcontextprotocol/rust-sdk), version 3.12; three major versions in roughly eighteen months, i.e. frequent breaking API changes. |
| Licence | Apache-2.0 — compatible with `MIT OR Apache-2.0`. |
| Dependency weight | Client + child-process + streamable-HTTP features pull `process-wrap`, `sse-stream`, `jiff`, `indexmap`, `unicode-*`, `pastey`, `schemars` (default), `sha2 0.11` (craft uses 0.10: a duplicate), `http`/`http-body*`, plus `oauth2`/`jsonwebtoken` for auth features. |
| Fit | It owns its service loop and spawns its own tasks, which conflicts with craft's rule that every task is owned by a `JoinSet` under a `CancellationToken` (CLAUDE.md §8.1). Bounds on line length, message size and JSON depth for hostile servers, the stdio environment allow-list, process-group kill and stderr capture would have to be layered around or patched into its transports. |
| What craft needs | `initialize`, `tools/list|call`, `resources/list|read`, `prompts/list|get`, `ping`, cancellation, progress, pagination, `list_changed` — a small, stable subset. No server side, no sampling/elicitation/roots. |

## Decision

1. **Implement the client in-crate** (`crates/craft-mcp`), on dependencies the workspace already
   has (`tokio`, `reqwest`, `serde_json`, `nix`, `globset`, `sha2`). The protocol surface is small
   (~2k lines including transports), and owning it gives: bounded parsing of hostile input before
   `serde` sees it, task ownership that matches the rest of the daemon, process-group lifecycle,
   and an API that does not churn with SDK majors. **No new workspace dependency** is added.
   Revisit if craft needs sampling/elicitation/OAuth flows or the server side, where the SDK's
   breadth would pay for itself.
2. **Speak revision 2025-11-25** (handshake) and negotiate down to 2025-06-18, 2025-03-26 and
   2024-11-05. A server answering with another version is refused (`UnsupportedVersion`). The
   2026-07-28 stateless revision (dual-era probing with `server/discover`) is future work; a
   modern-only server rejects our `initialize`, and the error it returns (which per 2026-07-28
   should name its supported versions) is surfaced as the server's failure reason.
3. **Transports**: stdio (newline-delimited JSON over a child process) and Streamable HTTP
   (POST with JSON or SSE responses, `Last-Event-ID` resumption, optional GET stream, session id,
   `MCP-Protocol-Version` header). The deprecated 2024-11-05 HTTP+SSE transport is not
   supported.
4. **MCP tools are ordinary `craft_tools::Tool`s** in the shared `ToolRegistry`, named
   `mcp__<server>__<tool>` (sanitized, ≤ 64 characters, deterministic hash suffix on collision or
   truncation), `ToolCategory::Mcp`, executed by `ToolRuntime` (validate → permission broker →
   durable record → execute → bounded/redacted output → events).
5. **Permissions are derived from configuration, never from the server**: stdio tools request
   `shell_execution` (they run a local program's code), HTTP tools `network_access` (they send
   data to a remote endpoint); target `none`, so rules and grants can address one tool by name.
   Both categories have a `High` baseline risk, so the default `ask` policy requires approval,
   "allow for session" grants remain possible, and a category-wide allow rule grants nothing the
   user had not already granted to `shell_run` / `http_fetch`. No new `PermissionCategory` was
   added (that would ripple through protocol DTOs and clients); an `external_integration`
   category is a possible later refinement.
6. **Side effects**: `unknown` by default (crash recovery never re-executes an interrupted call;
   replay reuses the recorded result). The user can mark tools read-only (`read_only_tools`,
   → `recordable`); a server's `readOnlyHint` annotation is honoured only for servers the user
   marked `trust = true`, and never affects permissions.
7. **Trust model**: servers come only from configuration the user controls. Repository layers
   (project/workspace) cannot set the `mcp` section unless the repository is explicitly trusted
   (`craft-config`'s existing filter, now covered by a test for adding *and* altering servers).
   Everything a server sends — descriptions, schemas, names, errors, logs, results — is untrusted
   data: bounded, stripped of control and invisible characters, never interpreted, never able to
   change a permission. Server `instructions` are stored, never injected into model context.
8. **stdio servers are spawned directly by the MCP manager** (argv only, cleared environment
   rebuilt from an allow-list plus configured variables, own process group), not through the
   workspace `Executor`. They are long-lived daemon extensions configured by the user, like
   providers, not workspace commands requested by the model; their tool calls still pass the
   permission broker. Running stdio servers inside a sandboxing executor is future work.

## Consequences

- craft maintains its own MCP protocol code and must follow spec revisions (notably the
  2026-07-28 stateless model). The fake server in `craft_mcp::testing` keeps that work testable.
- Not implemented (documented in `docs/extensions/mcp.md`): OAuth 2.1 authorization flows
  (static bearer tokens and headers from credential references only), sampling, elicitation,
  roots, resource subscriptions, completions, logging level control, the deprecated HTTP+SSE
  transport, dual-era (2026-07-28) negotiation, artifact storage of binary tool results (they are
  summarised with type and size instead).
