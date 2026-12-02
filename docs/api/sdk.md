# Rust SDK (`craft-client`)

The official Rust client library of craft (PRD 9.7). It is a **protocol client
and nothing else**: it depends on `craft-protocol` and on no other craft crate
(AC-014, enforced by `crates/craft-client/tests/no_internal_deps.rs`), so
everything it does can be done by a client written in any language from
[protocol.md](protocol.md), [requests.md](requests.md), [events.md](events.md)
and [errors.md](errors.md). The TUI, the CLI and automation use the same crate
as external applications.

* Crate: `crates/craft-client`; API docs: `cargo doc -p craft-client --open`.
* Features: `http` (HTTP request/response transport), `tls` (`wss://` through
  rustls). Both are off by default.
* Companion documents: [protocol.md](protocol.md) (framing, handshake),
  [events.md](events.md) (delivery and gap rules the SDK implements),
  [errors.md](errors.md) (the error taxonomy the SDK maps),
  [compatibility.md](compatibility.md) (version negotiation).

## Architecture

```mermaid
flowchart TB
    app["application<br/>(TUI, CLI, bot, test)"]
    subgraph client["Client (cheap to clone)"]
        api["api: typed namespaces<br/>client.sessions().create(..)"]
        pipe["call pipeline<br/>ids, meta, idempotency keys, retries"]
        subs["subscriptions<br/>replay -> live, dedupe, gaps, acks, resync"]
        srv["server requests<br/>handler + capability gating"]
        sup["supervisor<br/>reconnect, re-hello, re-auth"]
    end
    subgraph link["Link = one connection"]
        w["writer task<br/>bounded queue + control queue"]
        r["reader task<br/>responses, events, server requests"]
    end
    tr["Transport<br/>WebSocket | Unix socket | named pipe | in-memory | HTTP"]
    app --> api --> pipe --> w
    app --> subs
    r --> subs
    r --> srv
    sup --> link
    w --> tr
    tr --> r
```

* A **`Transport`** is a reusable connector. `connect()` yields a duplex of
  framed JSON-RPC messages (`FrameSink` / `FrameStream`); it never interprets
  them. The client reconnects by calling it again.
* A **link** is one live connection: a writer and a reader task, a pending
  table (request id to waiter) and two bounded queues. The **supervisor**
  replaces a dead link, with backoff, and publishes the connection state that
  requests and subscriptions watch.
* Every task is owned. The supervisor and subscriptions live in the client's
  `JoinSet`, link tasks in a `JoinSet` owned by the supervisor, server-request
  handlers in a `JoinSet` owned by the reader. All stop through one
  `CancellationToken`; `Client::close` joins them under a deadline and dropping
  the last handle aborts them. `Client::stats().live_tasks` is the leak
  detector used by the tests.

### Transports

| Transport | Type | Framing | Notes |
|---|---|---|---|
| WebSocket | `WebSocketTransport` (`ws://`, `wss://` with `tls`) | one text frame per message | Ping/pong keepalive (default 15 s ping, 45 s idle timeout). Bearer token goes in the upgrade `Authorization` header, never in the URL. |
| Unix socket | `UnixTransport` (`unix:///path`, unix only) | newline-delimited JSON (`\n`, CRLF and blank lines tolerated, 16 MiB line limit) | `local_owner` authentication. |
| Named pipe | `NamedPipeTransport` (`pipe://name`) | newline-delimited JSON | **Untested.** Implemented with `tokio::net::windows::named_pipe` under `cfg(windows)` only; the code has never been compiled or run in this repository's Linux CI. Everywhere else it returns `TransportError::Unsupported`. |
| In-memory | `memory_pair()` | JSON text over channels | Tests and embedding: the server side is a `MemoryAcceptor` yielding a `MemoryPeer` per connection. |
| HTTP | `HttpTransport` (`http://`, feature `http`) | `POST` body = one message, response body = one response | No server push: subscriptions and server-initiated requests are unavailable (`SubscriptionError::Unsupported`). Bearer token on every request; `auth.authenticate` is skipped because the connection holds no state. Cancellation aborts the local POST. |

`Endpoint::parse` accepts `ws://`, `wss://`, `http://`, `https://`,
`unix:///path`, absolute paths, `pipe://name` and `\\.\pipe\name`.

## Connecting and authenticating

