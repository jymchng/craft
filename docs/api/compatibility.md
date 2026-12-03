# Versioning, compatibility and deprecation

PRD 9.6 and AC-023. This policy is what makes "a supported client keeps working
against a compatible server" testable.

## Three version axes

| Axis | Where | Meaning | Changes when |
|---|---|---|---|
| **Protocol version** | `ProtocolVersion` integer; `client.hello`, `meta.protocol_version`, `system.version` | Version of the request/response/notification contract | A **breaking** change |
| **Schema version** | `schema_version` on DTOs and events | Version of one payload schema | Rarely: only when a payload cannot evolve additively |
| **Capabilities** | `CapabilitySet` strings | Optional features and render abilities | Any time; additive |

The current protocol version is `1` (`craft_protocol::PROTOCOL_VERSION`). A server
advertises a `VersionRange` (`min..=max`); a client sends the range it can speak.

## Negotiation

`client.hello` carries the client's range; the server picks the **highest version
in both ranges** (`craft_protocol::version::negotiate`). With no overlap the call
fails with `-32011 unsupported_protocol_version` and `details`
`{client:{min,max}, server:{min,max}, hint:"upgrade_client"|"upgrade_server"}`.
The agreed version is returned as `protocol_version` and the client stamps it in
`meta.protocol_version`; a server rejects requests whose stamp differs.

| Client | Server | Result |
|---|---|---|
| 1..=1 | 1..=1 | 1 |
| 1..=3 | 1..=1 | 1 |
| 1..=5 | 2..=4 | 4 |
| 1..=2 | 3..=4 | `-32011`, `upgrade_client` |
| 5..=6 | 1..=4 | `-32011`, `upgrade_server` |

Capabilities are negotiated in the same call: the result's `capabilities` is the
intersection of the client's and the server's sets. A client may list
`required_server_capabilities`; if any is missing the call fails with
`-32009 unsupported_capability` (`details.missing`).

## What is a breaking change

Breaking (requires a new protocol version):

* removing or renaming a method, field, event type, enum value, error code or
  capability that was documented;
* changing the type, units or meaning of a field;
* making an optional request field required, or tightening validation of
  previously valid input;
* changing ordering, delivery, idempotency or atomicity guarantees;
* changing the encoding of identifiers in an incompatible way (prefixes are part
  of the contract; the *body* of an id is opaque and may change freely).

## What is additive (not breaking)

Allowed within a protocol version, without a bump:

* new methods and namespaces;
* new **optional** request fields (with a default that preserves old behaviour);
* new response fields and new fields in event payloads and DTOs;
* new event types and new item kinds;
* new values of forward-compatible enums;
* new error codes inside the reserved ranges, new `ErrorKind`s and new
  `details` members;
* new capabilities and new transports.

## Additive revision: debugging, transcript and replay surface

The PRD 04 surface was added **within protocol version 1**: `PROTOCOL_VERSION`
is unchanged and every existing method, field, event type and error code behaves
as before. What was added, and why none of it is breaking:

