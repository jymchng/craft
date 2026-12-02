# Errors

Errors exposed to clients are always structured (PRD 24.1): a JSON-RPC error
object whose `data` member carries craft's `ErrorData`.

```json
{
  "jsonrpc": "2.0",
  "id": 7,
  "error": {
    "code": -32008,
    "message": "event history before the requested cursor is no longer available; fetch a snapshot and resubscribe",
    "data": {
      "kind": "cursor_expired",
      "retryable": false,
      "correlation_id": "cor-sub-1",
      "retry_after_ms": null,
      "details": { "session_id": "ses_01J...", "requested_after_sequence": 5,
                  "earliest_available_sequence": 120, "head_sequence": 400,
                  "snapshot_required": true }
    }
  }
}
```

| `data` member | Meaning |
|---|---|
| `kind` | Taxonomy category (`ErrorKind`), stable snake_case. Match on this, not on `message`. |
| `retryable` | Repeating the **identical** request after a backoff may succeed. Never implies that a non-idempotent side effect is safe to repeat; use idempotency keys (PRD 24.2, 34.8). |
| `correlation_id` | Correlation id of the failed request, for log lookup. |
| `retry_after_ms` | Suggested minimum delay (rate limits, unavailability). |
| `details` | Kind-specific structured data, documented below. |

`message` is human-readable, already redacted, and not stable. Secrets, tokens and
environment values never appear in errors.

## Code ranges

| Range | Owner |
|---|---|
| `-32700`, `-32600`..`-32603` | JSON-RPC 2.0 standard errors |
| `-32001`..`-32019` | craft request-level errors |
| `-32020`..`-32039` | craft subsystem failures |
| `-32040`..`-32099` | reserved for future craft codes |
| anything else | not used by craft; surfaced as `ErrorCode::Other(i64)` |

`-32028`..`-32030` were appended by the debugging and replay addition and are
additive within protocol version 1.

Codes are never reassigned. Clients must treat unknown codes and unknown `kind`
strings (`ErrorKind::Unknown`) as generic failures, using `retryable`.

## Code table

| Code | Name | `kind` | Retryable | When | `details` |
|---|---|---|---|---|---|
| `-32700` | `parse_error` | `protocol_failure` | no | Frame is not valid JSON (or not UTF-8). | none |
| `-32600` | `invalid_request` | `protocol_failure` | no | Valid JSON but not a single valid JSON-RPC 2.0 request/notification/response (batch arrays are rejected, `id: null`, bad `params` type, ...). | none |
| `-32601` | `method_not_found` | `protocol_failure` | no | Unknown method, or one not offered by this server. | `{method}` |
| `-32602` | `invalid_params` | `validation` | no | Params do not match the method schema (wrong type, wrong id prefix, missing field). | serde message in `message` |
| `-32603` | `internal_error` | `internal` | no | Unclassified internal failure. The correlation id identifies the server log entry. | none |
| `-32001` | `authentication` | `authentication` | no | Missing, invalid, expired or revoked credentials; method needs auth before `auth.authenticate`. | `{reason}` |
| `-32002` | `authorization` | `authorization` | no | Authenticated but the access level or scope is insufficient. | `{required_access, actual_access?}` |
| `-32003` | `validation` | `validation` | no | Semantically invalid request (missing `confirm`, invalid state transition input, limits exceeded). | `{field?, reason}` |
| `-32004` | `not_found` | `not_found` | no | Resource does not exist or is not visible to the caller. | `{resource, id}` |
| `-32005` | `session_conflict` | `session_conflict` | no | Conflicts with current state: another turn is active, stale `expected_revision`, conflicting approval decision, stale runtime generation. | `{current_revision?, active_turn_id?, existing_decision?}` |
| `-32006` | `idempotency_conflict` | `idempotency_conflict` | no | Idempotency key reused with different parameters. | `{idempotency_key}` |
| `-32007` | `cursor_invalid` | `cursor_invalid` | no | Malformed cursor, or `after_sequence` beyond the session head. | `CursorInvalidDetails {reason, head_sequence?}` |
| `-32008` | `cursor_expired` | `cursor_expired` | no | History before the cursor was compacted or archived. Recover with `event.snapshot`, then resubscribe. | `CursorExpiredDetails {session_id, requested_after_sequence, earliest_available_sequence, head_sequence, snapshot_required}` |
| `-32009` | `unsupported_capability` | `unsupported_capability` | no | The client lacks a capability the operation needs, or the server does not offer a required one. | `{capability, missing: [..]}` |
| `-32010` | `rate_limited` | `rate_limited` | yes | Rate limit exceeded. | `{limit, window_secs}` and `retry_after_ms` |
| `-32011` | `unsupported_protocol_version` | `unsupported_protocol_version` | no | No overlap between client and server protocol versions. | `{client:{min,max}, server:{min,max}, hint}` |
| `-32012` | `cancelled` | `cancelled` | no | The request was cancelled (`$/cancelRequest`). | none |
| `-32013` | `unavailable` | `unavailable` | yes | Server starting, draining or temporarily overloaded. | `retry_after_ms` |
| `-32020` | `runtime_failure` | `runtime_failure` | no | The agent runtime failed. | `{runtime_id?}` |
| `-32021` | `provider_failure` | `provider_failure` | yes | A model provider failed (after fallbacks). | `{provider?, upstream_status?}` |
| `-32022` | `tool_failure` | `tool_failure` | no | A tool failed. | `{tool?, tool_execution_id?}` |
| `-32023` | `execution_failure` | `execution_failure` | no | An execution backend failed. | `{executor_id?}` |
| `-32024` | `database_failure` | `database_failure` | yes | Persistence layer failure; no partial logical state is ever committed. | none |
| `-32025` | `protocol_failure` | `protocol_failure` | no | Protocol-level violation not covered by a standard JSON-RPC code (for example a response that violates event ordering rules). | free-form |
| `-32026` | `recovery_failure` | `recovery_failure` | no | Runtime or session recovery failed; operator action may be required. | `{runtime_id?, session_id?}` |
| `-32027` | `configuration_failure` | `configuration_failure` | no | Invalid or missing server configuration. | `{key?}` |
| `-32028` | `replay_not_allowed` | `replay_not_allowed` | no | The replay is not permitted: it may cause side effects that were not confirmed (`replay.start` without `confirm_side_effects`), the source history or checkpoint is unavailable, or replay is disabled by policy. | `{replay_id?, reason, mode?}` where `reason` is `side_effects_not_confirmed`, `source_unavailable` or `disabled_by_policy` |
| `-32029` | `raw_payload_access_denied` | `raw_payload_access_denied` | no | The caller may access the session but lacks the separate `raw_payload.read` grant needed for raw or diagnostic payloads (`artifact.read` of a `raw`/`diagnostic` artifact, `diagnostics.export` with `include_raw` or `capture_level: diagnostic`). | `{required_grant: "raw_payload.read", artifact_id?}` |
| `-32030` | `artifact_unavailable` | `artifact_unavailable` | no | The artifact record exists but its content cannot be served: expired by retention, deleted, redacted, or in offline storage. The referencing record keeps its `fallback_text` or summary. | `{artifact_id, reason}` where `reason` is `expired`, `deleted`, `redacted` or `offline` |

