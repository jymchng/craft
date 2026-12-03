# HANDOFF: WP12 T4 (memory tool, index, recall, verifier)

- Branch: `worktree-agent-a802bc8e44792d276`
- Base: T1 + T3 (merged in `ae6a57c`), and **`integration-wave-1` merged** (see "Resume state").
- Status: **in progress** (resumed after an account switch; gates running).

## Resume state (newest first)

1. `integration-wave-1` is merged. Conflicts were the method count in
   `crates/craft-protocol/tests/debugging.rs` (union: `+ 1 + 11`, 136 methods) and the two generated
   docs (`docs/api/events.md`, `docs/api/implementation-status.md`). The generated docs were taken
   from the tag and **must be regenerated**:
   `CRAFT_BLESS=1 cargo test -p craft-server --test status_doc --test event_conformance`
   (expected: 136 methods, 96 event types). Check `git diff docs/api` afterwards and commit.
2. `ccfa39e` flipped 1470 files to mode 100755 by accident; the next commit restores them
   (`git diff --summary integration-wave-1 HEAD | grep 'mode change'` must print nothing).
3. `CHANGELOG.md` has the agentic memory entry.
4. The gate script is the "Next steps" list below, run in order with `CARGO_INCREMENTAL=0`.
   Results are recorded under "Gate results" once they exist. Nothing below has been re-run on the
   merged tree unless "Gate results" says so.

## Gate results (merged tree, head `4c07e31` or later, `CARGO_INCREMENTAL=0`)

| Command | Result |
|---|---|
| `cargo test -p craft-tools --test builtin_memory` | 6 passed |
| `cargo test -p craft-runtime --test context_memory --test worker_remote` | 5 + 11 passed |
| `cargo test -p craft-daemon --test e2e_memory_tool --test e2e_memory` | 3 + 1 passed |
| `cargo test -p craft-worker --test e2e_worker_memory` (first run ever) | 1 passed |
| `CRAFT_BLESS=1 cargo test -p craft-server --test status_doc --test event_conformance` | 3 + 8 passed; docs regenerated and committed (136 methods, 96 event types) |
| `cargo test -p craft-domain -p craft-permissions -p craft-config -p craft-protocol -p craft-memory` | all passed (exit 0) |
| `cargo test -p craft-application --test session_memory --test services_memory --test memory_contract` | 8 + 11 + 7 passed |
| `cargo test -p craft-storage --test memory_search --test memory --test migrations` | 5 + 7 + 11 passed |
| `cargo test -p craft-runtime --lib` | 60 passed |
| `craft-daemon --lib --test adapters_approval --test e2e_permission_modes --test e2e_tools --test e2e_skills --test e2e_children` | pending |
| clippy `-D warnings` (list in "Next steps", plus `craft-protocol`, `craft-server`, `craft-domain`) | pending |
| `cargo fmt --all --check` | pending |
| `cargo test -p craft-server --test status_doc --test event_conformance` without `CRAFT_BLESS` | pending |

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

## Tests

Passed before the last WIP commit (pre-merge and post-merge where noted):

- `craft-memory` lib (48), `craft-application` `session_memory` (8, post-merge), `services_memory` (T3, 11, post-merge), `memory_contract`
- `craft-storage` `memory_search`, `memory`, `migrations` (pre-merge; storage unchanged by the merge)
- `craft-tools` `builtin_memory`: 5/6 post-merge; the failing one (`view` of a deleted name now returns the tombstone under T3) is fixed in `4172ef8`, **not yet re-run**
- `craft-runtime` `context_memory`: 4/5 post-merge; the failing one hit T3's 100-writes-per-session limit, fixed in `4172ef8` (writes spread over 3 sessions), **not yet re-run**; `worker_remote` passed post-merge
- `craft-daemon` `e2e_memory_tool` passed **pre-merge** (with the old test service); not yet re-run on T3's service
- `craft-worker` `e2e_worker_memory` (process mode): **never run yet**

Not run yet: clippy `-D warnings`; the broader regression set (`craft-domain`, `craft-permissions`, `craft-config`, `craft-protocol`, `craft-runtime --lib`, `craft-daemon --lib` + `adapters_approval`, `e2e_permission_modes`, `e2e_tools`, `e2e_skills`, `e2e_children`). Risk: tests that count policies or category lists may see the two new built-in rules / categories.

## Next steps

```bash
cd /root/rust_projects/craft/.claude/worktrees/agent-a802bc8e44792d276
cargo fmt --all
cargo test -p craft-tools --test builtin_memory
cargo test -p craft-runtime --test context_memory --test worker_remote
cargo test -p craft-daemon --test e2e_memory_tool --test e2e_memory
cargo test -p craft-worker --test e2e_worker_memory
cargo test -p craft-domain -p craft-permissions -p craft-config -p craft-protocol -p craft-memory
cargo test -p craft-application --test session_memory --test services_memory
cargo test -p craft-storage --test memory_search --test memory --test migrations
cargo test -p craft-runtime --lib
cargo test -p craft-daemon --lib --test adapters_approval --test e2e_permission_modes --test e2e_tools --test e2e_skills --test e2e_children
cargo clippy -p craft-memory -p craft-application -p craft-storage -p craft-tools -p craft-runtime -p craft-daemon -p craft-config -p craft-worker --all-targets --all-features -- -D warnings
# when it exists:
git tag -l integration-wave-1 && git merge integration-wave-1
```

Do not commit `Cargo.lock` (`git checkout -- Cargo.lock` before committing).

## Known limitations

- Recalled bodies are computed once per turn and user message (the index itself is fresh every request).
- Taint list is fixed: `http_fetch`, `mcp__*`, delegation tools.
- Agent scope, `PinnedFacts`, replay of the index are T5; client surfaces T6.
- The `memory.search` / `memory.verify` protocol methods are not built (the tool uses the ports directly).