```rust
use craft_client::{Auth, Client, ConnectOptions, Endpoint, Secret};

let options = ConnectOptions::new(Endpoint::parse("ws://127.0.0.1:7777/rpc")?)
    .with_auth(Auth::Token(Secret::new(std::env::var("CRAFT_TOKEN")?)))
    .with_capabilities(CapabilitySet::try_from_names(["session.subscribe", "streaming"])?);
let client = Client::connect(options).await?;
let info = client.server_info();      // negotiated version + capabilities, principal
```

`Client::connect` performs, in order:

1. transport connect (bounded by `connect_timeout`);
2. `client.hello` with the client identity (`ClientType::Sdk` by default), the
   supported protocol range (`VersionRange::current()`), declared capabilities,
   `required_server_capabilities` and, after a reconnect, `resume_client_id`;
3. validation of the answer (selected version inside the client's range, the
   server offers every required capability);
4. `auth.authenticate`: `Auth::LocalOwnerSocket` sends `local_owner`,
   `Auth::Token` sends `api_token`, `Auth::None` skips it (only public methods
   work). After a reconnect the cached `session` credential is tried first and
   the configured credentials are the fallback.

`ConnectOptions` fields: `endpoint`, `auth`, `client_info`, `capabilities`,
`required_server_capabilities`, `protocol`, `request_timeout` (30 s),
`connect_timeout` (10 s), `reconnect`, `retry`, `correlation_ids`,
`auto_idempotency_keys` (true), `send_queue` (256), `websocket`,
`server_request_handler`, `server_request_timeout` (5 min),
`max_server_requests` (16), `close_deadline` (5 s). The struct is
`#[non_exhaustive]`; use `ConnectOptions::new(endpoint).with_*`.

**Secrets** are wrapped in `craft_client::Secret` (`Debug` prints
`Secret(<redacted>)`). `Debug` of `Endpoint`, `ConnectOptions` and the
transports strips URL userinfo and query strings, and transport errors never
embed credentials. The SDK has no dependency on `craft-observability`.

Connect failures are structured:

| Failure | Error |
|---|---|
| unreachable | `ClientError::Transport(TransportError::Connect)` |
| no common protocol version | `ClientError::VersionNegotiation { error }`; `error` is the server's `-32011` with `details.hint` = `upgrade_client` / `upgrade_server` |
| missing required server capability | `ClientError::Rpc` with kind `unsupported_capability` (`details.missing`) or `ClientError::CapabilityMismatch` |
| bad credentials | `ClientError::Rpc` with kind `authentication` |

## Typed calls

Every method of the registry has a typed wrapper under a namespace accessor:
`system()`, `auth()`, `clients()`, `projects()`, `workspaces()`, `sessions()`,
`turns()`, `items()`, `permissions()`, `runtimes()`, `agents()`, `processes()`,
`providers()`, `models()`, `tools()`, `skills()`, `workflows()`, `artifacts()`,
`events()`, `diagnostics()`, `transcripts()`, `executions()`,
`provider_invocations()`, `tool_invocations()`, `traces()`, `spans()`,
`checkpoints()`, `replays()`, `retention()`, `redaction()`.

```rust
let created = client.sessions().create(SessionCreateParams { title: Some("fix flaky test".into()), ..Default::default() }).await?;
let started = client.turns().start(TurnStartParams { session_id: created.session.id.clone(), input, ..Default::default() }).await?;
let health = client.system().health().await?;                 // parameterless methods take no argument
let page = client.sessions().list(Default::default())
    .timeout(Duration::from_secs(5))                           // per-call options on the builder
    .await?;
```

A wrapper returns an `ApiCall` (`IntoFuture`); `.with(CallOptions)`,
`.timeout`, `.idempotency_key`, `.correlation_id` and `.retry` refine it.
The wrappers are generated by one declarative macro from a table of
`(function, wire name, request variant, params, result)` rows;
`crates/craft-client/tests/api_coverage.rs` fails if the table is not exactly
`Method::ALL` or a wire name differs from the registry. `session.subscribe` is
exposed as `sessions().subscribe_raw` for completeness; use
`Client::subscribe_session` instead.

Escape hatches: `Client::call(Request)`, `call_with(Request, CallOptions)`,
`call_detailed` (also returns `meta.idempotent_replay`, the attempt count and
the keys used) and `start` (returns a `PendingRequest` that can be cancelled).

### Request metadata

Every request carries `meta.correlation_id` (generated, or from
`CorrelationIdGenerator`, or per call) and `meta.protocol_version` (the
negotiated one). `keyed` methods also carry `meta.idempotency_key`.

### Idempotency and retries

