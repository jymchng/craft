# Domain model

`craft-domain` is the pure domain layer: identifiers, entities, state machines,
the event model and authorization rules. It performs no I/O, has no async
runtime and depends only on `serde`, `serde_json`, `thiserror`, `uuid` and
`chrono`. It is the bottom of the dependency graph: every other crate may
depend on it, and it depends on none of them.

Related documents: [session-lifecycle.md](session-lifecycle.md) (state
machines), [event-model.md](event-model.md) (events, cursors, versioning).

## 1. Module map

| Module | Responsibility |
|---|---|
| `ids` | UUIDv7 newtype identifiers, prefixed string form |
| `names` | validated name identifiers (`AgentId`, `ProviderId`, `ModelId`, `ToolId`, `SkillId`, `WorkflowId`) |
| `sequence` | `Sequence`, `Generation`, `Ordinal`, `SequenceCounter` |
| `state` | transition tables for every lifecycle (`StateMachine`) |
| `entities` | the entities below |
| `events` | envelope, catalog, payloads, cursors |
| `authz` | `Operation`, `AccessLevel::allows` |
| `hierarchy` | `DelegationLimits`, `SessionDepth` |
| `idempotency` | `IdempotencyKey` |
| `clock` | `Clock`, `SystemClock`, `FixedClock`, `ManualClock` |
| `trace` | W3C-compatible `TraceId`, `SpanId` |
| `errors` | `DomainError` taxonomy |

## 2. Identifiers

All UUID identifiers are UUIDv7 (time-ordered) newtypes. The external form is
`<prefix>_<hyphenated lowercase uuid>`; the prefix is verified on parse, so a
`SessionId` can never be parsed from a `turn` id string. `Display`, `FromStr`
and serde (as a string) agree exactly (checked by property tests), and a
single canonical spelling is enforced (upper-case or un-hyphenated UUIDs are
rejected).

| Type | Prefix | Type | Prefix |
|---|---|---|---|
| `OrganizationId` | `org` | `ApprovalId` | `apr` |
| `UserId` | `usr` | `ToolExecutionId` | `tex` |
| `ProjectId` | `prj` | `ProcessId` | `prc` |
| `WorkspaceId` | `wks` | `CheckpointId` | `ckp` |
| `SessionId` | `ses` | `SnapshotId` | `snp` |
| `TurnId` | `trn` | `ArtifactId` | `art` |
| `ItemId` | `itm` | `DelegationId` | `dlg` |
| `RuntimeId` | `rtm` | `AgentExecutionId` | `aex` |
| `WorkerId` | `wrk` | `ExecutorId` | `exe` |
| `AttachmentId` | `att` | `CorrelationId` | `cor` |
| `ClientId` | `cli` | `CausationId` | `cau` |
| `ConnectionId` | `con` | `PolicyId` | `pol` |
| `EventId` | `evt` | `ExecutionId` | `exn` |
| `ProviderInvocationId` | `pvi` | `ReplayId` | `rpl` |
| `RedactionId` | `rdc` | | |

`From<EventId> for CausationId` lets an event that causes another event be
used as its causation id.

PRD 04 vocabulary maps onto existing identifiers (ADR 0010):
`MessageId = ItemId` (a transcript message *is* an item) and
`ToolInvocationId = ToolExecutionId` (type aliases, one id space each).

`TraceId` (32 lowercase hex characters) and `SpanId` (16) in `trace` are
W3C Trace Context compatible: never all zero, canonical spelling enforced,
correlation only (never ordering, never metric labels).

Name identifiers (`AgentId`, `ProviderId`, `ModelId`, `ToolId`, `SkillId`,
`WorkflowId`) are validated strings: 1-128 characters of ASCII letters,
digits and `. _ - : / @ +`, starting with a letter or digit. Validation runs on
construction **and** on deserialization.

Counters (all 1-based, zero rejected, serialized as plain numbers):

- `Sequence` -- per-session event sequence; gapless and monotonic.
- `Generation` -- runtime generation; incremented on replacement.
- `Ordinal` -- position of a turn/item within its parent.

## 3. Entities and relationships

```mermaid
erDiagram
    ORGANIZATION ||--o{ PROJECT : "may own"
    USER ||--o{ PROJECT : owns
    PROJECT ||--o{ WORKSPACE : has
    PROJECT ||--o{ SESSION : contains
    WORKSPACE ||--o{ SESSION : "runs in"
    SESSION ||--o{ SESSION : "parent of (delegation)"
    SESSION ||--o{ TURN : has
    TURN ||--o{ ITEM : has
    SESSION ||--o{ RUNTIME : "executed by (one current)"
    WORKER ||--o{ RUNTIME : hosts
    RUNTIME ||--o{ PROCESS : supervises
    SESSION ||--o{ ATTACHMENT : "observed via"
    CLIENT ||--o{ ATTACHMENT : "opens"
    SESSION ||--o{ APPROVAL_REQUEST : "awaits"
    TURN ||--o{ TOOL_EXECUTION : requests
    SESSION ||--o{ CHECKPOINT : has
    SESSION ||--o{ ARTIFACT : stores
    SESSION ||--o{ DELEGATION : "delegates via"
    SESSION ||--o{ EXECUTION : "attempts (initial, retry, replay, branch)"
    EXECUTION ||--o{ EXECUTION : "parent of (retry, branch)"
    EXECUTION ||--o{ PROVIDER_INVOCATION : "calls models (one per attempt)"
    EXECUTION ||--o{ TOOL_EXECUTION : "runs tools"
    EXECUTION ||--o{ REPLAY_MANIFEST : "is replayed by"
    ITEM ||--o| REDACTION_RECORD : "withdrawn by"
```