| Addition | Compatibility notes |
|---|---|
| 25 methods (`transcript.*`, `execution.*`, `provider_invocation.*`, `tool_invocation.*`, `trace.get`, `span.get`, `checkpoint.*`, `replay.*`, `diagnostics.export`, `artifact.read`, `retention.*`, `redaction.request`) | New methods. A server that lacks them answers `-32601`; a client should consult `system.capabilities` (`methods`, `features`) first. |
| 35 event types (`execution.*`, `message.*`, `provider.invocation.*`, `provider.request.*`, `provider.first_token`, `provider.retry.scheduled`, `tool.execution.cancelled`, `permission.evaluated`, `worker.*`, `checkpoint.*`, `replay.*`) | New types. Old clients skip unknown types. Fine-grained ones are withheld from clients lacking `debug.inspect` / `transcript.read`; coverage stays contiguous. |
| `EventEnvelope`: `occurred_at`, `recorded_at`, `execution_id`, `agent_id`, `trace_id`, `span_id` | Optional fields, omitted when absent. `timestamp` stays required and equals `recorded_at`; a producer that does not know the new fields keeps working, and `EventEnvelope::occurred_at()` / `recorded_at()` fall back to `timestamp`. Rust note: `EventEnvelope` gained public fields, so struct-literal construction must name them (`None`). |
| Capabilities `transcript.read`, `debug.inspect`, `replay.create`, `replay.run`, `artifact.read`, `diagnostics.export`, `trace.read` | New capability names. Unknown ones are ignored by old peers. |
| Error codes `-32028 replay_not_allowed`, `-32029 raw_payload_access_denied`, `-32030 artifact_unavailable` (kinds `replay_not_allowed`, `raw_payload_access_denied`, `artifact_unavailable`) | New codes inside the reserved range. Old clients map unknown kinds to `unknown` and use `retryable` (false). |
| New id prefixes `exn_`, `msg_`, `pvi_`, `tli_`, `rpl_`; un-prefixed trace and span tokens | New resource kinds only. |
| New DTOs (`Execution`, `TranscriptEntry`, `ProviderInvocation`, `ToolInvocation`, `Span`, `TraceSummary`, `Checkpoint`, `ReplayManifest`, `ReplayComparison`, `TimelineEntry`, `CapturePolicy`, `RetentionPolicy`, `DiagnosticBundleInfo`, ...) | Every one carries `schema_version` and is tolerant of unknown fields and enum values (`unknown`). |
| `MethodSpec::capability` | New public field of a Rust registry type; additive for consumers of the registry. |

Existing golden fixtures are unchanged and still round-trip; new fixtures cover
each new major message.

Deprecation note for implementers of clients: `item.*` events and `Item` remain the
conversation view; `message.*` and `transcript.*` are the canonical, durable
transcript. Neither is deprecated.

## Additive revision: session controls and workspace views

Added **within protocol version 1**: `PROTOCOL_VERSION` is unchanged and every
change is additive.

