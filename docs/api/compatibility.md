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

## Obligations on receivers (what makes additions safe)

Every implementation, client or server, MUST:

1. **Ignore unknown fields** in objects. The Rust types never use
   `deny_unknown_fields`.
2. **Tolerate unknown event types**: skip them, keep the cursor moving
   (`EventEnvelope::is_known_type`).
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