| Class | Retried on transient errors | Idempotency key |
|---|---|---|
| `read_only` | yes | optional |
| `natural` | yes | optional |
| `keyed` | **only with a key** | generated if absent (`auto_idempotency_keys`), **the same key on every attempt** |

A failure is transient (`ClientError::is_retryable`) when it is a lost
connection, a timeout, or an RPC error with `retryable: true`.
`tool_failure` and `execution_failure` are never retried, whatever the server
says (they may be destructive). `retry_after_ms` is a lower bound for the delay.
The default is 3 attempts with jittered exponential backoff
(100 ms, doubling, capped at 5 s, `Jitter::Equal`); change it per connection
(`RetryPolicy`), per call (`.retry(..)`) or disable it (`RetryPolicy::none()`).
A `keyed` call whose caller disabled automatic keys is never retried.

### Cancellation and timeouts

Each attempt has a deadline (`request_timeout`, default 30 s, covering queueing
and waiting). On expiry the future resolves to `ClientError::Timeout`. In every
cancellation case (timeout, dropping the future, `PendingRequest::cancel`) the
SDK sends `$/cancelRequest {id, reason}`, removes the pending entry and ignores
a late response: the pending table cannot leak. The cancel travels on a
separate control queue so it is not stuck behind a request backlog.

### Backpressure

Requests wait on a bounded queue (`send_queue`, 256); when it is full the
caller waits until its request timeout. Control messages (cancellations, acks,
replies to server requests) use a second bounded queue and are dropped, with a
debug log, when it is full (all are best effort or superseded). Nothing grows
without bound.

## Subscriptions

