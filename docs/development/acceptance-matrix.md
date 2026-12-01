# Acceptance matrix

Maps the mandatory acceptance criteria of `prds/01-initial-full-prd.md` §29 to the tests that
prove them. Status is deliberately strict:

* **proven**: an automated test exercises the criterion end to end against the real daemon wiring
  (`crates/craft-daemon/tests/`: real SQLite, real services, supervisor, worker, agent loop,
  tools, broker, server and the SDK, with a scripted provider server), and passes. Client
  criteria are proven with the real executables (`crates/craft-e2e/tests/`: `craft daemon start`
  launches the real `craft-daemon`; the real `craft` CLI and the real TUI in a pseudo-terminal
  are the clients; see `testing.md`).
* **partial**: tested, but only below the daemon (a subsystem against fakes), or only part of the
  criterion is covered. The gap is named.
* **not yet**: no test that would fail if the criterion were violated.

"Subsystem tests" are listed for traceability; they do not upgrade a status on their own.

| ID | Criterion | End-to-end test (`crates/craft-daemon/tests/`) | Subsystem tests | Status |
|---|---|---|---|---|
| AC-001 | Headless operation | `e2e_basic::a_scripted_turn_runs_to_completion_and_the_session_stays_usable` (daemon serves and runs a turn with only an SDK client; no TUI exists in the process) | `craft-server/tests/events.rs` | proven |
| AC-002 | Client disconnection | `e2e_multiclient::clients_see_one_ordered_history_and_a_turn_outlives_its_clients` (a subscriber leaves mid-turn; the turn completes) | `craft-runtime/tests/supervisor_basic.rs` | proven |
| AC-003 | Multi-client attachment | same test (two subscribers receive identical event ids in identical order) | `craft-server/tests/events.rs` | proven |
| AC-004 | Event replay | same test (reconnect after the last seen sequence replays exactly the missed events, compared with the client that stayed) | `craft-server/tests/ns_event.rs`, `craft-client/tests/subscriptions.rs` | proven |
| AC-005 | Event ordering | same test and every other e2e test: delivered sequences are strictly increasing (`assert_ordered`), two clients see the same sequences, and the SDK's batch-coverage check turns a real gap into a subscription error that fails the test | `craft-server/tests/events.rs` (gap detection by batch coverage), `craft-client/tests/subscriptions.rs`, `craft-storage` event store tests | partial: monotonic order is proven end to end; *gap detection* is exercised end to end only on the no-gap path (a deliberately injected gap is tested in `craft-server` and `craft-client`). Delivered sequences are not consecutive: capability-gated events (streaming deltas) are withheld while batch coverage stays contiguous |
| AC-006 | Background execution | same test (every client disconnects; the turn completes and is found completed by a later client) | `craft-runtime/tests/supervisor_basic.rs` | proven |
| AC-007 | Runtime recovery | `e2e_crash::kill_dash_nine_during_a_side_effecting_tool_needs_intervention_and_reruns_nothing` (the whole daemon, and with it the in-process worker, is killed; the session is marked for intervention and the side effect is not repeated) | `craft-runtime/tests/supervisor_recovery.rs` (worker loss with the daemon alive, safe resume) | partial: the "attempt a safe recovery" branch (worker dies, daemon survives, turn resumes) is proven only at subsystem level; there is no out-of-process worker to kill yet |
| AC-008 | Server restart | `e2e_restart::a_pending_approval_survives_a_restart_and_the_turn_finishes_once` (graceful, parked on an approval), `e2e_shutdown::a_running_turn_is_parked_by_shutdown_and_resumed_by_the_next_daemon` (an eligible runtime is recovered and the same turn completes), `e2e_crash` (crash): metadata, history and event ids identical after restart | `craft-runtime/tests/supervisor_restart.rs` | proven |
| AC-009 | Approval persistence | `e2e_restart` (the approval is pending with the same id after the restart) | `craft-runtime/tests/supervisor_restart.rs`, `craft-permissions` broker tests | proven |
| AC-010 | Remote approval | `e2e_tools::an_allowed_tool_runs_and_an_asked_tool_waits_for_a_second_client` (a second connection approves; the turn resumes; the tool runs exactly once); real processes: `craft-e2e/tests/cli_real_daemon.rs` (a separate `craft permission approve` process decides while `craft session attach --follow` watches the turn finish), `craft-e2e/tests/tui_pty.rs::two_tuis_share_a_session_and_its_approvals` (approved with the keyboard in one TUI, the other TUI's prompt closes naming who decided) | `craft-runtime/tests/supervisor_restart.rs` | proven |
| AC-011 | Session fork | `e2e_multiclient::a_fork_is_independent_and_leaves_the_original_untouched` | `craft-application/tests` session services | proven |
| AC-012 | Child sessions | `e2e_children::a_child_session_has_its_own_identity_and_lifecycle` (durable child, own turn, inspected by the parent, a failing child leaves the parent unchanged) | `craft-application/tests` orchestration services | partial: each child has its own durable identity and execution lifecycle (proven). The way back is missing: nothing reports a child's result to the parent delegation (`collect_result` / `fail_delegation` are not called by the runtime, `agent.delegate` is not implemented), and a parent's model cannot spawn children (no delegation tool). The ignored test `a_finished_child_reports_its_result_to_the_parent` records the gap |
| AC-013 | Runtime independence | `e2e_restart` (the turn finishes on a new runtime of a new daemon; session id, transcript and event ids unchanged) | `craft-runtime/tests/supervisor_recovery.rs` | proven |
| AC-014 | Client protocol independence | every e2e test uses only `craft-client` | `craft-client/tests/no_internal_deps.rs`, `craft-protocol/tests/no_internal_deps.rs` | proven |
| AC-015 | Provider independence | `e2e_basic` (a provider registered from configuration serves turns; `without_a_provider_...` shows session management does not depend on one) | `craft-runtime/tests/agent_providers.rs`, `agent_router.rs`, `craft-provider-testing` | partial: only the OpenAI-compatible adapter is exercised end to end; the Anthropic adapter is covered by `craft-provider-testing` |
| AC-016 | Executor independence | none | `craft-tools/tests/executor_agnostic.rs`, `craft-execution/tests/registry.rs` | partial: subsystem only; the daemon registers one executor |
| AC-017 | TUI independence | `craft-e2e/tests/tui_pty.rs::a_killed_tui_leaves_the_turn_running_and_a_new_tui_reattaches` (the real TUI process is killed with SIGKILL mid-turn; the daemon keeps its pid and keeps serving, the turn keeps running and completes once, a new TUI process reattaches and shows the missed text and the result), `...::a_killed_cli_follower_leaves_the_turn_running_and_a_new_one_replays_the_rest` (same with `craft session attach --follow`), `...::sigterm_restores_the_terminal_and_leaves_the_session_alone` | `craft-tui/tests/flows.rs` (fake server) | proven |
| AC-018 | Permission enforcement | `e2e_tools::a_rejected_tool_never_runs_and_the_model_is_told`, `e2e_tools::a_tool_the_policy_denies_never_asks_and_never_runs` (the side-effect marker is never written) | `craft-tools/tests`, `craft-permissions/tests` | proven |
| AC-019 | Duplicate command protection | `e2e_multiclient::a_repeated_turn_start_with_one_idempotency_key_creates_one_turn` (one turn, one model request; a reused key with other parameters is refused) | `craft-application/tests/services_turns.rs`, `craft-server` idempotency tests | proven |
| AC-020 | Workspace isolation | none | `craft-git/tests/worktrees.rs::ac020_worktree_isolation` | partial: subsystem only; no e2e test runs two sessions on two worktrees |
| AC-021 | Diagnostics | `e2e_multiclient` and `e2e_crash` call `diagnostics.session` on a running and on an interrupted session | `craft-application` diagnostics service tests | partial: the e2e tests assert the call works, not that the findings are actionable |
| AC-022 | Persistence integrity | `e2e_crash` (after `kill -9` mid-tool the event log is gap-free from 1 and no turn is half-finished) | `craft-storage` unit-of-work rollback and crash tests | partial: the atomicity proof is `craft-storage`'s; e2e shows the logical state after a real crash |
| AC-023 | Protocol compatibility | none | `craft-server/tests/protocol.rs`, `craft-protocol` compatibility tests | partial: subsystem only |
| AC-024 | Independent session inspection | `e2e_multiclient` (a client that never subscribed reads status, active turn, runtime and lease, recent events, pending approvals and diagnostics of a running session), `e2e_crash` (same for an interrupted one); CLI: `craft-e2e/tests/cli_real_daemon.rs` (`craft session inspect` of a session waiting for an approval: status, active turn, runtime, agents, the pending approval and recent events, nothing `unavailable`) | `craft-server/tests/ns_runtime.rs`, `ns_debug.rs` | partial: child agents of a running session are listed (empty) but no test has a running child (see AC-012) |

## PRD phase exit criteria

| Phase | Exit criterion | Test | Status |
|---|---|---|---|
| 2 | A standalone program creates and inspects sessions, subscribes and replays after reconnection, with no TUI | `e2e_basic`, `e2e_multiclient` | proven |
| 3 | Scripted-provider end-to-end turn | `e2e_basic` | proven |
| 4 | Daemon restart recovery; a real client process killed and reattached | `e2e_restart`, `e2e_crash`; `craft-e2e/tests/tui_pty.rs::a_killed_tui_leaves_the_turn_running_and_a_new_tui_reattaches` (start daemon, start TUI, open a session, start a long-running turn, SIGKILL the TUI process, the turn continues, a new TUI reattaches, replays what was missed and shows the final result) | proven |
| 5 | Approval pause and resume from a second client | `e2e_tools` | proven |
| 6 | A parent spawns children | `e2e_children` | partial (see AC-012) |

## Process lifecycle (PRD 01 §7.7)

| Requirement | Test | Status |
|---|---|---|
| Foreground mode, pid tracking | `e2e_basic` (pid file contents), `e2e_crash` (real process) | proven |
| Lock file, second daemon refused | `e2e_restart::a_second_daemon_on_the_same_directories_is_refused`, `e2e_crash::a_second_daemon_process_exits_with_the_already_running_code` | proven |
| Stale daemon detection | `e2e_crash` (restart over the socket and pid file of a killed daemon), `lifecycle::socket` unit tests | proven |
| Graceful shutdown (`SIGTERM`, `system.shutdown`): exit 0, files removed, lock released | `e2e_crash` | proven |
| A turn running at shutdown is parked (not completed) and resumed by the next daemon | `e2e_shutdown::a_running_turn_is_parked_by_shutdown_and_resumed_by_the_next_daemon` | proven |
| Second signal: fast path | `e2e_shutdown::a_second_shutdown_request_takes_the_fast_path` (two requests through `DaemonHandle::request_shutdown`: forced, quick, storage closed, files removed, restartable), `lifecycle::signals` unit tests | partial: the escalation is driven through the handle, not by two real signals to the process, and with an idle daemon (no step is actually cut short) |
| Ownership and permissions validated | `lifecycle::runtime_dir`, `lifecycle::lock` unit tests | proven |
| Startup recovery | `e2e_restart`, `e2e_crash` | proven |
| Background mode, `install` / `uninstall` | `craft-e2e/tests/cli_real_daemon.rs` (`craft daemon start` puts the real daemon in the background, a second start is refused with exit 6, `status` reports it, `stop` stops it gracefully); `install` / `uninstall`: `craft-cli` unit tests only | partial: service definitions are generated and unit-tested, not installed |
| Failure isolation: a panicking turn | `e2e_isolation::a_panicking_turn_fails_alone_and_the_daemon_keeps_serving` | proven |

## Client acceptance (PRD 01 §17, §25.3, §25.4)

| Requirement | Test (`crates/craft-e2e/tests/`) | Status |
|---|---|---|
| The CLI drives the real daemon: `version`, `doctor`, `session create/send --wait/attach/inspect`, `process list`, `permission list/approve`, `daemon start/status/stop`, `--json` shapes and exit codes | `cli_real_daemon.rs` | proven |
| TUI real run path at 80x24 and 60x20: first frame, typing, streamed text, approval with the keyboard, completion, quit | `tui_pty.rs::tui_runs_a_conversation_with_an_approval_at_80x24`, `..._at_60x20` | proven |
| Terminal restored on normal exit (cooked mode with echo, main screen, cursor shown, no mouse reporting, no bracketed paste) and on SIGTERM | the same tests, `tui_pty.rs::sigterm_restores_the_terminal_and_leaves_the_session_alone` | proven |
| Terminal restored after a panic | none: no panic is reachable in the real binary without a test-only hook; the hook is unit-tested (`craft-tui` `terminal` tests) | partial |
| Two TUIs attached to the same session see the same stream; an approval decided in one closes the other's prompt | `tui_pty.rs::two_tuis_share_a_session_and_its_approvals` | proven |
| Session continues after client termination; missed events replayed to a new client | `tui_pty.rs::a_killed_tui_...`, `tui_pty.rs::a_killed_cli_follower_...` | proven |
| Live provider smoke through the TUI (Anthropic Messages, OpenAI-compatible chat completions) | `live_tui.rs` (`#[ignore]`, env-gated; passed against the local endpoints on 2026-12-02) | proven (manual run) |

## Other checklists

The acceptance checklists of PRD 03 (§14), PRD 04 (§20), PRD 05 (§28) and PRD 06 (§21) are not
tracked here yet.
