# Integration wave 2: handoff

Delete this file before `main` is fast-forwarded to the final head.

## Where things stand

- Worktree: `/root/rust_projects/craft/.claude/worktrees/agent-aaa3567c50192b347`
- Branch: `worktree-agent-aaa3567c50192b347`, based on tag `integration-wave-1` (`8398e6a`).
- Last merge commit: see the table. `HANDOFF.md` is updated and committed after each merge.
- The branch is pushed to `origin` after each merge (backup). Nothing is tagged; `main` is untouched.
- Scratch logs live in `/tmp/iw2b/` (not authoritative).

## The 9 merges

| # | Branch | State |
|---|---|---|
| 1 | `worktree-agent-a6c9e95dcc73d0ed5` (TUI hub on live feed) | done: `c52a9db` |
| 2 | `worktree-agent-a4ae803442a63daf5` (subagent parity) | done: `d01900e`, fix-up `c994e24` |
| 3 | `worktree-agent-a62f1b68cbf105ac5` (WP5 background + Monitor) | done: `f7328c3` (ADR renumbered to 0024) |
| 4 | `worktree-agent-afafe87a3db89a090` (TUI approvals, modes, /permissions, /plan, /skills) | done: `79bd690` |
| 5 | `worktree-agent-ad70099d953a1d28c` (TUI subagent display) | done: `68ff94a`, fix-up `03c1d49`. `cargo test -p craft-tui`: 465 passed |
| 6 | `worktree-agent-aab5cb2ba76455337` (WP11 messaging) | done: `c924515`. Workspace check passed; `status_doc` and `event_conformance` blessed and passing |
| 7 | `worktree-agent-a035078f2e1b1ed6b` (context protocol gaps) | done: `3de57f0`. Workspace check passed; `status_doc` and `event_conformance` blessed and passing |
| 8 | `worktree-agent-a51dc2f790dd5b579` (WP12 T2 instructions) | done: `d602019`. Conflicts were unions; workspace check passed |
| 9 | `worktree-agent-a0cd8a7569671ccc3` (WP12 T3 memory service, includes T1) | done: `67bf97f`. Workspace check passed; `status_doc` (9) and `event_conformance` (3) blessed and passing |

## Conflict resolutions so far

### Merge 1 (hub)
- `crates/craft-protocol/tests/debugging.rs`: the method count is the union of both sides: `+ 1` for `auth.token.list` and `+ 6` for the hub methods.
- `docs/api/implementation-status.md`: regenerated with `CRAFT_BLESS=1` (`status_doc`, `event_conformance`). Both pass.
- `cargo test -p craft-protocol` passed after the merge.

### Merge 2 (subagent parity)
- **Owner decision kept.** No parent clamp, attenuation or ceiling survives.
  - The delegation adapter (`crates/craft-daemon/src/adapters/delegation.rs`) is identical to the branch's non-clamping version.
  - In orchestration, nothing is clamped or narrowed between parent and child.
  - `profile.budgets.clamp_to(&session.config.budgets)` in `craft-runtime/src/agent/turn.rs` stays. It limits an agent profile by its own session's budgets. It is not parent-to-child.
- **Method count.** Union, `+ 1` for `agent.definitions.list`.
- **`session.usage`.** It now takes `SessionUsageParams` with `include_children` in:
  - `craft-protocol` `methods/mod.rs`;
  - `craft-client` `api.rs`;
  - the TUI (`craft-tui/src/client/controls.rs`, `include_children: false`).

  The change is wire-compatible.
- **`SessionSummary`.** It has both the hub fields (`attention`, `activity`, `usage`) and `child_count` / `active_children`. Both server mappings set them to `None`.
- **`delegation_agent_types(config)`.** Moved into `compose/stack.rs`. It is built from `FsAgentCatalog` (`agents::catalog_config`). Callers updated: `compose/tools.rs` and `worker_process.rs`.
- **`compose/mod.rs`.** Has both `pub mod agents;` and `pub mod checkpoints;`. The `ServiceContext` keeps wave 1's shared `policy_store` / `policy_admin` and adds:
  - the delegation limits and timeouts in `ServiceLimits`;
  - `.with_agent_catalog(agents::catalog(config)?)`.
- **`daemon.rs`.** Keeps the replay reconciler and adds the delegation timeout sweeper, both at startup and at shutdown. The startup doc list was renumbered.
- **`craft-config/src/validate.rs`.** Keeps `validate_workers` and adds `validate_delegation`.
- **`craft-runtime/src/agent/turn.rs` `tool_specs`.** The branch's `tool_deny_list` filter was added. Wave 1's skill `allowed-tools` intersection is still there.
  - That intersection contradicts the owner decision.
  - The brief says the fix comes in a separate skills branch, so it was left alone.
  - The same applies to `docs/architecture/agent-runtime.md:267`.
