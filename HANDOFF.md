# Handoff: session equivalence and skills `allowed-tools` pre-approval

- Branch: `worktree-agent-a0fdbcacbddc610af`
- Worktree: `/root/rust_projects/craft/.claude/worktrees/agent-a0fdbcacbddc610af`
- Status: **Finished; ready for integration wave 3** (2026-12-03). Gate results are at the end.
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

Tests written (all pass, see the gate results):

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

## Finished; ready for integration wave 3

Commits after `c6fa5f8`: `fecfe75` (the `e2e_skills` expectation: one `permission.evaluated`
before the prompt, because the asking call's evaluation is committed with its approval) and
the hazard test `hazards_still_ask_under_a_blanket_bash_pre_approval`.

### Test matrix

| Behaviour | Test |
|---|---|
| Listed tool allowed while the skill is active; asks again after the turn | `e2e_skills::allowed_tools_pre_approve_for_the_turn_that_activates_the_skill`; `preapproval::the_pre_approval_ends_with_the_turn`; `a_pre_approved_tool_runs_with_no_approval_created` |
| A deny rule still denies | `preapproval::deny_rules_win`; `a_default_deny_is_not_overridden`; `explicit_ask_rules_still_ask` |
| Plan mode wins | `preapproval::plan_mode_wins`; `plan_mode_wins_in_the_broker` |
| A path outside the workspace asks | `preapproval::a_pre_approval_never_allows_a_path_outside_the_workspace` |
| Hazards ask | `preapproval::hazards_still_ask_under_a_blanket_bash_pre_approval`; `bash_prefix_pre_approves_matching_commands_only` |
| The listing shows source `skill` | `e2e_skills` (same test, with the deciding policy id); `craft-protocol` `permissions::a_skill_pre_approval_is_listed_with_its_skill` |
| Worker path (`WorkerRequest::PolicyPreApprovals`) | `craft-runtime` `worker_remote::skill_pre_approvals_reach_the_worker_for_assigned_sessions_only` |
| The turn's tools are not narrowed | `craft-runtime` `agent_skills` (2 tests); `e2e_skills` checks the offered tools |

### Gate results (2026-12-03, load 35-70, `CARGO_INCREMENTAL=0`)

- `cargo fmt --all --check`: exit 0.
- `cargo clippy --no-deps -p craft-permissions -p craft-skills -p craft-runtime -p craft-tools
  -p craft-daemon -p craft-application -p craft-protocol -p craft-server -p craft-worker
  --all-targets --all-features -- -D warnings`: exit 0.
- The same command without `--no-deps` fails in `crates/craft-provider/src/sse.rs:170`
  (`clippy::collapsible_match`, clippy 0.1.95). This branch does not touch `craft-provider`;
  it was left for its owner or the integration branch.
- `cargo test -p craft-permissions -p craft-skills`: all ok (`preapproval` now 14 passed).
- `cargo test -p craft-protocol`, `-p craft-application`, `-p craft-tools`, `-p craft-runtime`,
  `-p craft-server`, `-p craft-worker`: exit 0, 0 failed.
- `cargo test -p craft-daemon --lib --test e2e_skills --test e2e_permission_modes
  --test adapters_approval`: exit 0, 0 failed (lib 65 passed).
- Generated docs: `craft-server` `status_doc` and `event_conformance` pass without
  `CRAFT_BLESS`, so nothing was regenerated.
- No flaky test was seen; nothing was rerun.

### Docs re-grep

`grep -rn -i -E "narrow|attenuat|intersect|clamp" docs prds crates --include=*.md`: no text
describes parent-to-child narrowing or skill tool restriction as current behaviour. The
remaining hits are negations of the rule, capability/version negotiation, UI layout, and
facts about other products under `docs/research/`.

### For the integrator

- Code clamps remain on this branch and reconcile at merge:
  `Budgets::clamp_to` in `crates/craft-domain/src/entities/session.rs` (definition at line 70,
  `overlay_on` at 210, `Session::new_child` at 375) and the delegation adapter
  (`crates/craft-daemon/src/adapters/delegation.rs`, test `budgets_clamp_to_the_remainder`).
- The `wip:` commits `c6fa5f8` and `0161fe2` were not squashed (no history rewrite on a pushed
  branch).
- `Cargo.lock` is not committed here. Delete this file before the merge.
