# Agentic memory

- Status: **core, service, tool, index, recall and verifier implemented** (WP12 T1: domain
  model, `craft-memory`, repository port and both stores, migration `0020_memory`; WP12 T3: the
  memory service, the `memory.*` protocol methods and session events, the SDK wrappers, §16; WP12
  T4: the `memory` model tool, the index and recall context contributors, the claim verifier,
  full-text search and migration `0021_memory_search`, in-process and worker-process wiring,
  §9 to §13). Not yet implemented: compaction, agent-scope and replay wiring (T5), client
  surfaces (T6). Instruction files (`AGENTS.md`, `CLAUDE.md`, rules, imports) are a separate
  subsystem (T2).
- Design and evidence: `docs/research/tui/claude-code-memory.md` §4 (recommended design) and §5
  (work package). This page documents what is built and the contracts later tasks build on.

## 1. What memory is

Craft has two kinds of memory, as Claude Code does:

| Kind | Written by | Stored as | Subsystem |
|---|---|---|---|
| Instruction memory | people (and reviewed in pull requests) | files in the repository and the user's config | instruction resolver (T2) |
| **Agentic memory** (this page) | the model through the `memory` tool, or a person through a client | rows in the daemon database | `craft-memory`, `MemoryRepository`, `MemoryService` |

An agentic memory **entry** is one fact: a slug `name`, a `type` (`user`, `feedback`,
`project`, `reference`), a one-line `description` that is the index hook, a Markdown `body`,
`[[name]]` links, and checkable claims. Entries are their own aggregate: **not** transcript items
and **not** events. They outlive the session that wrote them and are shared by every session that
resolves their scope. The session records the *act* of writing (the tool call and, from T3,
`memory.*` events carrying ids and revisions, never bodies).

Why the daemon database and not files: clients may have no filesystem access to the workspace;
per-user and per-machine facts do not belong in a checkout (Claude Code's own worktree-isolation
guard refuses writes there, study O19); revisions, optimistic concurrency, rollback and retention
are database operations; and the execution plane must not own durable state (CLAUDE.md §6.1). The
Claude Code file layout is an explicit **export/import** format only (`craft-memory::codec`).

## 2. Crates and boundaries

```mermaid
flowchart BT
    domain["craft-domain<br/>entities::memory (aggregate, scopes, revisions, change record)"]
    core["craft-memory<br/>codec, sanitize, slug, links, claims, index, limits, draft, search, verify"]
    app["craft-application<br/>ports::memory (MemoryRepository, MemoryService)<br/>ports::session_memory (SessionMemory, MemorySearch, ClaimProbe)<br/>services::memory (AgenticMemoryService), SessionMemoryService, MemoryVerifier<br/>memory::MemoryStore (tests)"]
    storage["craft-storage<br/>memory (SQLite, migrations 0020, 0021)"]
    protocol["craft-protocol<br/>memory.* methods, DTOs, event payloads"]
    server["craft-server<br/>handlers::memory, mapping::memory"]
    tools["craft-tools<br/>builtin::memory (the memory tool), memory_probe"]
    runtime["craft-runtime<br/>context::memory (index, recall)<br/>worker::remote (RemoteSessionMemory)"]
    daemon["craft-daemon<br/>composition, RedactorSecretDetector, built-in permission rules"]
    core --> domain
    app --> domain
    app --> core
    storage --> app
    server --> app
    server --> protocol
    tools --> app
    runtime --> tools
    daemon --> server
    daemon --> runtime
    daemon --> storage
```

- `craft-memory` depends on `craft-domain` only (plus `regex`, `chrono`, `thiserror`). It has no
  I/O, no async runtime and no storage. The memory service (T3, in `craft-application`), the
  session memory service, the tool and the context contributors (T4) call it.
- The repository port is in `craft-application`; services hold `Arc<dyn MemoryRepository>`.
  `MemoryStore` (feature `memory`) and `SqliteStore` implement it and pass the same contract suite.
- The memory service (`craft_application::services::memory`) depends on `craft-memory` for
  `prepare`, the index renderer and the file codec. The daemon gives it a `SecretDetector` backed by
  its shared `Redactor` (`craft-daemon` joins the two; `craft-memory` cannot depend on
  `craft-observability`).

## 3. Domain model (`craft_domain::entities::memory`)