- **`craft-tools/src/delegation.rs` `DelegationBudget`.** Keeps the `Serialize, Deserialize` derive, which the worker wire needs, and takes the branch's doc.
- **Taken from HEAD:** `facade.rs` (`with_hub_state`) and the `Cargo.toml` comment.
- **Fix-ups in wave-1 code:**
  - `UserMessage { text, author: None }` in `services/debug/replay.rs`;
  - `tool_call_count` / `last_tool: None` in `contract/mod.rs`.

### Merge 5 (TUI subagent display)
- Registries (`actions`, `commands`, `navigation`, `screens`, `state`, `dispatch`, `client`): both sides kept (permissions/skills and subagents).
- `/agents` reads `agent.definitions.list` (merge 2) and falls back to the built-in types on an older server.
- `← N agents`: the pill uses the hub attention count (`state::hub::attention_count`); the status row leaves the hint to the pill while the pill row is shown.
- `slash_completion_*` snapshots re-accepted from a test run. Expected diff: `/tasks` description, `/agents` moved below the fold, `/clear` visible.
- Fix-up `03c1d49`: `historical_fixtures` (39 files in `v1_prd04`), `file_snapshots` (schema version is `latest_schema_version()`).

### Merge 6 (WP11 messaging)
- `delegation_message` goes through `MessagingService` (a `message` item, never a user message of the child). `TurnService::steer_as` and `UserMessage.author` stay for user steers and background notices. `docs/architecture/orchestration.md` §0.10 says so.
- `adapters/delegation.rs`: HEAD's non-clamping budget and catalog-based agent types kept; the branch's clamp doc and clamp test are gone.
- Events, methods, counts: union (background 4 events / 3 methods, messaging 4 / 3). `debugging.rs` method count is `87 + NEW + 7 + 2 + 3 + 1 + 6 + 1 + 3 + 3`.
- Test gateway (`craft-runtime/tests/support_agent`): one ephemeral list (`stream`, `stream_events()`); the branch's duplicate `live` list was dropped.
- `ServiceLimits`: delegation limits, delegation timeouts, messaging limits.
- Fix-ups inside the merge: `timeout_secs: None` in `messaging/deliver.rs`; `author: None` in `tests/services_messaging.rs`.
- Parity doc §4.4: the WP11 capability rows say `has (daemon)` (the branch still listed them as missing).

### Merge 7 (context protocol gaps)
- `UserMessage` (domain and wire) has both `author` and `file_references`. `ItemKind` has 20 kinds (`message`, `compaction_request`, `compaction_summary`).
- `session.usage` keeps `SessionUsageParams` (`include_children`) and gains pricing fields.
- TUI `SendMessage` carries `skills` and `references`.
- Fix-ups inside the merge: `file_references` / `references` added to initializers in `services/background.rs`, `tui/client/subagents.rs`, `tests/services_overview.rs`, `tests/services_background.rs`, `tests/services_messaging.rs`.
- `docs/tui/design.md` gap table: rows closed by merge 4 stay removed; rows closed by this branch are struck through.

### Merge 8 (WP12 T2 instructions)
- All unions: `mod hub` + `mod instructions`; `[messaging]` + `[instructions]` config (model, schema, validate, docs); migrations 10, 11, 22.
- Parity doc: the memory section is `§2.12` (the branch had a second `§2.10`); it stays outside the §4.1 counts, as the branch states.
- README crate table: `craft-instructions` added.

### Merge 9 (WP12 T1 and T3 agentic memory)
- Unions everywhere: events are background 4 + messaging 4 + memory 7; `debugging.rs` method count adds `instructions.resolve` and the 11 `memory.*` methods; migrations in order 10, 11, 20, 22; server builder has `background_control` and `memory_service`.
- `docs/architecture/memory.md` is one document: agentic memory in §1 to §11 (code comments cite those numbers), instruction memory as §12.
- `docs/api/events.md`: 104 event types (85 did not conform, 19 did).
- `Cargo.lock` is deliberately not in the merge commits; it is committed once as `build: refresh Cargo.lock after integration wave 2`.

### State after merge 9 (2026-12-03)
- Done and pushed: merges 5 to 9, the parity §4.1 recount (310 rows: has 126, partial 72, missing 91, n.a. 21), `Cargo.lock`, and two clippy commits for `clippy::collapsible_match` (clippy 0.1.95): `crates/craft-provider/src/sse.rs` and five sites in `craft-tui` (`components/markdown.rs`, `dispatch/hub_feed.rs`, `dispatch/permissions.rs`, `screens/agents/mod.rs`, `state/hub/feed.rs`). All are match guards or a named local; no `#[allow]`. Every affected match ends in `_ => {}`, so behaviour is unchanged.
- Gate, first run (`/tmp/iw2b/gate.sh`, logs `/tmp/iw2b/g_*.log`, each ends with `EXIT <code>`):
  - `cargo fmt --all --check`: passed.
  - clippy `-D warnings`: FAILED with the five `craft-tui` sites above (it stopped there, so later crates were not linted). Fixed in the commit that carries this note; the fix is NOT yet confirmed by clippy.
  - `UPDATE_DOCS=1 cargo test -p craft-tui --test docs`: still compiling.
  - `cargo test --workspace --all-features --no-fail-fast`: queued behind it, not started.
