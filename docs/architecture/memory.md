# Agentic memory

- Status: **core implemented** (WP12 T1: domain model, `craft-memory`, repository port and both
  stores, migration `0020_memory`). Not yet implemented: the memory service, protocol methods and
  events (T3), the model-facing `memory` tool, index contributor, recall and claim verifier
  (T4), compaction, agent-scope and replay wiring (T5), client surfaces (T6). Instruction files
  (`AGENTS.md`, `CLAUDE.md`, rules, imports) are a separate subsystem (T2).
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
    core["craft-memory<br/>codec, sanitize, slug, links, claims, index, limits, draft"]
    app["craft-application<br/>ports::memory (MemoryRepository, MemoryService)<br/>memory::MemoryStore (in-memory), contract::memory"]
    storage["craft-storage<br/>memory (SQLite, migration 0020)"]
    core --> domain
    app --> domain
    storage --> app
```

- `craft-memory` depends on `craft-domain` only (plus `regex`, `chrono`, `thiserror`). It has no
  I/O, no async runtime and no storage. The memory service (T3, in `craft-application`) and the
  context contributors (T4, in `craft-runtime`) call it.
- The repository port is in `craft-application`; services hold `Arc<dyn MemoryRepository>`.
  `MemoryStore` (feature `memory`) and `SqliteStore` implement it and pass the same contract suite.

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
JSON `doc` columns are authoritative; typed columns are indexes. Bodies live only in `doc`
columns and never in logs or spans.

## 9. Security and privacy (core part)

- Memory text is **untrusted** (it may derive from injected tool output): neutralised on write and
  render, secrets rejected, sizes capped, provenance and taint recorded per revision, every write
  visible in the feed. It is rendered only inside the existing "untrusted" context block and can
  never grant a permission (T4).
- Names are slugs: no filesystem paths reach storage or export.
- Error messages of the sanitiser and codec never quote content.
- No repository content chooses where memory is stored: the store is daemon-owned.

## 10. Tests

| Where | What |
|---|---|
| `craft-domain` `entities::memory` | slugs, scope keys round trip, applicable-scope precedence and additive agent scope, content normalisation and stable hashing, description rules, wire names |
| `craft-memory` | codec golden test against capture 05 (byte for byte, both directions), `#` in values, unknown fields kept, malformed input, `MEMORY.md` variants, render-then-parse property; sanitiser vectors (bidi, zero-width, tags, fake block headers, role markers, control characters), secrets rejected and benign text accepted, body and description caps (multi-byte), neutralisation property; slugs (property); links (code skipping); claims (the observed stale memory, path and symbol rules); index format, buckets, exactly 200 lines, 201 lines, byte cap boundaries, multi-byte truncation, order independence and cap properties; `prepare` |
| `craft-application` `tests/memory_contract.rs` | the repository contract on `MemoryStore` |
| `craft-storage` `tests/memory.rs` | the same contract on file and in-memory SQLite; fresh schema; restart; schema-enforced append-only and active-name uniqueness; upgrade from the previous schema and from the frozen version-1 fixture with data kept |