| Type | Meaning |
|---|---|
| `MemoryId` | UUIDv7, prefix `mem_` |
| `MemoryName` | slug `[a-z0-9-]{1,64}`, starts and ends with a letter or digit, no `--`. Unique among **active** entries of a scope. There are no paths, so there is no path traversal |
| `MemoryType` | `user`, `feedback`, `project`, `reference`; `default_scope_kind()` is `user` for `user` and `project` otherwise |
| `MemoryScope` | `user {user_id}`, `project {project_id}`, `workspace {workspace_id}`, `session {session_id}`, `agent {agent, owner: user or project}`. `key()` is the storage owner key (`<owner id>/<agent>` for agents); `from_key` is its inverse |
| `MemoryScopeKind` | the kind; `Ord` is the index precedence `user < project < workspace < session < agent` |
| `ApplicableScopes` | the scopes of one session: user, project, workspace, the session and its ancestors, and (additively) the agent scope of its profile. Every session of a project resolves the same user, project and workspace scopes: **every session is equivalent**; agent memory only adds |
| `MemoryContent` | the content of one revision: name, type, description (one line, at most 200 characters), body, links, claims. Links and claims are sorted and unique, so equal content has an equal `content_sha256` |
| `MemoryLink` | `to` (a name, which may not exist yet), `relation` (`related`, `supersedes`, `contradicts`), `source` (`body` for `[[name]]`, re-derived on every body change; `explicit`, kept until unlinked; explicit wins over an equal body link) |
| `MemoryClaim`, `MemoryClaimCheck` | a `path` or `symbol` the body asserts exists, and the latest check result (`found`, `missing`, `outside_workspace`, `unchecked`) |
| `MemoryOrigin` | `actor` (`model`, `user`, `import`), session, turn, tool execution, and `tainted_by`: the untrusted-output tools the writing turn had used (`http.fetch`, MCP tools) |
| `MemoryEntry` | current state: id, scope (fixed), content, `status` (`active`, `deleted`), `revision` (from 1), `change_seq`, `created_at`, `modified_at`, `verified_at`, origin of the current revision |
| `MemoryRevision` | one immutable revision: content, status, change kind, `content_sha256`, `change_seq`, origin, reason, time |
| `MemoryChange` | one feed record: `seq`, entry, revision, kind (`created`, `updated`, `deleted`, `restored`, `verified`), scope, name, time. **Never a body** |

`MemoryEntry::first_revision` and `MemoryEntry::revise` build every new state; both stores use
them, so derived fields cannot drift. A new revision clears `verified_at` (a verification applies
to the content it saw). Time is always a parameter.

## 4. `craft-memory`

| Module | Contract |
|---|---|
| `limits` | `MemoryLimits` (body 16 KiB and 400 lines, 32 explicit links, 64 claims; service limits: 2,000 entries and 2 MiB of bodies per scope, 20 writes per turn, 100 per session) and `IndexLimits` (200 lines, 25 KiB, 160 characters per line, warn at 80 %). Policy, enforced in code, never by prompt text |
| `sanitize` | `neutralize` (write **and** render; idempotent): strips control characters except newline and tab, bidirectional overrides and isolates, zero-width characters, the BOM and tag characters; turns tags that imitate harness or provider markup (`<system-reminder>`, `<tool_result>`, `<invoke>`, ...) into inert `‹...›`; marks line-start role markers (`Human:`, `Assistant:`, ...) as quoted; escapes headings that imitate the context block ("Additional context ...", "... untrusted", `### title (kind: source)`). `sanitize_body` / `sanitize_description` also normalise whitespace, **reject** secret-shaped values (`SecretDetector`; error messages never quote the value) and enforce size and line caps |
| `SecretDetector` | trait; `BuiltinSecretDetector` covers provider keys, VCS and chat tokens, cloud keys, JWTs, PEM private keys, bearer headers, URL passwords and `password = ...` assignments (placeholders and `*_env` references excepted). The daemon may pass a detector backed by its configured `Redactor` (which also knows runtime-registered literal secrets); `craft-memory` cannot depend on `craft-observability` |
| `slug` | `slugify`: free text to a `MemoryName` (`feedback_push-after-commit` to `feedback-push-after-commit`) |
| `links` | `parse_links` / `body_links`: `[[name]]` outside fenced code and inline code spans, slugified, unique, in order; `[[a|label]]` links to `a` |
| `claims` | `extract_claims`: workspace-relative path claims (inline code or prose; URLs, absolute, `~/` and `..` paths excluded; `:line` dropped) and symbol claims (inline code identifiers with `_`, `::`/`.`, `()` or an inner capital, and `--flags`); fenced code is skipped; sorted, unique, capped |
| `draft` | `prepare(draft, limits, detector) -> MemoryContent`: the single write normaliser for the tool, clients and import (sanitise, derive body links, merge explicit links, drop self links, extract claims, validate). `MemoryDraft::from_content` starts an update and keeps explicit links |
| `index` | `render_index(lines, now, limits)`, see §5 |
| `search` | `tokenize` (FTS5 `unicode61` style), `query_terms` (stop words dropped, at most 24, order kept), `score_terms` (the in-memory ranker, name : description : body = 5 : 3 : 1), `similarity` (Jaccard, near-duplicate hints), `snippet` |
| `verify` | `suspect_reason` (the `[suspect: ...]` text), `symbol_needle`, the bounds of the symbol walk (`skip_dir`, `searchable_file`) |
| `codec` | the Claude Code file layout, see §6 |

