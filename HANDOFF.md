# HANDOFF: WP12 T4 (memory tool, index, recall, verifier)

**Finished; ready for integration wave 3.**

- Branch: `worktree-agent-a802bc8e44792d276` (pushed to `origin`)
- Base: T1 + T3 (merged in `ae6a57c`) and `integration-wave-1` (merged in `bb2116a`).
- `Cargo.lock` is not committed by this branch beyond the tag's version; the coordinator
  regenerates it (this branch needs the `craft-memory` entries).

## What happened after the account switch

1. `e35204d` restores file modes: `ccfa39e` had flipped 1470 files to 100755 by accident.
   `git diff --summary integration-wave-1 HEAD | grep 'mode change'` prints nothing.
2. `bb2116a` merges `integration-wave-1`. Conflicts:
   - `crates/craft-protocol/tests/debugging.rs`: method count is the union,
     `87 + NEW_METHODS.len() + 7 + 2 + 3 + 1 + 11` = 136 (the tag's `+ 1` fixes a count that was
     already one short; the 11 are the `memory.*` methods).
   - `docs/api/events.md`, `docs/api/implementation-status.md`: regenerated with `CRAFT_BLESS=1`
     in `4c07e31` (136 methods, 96 event types); hand-written text of both sides is kept.
3. Numbering: migration `0021_memory_search` is used by no other branch (others: `0010`, `0011`,
   `0020`, `0022_instruction_activations`). This branch adds no ADR.
4. Clippy 1.95 fixes: `bf719d5` (craft-memory, craft-tools), `4fbe61c` (craft-runtime), and
   `0cb30e5` in **craft-provider** (`sse.rs`, `collapsible_match`). The last one is not memory
   code: the lint fails on `integration-wave-1` itself and blocks clippy of every dependent crate.
   Behaviour is unchanged.
5. No test needed a changed count or assertion for the two built-in memory rules or the two
   new categories. No code bug was found by the stale tests.
6. `CHANGELOG.md` has the agentic memory entry.

## Gate results (merged tree, `CARGO_INCREMENTAL=0`, load average 45 to 55)

| Command | Result |
|---|---|
| `cargo test -p craft-tools --test builtin_memory` | 6 passed (re-run after the lint fix: 6 passed) |
| `cargo test -p craft-runtime --test context_memory --test worker_remote` | 5 + 11 passed (`context_memory` re-run after the lint fix: 5 passed) |
| `cargo test -p craft-daemon --test e2e_memory_tool --test e2e_memory` | 3 + 1 passed |
| `cargo test -p craft-worker --test e2e_worker_memory` (first run ever) | 1 passed |
| `CRAFT_BLESS=1 cargo test -p craft-server --test status_doc --test event_conformance` | 3 + 8 passed |
| the same without `CRAFT_BLESS` (docs are in sync) | 3 + 8 passed |
| `cargo test -p craft-domain -p craft-permissions -p craft-config -p craft-protocol -p craft-memory` | exit 0, no failure |
| `cargo test -p craft-memory --lib` (after the lint fix) | 48 passed |
| `cargo test -p craft-application --test session_memory --test services_memory --test memory_contract` | 8 + 11 + 7 passed |
| `cargo test -p craft-storage --test memory_search --test memory --test migrations` | 5 + 7 + 11 passed |
| `cargo test -p craft-runtime --lib` | 60 passed |
| `cargo test -p craft-daemon --lib --test adapters_approval --test e2e_permission_modes --test e2e_tools --test e2e_skills --test e2e_children` | 66 + 8 + 3 + 3 + 1 + 3 passed |
| `cargo test -p craft-provider sse` (after the `sse.rs` lint fix) | exit 0 (25 lib tests and the matching integration tests) |
| `cargo clippy --keep-going -p craft-memory -p craft-application -p craft-storage -p craft-tools -p craft-runtime -p craft-daemon -p craft-config -p craft-worker -p craft-protocol -p craft-server -p craft-domain --all-targets --all-features -- -D warnings` | exit 0 |
| `cargo fmt --all --check` | clean |

