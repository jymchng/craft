# Handoff: session equivalence and skills `allowed-tools` pre-approval

- Branch: `worktree-agent-a0fdbcacbddc610af`
- Worktree: `/root/rust_projects/craft/.claude/worktrees/agent-a0fdbcacbddc610af`
- Code head before this file: `c6fa5f8` (`wip(skills): allowed-tools as turn-scoped pre-approval; drop narrowing`)
- Delete this file before the branch is merged.

## Merge state

- `main` merged (`60de956`): PRD 02/05 conflicts resolved in favour of main. The
  session-equivalence rule is restated in PRD 05 §11.1, and references now point there.
- `integration-wave-1` (`8398e6a`) merged cleanly (`d041afb`).

## Docs sweep

Done:

- `docs/extensions/skills.md`: the front-matter row; a new "`allowed-tools` pre-approves" section
  (rules, mapping table, auditing); the "What Craft does not do" bullet.
- `docs/adr/0016-agent-skills-support.md`: decision 7 and the consequences reworded; amendment
  section added.
- `docs/extensions/skills-hook.md`: `tool_limit` removed from the trait and the contract.
- `docs/architecture/agent-runtime.md`: contributors paragraph.
- `docs/architecture/permissions-and-approvals.md`: new section "Skill pre-approvals
  (turn-scoped)"; policy listing mentions `skill`.
- `docs/deployment/workers.md`: skill pre-approvals read over the channel.
- `docs/architecture/orchestration.md` §0.6: the "budget clamped to the parent's remaining budget"
  wording is replaced.
- `docs/api/requests.md` and `docs/api/compatibility.md`: the additive revision.
- `docs/tui/claude-code-parity.md`: the Skills row updated, a new `allowed-tools` row (`has`, P1),
  counts updated (279 rows, 104 P1).
- `CHANGELOG.md`: Added and Changed entries.

Kept as facts about other products: `docs/research/tui/deepseek-harness-tui-features.md`
lines 1275 ("clamped shell") and 1277 ("a private grant narrows tools ...").

Remaining:

- None found by grep. A final re-grep after the next merge is advisable:
  `grep -rn -i -E "narrow|attenuat|intersect|clamp" docs prds`.
- The code still clamps child budgets: `Session::new_child`, `SessionConfig::overlay_on`
  (`clamp_to`) and `craft-daemon/src/adapters/delegation.rs` (`remaining()` / `clamp`). PRD 02
  line 328 assigns that removal to the subagent-parity engineer, so it was deliberately **not**
  changed here. Only the orchestration doc wording was fixed.

## Skills `allowed-tools` pre-approval

Implemented (in `c6fa5f8`; `cargo check --workspace --all-targets` is clean apart from one unused
import, fixed before the commit):

- `crates/craft-permissions/src/preapproval.rs`:
  - `PreApproval`, `PreApprovalSource::Skill`, `PreApprovalContext`, `PreApprovalSet`;
  - `pre_approvals_from_allowed_tools`, and `tool_alias` (the Claude name table);
  - `Bash(git add:*)` maps to `shell_run` / `shell_bg_start` with the command pattern
    `git add *`; file tools get workspace-relative path patterns; `WebFetch(domain:x)` maps to a
    host pattern; tool globs are supported;
  - ignored entries are reported. Unit tests are included.
- `engine.rs`:
  - `PolicyEngine::with_pre_approvals` consults them only for a unit no rule matched while the
    default is `Ask`. Never explicit, so a path outside the workspace still asks; hazards still
    ask; the mode is applied afterwards;
  - `ReasonKind::SkillPreApproval`, `Evaluation.pre_approved_by` and `Evaluation::reason_code()`
    (`SkillPreApproval(<skill>)`).
- `store.rs`: `PolicyStore::pre_approvals(scope, turn)` (default: none).
  `InMemoryPolicyStore::set_pre_approvals` and `end_turn`.
- `broker.rs`: reads the pre-approvals with `ctx.turn_id`. A read error means none, so the call
  asks.
- `craft-tools/src/runtime/persist.rs`: the `permission.evaluated` reason and the decision record
  use `reason_code()`.
- `craft-skills`: `SkillSet::allowed_tools(&plan.activated)` and `SkillAllowedTools` replace
  `tool_limit`; docs and tests updated.
- `craft-runtime`:
  - `SkillProvider::tool_limit`, `ContextEngine::skill_tool_limit`, `TurnRun.skill_tool_limit`
    and the `tool_specs` narrowing step were removed;
  - `WorkerRequest::PolicyPreApprovals { scope, turn_id }` (client `RemotePolicyStore`, server
    handler with `check_session`).
- `craft-daemon`:
  - `adapters/pre_approvals.rs`: `SkillPreApprovals` implements `TurnPreApprovals`. It reads the
    turn, the session, the workspace and the agent registry, then calls
    `SkillsAdapter::activated_allowed_tools`. It returns nothing unless the turn
    `is_executing()` and belongs to the session, and it caches per turn so ids stay stable;
  - `StoredPolicyStore::with_pre_approvals`; `PolicyAdmin::list_policies` appends them with
    `PolicySource::Skill` and `skill`;
  - in `compose/mod.rs`, providers and skills are now built before the policy store;
    `stack::agent_registry` is `pub`.