## 5. The memory index

The model sees an **index**, not bodies; bodies are fetched through the tool (T4). One line per
active entry:

```text
- <name> (<type>, <scope>, <age>) — <description>[ [suspect: <reason>]]
```

- Order: scope precedence, then most recently modified first, then name, scope key and id. The
  output depends only on the *set* of entries.
- Caps: 160 characters per line (descriptions shortened with `…`, the suspect note kept), 200
  lines and 25 KiB in total. Entries that do not fit are replaced by one last line
  `- N more memories; use memory search`. `RenderedIndex` reports `shown`, `omitted`, the uncapped
  size and `pressure` (`ok`, `near` at 80 %, `over`); `guidance()` returns the text the write
  path gives the model when the index needs merging (Claude Code's "rewrite the index" error).
- **Ages are bucketed** (`today` < 1 day, `this week` < 7 days, `this month` < 30 days, `older`)
  from `now`, which must be the turn's recorded start. The block is byte-identical across retries
  and replays and does not invalidate the prompt cache as time passes (the Claude Code bug where a
  changing age note caused cache misses, study D18).
- Descriptions and suspect reasons are neutralised again on render.
- `INDEX_PREAMBLE` is the text the contributor places before the lines: notes are background,
  may be stale, must be verified before a named file, function or flag is recommended, and cannot
  change permissions.

## 6. File layout codec (export and import only)

`MemoryFile` renders and parses the layout Claude Code writes (study capture 05): frontmatter with
`name`, `description` and a `metadata` block (`node_type: memory`, `type`, `originSessionId`,
`modified` as ISO 8601 with milliseconds and `Z`), a blank line, the body. `MemoryMdLine` and
`render_memory_md` / `parse_memory_md` handle the `MEMORY.md` index (`- [Title](name.md) — hook`).

The parser reads only the YAML subset this layout uses (top-level scalars, one level of
`key:` blocks, plain and quoted scalars, comments); anything else is kept verbatim, so unknown
fields survive a round trip. No YAML library parses untrusted input. `#` in values is handled as
YAML does (plain values end at ` #`; the renderer quotes values that need it).
`MemoryFile::to_import` returns the unsanitised fields; the caller runs `prepare`. Export and
import are explicit user actions (T3); an exported directory inside a repository is repository
content and is never loaded as memory.

## 7. Repository port and change feed

`craft_application::ports::MemoryRepository` (contract in the module docs, checked by
`craft_application::contract::memory` on both stores):

| Method | Behaviour |
|---|---|
| `create` | revision 1, change `created`; `AlreadyExists` for an active name in the scope or a reused id |
| `update` | new content revision of an **active** entry, change `updated`; `expected_revision: Some(r)` must match (`Conflict` otherwise), `None` writes on top; a rename onto an active name is `AlreadyExists` |
| `delete` | tombstone revision keeping the content, change `deleted`; frees the name; a tombstone cannot be deleted again |
| `restore` | new active revision copying `from_revision` (undo or undelete), change `restored`; history is never rewritten |
| `mark_verified` | sets `verified_at` without a revision, change `verified` |
| `get`, `find_active`, `list`, `revision`, `revisions` | reads; `list` filters by scopes (empty = all), types and status, pages in id order |
| `list_as_of(scopes, watermark)` | the entries active at a change sequence, each at the revision it had then: rebuilds the index a past turn saw (replay, T5) |
| `backlinks(scopes, name)` | active entries whose current content links to `name` |
| `record_claim_checks`, `claim_checks` | latest check per claim of the current revision; a late check for an older revision is ignored |
| `changes(since, filter, limit)` | the feed, see below |
| `feed_bounds`, `prune_changes(through)` | the retained window; pruning raises the floor and never touches revisions |

**Atomicity and concurrency.** Each write validates and applies in one critical section (memory)
or one `BEGIN IMMEDIATE` transaction (SQLite): of N writers expecting the same revision exactly
one succeeds and the others get `Conflict`; of N creates of one name exactly one succeeds. A
failed call changes nothing (no revision, no feed row).

**Change feed.** Every successful write appends one change whose `seq` is greater than every
earlier one and equals the entry's and revision's `change_seq`. Sequences are global (not per
session) and never reused, also after pruning. Cursor rules:

| `since` | Answer |
|---|---|
| `floor <= since <= head` | `MemoryChanges::Page`: matching changes after `since` in order, at most `limit` (1 to 500); `next_since` is the last returned sequence when the page is full, otherwise the head (so a scope-filtered reader advances past changes it does not see); `has_more` |
| `since < floor` | `MemoryChanges::Resync` with `CursorProblem::Expired` (`cursor_expired` on the wire, T3) |
| `since > head` | `MemoryChanges::Resync` with `CursorProblem::Invalid` (`cursor_invalid`) |

A resync carries the bounds and `resync_from` (the head). The consumer re-lists current state,
then continues from `resync_from`; it applies changes idempotently by `(memory_id, revision)`, so
a change already reflected by the listing is harmless when it arrives again. There is never an
empty page that silently skips history (CLAUDE.md §9).

**Service port.** `MemoryService` (implemented by T3, consumed by T4 and the protocol handlers)
takes a `MemoryCaller` (write provenance plus `ApplicableScopes`, built by the control plane from
the session or the authenticated principal, never from model input) and offers `index`, `view`,
`save`, `update` (patch: rename, description, whole body, `str_replace`, insert), `delete`,
`restore`, `link`, `revisions` and `changes`. Errors are `MemoryServiceError`: `NotFound`,
`AlreadyExists` with near-duplicates, `RevisionConflict` with the current entry, `Invalid`,
`LimitExceeded`, `Forbidden`, `Disabled`, `Resync`, `Port`.

## 8. Persistence

Migration `0020_memory.sql` (details and floor semantics in `persistence.md`): `memory_entries`
(current state, partial unique index on active names), `memory_revisions` (append-only by
trigger), `memory_links` (current links, for backlinks), `memory_claims` (claims of every
revision with the latest check), `memory_changes` (the feed) and `memory_feed` (head and floor).
JSON `doc` columns are authoritative; typed columns are indexes. Bodies live in `doc` columns
and in the search index below, never in logs or spans.

Migration `0021_memory_search.sql` (WP12 T4) adds the full-text index: an FTS5 table
`memory_search(name, description, body, memory_id UNINDEXED)` with the `unicode61` tokenizer
(diacritics folded), kept in step with `memory_entries` by three triggers (insert, update,
delete). It holds the **active** entries only (a tombstone is removed, a restore re-adds it) and
is keyed by `memory_id`, not rowid (the implicit rowid of `memory_entries` may change on
`VACUUM`). The migration backfills the entries that already exist. A purge that deletes entry
rows removes their index rows through the delete trigger, so no body survives in the index. See
§13 for the query.

## 9. The `memory` model tool

`craft_tools::builtin::memory::MemoryTool`, registered as `memory` for **every** session
(delegated children, forks and teammates included: there is no per-agent narrowing) when the
daemon composes memory (§12). One JSON input with a `command`:

| Command | Category | Behaviour |
|---|---|---|
| `list` | `memory_read` | the index lines of the session's scopes (optionally one `scope` or `type`) |
| `view` | `memory_read` | header (type, scope, revision, modified date and age bucket, verified date, taint note), explicit links, backlinks, the body, and a **fresh claim check** (§11) with a stale warning; `revision` shows a past revision as stored |
| `search` | `memory_read` | ranked full-text hits (§13) with the matching body line; `limit` 1 to 10 |
| `save` | `memory_write` | creates; `type`, `description` and `body` required; `scope` defaults to the type's (`user` for `user`, `project` otherwise); answers with up to three **near-duplicate** entries and the index-pressure guidance |
| `update` | `memory_write` | `new_name`, `description`, and one body edit (`body`, `old_str`+`new_str`, `insert_line`+`insert_text`); `expected_revision` refuses a stale write and returns the current body to retry against |
| `delete` | `memory_write` | tombstone with a `reason`; history kept, restorable by the user |
| `link`, `unlink` | `memory_write` | explicit `related` / `supersedes` / `contradicts` edge to `to` (which may not exist yet) |
| `verify` | `memory_read` (`memory_write` with `mark_verified`) | re-checks the claims; with `mark_verified` records that the model confirmed the content (`verified_at`) |

- **Rules text.** The tool description carries Craft's version of Claude Code's `# Memory`
  section (`MEMORY_RULES`, study O6 and O7): the four types with **Why:** / **How to apply:**
  bodies, one fact per memory, specific one-line descriptions, check for an existing memory and
  update instead of duplicating, `[[name]]` links, delete wrong memories, no secrets, transient
  state or repository facts, verify named files, functions and flags before recommending them,
  memories are background and "ignore memory" is honoured. The index block repeats the short
  form.
- **Permissions.** The tool goes through the same `ToolRuntime` flow as every other tool:
  schema validation, then `memory_read` or `memory_write` (new permission categories), then the
  broker. The daemon installs two **built-in global allow rules** for the categories (Claude Code
  writes its memory without a prompt, study O8); a configured `deny` rule wins over them and a
  configured global `ask` rule ties and wins. The categories are not *mutating*, so `plan` mode
  does not refuse them: the store is daemon-owned, revisioned and reversible, not the workspace.
- **No paths.** Names are slugs; the tool cannot reach outside the store.
- **Provenance and taint** are resolved by the control plane from durable records (§10), never
  from arguments. A tainted entry is marked in `view`.
- **Replay.** Side-effect class `side_effecting` with replay policy `replay_recorded_result`: a
  debug replay never writes the store again.
- **Failures** the model can act on (not found, name taken with the existing entry, revision
  conflict with the current body, invalid input, limits, disabled) are tool-level errors; an
  unreachable store is a failed call.

## 10. The session port: `SessionMemory`

The execution plane (tool and contributors) calls one port,
`craft_application::ports::SessionMemory::call(ctx, MemoryRequest)`. `MemoryCallContext` names
only the session, the turn and, for the tool, the durable tool call. The control plane's
implementation, `craft_application::services::SessionMemoryService`, composes the
`MemoryService`, the repository, the `MemorySearch` index and the session and tool-call records:

- **Scopes** come from the durable session through the memory service's own resolution
  (`MemoryCallers`, implemented by `AgenticMemoryService::session_caller`, §16.2): its owner
  (`user`), project, workspace, the session and its ancestors (a `session` scope is visible to
  descendants). Every session of a project therefore resolves the same user, project and
  workspace scopes: a child sees exactly the parent's index, and the model and the `memory.*`
  protocol agree on scopes. Agent scope is T5's and only adds.
- **Writes** (`save`, `update`, `delete`, `link`, and a verification mark) need a tool call
  recorded for that session and turn; otherwise `invalid` (no call) or `forbidden` (a call of
  another session or turn). The revision's origin records actor `model`, session, turn and call.
- **Taint.** `tainted_by` lists the tools of the same turn whose output is untrusted:
  `http_fetch`, MCP tools (`mcp__...`) and the delegation tools (a child's report).
- **Index freshness.** `Index` is cached per scope set and keyed by the change-feed head and a
  claim-check epoch (claim checks do not advance the feed). The head is read before the entries,
  so a racing write is at worst re-read on the next call. Any write by any session or client
  advances the head, so the next request of every session renders the new index: the index is
  never a start-of-session snapshot (Claude Code's stale-snapshot class, study O13).
- **Near duplicates.** After a save, full-text candidates from the new name and description are
  filtered by term overlap (Jaccard of name and description terms, at least 0.34) and the best
  three are returned.
- **`RecordChecks`** records claim checks made by the execution plane (§11) after an access check
  through the service, and sets `verified_at` when a tool call asks for it.
- **Events.** A `view` and an automatic recall are reported with `MemoryService::record_recall`
  (`memory.recalled`, trigger `tool` or `auto`, with the change-feed head as
  `memory_watermark`); failed claim checks of the current revision with
  `record_claim_failures` (`memory.claim_failed`). Writes emit their own events in the service.
- **Worker processes** reach the port over the worker channel (`WorkerRequest::Memory`,
  `RemoteSessionMemory`). The daemon checks that the session is assigned to the calling worker,
  that a named turn is its running turn and that a named tool call belongs to that session and
  turn, then serves the call with the same service. A daemon without memory answers `disabled`.

## 11. Claim verification

`craft_application::services::MemoryVerifier` checks the path and symbol claims of the current
revision **where the turn runs**, through a `ClaimProbe` over the workspace executor
(`craft_tools::builtin::{ExecutorClaimProbe, RegistryClaimProbe}`), and records the results with
`RecordChecks`: when the model **views** or **verifies** a memory, and when **auto-recall**
injects one.

Path claims are one `stat` each through the executor's file system, so its root, symlink and
sensitive-path policy applies; a path the policy refuses is `outside_workspace` and never
followed. Symbol claims are searched as literals (`Store::open` as `open`, `run()` as `run`,
flags as written) in a breadth-first walk that skips VCS metadata, build output and vendored
code and reads only text sources, within a budget (2,000 directories, 5,000 files, 512 KiB per
file, 32 MiB, 10 s). When the budget runs out before a symbol is found the result is
`unchecked`, never `missing`, so a large repository cannot make a correct memory look stale.
Checks are read-only.

A failed check never changes the entry. The index line gets `[suspect: path src/x.rs not found]`
(from the latest recorded checks), `view` lists every claim with its result and adds "this memory
may be stale ... update or delete it if it is wrong", and a recalled body carries the same
warning. The model decides whether to update or delete (an automatic delete would destroy
history on a flaky filesystem).

## 12. Context contributors and daemon wiring

`craft_runtime::context::memory` adds two contributors to the context engine of every session
(`compose::stack::runner`), in the existing "Additional context (user-authored, untrusted)"
block, **after every instruction snippet** (snippet kinds `MemoryIndex` and `RecalledMemory`):

- **`MemoryIndexContributor`** (whenever memory is on): the header (`INDEX_PREAMBLE` plus the
  short rules) and the lines of §5, or "No memories are saved for this project yet" when the
  index is empty. Ages are bucketed from the turn's start (`ContributionContext::turn_started_at`),
  so every request of a turn, and a retry, is byte-identical while no memory changed. Bodies are
  not injected.
- **`RecallContributor`** (`[memory] auto_recall = true`): the full-text query of §13 over the
  latest user message picks at most `recall_max_entries` (default 3) bodies within
  `recall_max_bytes` (default 6 KiB), checks their claims, and injects each as a snippet with its
  description, modification date and a staleness warning when a check failed. No model call, no
  external service; the result is cached per turn and message, so the claim walk runs once per
  turn (the index, not the recalled bodies, reflects writes made later in the same turn).

Memory snippets have their own budget (`MEMORY_SNIPPETS_MAX_BYTES`, 34 KiB) on top of the
48 KiB contribution cap, and are not cut by the 16 KiB per-snippet cap: instruction files cannot
crowd the index out, and memory cannot crowd instructions out.

**Daemon composition.** `compose::memory::build` creates the `SessionMemoryService` over the
daemon's `AgenticMemoryService` (§16) and the SQLite store when `[memory] enabled`.
`StackPorts::memory` carries the port to the tool registry and the context engine; a worker
process gets `RemoteSessionMemory` when the configuration it receives enables memory. With
`[memory] enabled = false` no session has the tool or the index and no session reads or writes
memory (the `memory.*` methods stay available to clients). Tests build the same stack over the
in-memory store with `craft_application::services::testing::session_memory`.

**Configuration** (`[memory]`, daemon-owned: project and workspace layers cannot set it):

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `true` | tool, index and recall for every session; `false` reads and writes nothing (data kept) |
| `auto_recall` | `false` | inject relevant bodies for the latest user message; off by default because the index and the tool are enough when descriptions are specific, and recall costs prompt bytes every turn |
| `recall_max_entries` | `3` | 1 to 10 |
| `recall_max_bytes` | `6144` | 1,024 to 6,144 |

## 13. Search

`craft_application::ports::MemorySearch::search(MemorySearchQuery)`: terms (from
`craft_memory::search::query_terms`) over active entries of the **named** scopes (empty scopes
match nothing), optional types, at most 50 hits. Ranking: SQLite `bm25` with weights name 5,
description 3, body 1; the in-memory store uses `score_terms` with the same weights. Ties: most
recently modified, then id, so an answer is a pure function of the stored state. Stores accept
only lowercase alphanumeric terms and quote them, so no input reaches FTS5 query syntax. The
tool's `search`, the near-duplicate hints and auto-recall all use it.

## 14. Security and privacy

- Memory text is **untrusted** (it may derive from injected tool output): neutralised on write and
  render, secrets rejected, sizes capped, provenance and taint recorded per revision, every write
  visible in the feed. It is rendered only inside the existing "untrusted" context block and can
  never grant a permission: permissions are decided by the broker, which reads no prompt text.
  The tool and the contributors neutralise bodies and descriptions again before showing them.
- Names are slugs: no filesystem paths reach storage or export.
- Error messages of the sanitiser and codec never quote content; secret-shaped input is refused
  without being echoed.
- No repository content chooses where memory is stored or whether it is on: the store and the
  `[memory]` section are daemon-owned.
- Scope, provenance and taint come from durable records, never from model input; a worker can
  only call for sessions and tool calls of its own running turns.
- Claim checks are read-only, bounded and subject to the executor's path policy.
- Logs and spans carry ids, scope kinds, counts and byte sizes, never names, descriptions or
  bodies.

## 15. Tests

| Where | What |
|---|---|
| `craft-domain` `entities::memory` | slugs, scope keys round trip, applicable-scope precedence and additive agent scope, content normalisation and stable hashing, description rules, wire names |
| `craft-memory` | codec golden test against capture 05 (byte for byte, both directions), `#` in values, unknown fields kept, malformed input, `MEMORY.md` variants, render-then-parse property; sanitiser vectors (bidi, zero-width, tags, fake block headers, role markers, control characters), secrets rejected and benign text accepted, body and description caps (multi-byte), neutralisation property; slugs (property); links (code skipping); claims (the observed stale memory, path and symbol rules); index format, buckets, exactly 200 lines, 201 lines, byte cap boundaries, multi-byte truncation, order independence and cap properties; `prepare` |
| `craft-application` `tests/memory_contract.rs` | the repository contract on `MemoryStore` |
| `craft-storage` `tests/memory.rs` | the same contract on file and in-memory SQLite; fresh schema; restart; schema-enforced append-only and active-name uniqueness; upgrade from the previous schema and from the frozen version-1 fixture with data kept |
| `craft-memory` `search`, `verify` | tokenizer, stop words and term order, query-syntax refusal, weighted scoring, Jaccard similarity, snippets, term properties; suspect reasons, symbol needles, walk filters |
| `craft-application` `tests/session_memory.rs` | a save is in the very next index of every session (the stale-snapshot regression, with a primed cache); every session of a project resolves the same scopes and session scopes are visible to descendants only; writes need a recorded call, a forged call is refused, provenance and taint are recorded; near-duplicate hints and a taken name; recorded claim checks mark the index line suspect; deterministic, relevant recall; search never returns deleted or foreign entries; disabled memory |
| `craft-storage` `tests/memory_search.rs` | ranking, scopes, types and query safety on SQLite and in memory (same answers); the index follows update, verification, delete, restore and purge; upgrade from version 20 backfills active entries only; fresh schema |
| `craft-tools` `tests/builtin_memory.rs` | every command through the real `ToolRuntime`, broker and local executor; near-duplicate hints; view flags a deleted file and symbol, the index line turns suspect, verify marks; hostile markup inert, secrets refused without echo; the policy decides (ask without a rule, a deny rule on `memory_write` refuses saves and marks); invalid arguments refused before permission |
| `craft-runtime` `tests/context_memory.rs` | the index reflects a save in the same session; 210 memories are capped at 200 lines with the overflow line, byte-identical across a turn, bucketed by the turn start, uncut by the per-snippet cap and placed after instruction files; a delegated child gets the parent's index byte for byte; recall picks the relevant bodies deterministically and warns about a deleted file |
| `craft-daemon` `tests/e2e_memory_tool.rs`, `craft-worker` `tests/e2e_worker_memory.rs` | in-process and with a real worker process: a scripted model saves a memory without a prompt (`memory.saved`), the next request of the same turn has the index line, a fresh session's first request has it (no body), and the model views the body (`memory.recalled`); a configured deny rule refuses the save; `[memory] enabled = false` removes the tool and the index |
| `craft-runtime` `tests/worker_remote.rs` | memory calls over the worker channel are refused for sessions not assigned to the worker; a control plane without memory answers `disabled` |
| `craft-application` `services::memory` unit tests | write-rate reservations (caps, release on failure, bounded tracking), body edits, near-duplicate ranking, error mapping, import file names |
| `craft-application` `tests/services_memory.rs` | scope authorization (session, project, user, descendants, siblings, strangers, observers), secrets refused by a configured detector, provenance and taint on revisions and events, metadata-only events, revisions, conflicts and idempotent no-ops, near-duplicates, size, scope and rate limits, change feed resume, filtering and resync, export/import round trip in the Claude Code layout |
| `craft-server` `tests/ns_memory.rs` | every method over a socket with typed-result conformance, golden entry shape, keyed saves, access matrix, session events without bodies, feed resume and `resync_from`, export/import, no memory store attached |
| `craft-server` `tests/event_conformance.rs` | the seven `memory.*` payloads on every delivery path |
| `craft-daemon` `tests/e2e_memory.rs` | the SDK against a real daemon on SQLite: save, list, update, delete, secret refusal, session event, restart, restore, revisions, the change feed resumed across the restart, `resync_from` |
| `craft-daemon` `adapters::memory_secrets` | the redactor-backed detector (registered literals, built-in shapes, benign text) |

## 16. The memory service, protocol and events (WP12 T3)

### 16.1 The service

`craft_application::services::AgenticMemoryService` implements the `MemoryService` port (the model's
tool and the context contributors call it with a control-plane `MemoryCaller`) and offers the same
operations to clients through `Principal`-checked methods (`list_as`, `get_as`, `save_as`,
`update_as`, `delete_as`, `restore_as`, `link_as`, `revisions_as`, `changes_as`, `export_as`,
`import_as`). Every write:

1. resolves the target **inside the caller's scopes only**; an entry outside them is `not_found`;
2. normalises the content once with `craft_memory::prepare` (markup neutralised, secrets refused
   by the configured `SecretDetector`, sizes capped);
3. enforces the scope caps (2,000 active entries and 2 MiB of bodies per scope) for every writer
   and, for **model** writes, the per-turn (20) and per-session (100) write caps;
4. records provenance on the revision: actor (`model`, `user`, `import`), session, turn, tool
   execution, and `tainted_by` (the untrusted-output tools the writing turn had used);
5. commits through the repository (one revision and one change-feed record, atomically);
6. when the write came from a session, appends a durable, metadata-only `memory.*` event to that
   session (§16.3).

Writes that change nothing (an update with identical content, a link that exists, a delete of a
tombstone) return the entry and write no revision. `already_exists` carries up to three
near-duplicates (the same name first, then entries whose name and description share the most
words), so the model updates instead of duplicating.

**Write caps are process-local.** A model write *reserves* a slot before it reaches the repository
and gives it back if the write fails or is cancelled. The counters bound what one runtime can do in
one daemon life (at most 4,096 turns and sessions are tracked); a restart starts them again. The
durable record of every write is the change feed.

**Events after the commit.** The change feed is the authority for what changed; the session event
records that this session did it. The event is appended after the memory commit, and a failed
append is logged (ids only) without failing the call: failing would make a model retry a write that
already happened.

### 16.2 Scope authorization

The model's caller comes from `session_caller(session, turn, tool_execution, tainted_by)`: the
session owner's user scope, its project and workspace, the session and its ancestors. Children,
forks and teammates of a project resolve the same user, project and workspace scopes: every session
is equivalent and nothing is narrowed between them; agent memory (T5) only adds a scope.

A client call names a context (`MemoryContext`: at most one of session, workspace, project):

| Context | Read | Write | Scopes |
|---|---|---|---|
| none | authenticated | authenticated | `user` (the principal's) |
| project | project access | project owner or editor | `user`, `project` |
| workspace | access to its project | owner or editor of its project | `user`, `project`, `workspace` |
| session | session observer | session editor | `user`, the session's project and workspace, the session and its ancestors |

The `user` scope of a client call is always the **principal's**: a collaborator on someone else's
session sees the project's memory, never the owner's user memory. The service never asks the
repository for "every scope" (an empty scope list): an empty caller sees nothing.

### 16.3 Protocol and events

Methods (`docs/api/requests.md`, `memory.*`): `memory.list`, `memory.get`, `memory.save` (keyed),
`memory.update`, `memory.delete`, `memory.restore`, `memory.revisions`, `memory.link`,
`memory.changes`, `memory.export`, `memory.import` (keyed). Errors use the shared taxonomy with a
`details.reason` (`docs/api/errors.md`). `memory.changes` answers a cursor below the floor with
`cursor_expired` and one above the head with `cursor_invalid`; both carry `resync_from`.

Session events (`docs/api/events.md`): `memory.saved`, `memory.updated`, `memory.deleted`,
`memory.restored`, `memory.linked` (emitted by the service), `memory.recalled` and
`memory.claim_failed` (payloads defined here; emitted through `MemoryService::record_recall` and
`record_claim_failures` by the recall and the verifier, T4). Each carries `memory_id`, `revision` and
a change-feed position (`change_seq` for writes, `memory_watermark` for recalls), never a
description or a body. Replay rebuilds a turn's memory index with `list_as_of(scopes, watermark)`.

Export and import move the Claude Code layout **in the request and the response**: the daemon reads
and writes no filesystem path for them, so a client cannot make it touch an arbitrary directory and
remote clients work like local ones. One export covers one scope (names are unique per scope); an
import writes each file into the request's scope or its type's default scope, through the same
`prepare` as every write, with one result per file.

### 16.4 Daemon wiring and privacy

The daemon builds the service over its SQLite store with `RedactorSecretDetector`: the built-in
credential shapes plus whatever the shared `Redactor` would redact (runtime-registered secrets and
configured extra patterns). The server exposes `memory.*` only when a service is attached
(`ServerBuilder::memory_service`); otherwise they answer `unsupported_capability`.

Memory text leaves the daemon only in responses to authorized clients and in the model requests of
sessions that apply it. Logs record ids, never names or bodies; events carry names (slugs) but never
descriptions or bodies.

### 16.5 Not yet

- The `memory.search`, `memory.verify`, `memory.purge` and `memory.settings.*` protocol methods
  (study §4.12) are not built; the model tool's `search` and `verify` use the ports of §10 to
  §13 directly.
- Change-feed retention (`prune_changes`) is not scheduled by the daemon yet; the feed grows until a
  retention task exists.