## Client handling guidance

| Situation | Client behaviour |
|---|---|
| `-32001` | Re-authenticate (`auth.authenticate` with a `session` credential, then credentials); do not retry blindly. |
| `-32005` on `turn.start` | Another turn is active: attach/subscribe, or retry with `queue_if_busy`. |
| `-32005` on `permission.*` | Someone else decided first: fetch `permission.get` and display the recorded decision. |
| `-32006` | Bug in the client: the idempotency key was reused for a different request. |
| `-32007` | Drop the cursor and restart from the first page (lists) or from a snapshot (events). |
| `-32008` | `event.snapshot`, rebase the `GapDetector` (`reset`), resubscribe from the snapshot sequence. |
| `-32009` | Hide or disable the feature; do not retry. |
| `-32010` / `-32013` | Wait `retry_after_ms` (with jitter), then retry; budget the retries. |
| `-32011` | Show "upgrade the client/server" using `details.hint`; do not retry. |
| `-32021`, `-32024` with `retryable` | Retry with exponential backoff and jitter only for `read_only`/`natural`/keyed requests. |
| `-32022`, `-32023` | Tool/execution failures are never retried automatically (they may be destructive). |
| `-32028` | Show the reason. For `side_effects_not_confirmed`, ask the user, then resend `replay.start` with `confirm_side_effects: true`; otherwise do not retry. |
| `-32029` | Hide or disable raw-payload views; offer the sanitized normalized view (`normalized_request` / `normalized_response`). Do not retry. |
| `-32030` | Show the record's fallback text or a placeholder ("content no longer available"); do not retry. |

## Agentic memory (`memory.*`)

The memory methods use the kinds above; `details.reason` names the memory-specific case.

| Code / kind | `details.reason` | When | Other `details` |
|---|---|---|---|
| `-32005` `session_conflict` | `already_exists` | `memory.save`, a rename, a restore or an import: the name is active in the scope. Update the existing entry instead. | `name`, `near_duplicates: [{memory_id, name, scope, type, revision, description}]` (never bodies) |
| `-32005` `session_conflict` | `revision_conflict` | A stale `expected_revision`. Re-read and retry. | `memory_id`, `expected_revision`, `current_revision` |
| `-32003` `validation` | `limit_exceeded` | Body over 16 KiB or 400 lines, too many links, a full scope (2,000 entries or 2 MiB of bodies), the per-turn (20) or per-session (100) cap on model writes, or an import over its bounds. | `limit_name`, `limit` |
| `-32003` `validation` | `invalid` | Refused content: a secret-shaped value (never quoted), an empty description, a `str_replace` whose `old` text does not occur exactly once, a write to a tombstone. | `field: "memory"` |
| `-32002` `authorization` | `scope_not_accessible` | The context does not offer the requested scope kind (for example `scope: "session"` without a session). | `required_access` |
| `-32004` `not_found` | | No such entry in the context's scopes, or no access to the context (no hint that it exists). | `resource: "memory"`, `id` |
| `-32008` `cursor_expired` | `cursor_expired` | `memory.changes` below the retained floor. | `feed: "memory"`, `requested_since`, `floor`, `head`, `resync_from` |
| `-32007` `cursor_invalid` | `cursor_invalid` | `memory.changes` above the head (another timeline or forged). | as above |

On either cursor error, re-list current state (`memory.list`), then continue `memory.changes` from
`resync_from`, applying changes idempotently by `(memory_id, revision)`. Unlike the session event cursors,
`event.snapshot` is not involved.

## Rust API

`craft_protocol::error::{ErrorCode, ErrorKind, ErrorData}` and
`craft_protocol::jsonrpc::RpcError` (`from_kind`, `with_details`,
`with_correlation_id`, `error_data()`, `kind()`, `is_retryable()`).
`craft_protocol::events::{cursor_expired_error, cursor_invalid_error}` and
`craft_protocol::version::NegotiationError::into_rpc_error` build the canonical
cursor and version errors.
