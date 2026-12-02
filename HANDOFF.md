# Integration wave 2: handoff

Delete this file before `main` is fast-forwarded to the final head.

## Where things stand

- Worktree: `/root/rust_projects/craft/.claude/worktrees/agent-aaa3567c50192b347`
- Branch: `worktree-agent-aaa3567c50192b347`, based on tag `integration-wave-1` (`8398e6a`).
- Last merge commit: `d01900e` (merge 2). This file is committed on top of it.
- Nothing has been pushed or tagged.

## The 9 merges

| # | Branch | State |
|---|---|---|
| 1 | `worktree-agent-a6c9e95dcc73d0ed5` (TUI hub on live feed) | done: `c52a9db` |
| 2 | `worktree-agent-a4ae803442a63daf5` (subagent parity) | committed: `d01900e`. The workspace `cargo check` was still running when this file was written. Fix-ups may still be needed. |
| 3 | `worktree-agent-a62f1b68cbf105ac5` (WP5 background + Monitor) | not started |
| 4 | `worktree-agent-afafe87a3db89a090` (TUI approvals, modes, /permissions, /plan, /skills) | not started |
| 5 | `worktree-agent-ad70099d953a1d28c` (TUI subagent display) | not started |
| 6 | `worktree-agent-aab5cb2ba76455337` (WP11 messaging) | not started |
| 7 | `worktree-agent-a035078f2e1b1ed6b` (context protocol gaps) | not started |
| 8 | `worktree-agent-a51dc2f790dd5b579` (WP12 T2 instructions) | not started |
| 9 | `worktree-agent-a0cd8a7569671ccc3` (WP12 T3 memory service) | not started |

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

## Coherence decisions (planned, not yet applied)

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
