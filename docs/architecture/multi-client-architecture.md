# Multi-client architecture

> Target design; all components are **planned**. Related: ADR 0002, 0003, 0005; PRD 3.2, 6.6,
> 10, 16.6; `protocol-architecture.md` (handshake, errors), `event-architecture.md` (replay).

## 1. Principle

Every client is a presentation layer over the same session semantics (CLAUDE 6.2). No client
holds authoritative state, runs an agent loop, evaluates permissions, or supervises runtimes.
Clients differ only in rendering capabilities, negotiated at connection time.

## 2. Identities

Keep these distinct (conflating them is a common source of bugs):

| Identity | Scope | Created by | Lifetime |
|---|---|---|---|
| `user_id` | Principal | Authentication | Long-lived |
| `client_id` | One installed or running client instance (a TUI process, a browser profile) | Client (stable across reconnects) or server on first connect | Long-lived; may reconnect many times |
| `connection_id` | One transport connection | Server | Until the socket closes |
| `attachment_id` | One client's association with one session | Server on `session.attach` | Until detached or expired |
| `subscription_id` | One event stream on one connection | Server on subscribe/attach | Until unsubscribed or connection closes |

## 3. Attachment semantics

An attachment is a temporary, revocable association between a client and a session. It never
owns the session or the runtime (PRD 3.2 invariant 1 and 2).

### 3.1 Modes and permissions

Requested in `session.attach`; granted mode is the intersection of the request and what the
principal is authorised for. Authorisation is rechecked on every mutating request, not only at
attach time, so revocation takes effect immediately.

| Mode | Can read history and events | Can submit turns, steer, interrupt | Can resolve approvals | Can change session settings, archive, terminate |
|---|---|---|---|---|
| `observer` | yes | no | no | no |
| `controller` | yes | yes | only if also approver | settings yes; archive/terminate by owner or admin |
| `approver` | yes | no (unless also controller) | yes | no |
| `admin` | yes | yes | yes | yes |

Modes are combinable sets (`controller+approver`). Approval rules (`any`, `owner_only`,
`designated`, `n_of_m`; PRD 16.6) are evaluated against principals, not attachments, so a
principal cannot approve twice by attaching twice.

### 3.2 Attachment state

```mermaid
stateDiagram-v2
    [*] --> Attaching: session.attach
    Attaching --> Active: snapshot sent, subscription live
    Active --> Idle: no client activity for idle_after
    Idle --> Active: client request or ack
    Active --> Detached: session.detach
    Idle --> Detached: session.detach
    Active --> Disconnected: connection lost
    Idle --> Disconnected: connection lost
    Disconnected --> Active: same client_id re-attaches with cursor
    Disconnected --> Expired: no re-attach within resume_window
    Detached --> [*]
    Expired --> [*]
```

- `Disconnected` retains `last_acked_sequence` for `resume_window` (tentative default 24 h,
  configurable) so reconnecting clients resume cheaply. It has **no** effect on the session
  or runtime.
- `Detached` and `Expired` attachments are retained as audit rows per retention policy;
  `session.attached` and `session.detached` are durable events (low volume).

### 3.3 Attach, replay and live

```mermaid
sequenceDiagram
    participant A as Client A (TUI)
    participant B as Client B (web)
    participant S as craft-server
    participant APP as Application services
    participant DB as Database

    A->>S: system.initialize (client_info, capabilities)
    S-->>A: client_id, server capabilities
    A->>S: session.attach (mode controller, after_sequence null)
    S->>APP: attach
    APP->>DB: tx: insert attachment, append session.attached
    APP-->>S: attachment, snapshot (last_sequence 120)
    S-->>A: result (attachment_id, snapshot)
    S-->>A: event.notify live from sequence 121
    B->>S: session.attach (mode observer)
    S-->>B: snapshot (last_sequence 124), live events
    Note over A,B: Both receive the same ordered events
    A->>S: turn.start (idempotency_key)
    S-->>A: turn handle
    S-->>B: event.notify turn.queued, turn.started
    Note over A: Connection drops
    S->>APP: connection closed, mark attachment disconnected
    Note over B: B unaffected, execution continues
    A->>S: reconnect, session.attach (client_id, after_sequence 140)
    S->>DB: read events after 140 up to head
    S-->>A: replayed events then live
```

## 4. Client registry

Fields (PRD 10.2): `client_id`, `user_id`, `client_type`, `client_version`, `protocol_version`,
`capabilities`, `connection_id`, `connected_at`, `last_seen_at`. The registry is persisted
for audit and for resuming presence and acknowledgement positions; connection-related fields are
rewritten on each connect. Stale connections are detected through transport close or missed
`client.ping` responses.

## 5. Presence