Ownership rules (AGENTS.md §5): a session is not a runtime; a session is not a
client connection; a turn is not a worker; a worker is not an agent; a tool
call is not necessarily an OS process; a child agent is a real, durable child
session, not a message in the parent conversation.

| Entity | Module | Key invariants |
|---|---|---|
| `Organization`, `User` | `entities::tenancy` | slug `[a-z0-9-]{1,64}`; local installs use `User::local_owner` |
| `Project` | `entities::tenancy` | repository URL must not embed credentials |
| `Workspace` (+`WorkspaceKind`) | `entities::tenancy` | not assumed local; `GitWorktree` requires `repository_root`; paths validated (no NUL) |
| `Session` | `entities::session` | status via table; archival is `archived_at`; one active turn; contiguous `last_event_sequence`; depth/parent for children |
| `SessionConfig` | `entities::session` | temperature `0.0..=2.0`; budgets > 0; allow/deny disjoint; a child's config is overlaid on the parent's (unset fields inherited, nothing clamped) |
| `Turn` | `entities::turn` | `fail` requires an error; `started_at` set once |
| `Item` + `ItemPayload` | `entities::item` | kind derived from payload; streaming via snapshot + delta; `ItemKind` is append-only (`compaction_request` and `compaction_summary` follow `status_update`); `UserMessage::file_references` holds the content captured for `@path` references; `StatusUpdatePayload::phase` (`compaction_skipped`) |
| `Runtime` | `entities::runtime` | generation bump on restart; stale generation rejected; failed transitions do not mutate |
| `ExecutionLease`, `FencingToken` | `entities::lease` | exclusive expiry; ordered mismatch checks; no renewal after expiry |
| `Worker` | `entities::worker` | capacity enforced; only `ready` accepts slots; configurable heartbeat thresholds |
| `Attachment`, `Client` | `entities::attachment` | ack monotonic and bounded by session head; detach idempotent; never owns session/runtime |
| `ProcessRecord` | `entities::process` | no NUL; `lost` instead of claiming survival |
| `Checkpoint`, `Snapshot`, `SessionSnapshot` | `entities::checkpoint`, `snapshot` | checkpoint != event log; snapshot validated for session consistency |
| `Artifact` | `entities::artifact` | `storage_key` must be relative, no `..`/`.`/empty segments/backslash/NUL; sha256 lowercase hex |
| `AgentDefinition`, `AgentExecution`, `AgentDelegation` | `entities::agent` | no self-delegation; retry increments attempt |
| `ToolDefinition`, `ToolExecution` | `entities::tool` | categories per PRD §13.1; `is_safe_to_rerun` only before start |
| `ProviderInfo`, `ModelInfo`, `ModelCapabilities` | `entities::provider` | capabilities validated (context window, max output) |
| `CredentialReference` | `entities::provider` | **reference only**; no field can hold a secret value |
| `PermissionPolicy`, `PermissionCategory`, `RiskLevel` | `entities::permission` | deterministic `resolve_policies` (deny wins, then most specific, `Ask` wins ties, default `Ask`); expired policies never match |
| `ApprovalRequest`, `ApprovalDecision`, `ApprovalRule` | `entities::approval` | see [session-lifecycle.md](session-lifecycle.md) §7 |
| `UsageRecord`, `UsageTotals` | `entities::usage` | integer micro-USD, saturating sums; `price_source` (`None` = unpriced unless an older record carries a non-zero cost, read as `legacy`); `UsageTotals::priced_requests`, `fully_priced` |
| `Execution` (+`ExecutionKind`) | `entities::execution` | logical attempt (initial/continuation/retry/replay/branch); derived ones need a parent; retry only from a failed parent; failed stays inspectable |
| `ProviderInvocation` (+`ProviderUsage`, `FinishReason`, `RetryInfo`) | `entities::provider_invocation` | one record per attempt; retry = new record with `original_invocation_id`; usage `{reported, estimated}`; raw payload refs only under `Diagnostic` capture; `context` (`ContextAccounting`: the context engine's per-category estimate and automatic compaction point of the request, absent outside the agent loop and in older records) |
| `ToolExecution` (extended) | `entities::tool` | `SideEffectClass`, `ReplayPolicy` (unknown -> replay recorded result; unsafe re-execution policies rejected), permission decision + approval refs, artifact refs |
| `ReplayManifest` (+`ReplayMode`, `ReplayConfiguration`) | `entities::replay` | `may_cause_external_side_effects()`; side-effecting modes need explicit acknowledgement; never targets its source execution |
| `CapturePolicy`, `PartialStreamPolicy` | `entities::capture` | `Minimal`/`Standard`/`Diagnostic` with predicate helpers; partial-stream persistence policy |
| `RetentionPolicy`, `RetentionScope` | `entities::retention` | session > project > global resolution; zero-day retention rejected |
| `RedactionRecord` | `entities::redaction` | append-only, explicit; no mutating methods; required by `Item::redact` |
| `IncompleteOperation`, `RecoveryClass` | `entities::recovery` | `classify_incomplete`: side-effecting/unknown with no recorded outcome is never `SafelyRetryable` |
| `CheckpointPayload` | `entities::checkpoint` | versioned, exact event sequence, content hash (`seal` / `verify_integrity`), future versions refused |
| `ArtifactRef` | `entities::artifact` | artifact id + optional pinned SHA-256 |
| `TranscriptEntryKind`, `MessageLifecycle` | `entities::transcript` | views over `ItemKind` / `ItemStatus` |

Money is always integer **micro-US-dollars** (`cost_micro_usd`) to avoid float
drift.

### Session status view

Execution status and attachment state are separate axes
(`SessionStatusView { status, execution_mode, attachment, archived }`).
`shows_background_badge()` is true for an *active* session that is detached or
in background mode; it is never a status.

## 4. Authorization matrix

`AccessLevel::allows(Operation)`:

| Operation | Owner | Editor | Approver | Observer |
|---|:-:|:-:|:-:|:-:|
| `get`, `list`, `attach`, `detach`, `subscribe`, `unsubscribe` | yes | yes | yes | yes |
| `update`, `fork`, `clone`, `resume`, `interrupt`, `cancel`, `submit_input`, `set_execution_mode`, `archive`, `unarchive` | yes | yes | no | no |
| `resolve_approval` | yes | no | yes | no |
| `terminate`, `delete` | yes | no | no | no |
| `create` (project-level; no attachment exists yet) | yes | no | no | no |

Approval is deliberately separable from steering: `Approver` can decide but
not steer, `Editor` can steer but not decide. Approval *rules*
(`owner_only`, `designated`, `multiple_required`) are applied on top of the
matrix by `ApprovalRequest::decide`.

## 5. Delegation limits

`DelegationLimits::validate_spawn` (used by `Session::new_child`) prevents
uncontrolled recursion and fan-out (AGENTS.md §9):

- maximum depth `MAX_DELEGATION_DEPTH = 3` (root = 0; three layers of children, as in Claude Code);
- maximum `MAX_CHILDREN_PER_SESSION = 20` non-terminal children per parent;
- maximum `MAX_LIVE_DESCENDANTS = 20` live descendants per root session
  (`validate_live_descendants`);
- cycles rejected (a child equal to the parent or any ancestor);
- a child's budgets are its own (never clamped to the parent's).