- Second clippy run with `--keep-going` is queued on the build lock: log `/tmp/iw2b/cl2.log`.
- The `craft-tui` edits landed while the gate was compiling, so rerun `cargo test -p craft-tui` on the final tree.

### Remaining (in order)
1. Read the gate logs; fix real failures as `fix(integration): …`; rerun timing-sensitive failures alone (never weaken them). Not yet run on the merged tree: the tests of `craft-protocol`, `craft-domain`, `craft-application`, `craft-storage`, `craft-daemon` for merges 6 to 9 (only `cargo check`, the two blessed server tests and `craft-tui` after merge 5 were run).
2. Commit anything `UPDATE_DOCS=1` or insta changed (expected diffs only).
3. Secret scan against `integration-wave-1` (the only hits so far are detector regexes in `craft-memory` and a `concat!` fixture), delete this file, push.
- Load on the machine is 60 to 80 on 8 cores: a workspace check takes 15 to 22 minutes, a test build longer. Run long commands with `nohup` and a log file.

## Coherence decisions (merges 1 to 3, applied)

- **Background notice outbox vs `SettlementReactor`: keep them separate.**
  - Background notices are produced by daemon-local watchers. They are settled atomically with task state (`settle_task`), and carry batch membership that event replay cannot.
  - The reactor is event-driven: child settlement and steers.
  - The background branch's ADR already records this alternative.
  - Exactly-once comes from the claim/batch-id idempotency key `bg-wake:<batch>`.
  - Document this in the merge 3 commit.
- **Background ADR renumbering.** `docs/adr/0022-background-work-and-monitors.md` becomes `0024-background-work-and-monitors.md`. Taken: 0016 to 0021, 0022 (hub feed), 0023 (messaging). Fix every link with `grep -rn "0022-background" docs crates`, and update the ADR's own title and "Numbering" note.
- **Migrations.** 0010 (background), 0011 (hub), 0020 (memory) and 0022 (instructions) do not collide. No renumbering is needed.
- **`tool.background` is in-process only.** Worker processes build their stack with `process_manager: None`. Register background on the in-process tool runtime only, and document this.
- **Merge 3 wiring.**
  - Branch 3 adds `runtime: Arc<ToolRuntime>` to `compose::tools::Tools` and calls `tools.runtime.register_background(background.host(), background.promotions())`.
  - In HEAD, tools come from `stack::tools`, so `StackTools` must also expose the `ToolRuntime`.
  - `compose::execution` uses `crate::background::manager_config(config, paths, redactor)`.
  - `daemon.rs`:
    - recover background before supervisor recovery;
    - `background.start()` and `sweep_logs` after the relay;
    - `background_control` on the server builder;
    - background shutdown before the supervisor.

## Next commands

```bash
cd /root/rust_projects/craft/.claude/worktrees/agent-aaa3567c50192b347
# 1. Finish verifying merge 2:
CARGO_INCREMENTAL=0 cargo check --workspace --all-targets --all-features --message-format short
#    Fix errors and commit as "fix(integration): ...".
# 2. Merge 3:
git merge --no-ff worktree-agent-a62f1b68cbf105ac5 -m "merge: WP5 background work and Monitor"
#    About 29 conflicts are expected (config, daemon, protocol events, server,
#    storage, docs). Then renumber the ADR (see above).
# 3. Merges 4 to 9 in order, each with --no-ff and the Co-Authored-By trailer.
#    Check for markers before every commit:
git grep -nE '^(<<<<<<<|=======$|>>>>>>>)' -- .
# 4. Regenerate the generated files:
CRAFT_BLESS=1 cargo test -p craft-server --test status_doc --test event_conformance
UPDATE_DOCS=1 cargo test -p craft-tui --test docs
#    Insta snapshots: accept only the diffs you expected.
#    Recompute the docs/tui/claude-code-parity.md counts from the §2 matrix.
# 5. Run the gate (see the brief), regenerate and commit Cargo.lock, run the
#    secret scan of `git diff integration-wave-1`, and delete this file.
```

## Gate status
Not run yet. Done so far:
- after merge 1: `status_doc` and `event_conformance` (bless) passed, and `craft-protocol` tests passed;
- merge 2: workspace check in progress.

## Known failures
None confirmed yet.