```rust
use futures::StreamExt;

let mut sub = client
    .subscribe_session(session_id, SubscribeOptions::default().after_sequence(last_seen))
    .await?;
while let Some(item) = sub.next().await {
    match item? {
        SessionEvent::Event(event)   => apply(event),          // once, in order
        SessionEvent::Live { .. }    => mark_caught_up(),
        SessionEvent::Reconnecting { attempt, .. } => show_offline(attempt),
        SessionEvent::Reconnected { resumed_after } => show_online(),
        SessionEvent::Resynced { snapshot, .. } => rebuild_state(*snapshot),
        // Live-only token deltas / tool output (needs the `streaming` capability).
        SessionEvent::Stream(update) => render_live(update),
        // `SessionEvent` is `#[non_exhaustive]`: keep a wildcard arm.
        _ => {}
    }
}
```

`SessionSubscription` is a `Stream<Item = Result<SessionEvent, SubscriptionError>>`
that ends after yielding at most one error. Several subscriptions (also to the
same session) share one connection. Dropping the stream, or
`SessionSubscription::close().await`, flushes the final acknowledgement and
sends `session.unsubscribe`. A live subscription keeps the connection alive
even if every `Client` handle was dropped.

### The flow (PRD 8.4, events.md)

1. `session.subscribe {after_sequence}` (omitted means "from the head"; the
   server's `SubscribeResult` is available as `sub.info()`).
2. `event.notify` batches with `phase: replay` arrive; their events are
   delivered in order.
3. The empty `phase: live` batch is the switch marker: `SessionEvent::Live`.
4. Live batches follow, contiguous with the replay.
5. The SDK acknowledges (`event.ack`) what the **consumer has polled**, in
   batches (`AckMode::Auto(AckPolicy { every_events: 50, max_delay: 2 s })`, or
   `AckMode::Manual` with `sub.ack(sequence)`). Acks are notifications, so a
   crashed consumer re-receives events it did not get to process:
   at-least-once with idempotent consumption, never exactly-once.

### Ordering, duplicates and gaps (PRD 8.5)

The SDK feeds every batch through `craft_protocol::GapDetector` (so the rules
are the protocol's, not a re-implementation):

| Observation | Behavior |
|---|---|
| in order | delivered; the cursor advances |
| duplicate (`through <= last`) | dropped silently |
| gap (`after_sequence > last`, including an empty marker that skips ahead) | `event.replay {after_sequence: last}` (paged while `has_more`); events are delivered from the replay result; a later redelivery of the overtaking batch is a duplicate |
| replay says `cursor_expired` / `cursor_invalid` | `event.snapshot`, the detector is rebased on `snapshot.last_event_sequence`, `SessionEvent::Resynced` is emitted, delivery continues after the snapshot |
| batch violating the rules (`EventBatch::validate`) | the stream ends with `SubscriptionError::InvalidBatch` |
| repair does not converge (`max_recovery_attempts`, default 5) | `SubscriptionError::GapUnrecoverable` |

A subscription whose initial cursor is expired or invalid (for example one
persisted before compaction) is repaired the same way: the first item is
`Resynced`, then `Live`. Set `resync_with_snapshot = false` to get the server's
error instead.

Events are delivered as `EventEnvelope`s with the payload as JSON; decode with
the typed payloads of `craft_protocol::events` and skip unknown event types.

### Live stream updates

Token deltas, tool and process output and agent progress are **ephemeral**
([events.md](events.md#ephemeral-stream-updates)): the server sends them in
`stream.notify`, outside the durable sequence space. Declare the `streaming`
capability when connecting to receive them:

```rust
let caps = CapabilitySet::try_from_names(["streaming"])?;
let client = Client::connect(ConnectOptions::new(endpoint).with_capabilities(caps)).await?;
```

They surface as `SessionEvent::Stream(StreamUpdate)`, interleaved with durable
events in arrival order. `SessionEvent` is `#[non_exhaustive]`, so adding the
variant is source compatible for code that has a wildcard arm (code that
matched it exhaustively inside this crate's own tests did not exist outside).

| Property | Behaviour |
|---|---|
| Sequence space | None. `last_sequence()` and `event.ack` never move for a stream update; `SubscribeOptions::after_sequence` is unaffected. |
| Replay | Never: not after a reconnect, not for a late subscriber. Only updates produced while the subscription is live arrive. |
| Duplicates | Dropped by `stream_seq` (`craft_protocol::events::StreamSequencer`). |
| Loss | The next update of the affected entity has `gap == true`. Set by the server when it dropped updates for a slow connection, and by the SDK when it saw a `stream_seq` jump, when the consumer's buffer was full, after a reconnect/resubscription, or when the first update seen for an entity is not its first (late join). |
| Backpressure | None. When the subscription's buffers are full a stream update is dropped (`SessionSubscription::stream_updates_dropped()`); durable events are never dropped for it and never wait behind it. |
| Unknown `kind` | Passed through untouched (`StreamUpdate::is_known_kind()`). |

`ItemTextTracker` turns this into text. It combines three sources, in order of
authority: `item.completed` (final, replaces everything), a **durable snapshot**
of an in-progress item (`item.updated`, or the result of `item.get`), and live
`item.delta` updates:

```rust
let mut tracker = ItemTextTracker::default();
while let Some(event) = sub.next().await {
    let event = event?;
    for id in tracker.apply_session_event(&event) {
        // The refetch hook: the text has a hole (lost deltas, late join).
        if tracker.state(&id) == Some(TextState::NeedsRefetch) {
            let fetched = client.items().get(ItemGetParams { item_id: id.clone() }).await?;
            tracker.apply_item(&fetched.item);
        }
        render(&id, tracker.text(&id), tracker.state(&id));
    }
}
```

Rules it implements (all by byte `offset`, so they are idempotent):

* a delta that starts at or before the end of the known text contributes only
  its new suffix: duplicates and deltas **older than a snapshot** are ignored;
* a delta beyond the end of the known text opens a hole: the item becomes
  `TextState::NeedsRefetch` and the delta is parked (bounded: 64 fragments or
  1 MiB per item) instead of being discarded;
* a snapshot **never shortens** text it agrees with (the durable snapshot is
  usually behind the live text); when it is longer or disagrees it replaces the
  text and parked deltas that now fit are spliced on;
* a snapshot may be older than the parked deltas, so one refetch does not always
  close the hole. `apply` returns the id again when the durable snapshot notice
  arrives: `message.updated` with `MessageEventPayload.snapshot`
  (`through_stream_seq`, `text_bytes`; the notice carries no text, and
  `message.*` events need the `transcript.read` capability), or an
  `item.updated` when a producer emits one. `item.completed` settles the item
  in any case;
* `SessionEvent::Resynced` marks every unfinished item `NeedsRefetch`
  (`invalidate_streaming`), because a finalizing event may have been skipped.
  After a plain reconnect nothing is reset: the offset rule finds any hole by
  itself, and `gap` announces it;
* deltas of a completed, failed or cancelled item are ignored.

`tracker.needs_refetch()` lists the items with an open hole at any time.
`apply` also understands sequenced `item.delta` events, which exist in event
logs written before `stream.notify`.

### Reconnection

When the connection is lost (transport error, EOF, keepalive timeout) the
supervisor reconnects with jittered exponential backoff
(`ReconnectPolicy`: 200 ms doubling to 10 s, unlimited attempts by default)
and repeats the handshake: `client.hello` with `resume_client_id`, then
`auth.authenticate` with the cached session credential. Fatal errors during a
reconnect (no protocol overlap, bad credentials, missing capability) stop the
loop and close the client; they are not retried forever.

Each subscription sees:

1. `SessionEvent::Reconnecting { attempt, cause }` as soon as the loss is
   noticed (and again per attempt);
2. after the new link is up, `session.subscribe` from the **last delivered
   sequence** (`after_sequence = last`), so the server replays exactly what was
   missed (a cursor that expired meanwhile becomes `Resynced`);
3. `SessionEvent::Reconnected { resumed_after }`, then replayed events, then
   `Live` again.

There is never a silent gap: if the client closes or gives up reconnecting, the
stream ends with `SubscriptionError::ConnectionClosed`. Requests issued while
reconnecting wait (up to their timeout) for the new link; requests that were
in flight when the connection broke fail with a transport error and are
retried only if their idempotency class allows it. Randomized tests
(`tests/subscriptions.rs`) drop the connection at arbitrary points and assert
that the consumer sees exactly `1..=head`, in order, with no duplicate.

### Slow consumers

Two bounded buffers sit between the socket and the consumer: batches
(`route_buffer`, 64) and events (`buffer`, 1024). When the consumer stops
polling, the reader task **waits** for space (this applies backpressure to the
socket and delays other traffic of this connection) for at most
`slow_consumer_timeout` (10 s). If space does not appear the subscription is
closed: the consumer drains the buffered prefix, then receives
`SubscriptionError::SlowConsumer`. The server-side subscription is removed with
`session.unsubscribe`. Memory is bounded; resubscribe from `sub.last_sequence()`
to continue.

### The daemon-wide feed and connection state

`client.feed().subscribe(..)` / `client.feed().replay(..)` are the typed `feed.*` calls;
`client.feed_notifications()` yields every `feed.notify` batch of this client's feed
subscriptions as `FeedStreamItem::Batch`. Create the stream **before** subscribing (it only
receives batches sent after it exists). The local fan-out is bounded (1024 batches per listener):
a listener that falls behind gets `FeedStreamItem::Lagged { skipped }` and resumes with
`feed.replay` (or a new `feed.subscribe`) from the last `through_feed_sequence` it applied. After
a reconnect, subscribe again with that cursor; the server keeps the feed durably
([events.md](events.md#daemon-wide-feed)).

`client.connection_states()` yields the current `ConnectionState` and then every change, so a
UI waits on it instead of sampling `connection_state()` on a timer (agent hub §10.12 item 15).

## Server-initiated requests and presence

`ServerRequestHandler` (set with `ConnectOptions::with_server_request_handler`
or `Client::set_server_request_handler`) answers `permission.request` and
`input.request`; `client.ping` is answered by the SDK.

* **Capability gating**: a handler is invoked only when the matching capability
  (`interactive_approval`, `message.input`) was declared by the client *and*
  negotiated (offered by the server). Otherwise the SDK answers `-32009`
  itself and the handler is never called.
* **No handler** means `-32601`: an approval is never implied; the durable
  approval stays `pending` and any approver can decide it with
  `permission.approve` / `permission.reject`.
* **Deadlines**: [events.md](events.md) defines no client-side deadline for a
  server request (an unanswered approval simply expires server-side). The SDK
  therefore enforces `server_request_timeout` (default 5 min) so a stuck
  handler cannot leak a task; on expiry, or when the server cancels the request
  with `$/cancelRequest`, the handler's `ServerRequestContext::cancelled()`
  fires and the request is answered with `-32012 cancelled`, never with an
  approval.
* **Concurrency**: at most `max_server_requests` (16) handlers run at once;
  further requests get `-32013 unavailable`.
* `Client::presence()` is a stream of `presence.notify` updates. Presence is
  informational and non-durable: the stream is bounded (64) and a listener that
  falls behind skips the oldest updates.

## Errors

`ClientError` (`thiserror`):

| Variant | Meaning |
|---|---|
| `Transport(TransportError)` | connect failed, connection lost, keepalive timeout, framing violation, HTTP status |
| `Protocol(String)` | the peer sent something that is not valid protocol (result not matching the method schema) |
| `Rpc(RpcError)` | JSON-RPC error from the server. `code`, `message` and the raw `data` (`kind`, `retryable`, `retry_after_ms`, `details`) are preserved: `err.rpc_error()`, `err.kind()`, `err.is_retryable()`, `err.retry_after()` |
| `Timeout { method, after }` | no response in time; the request was cancelled |
| `Cancelled` | cancelled locally |
| `Closed` | the client is closed or gave up reconnecting |
| `VersionNegotiation { error }` | no protocol overlap; `error` is the server's structured `-32011` |
| `CapabilityMismatch { missing }` | the server lacks required capabilities |
| `Subscription(SubscriptionError)` | `SlowConsumer`, `ConnectionClosed`, `Rejected`, `InvalidBatch`, `GapUnrecoverable`, `Unsupported` |
| `Config(String)` / `Unsupported(String)` | unusable options / not available on this transport or build |

Match on `kind()`, never on `message`. A method that needs a capability that
was not negotiated fails locally with the same `unsupported_capability` error
the server would send, without a round trip.

## Testing against the SDK

`crates/craft-client/tests/support` contains an in-process fake JSON-RPC server
(not the real server) over WebSocket, Unix socket and the in-memory duplex. It
answers hello/auth, keeps a per-session event log with subscribe, replay,
snapshot and ack, and can inject duplicates, gaps and reordering, drop
connections, delay or swallow requests and send server-initiated requests.
Embedding applications can use `transport::memory_pair` the same way.

## Writing a client in another language

Nothing in the SDK is privileged; this is the checklist a TypeScript, Python or
Kotlin client needs (the golden fixtures in
`crates/craft-protocol/tests/fixtures` are the conformance corpus):

1. **Framing**: WebSocket text frame per message, or newline-delimited JSON on
   a Unix socket / named pipe, or `POST` per message over HTTP. No batches.
2. **Handshake**: send `client.hello {client, protocol: {min, max},
   capabilities, resume_client_id?}`; take `protocol_version`, `capabilities`
   (negotiated) and `server` from the result; stamp `meta.protocol_version` on
   every later request. Send `auth.authenticate` before anything but
   `system.health`, `system.version`, `client.hello`.
3. **Requests**: JSON-RPC 2.0 with named params; unique ids per connection;
   `meta.correlation_id` on everything; `meta.idempotency_key` on `keyed`
   methods (the method table in [requests.md](requests.md) gives the class).
4. **Responses**: match by id (they arrive in any order). Errors carry
   `error.data.kind` / `retryable` / `retry_after_ms` / `details`; switch on
   `kind`.
5. **Timeouts and cancellation**: on timeout or abandonment send the
   notification `$/cancelRequest {id}` and forget the id.
6. **Retries**: only `read_only`, `natural` and keyed-with-the-same-key calls,
   only for `retryable` errors, honour `retry_after_ms`, add jitter, never
   retry `tool_failure` / `execution_failure`.
7. **Subscriptions**: `session.subscribe {session_id, after_sequence}`; handle
   `event.notify` batches (`phase`, `after_sequence`, `through_sequence`,
   `events`); track the last processed sequence; drop `through <= last`;
   on `after > last` call `event.replay`; on `-32008` / `-32007` call
   `event.snapshot`, rebase and resubscribe; acknowledge with `event.ack`
   (notification) after processing; unknown event types are skipped.
   If you declared `streaming`, also handle `stream.notify`: per entity, drop
   `stream_seq <= last`, apply `item.delta` payloads by `offset`, and on
   `gap: true` or a `stream_seq` jump refetch the entity (`item.get`). Never
   derive a cursor from it and never wait for a replay of it.
8. **Reconnect**: backoff with jitter, `client.hello` with `resume_client_id`,
   re-authenticate (the `session` credential is cheap), resubscribe with
   `after_sequence = last processed`, and tell the user the stream was
   interrupted.
9. **Server requests**: answer `client.ping`; implement `permission.request` /
   `input.request` only if you declared `interactive_approval` / `message.input`;
   honour `$/cancelRequest` for requests the server sent you.
10. **Never** treat the connection as the session: closing it stops nothing.

## Known limitations

* The named pipe transport is untested (see above).
* The HTTP transport has no streaming (no SSE consumer yet); use
  `event.list` / `event.replay` to poll.
* Requests cancelled while queued behind a full control queue lose their
  `$/cancelRequest` (the slot is still freed locally).
* The SDK is verified against a fake server; the streaming path is also covered
  end to end against the real server in `crates/craft-server/tests/stream_e2e.rs`.
* `ItemTextTracker` tracks text only. Tool-call-argument deltas
  (`field != "text"`), tool/process output and agent progress are delivered as
  `SessionEvent::Stream` for the application to render.