| Addition | Compatibility notes |
|---|---|
| Methods `session.set_model`, `session.compact`, `session.context`, `session.usage`, `workspace.list_files`, `workspace.status`, `workspace.diff` | New methods. Older servers answer `-32601 method_not_found`; clients check `system.capabilities` (`methods`) before offering the matching command. |
| `provider.list`, `model.list` implemented | Registered since the first revision (answered `-32009` with `not_implemented`); the result types are unchanged. |
| `session.update` validates a changed model selection | A configuration whose `provider` / `model` / `reasoning_effort` differs from the stored one is checked against the provider registry like `session.set_model` (`-32003`, `details.code`). Unchanged selections, and every other field, behave as before. A server without a provider registry refuses explicit model selections. |
| Extension events `context.compacted` (new payload fields `trigger`, `tokens_before`, `tokens_after`) and `context.compaction_skipped` | Outside the typed catalog; receivers skip unknown event types (see [events.md](events.md#extension-events-outside-the-catalog)). |
| Agent and session messaging (WP11): methods `session.peers`, `session.message.send`, `session.notify_when_idle`; item kind `message`; transcript entry kind `session_message`; events `message.sent`, `message.delivered`, `message.idle_watch.subscribed`, `message.idle_watch.fired` | Additive. Older servers answer `-32601 method_not_found`. Older clients decode the item kind as `ItemKind::Other` (render `item.raw`), the entry kind as `unknown`, and skip the unknown event types. A turn's input item may now be a `message` (an idle session woken by a message): clients that render a turn's input must not assume it is a user message. `delegation_message` follow-ups to a child are `message` items in the child, no longer `user_message` items. |
| Compaction turns | A turn whose input item is a `status_update` (not a `user_message`); a `compaction_request` item since the [session-controls follow-up](#additive-revision-file-references-context-accounting-pricing-and-typed-compaction-items). `Turn.input_message_id` still names the input item. Clients that render a turn's input must not assume it is a user message. |
| Enums `ModelSource`, `WorkspaceEntryKind`, `FileListingSource`, `WorkspaceChangeKind` | Forward-compatible (`unknown` catch-all). |

## Additive revision: ephemeral stream delivery (`stream.notify`)

Added **within protocol version 1** (ADR 0015): `PROTOCOL_VERSION` is unchanged.

| Addition | Compatibility notes |
|---|---|
| Notification `stream.notify` (`StreamNotifyParams`, `StreamUpdate`, `AgentProgressStreamPayload`) | A new server-to-client notification, sent only to connections that negotiated `streaming` and subscribed to the session. A client that predates it ignores it, as every receiver must ignore unknown notifications. |
| `StreamUpdate.kind` | Open-ended string. Receivers ignore kinds they do not know; new kinds are additive. |
| SSE event name `stream` | A new named event without an `id:` line. `EventSource` clients that only listen for unnamed messages never see it; `Last-Event-ID` semantics are unchanged. |
| `ServerNotification::Stream`, `ServerNotification::required_capability` | Rust note: `ServerNotification` gained a variant, so an exhaustive `match` needs a new arm (or a wildcard). |

**Behaviour change for `streaming` clients, and why it is not breaking.**
Servers before this revision sequenced coalesced `item.delta` (and
`tool.execution.output`, `process.output`, `agent.progress`) batches as durable
events inside `event.notify`. They are now delivered **only** live, in
`stream.notify`, and are no longer written to the event log:

* no documented guarantee is withdrawn: the contract has always been that
  partial content is redundant ("`item.completed` alone suffices", see
  [events.md](events.md#streaming-partial-versus-final-content)) and that
  clients skip event types and notifications they do not handle;
* sequence numbers stay gap-free and `event.notify` coverage stays contiguous:
  the deltas simply no longer occupy sequence numbers;
* a client written against the earlier revision keeps working: it no longer
  sees incremental text (it does not understand `stream.notify`) and renders
  each item when `item.completed` arrives. To get live text back it handles
  `stream.notify`;
* event logs written before this revision still contain sequenced `item.delta`
  events. They are replayed unchanged through `event.notify` to `streaming`
  clients, so clients must keep treating `item.delta` as a valid event type.
  Mixed histories are consistent because both forms carry the same
  offset-based `ItemDeltaPayload`.

A golden fixture (`rpc_notification_stream_notify.json`) and forward-compatibility
tests (`crates/craft-protocol/tests/stream.rs`) cover the new message.

## Additive revision: checkpoints and rewind (ADR 0021)

Added **within protocol version 1**: `PROTOCOL_VERSION` is unchanged.

| Addition | Compatibility notes |
|---|---|
| Methods `session.rewind`, `session.checkpoints.list`, `files.changed` (new namespace `files`) | New methods; older servers answer `method_not_found`, and a server without a snapshot store answers `unsupported_capability`. Clients check `system.capabilities.methods`. |
| Events `session.rewound`, `files.restored`, `snapshot.pruned` | New durable event types; receivers skip types they do not know. |
| Wire enums `RewindMode`, `RewindBoundary`, `FileRestoreAction`, `FileRestoreStatus`, `FileChangeKind` | Each has an `unknown` catch-all, so values added later decode. |
| `session.fork` lineage | A fork's model context now includes the source's items up to the fork point (the documented intent of `session.fork`; previously forks started with an empty context). |

## Additive revision: agent hub (feed, attention, preferences)

Added **within protocol version 1** (ADR 0022); every change is additive and old clients keep
working unchanged.

| Addition | Compatibility notes |
|---|---|
| Methods `feed.subscribe`, `feed.unsubscribe`, `feed.replay`, `session.mark_seen`, `hub.preferences.get`, `hub.preferences.set` | New methods. Older servers answer `-32601`; a server without the hub store answers `-32009`. Check `system.capabilities` (`methods`) before relying on them, and keep the polling path as the fallback. |
| Notification `feed.notify` | Sent only to connections that called `feed.subscribe`; receivers ignore unknown notifications anyway. |
| `permission.list` without `session_id` | Previously `-32003 validation`; now lists approvals across every session the caller can observe (default `status: [pending]`, keyset cursor). Calls **with** `session_id` are unchanged. A server without the hub store keeps the old validation error. |
| `Session` fields `title_source`, `attention`, `seen_sequence`, `activity`, `usage`; `SessionSummary` fields `attention`, `activity`, `usage` | Optional, omitted when unknown (older server, or no hub store). `attention` is per calling principal. Clients that do not know them ignore them. |
| Daemon-suggested titles | A session created **without** a title (`title_source: placeholder`) may be renamed by the daemon after its first turn completes, through an ordinary `session.updated` event (`title_source: suggested`). A title given at creation or through `session.update` is never replaced. |
| Enums `Attention`, `ActivityKind`, `TitleSource`, `FeedEntryKind`, `HubGroupMode` | Forward-compatible (`unknown` catch-all). |
| SDK `Client::feed_notifications`, `Client::connection_states` | New SDK surface (feed batches; awaitable connection-state changes). `ServerNotification` gains the `Feed` variant: exhaustive matches in Rust consumers need an arm. |
| Storage migration `0011_hub` | Additive tables and one index; existing rows untouched. See `docs/architecture/persistence.md`. |


## Additive revision: agentic memory (WP12)

Added **within protocol version 1**: `PROTOCOL_VERSION` is unchanged.

| Addition | Compatibility notes |
|---|---|
| Methods `memory.list`, `memory.get`, `memory.save`, `memory.update`, `memory.delete`, `memory.restore`, `memory.revisions`, `memory.link`, `memory.changes`, `memory.export`, `memory.import` (new namespace `memory`) | New methods; older servers answer `method_not_found`, and a server without a memory store answers `unsupported_capability`. Clients check `system.capabilities.methods`. |
| Events `memory.saved`, `memory.updated`, `memory.deleted`, `memory.restored`, `memory.linked`, `memory.recalled`, `memory.claim_failed` | New durable event types, metadata only; receivers skip types they do not know. |
| Id prefix `mem_` | New resource kind only. |
| Wire enums `MemoryType`, `MemoryScopeKind`, `MemoryStatus`, `MemoryLinkRelation`, `MemoryLinkSource`, `MemoryActor`, `MemoryChangeKind`, `MemoryClaimKind`, `MemoryClaimResult`, `MemoryStatusFilter`, `MemoryImportConflict`, `MemoryImportOutcome`, `MemoryRecallTrigger` | Each has an `unknown` catch-all, so values added later decode. |
| Errors | No new codes: memory cases use existing kinds with `details.reason` (`already_exists`, `revision_conflict`, `limit_exceeded`, `invalid`, `scope_not_accessible`); `memory.changes` cursor errors carry `details.feed = "memory"` and `resync_from` instead of the session-event cursor details. |

## Server conformance fix: durable event payloads

A **server bug fix towards the documented contract**, not a protocol change.
`PROTOCOL_VERSION` is unchanged and nothing documented was altered.

Before the fix `craft-server` sent the *stored* payload of durable events on
every path. For most event types that was not the payload type this
documentation and `craft_protocol::events` define (for example `item.completed`
arrived as `{item_id, payload: {content: {text}}}` instead of
`ItemEventPayload {item}`); the [inventory](events.md#appendix-payload-inventory)
lists every type and whether it conformed. Clients written against the
documented types could not decode real events.

The server now maps every event type to its documented payload on every path
([events.md](events.md#payloads-are-wire-types-and-they-carry-state)). For
clients:

* a client written against the **documented** types starts working; nothing to
  change;
* a client that had adapted to the stored shapes must switch to the documented
  ones. No released client did; the Rust SDK's `ItemTextTracker` still accepts
  the stored `item.*` shape so that event streams recorded from older servers
  can be fed to it;
* identifiers inside payloads now use the wire prefixes everywhere (`chk_`,
  `tli_`, `msg_`, `agt_`), as the request methods already did;
* every wire `Item` (events, `item.get`, `item.list`) now carries `raw`, the
  plain-text fallback the documentation promised.

One **additive** type came with it: `MessageEventPayload.snapshot`
(`MessageSnapshotInfo {through_stream_seq, text_bytes}`), optional and absent
unless the event is the snapshot notice of a streaming message
(`message.updated`). Old clients ignore the unknown member. Golden fixture:
`event_message_updated_snapshot.json`.

Semantics worth knowing when upgrading a client: resource payloads carry the
resource as stored **at delivery time** (current state in a replay), see
[events.md](events.md#payloads-are-wire-types-and-they-carry-state).

## Additive revision: permission modes, grants and policy listing

Added **within protocol version 1**: `PROTOCOL_VERSION` is unchanged.

| Addition | Compatibility notes |
|---|---|
| Methods `session.set_permission_mode`, `permission.list_policies` | New methods; consult `system.capabilities`. |
| Event type `session.permission_mode.changed` (`PermissionModeChangedPayload`) | New type; old clients skip it. |
| `Session.permission_mode` | Optional field; absent from older servers (treat as `default`). |
| `ApprovalRequest.offered_scopes` | Optional field (`["once", ...]`); absent from older servers (treat as `["once"]`). |
| `PermissionDecisionResult.grant` (`GrantResult`) | Optional field; present only when a non-`once` scope was requested. |
| `permission.approve` with `scope` other than `once` | Previously always `unsupported_capability`; now accepted when the scope is offered, `validation_error` otherwise. |
| `PermissionEvaluatedPayload.tool_invocation_id` and `tool_name` | Now optional (were required; for an evaluation without a tool execution the server derived `tool_invocation_id` from the event id and put the category in `tool_name`, an identifier that resolved to nothing). They are now absent in that case. Rust note: the fields are `Option<_>`; struct literals and reads must adapt. New optional `tool_execution_id`, `category`, `requires_approval`. |
| `permission.*` event payloads carry the approval's snapshot | Newer `permission.*` events store a snapshot of the approval, so the documented `PermissionEventPayload { approval }` keeps `offered_scopes` and the decision even when the approval record is gone. The wire payload is exactly the documented type (see the durable event payload conformance fix above). |
| `PolicyScope::Global`, `PermissionMode`, `PolicySource` wire enums | New enum values/enums; unknown values deserialize to `unknown`. |
| `permission.requested` no longer withheld from clients without `interactive_approval` | Durable events are session history; a client that does not decide approvals simply shows them. |

**Deprecated (one release):** when grant scopes are offered,
`ApprovalRequest.request_payload_summary` is an object
`{"summary": <text>, "offered_scopes": [...]}` (the convention some clients
read before `offered_scopes` existed); otherwise it stays the plain text. Read
`offered_scopes`; the next release returns `request_payload_summary` to plain
text.

## Additive revision: delegation results and `agent.delegate`

All additions are optional members; nothing was removed or renamed.

| Change | Old clients | Old servers |
|---|---|---|
| `AgentDelegation.result` (`summary`, `structured`, `artifact_ids`, `error`) and `AgentDelegation.delivery` (`notify` / `wake_parent` / `await_in_turn`) | ignore the members | never send them (treat as `notify`, no result) |
| `AgentResultPayload` (item) gains `status`, `structured`, `artifact_ids` | ignore them; `success` and `summary` keep their meaning | never send them |
| `AgentDelegateParams.child_session_id` is now optional (absent = new child); new `agent_id`, `resume_parent` | requests that always send `child_session_id` keep their meaning | answered `agent.delegate` with not-implemented |
| `agent.inspect` fills `recent_items` and `pending_approvals` | the members existed (were empty) | empty arrays |
| `agent.spawn` accepts `new_worktree` / `branch` | the members existed (were rejected) | validation error |
| `AgentNode.activity` (description, agent type, model, depth, run, tokens, cost, started / last activity, worktree, active children) | ignore it | never send it |
| `DelegationStatus` gains `needs_input` (derived: running child waiting for approval or input) and `timed_out` (the delegation ran past its `timeout_secs`) | read `unknown` (the enum's catch-all) | never send them |
| `agent.definitions.list` (new method) | never call it | answer `method_not_found` |
| `AgentActivity` gains `tool_call_count`, `last_tool`, `last_activity_text`, `tree_total_tokens`, `tree_cost_micro_usd`, `descendants`, `active_descendants`, `color`, `deadline` | ignore them | never send them |
| `SessionSummary` gains `child_count`, `active_children` | ignore them | never send them (absent = unknown) |
| `session.usage` params `include_children` (default `false`) and result `children` | never send / ignore them | ignore the param (no `children` in the result) |
| `AgentSpawnParams.timeout_secs`, `AgentDelegateParams.timeout_secs` | never send them | ignore them (no limit) |
| `AgentProgressStreamPayload` gains `tool_call_count`, `last_tool`; `stream_seq` equals the tool-call count | ignore them | never send them |
| `UserMessagePayload.author {kind, user_id?, session_id?, delegation_id?}` (steering items) | ignore it | never send it |

## Additive revision: file references, context accounting, pricing and typed compaction items

Added **within protocol version 1**: `PROTOCOL_VERSION` is unchanged. No event
type, storage migration or worker message was added.

| Change | Old clients | Old servers |
|---|---|---|
| `TurnInput.references` (`[{kind: "file_reference", path, range?}]`, at most 16) on `turn.start` | never send it; text-only requests serialize exactly as before | ignore the unknown member (servers ignore unknown request parameters), so the model gets only the text. A client can tell: the returned `input_item` has no `file_references` |
| `UserMessagePayload.file_references` (`FileReferenceInfo`: path, kind, range, first and last line, total, size, truncated, note; no content) | ignore the member | never send it |
| An unknown `references[].kind` is refused with `-32602 invalid_params` | n.a. | n.a.: the field is new, so no previously valid input is refused |
| `SessionContextResult.auto_compact_at_tokens` and `breakdown` (`ContextBreakdown`, `ContextCategory`, `ContextCategoryKind`) | ignore them | never send them: read as unknown. `ContextCategoryKind` has an `unknown` catch-all, so categories added later decode |
| `SessionUsageResult` and `ModelUsage`: `priced`, `price_source`, `unpriced_requests` | ignore them; a zero `cost_micros` stays ambiguous for them | never send them. `priced` defaults to `false` (unknown, never "free"); absent `unpriced_requests` reads `0`, which a client must not trust while `priced` is absent |
| `WorkspaceListFilesParams.case_insensitive` (default `false`) | never send it | ignore it and match case-sensitively. Cursors of case-sensitive listings keep their earlier filter key, so cursors issued before the option existed stay valid |
| Item kinds `compaction_request` and `compaction_summary` (`ItemKind::KNOWN` now has 19 kinds) | see an unknown kind (`ItemKind::Other`) and render `item.raw`: "Compaction requested." and "Earlier conversation compacted (items a-b)." | write `status_update` items with the legacy `<!--craft.context.compact_request/v1 …-->` and `<!--craft.context.summary/v1 …-->` markers. New servers and the TUI still read those markers but never write them |
| `StatusUpdatePayload.phase` (already on the wire) now carries the stored phase (servers sent `null` before), with the value `compaction_skipped` for the durable skip record | show the record as an ordinary status line ("Compaction skipped: …") | never write the record; the skip is known only from `context.compaction_skipped` |
| Extension event `context.compaction_skipped` gains `item_id` | ignore it | never send it |

Rust notes: `TurnInput`, `UserMessagePayload`, `SessionContextResult`,
`SessionUsageResult`, `ModelUsage` and `WorkspaceListFilesParams` gained
public fields, so struct literals must name them
(`TurnInput::text` builds a text-only input). `ItemKind` and `ItemPayload` gained
variants, so an exhaustive `match` needs new arms. Forward-compatibility tests:
`crates/craft-protocol/tests/compat.rs` (`turn_input_references_are_additive`,
`context_and_usage_results_of_older_servers_still_decode`).

## Additive revision: configuration profiles (ADR 0031)

Added **within protocol version 1**: `PROTOCOL_VERSION` is unchanged. No event
type, storage migration or worker message was added.

| Change | Old clients | Old servers |
|---|---|---|
| Methods `profile.list`, `session.set_profile` | never call them | answer `-32601 method_not_found`; clients check `system.capabilities` (`methods`) before offering profiles |
| `SessionCreateParams.profile` | never send it; a server without a selection of its own creates sessions exactly as before. A daemon started with a profile (or `default_profile`) applies it to sessions created without one | ignore the unknown member, so the session starts without the profile. A client can tell: `configuration.profile` is absent from the result |
| `SessionConfig.profile` (`Session.configuration.profile`) | ignore the member | never send it. `session.update` ignores it: the label changes only through `session.set_profile`, so a client that drops the member cannot clear it |
| `ConfigProfileKeyScope` wire enum | n.a. | n.a.; unknown values deserialize to `unknown` |

Rust notes: `SessionCreateParams` and `SessionConfig` gained public fields, so
struct literals must name them or use `..Default::default()`.
Forward-compatibility tests: `crates/craft-protocol/tests/golden_profiles.rs`.

## Obligations on receivers (what makes additions safe)

Every implementation, client or server, MUST:

1. **Ignore unknown fields** in objects. The Rust types never use
   `deny_unknown_fields`.
2. **Tolerate unknown event types**: skip them, keep the cursor moving
   (`EventEnvelope::is_known_type`). Likewise ignore unknown notification
   methods and unknown `StreamUpdate.kind` values.
3. **Tolerate unknown enum values.** Status-like enums deserialize unknown strings
   to an `Unknown` variant; `ItemKind` keeps the original string in
   `ItemKind::Other`. Render generically; never crash or drop the record.
4. **Fall back for unrenderable items**: display `item.raw` (every item carries a
   serialized representation) when the kind is unknown or a capability is missing.
5. **Tolerate unknown capabilities and error kinds/codes**; use `retryable` to
   decide retry behaviour for unknown errors.
6. Treat identifiers as **opaque**; only validate the documented prefix.
7. Treat absent optional fields as "unknown / not applicable".

Servers MUST additionally ignore unknown `meta` members and unknown request
parameters, and MUST NOT change the meaning of an existing field within a
protocol version.

## Deprecation policy

1. **Announce**: the feature is marked deprecated in these docs and in
   `ServerCapabilities.deprecations` (`feature`, `replacement`,
   `removal_protocol_version`, `note`), returned by `system.capabilities` and
   `client.hello`.
2. **Support window**: a deprecated feature keeps working, unchanged, for at least
   **two minor releases and six months**, whichever is longer, and always until
   the next protocol version that drops it.
3. **Remove** only together with a protocol version bump. A server that supports
   both versions keeps serving the old one for at least one further window, listed
   in its `VersionRange`.
4. Security fixes may shorten the window; such changes are announced in the
   changelog and surfaced as `deprecations` with an explanatory `note`.

Events written to the durable log are replayable under the schema version they were
written with; servers upconvert old payloads when serving a newer
`schema_version` only if the change is additive, and otherwise serve them
unchanged with their original `schema_version`. Clients dispatch on
`(event_type, schema_version)` and tolerate older versions indefinitely.

## Supported-client guarantee (AC-023)

A client that

* negotiated a protocol version through `client.hello`,
* follows the receiver obligations above, and
* uses only documented, non-deprecated (or deprecated-but-in-window) features

keeps working against every server that advertises that protocol version, for the
lifetime of that version.

## Changing the protocol: checklist

Before merging a change to `craft-protocol` or `docs/api`:

- [ ] Is it additive? If not, bump `PROTOCOL_VERSION`, extend negotiation tests, and
      write a migration note.
- [ ] New optional fields have `#[serde(default)]` and `skip_serializing_if`.
- [ ] New enum variants: the enum has an `Unknown`/`Other` catch-all.
- [ ] Golden fixtures (`crates/craft-protocol/tests/fixtures`) updated/added.
- [ ] Forward-compatibility tests still pass (`tests/compat.rs`).
- [ ] `requests.md`, `events.md` and `errors.md` updated (the docs-consistency test
      enforces method, event type and error code coverage).
- [ ] Consumers inspected: `craft-server`, `craft-client`, `craft-tui`.
- [ ] CHANGELOG entry.

## Rust SDK and generated clients

`craft-protocol` is the single source of truth for the wire types and is free of
internal dependencies, so the Rust SDK, the TUI and third-party Rust clients share
it. Clients in other languages implement this documentation and the golden fixtures
(`crates/craft-protocol/tests/fixtures/*.json`); the types are plain serde structures
suitable for JSON Schema / TypeScript generation.