| Property | Design |
|---|---|
| Source | Derived from attachment and connection state plus optional client-reported activity (`client.set_presence`: `active`, `idle`) |
| Delivery | Ephemeral `presence.changed` notifications, not sequenced and not replayable; `session.get` returns the current presence list |
| Content | `client_id`, `client_type`, display name, mode, `active`/`idle`/`disconnected`, `last_seen_at`; never terminal contents or cursor positions (privacy) |
| Visibility | Only principals authorised to observe the session see presence of other attachments |
| Authority | **Informational only.** Presence never starts, pauses, or terminates execution (PRD 10.5) |

Example presentation (client-side): "Terminal UI - active; Web application - active; Mobile
application - disconnected".

## 6. Mutation conflict rules

| Situation | Rule | Mechanism |
|---|---|---|
| Two observers read | Allowed without limit | Reads are snapshot- and event-based |
| Two controllers submit messages concurrently | Both accepted and queued in commit order as separate turns; never run in parallel by default | Transactional turn creation; distinct idempotency keys |
| Same message retried by one client | Single turn | Idempotency key |
| Message submitted while a turn is running | `turn.start` queues a new turn (default); `turn.steer` explicitly appends input to the running turn | Explicit methods, no hidden behaviour (Codex has an analogous `turn/steer`, Verified) |
| Two clients interrupt | Both succeed; first transitions state, later calls return the current state | Idempotent interrupt |
| Approve and reject race | Exactly one decision wins; loser gets `already_resolved` with the winning decision | Compare-and-set on approval status |
| Same approver approves twice | Second returns the same result | Idempotency + principal dedup |
| Concurrent `session.update` / `update_policy` | Conflict returns `version_conflict` with current version | `expected_version` |
| Model or settings change during a running turn | Applies from the next turn; does not rewrite the running one | Config snapshot captured at turn start |
| Archive or terminate while running | Rejected with `session_busy` unless the request explicitly cancels first | State precondition |
| Fork during a running turn | Allowed at a completed turn boundary; never clones a live runtime | Fork reads durable history (PRD 6.4) |
| Client disconnects | Only that attachment changes | No cross-attachment coupling |
| Principal loses access mid-session | Attachments closed with `permission_denied`; session unaffected | Per-request authorisation; revocation event |

The server is authoritative; client UI state is a projection and may be wrong until the next
event arrives. Clients must not optimistically apply approvals or turn state beyond what the
server confirmed (PRD 34.9).

## 7. Capability negotiation and graceful degradation

Capabilities are declared in `system.initialize` (`protocol-architecture.md` section 6). The
server tailors **delivery**, not semantics:

| Client lacks | Server behaviour |
|---|---|
| `streaming_deltas` | Sends item `started` and `completed` only |
| `rich_diffs` | Sends unified-diff text rendering alongside structured data when requested |
| `images` / `audio_input` / `file_upload` | Omits those item variants or offers artifact references |
| `interactive_approval` | Approvals arrive as events only; no `permission.prompt` requests |
| `reconnect_with_cursor` | Server relies on `last_acked_sequence` stored on the attachment |
| Notification opt-outs | Filtered per connection; durable events are still stored and replayable |

Semantic state (session status, approvals, turn state) is identical for every client.

## 8. Reconnection

1. Client reconnects with `client_id` and credential; `system.initialize` restores presence.
2. Client calls `session.attach` with its saved `after_sequence` (or omits it to use the stored
   acknowledgement).
3. Server replays from the store, then switches to live (handoff in `event-architecture.md`).
4. `cursor_expired` or `cursor_invalid` leads to a snapshot fetch and resubscription.
5. Clients back off with jitter on repeated failures and on `overloaded` (retryable).

Multiple instances of the same client type (for example two TUIs) have different `client_id`s
and independent cursors; they are equivalent peers.

## 9. Remote and browser clients

- Pairing flow for browsers and phones: an authenticated local client calls `auth.pair.create`;
  the remote client redeems the single-use short-lived code with `auth.pair.redeem` and receives a
  scoped token (the same UX idea as OpenCode's pairing code, Verified).
- WebSocket handshake enforces `Origin`; tokens are never in URLs.
- Mobile clients should expect long disconnects: replay and snapshots, not live streams, are the
  consistency mechanism.

## 10. Tests

| Test | Acceptance |
|---|---|
| Three clients attach, one disconnects; others unaffected | AC-003 |
| Killing the real client process leaves runtime running; a new client replays events | AC-002, AC-006 |
| Approve/reject race resolved atomically across two clients | AC-009, AC-010 |
| Duplicate command submission from two clients with same key creates one turn | AC-019 |
| Non-Rust client (scripted JSON-RPC over WebSocket) completes an end-to-end session | AC-014 |
| TUI uses only `craft-client` and `craft-protocol` (dependency check) | AC-017 |