## 6. Errors

`DomainError` is a coarse taxonomy: `Validation`, `Transition`, `Conflict`
(stale generation, lease mismatch/expiry, sequence/delta gaps, duplicate vote,
capacity, delegation limit, already-in-state), `NotFound`, `Unauthorized`.
`DomainError::category()` gives a stable string for transport mapping.

## 7. Time

Domain logic never calls `Utc::now()`. Every time-dependent method takes
`now`. `Clock` has three implementations: `SystemClock` (production),
`FixedClock` and `ManualClock` (tests).

## 8. Security-relevant properties

- Credentials exist only as `CredentialReference`; projects reject URLs with
  embedded credentials; no entity has a secret field.
- Artifact storage keys cannot traverse out of the storage root.
- Fencing tokens and generations stop stale workers from writing after losing
  ownership; leases cannot be revived after expiry.
- Expired approvals can never become approved; decisions apply once.
- Event payloads cannot carry private model reasoning; tool/model/agent text is
  documented as untrusted.
- Process records and payload summaries must be redacted by producers; the
  domain does not store environment values.

## 9. Testing

- Every state machine has an exhaustive `ALL x ALL` matrix test, a structural
  well-formedness test (unique names, no implicit self-loops, all states
  reachable, serde names) and a random-walk property test.
- Property tests cover ID/name/sequence roundtrips, delta application,
  cursor/gap logic, approval interleavings and event envelope compatibility.
- `tests/event_envelope.rs` has a sample payload for **every** event type
  (compile-time exhaustive) and forward-compatibility properties.
- `tests/docs_in_sync.rs` fails when Mermaid diagrams or the event list in
  `docs/architecture` drift from the code.
