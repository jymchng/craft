# ADR 0022: Daemon-wide feed ordering (`feed.*`)

- Status: Accepted
- Date: 2026-12-02
- Related: ADR 0003 (event delivery), 0011 (unit of work and outbox), 0012 (SQLite schema
  conventions), 0015 (ephemeral stream delivery); `docs/tui/agent-hub-research.md` §10.12 items
  1-4, 8, 9, 14; `docs/architecture/event-architecture.md` §13; `docs/api/events.md` ("Feed")

## Context

The TUI agent hub (and any web, mobile or IDE overview) needs to know what happens in **every**
session the principal can see: status changes, turn start and end, approvals requested and
decided, child agents, an activity line, usage, and a per-principal "needs you" state. Today a
client must poll `session.list` and call `permission.list` per waiting session, because
`session.subscribe` is per session and its ordering is per session: the event `sequence` is gap
free inside one session and undefined across sessions (ADR 0003, event-architecture §1.3).

A daemon-wide stream needs a **total order** a client can resume from with one cursor, and the
replay must come from durable history: an ephemeral broadcast alone would lose everything that
happened while the client was disconnected (CLAUDE 9).

Options considered:

1. **A global sequence on every event** (a new `events.global_sequence` column allocated in the
   append transaction). Gives a total order of all events, but every append pays for it, the
   feed would replay deltas-of-interest out of every event type (items, tool output pointers,
   provider invocations), and per-principal facts (seen markers, preferences) are not session
   events at all. It also changes the hottest table and the event-store contract that every
   backend and the remote worker path implement.
2. **Use the outbox id** (`outbox.id` is `AUTOINCREMENT` in commit order). It is a delivery
   mechanism: rows are marked delivered and may be purged; it carries no principal entries; and
   coupling a public cursor to the relay's bookkeeping would make relay maintenance a protocol
   change.
3. **A dedicated feed table written by a projection of committed events** (chosen).

## Decision

1. **`hub_feed` is a durable projection with its own store-wide order.** Each row has
   `feed_sequence INTEGER PRIMARY KEY AUTOINCREMENT`. SQLite has one writer, so ids are assigned
   in commit order; `AUTOINCREMENT` never reuses an id, even after retention deletes rows (the
   high-water mark stays in `sqlite_sequence`). `feed_sequence` is the public cursor of
   `feed.subscribe` / `feed.replay`. Unlike the session `sequence` it **may have holes**
   (retention, a rolled-back write, entries the caller cannot see); readers never rely on
   contiguity.

2. **Only hub-relevant facts are projected**, summarised: `session_created`, `session_status`,
   `session_updated` (title), `session_archived`, `turn_started`, `turn_ended`,
   `permission_requested`, `permission_decided`, `agent_spawned`, `agent_completed`, `activity`
   (tool start/finish, runtime recovery). Two **principal-scoped** kinds are written by the
   service directly: `attention` (`session.mark_seen`) and `preferences`
   (`hub.preferences.set`). No deltas, items or tool output reach the feed.

3. **The projection is driven by the outbox relay**, after the session hub
   (`FanoutSink { primary: SubscriptionHub, projector }`). It is **idempotent per session**:
   `hub_session_state.projected_sequence` is compared and advanced in the same transaction that
   appends the feed rows and stores the activity line and usage aggregate
   (`HubStateStore::project`), and a unique index `(session_id, event_sequence)` backs it up. The
   relay is at-least-once; a redelivered batch changes nothing. A transient store failure fails
   the relay pass (retried); a permanent one is logged and that batch's projection is skipped,
   so one bad event cannot block event delivery for every session.

4. **Replay → high-watermark → live**, exactly like `session.subscribe`: register the live
   receiver, read the head `H` (`sqlite_sequence`), validate the cursor, replay `(after, H]`
   from `hub_feed` in pages, emit the live switch, then deliver buffered live entries
   de-duplicated by `feed_sequence`. A live entry that is not `cursor + 1` makes the consumer
   re-read `(cursor, entry]` from the store before delivering it (two writers may publish out of
   commit order; holes exist), so the channel is never trusted for completeness.

5. **Visibility is enforced per entry at delivery.** Rows carry `owner_id`, `project_id`
   (session entries) or `principal_id` (principal entries). A session entry is visible to the
   owner, operators and holders of a session or project grant; a principal entry only to that
   user. Coverage (`through_feed_sequence`) advances over invisible entries so cursors stay
   monotonic without revealing anything. The workspace filter uses the denormalised
   `workspace_path` with a component-wise prefix match.

6. **Cursor semantics.** `after > head` is `cursor_invalid` (-32007). `after` below the retained
   floor (`after + 1 < MIN(feed_sequence)`, or every row up to the head pruned) is
   `cursor_expired` (-32008): reload with `session.list` and subscribe from the head. Absent
   `after_feed_sequence` on `feed.subscribe` means live from the head; `0` replays the retained
   feed. Retention is explicit (`OverviewService::prune_feed`, operator only); nothing prunes
   automatically yet.

7. **Backpressure.** Each live subscriber has a bounded queue (1024 entries); overflow
   terminates the subscription with a `system.notice` `resync_required` carrying the cursor
   (`feed: true`). At most 1024 feed subscriptions exist daemon-wide. A connection whose
   outbound queue fills is closed as a slow consumer, as for `event.notify`.

8. **Per-principal state lives next to the feed**: `hub_seen` (monotonic seen markers) and
   `hub_preferences` (validated JSON document, compare-and-set on `revision`). Attention is
   derived, never stored: `needs_approval` / `needs_input` from the session status;
   `failed` / `completed_unseen` while the principal's seen marker is below the sequence at
   which the session entered that status (`hub_session_state.status_sequence`). Sessions
   projected before the migration have no status sequence and count as seen, so an upgrade never
   floods the attention list.

9. **Separate port.** `HubStateStore` is not part of the `Ports` bundle: it is a projection and
   per-principal store, never a source of truth, and workers never use it. The composition root
   passes it with `Services::with_hub_state`; without it every hub method answers `unsupported`
   and the old behaviour is unchanged.

10. **Migration numbering.** The schema is `0011_hub.sql`, a deliberately high number because
    `0002`, `0003` and `0010` may land from parallel branches. The runner applies every
    unapplied embedded version in ascending order (not only versions above the highest applied
    one), the read-only check reports a missing lower version, and the pre-migration backup is
    named `.pre-migration-v<applied>-m<first pending>.bak` in that case.

## Consequences

- One small write per hub-relevant event (not per event), in the relay, off the request path.
  The feed lags commit by the relay latency (milliseconds); `session.list` / `session.get`
  annotations read the same projection and are eventually consistent the same way.
- Usage on existing sessions is backfilled by the migration from retained `turn.completed`
  events; turns whose events were archived before the migration are not counted.
- A multi-node deployment needs a shared notifier (as for ADR 0003 §11); the store order stays
  authoritative.
- Follow-ups: automatic feed retention, a `session.list` `needs_attention` filter and
  `workspace_path_prefix`, notification routing per client (§10.12 item 13), child counts.