- Application and protocol:
  - `PolicySource::Skill` and `EffectivePolicy.skill`;
  - `dto::PolicySource::Skill` (`"skill"`) and `EffectivePolicyRule.skill`;
  - server mapping.

Tests written (not yet run to completion when this file was written):

- `crates/craft-permissions/tests/preapproval.rs`:
  - a `Bash` prefix pattern matches only the listed commands;
  - an unlisted tool asks;
  - a path outside the workspace asks;
  - deny wins, an explicit ask wins, a default deny holds;
  - plan mode wins (engine and broker);
  - another session gets nothing;
  - the broker grants with no approval created;
  - the pre-approval ends with the turn;
  - an unreadable set asks.
- `preapproval.rs` unit tests: the mapping.
- `crates/craft-skills/tests/disclosure.rs`: `allowed_tools_are_reported_per_activated_skill`;
  the hostile-skill test is updated.
- `crates/craft-runtime/tests/agent_skills.rs`: an activated skill keeps every tool; the agent
  type's own tool set still applies.
- `crates/craft-runtime/tests/worker_remote.rs`:
  `skill_pre_approvals_reach_the_worker_for_assigned_sessions_only`. The support `World` now owns
  `policies: Arc<InMemoryPolicyStore>`, and `remote::services` takes it.
- `crates/craft-daemon/src/adapters/skills.rs`: the unit test uses `activated_allowed_tools`.
- `crates/craft-daemon/tests/e2e_skills.rs`: `allowed_tools_pre_approve_for_the_turn_that_activates_the_skill`.
  It checks that:
  - the listed command runs with no approval and the reason is `SkillPreApproval(git-helper)`;
  - an unlisted command asks;
  - the listing shows `source: skill` with the same policy id;
  - every tool stays offered;
  - the next turn asks again.
- `crates/craft-protocol/tests/permissions.rs`: `a_skill_pre_approval_is_listed_with_its_skill`.

## Exact next steps

1. Run the targeted tests and fix any failures:
   ```
   cargo test -p craft-permissions -p craft-skills
   cargo test -p craft-protocol --test permissions
   cargo test -p craft-runtime --test agent_skills --test worker_remote
   cargo test -p craft-daemon --lib --test e2e_skills --test adapters_approval --test e2e_permission_modes
   cargo test -p craft-application --test services_permissions
   ```
   Likely spots:
   - the e2e test's assumption that exactly two `permission.evaluated` events precede
     `permission.requested`;
   - the policy id string comparison;
   - `support::capabilities` delivering `permission.evaluated`.
2. Run the gates:
   - `cargo fmt --all -- --check`;
   - `cargo clippy -p craft-permissions -p craft-skills -p craft-runtime -p craft-daemon -p craft-protocol -p craft-server -p craft-application -p craft-tools --all-targets -- -D warnings`.
3. Squash or reword the `wip:` commit into conventional commits, for example
   `feat(permissions): skills allowed-tools as turn-scoped pre-approval` and
   `docs(skills): allowed-tools pre-approves`. Remove `HANDOFF.md`. Do not commit `Cargo.lock`.
4. Report the head SHA to the coordinator (wave 2 or 3).

## Resume status (2026-12-03, after the account switch)

- The unstaged `crates/craft-daemon/tests/e2e_skills.rs` change is part of this work and is
  committed: the call that asks emits no separate `permission.evaluated` before
  `permission.requested` in the awaited window, so the test expects one evaluation (the
  pre-approved call) and checks that turn 2 completes no tool before it asks. Not yet run.
- Passed: `cargo test -p craft-permissions -p craft-skills` (permissions: lib 44, broker 38,
  engine 24, modes 12, preapproval 13, properties 11; skills: lib 17, cli_vectors 4,
  disclosure 8, discovery 8, fixtures 6, sample_dir 1; all ok, 0 failed).
- Running (log in `target/tmp/gates.log`): `cargo fmt --all --check`, then `cargo test` for
  `craft-protocol`, `craft-application`, `craft-tools`, `craft-runtime`,
  `craft-daemon --lib --test e2e_skills --test e2e_permission_modes --test adapters_approval`,
  `craft-server`, `craft-worker`.
- Still to do: clippy on the touched crates; a hazard-specific and a worker-path check of the
  test list in the brief (hazards are covered in `bash_prefix_pre_approves_matching_commands_only`,
  the worker path in `worker_remote.rs`); regenerate generated docs if the server tests report
  drift; the final handoff wording.
- Docs re-grep (`narrow|attenuat|intersect|clamp`) done: no remaining text describes
  parent-to-child narrowing or skill tool restriction as current behaviour.
- Code clamps still present on this branch (left for the merge, as instructed):
  `Budgets::clamp_to` in `crates/craft-domain/src/entities/session.rs` (lines 70, 210, 375) and
  the `budgets_clamp_to_the_remainder` test in `crates/craft-daemon/src/adapters/delegation.rs`.