Not run here (left to the integration gate): the full workspace test run, `craft-tui`,
`craft-client`, `craft-e2e`, and clippy for crates outside the list above.

## Done

| Scope | Where |
|---|---|
| `memory` model tool: `list`, `view`, `search`, `save` (near-duplicate hints), `update` (rename, description, body, `old_str`/`new_str`, `insert_line`, `expected_revision`), `delete`, `link`/`unlink`, `verify` (`mark_verified`) | `crates/craft-tools/src/builtin/memory.rs` |
| Permission categories `memory_read` / `memory_write` (not mutating, so `plan` allows them); daemon built-in global allow rules (a configured deny/ask overrides) | `craft-domain` `entities/permission.rs`, `craft-protocol` `dto/approval.rs`, `craft-config` `PERMISSION_CATEGORIES`, `craft-daemon` `adapters/approval.rs::builtin_rules` |
| Session port `SessionMemory` (one `call(ctx, MemoryRequest)`), `MemorySearch`, `ClaimProbe` | `craft-application/src/ports/session_memory.rs` |
| `SessionMemoryService` (control plane): callers via T3 `session_caller` (`MemoryCallers` trait, impl for `AgenticMemoryService`), write provenance + taint from tool-call records, index cache keyed by feed head + claim-check epoch (stale-snapshot fix), near duplicates, `record_recall` (tool/auto, watermark) and `record_claim_failures` | `craft-application/src/services/session_memory.rs` |
| `MemoryVerifier` + executor probes (path `stat`, bounded symbol walk; budget exhaustion = `unchecked`) | `services/memory_verify.rs`, `craft-tools/src/builtin/memory_probe.rs`, `craft-memory/src/verify.rs` |
| FTS5 migration `0021_memory_search` (triggers, backfill) + SQLite and in-memory search | `craft-storage/migrations/0021_memory_search.sql`, `craft-storage/src/memory/search.rs`, `craft-application/src/memory/memory_search.rs`, `craft-memory/src/search.rs` |
| Contributors: `MemoryIndexContributor` (every request, 200 lines / 25 KiB, ages from `turn_started_at`), `RecallContributor` (`[memory] auto_recall`, default off, 3 entries / 6 KiB, per-turn cache) | `craft-runtime/src/context/memory.rs`; `ContributionContext` gained `turn_id`, `turn_started_at`; memory snippets have their own 34 KiB budget (`contributors.rs`) |
| Worker processes: `WorkerRequest::Memory`, `RemoteSessionMemory`; daemon checks session assignment, running turn and tool-call ownership first, then resolves caller itself | `craft-runtime/src/worker/remote/{wire,client,server}.rs`, `craft-daemon/src/worker_process.rs`, `compose/workers.rs` |
| Daemon wiring over T3's `AgenticMemoryService` | `craft-daemon/src/compose/{memory,stack,tools,mod}.rs` |
| Config `[memory]` (`enabled`, `auto_recall`, `recall_max_entries`, `recall_max_bytes`; daemon-only) | `craft-config` model/schema/validate |
| Docs | `docs/architecture/memory.md` (§8 to §16), `agent-runtime.md` (context order), `persistence.md` (0021), `deployment/workers.md`, `getting-started/configuration.md`, `tui/claude-code-parity.md` (WP12 rows) |

## For T5 and later

- Agent scope, `PinnedFacts` and replay of the index (T5); client surfaces (T6).
- The `memory.search`, `memory.verify`, `memory.purge` and `memory.settings.*` protocol methods
  are not built; the tool uses the ports directly.
- Change-feed retention (`prune_changes`) is not scheduled by the daemon.

## Known limitations

- Recalled bodies are computed once per turn and user message (the index itself is fresh every request).
- Taint list is fixed: `http_fetch`, `mcp__*`, delegation tools.
- Agent scope, `PinnedFacts`, replay of the index are T5; client surfaces T6.
- The `memory.search` / `memory.verify` protocol methods are not built (the tool uses the ports directly).
