# Composer key parity with Claude Code: handoff

Delete this file before `main` is fast-forwarded to a head that contains this branch.

## Where things stand

- Worktree: `/root/rust_projects/craft/.claude/worktrees/agent-aabdec75e8df7b805`
- Branch: `worktree-agent-aabdec75e8df7b805`, based on `origin/worktree-agent-a855fdbf02ff61297`
  (`738d9a4`: integration wave 2 at `3de57f0` plus the composer-keys study).
- Spec: `docs/research/tui/claude-code-composer-keys.md` (cells `U1`–`U22`, `D1`–`D9`, `E1`–`E8`,
  `K1`–`K8`; differences `Δ1`–`Δ25`; acceptance criteria 1–11).
- Only `craft-tui` and docs are touched. No protocol, client or daemon change.

## State of the work

See the "Progress" list at the end of this file; it is updated with every commit.

## What was implemented (by difference number)

| Δ | Where |
|---|---|
| 1, 2 | `dispatch/mod.rs` `take_back_queue`, `vertical`; `ComposerAction::EditQueued` (Alt+Up) |
| 3 | `screens/conversation/composer.rs` `render` (placeholder) |
| 4 | `dispatch/mod.rs` `escape` (no unqueue; the queue is flushed after the interrupt) |
| 5 | `dispatch/mod.rs` `flush_queue` (one merged `turn.start`), `deliver_mid_turn` + `tool_round_boundary` (one `turn.steer` at a tool-round boundary), `QueuedInput::mark` |
| 6 | `dispatch/mod.rs` `send_now`; prefix key: `ComposerAction::Prefix`, `ConversationUi::key_prefix`, scope `composer-prefix`, `on_key` |
| 7 | `commands/builtin.rs` (Ctrl+P / Ctrl+N bound to `composer.up` / `composer.down`), `commands/subagents.rs` (footer) |
| 8, 9 | `components/editor.rs` `wrap_line`, `wrap_line_with_cursor`, `locate`, `move_vertically`, `set_wrap_width`; `composer::layout` uses the same rows; `composer::field_width` |
| 10 | `components/editor.rs` `edits`, `keep_edit`, `shown_text` |
| 11 | `Editor::history_position`, `composer.rs` `rule_hint` |
| 12 | `Editor::recalled_unedited`, `completion.rs` `completion` |
| 13 | `Editor::show_history` with `RecallEdge` (Up: end, Down: start) |
| 14 | `dispatch/mod.rs` `enter`, `complete`, `escape`, `clear_or_quit`; `screens/conversation/mod.rs` (Backspace on an empty query) |
| 15 | `dispatch/mod.rs` `clear_on_double_escape`, `ConversationUi::clear_armed` |
| 17 | `dispatch/mod.rs` `submit`, `send_turn`, `flush_queue`, `take_queued_messages`, `take_back_queue` |
| 18 | `composer.rs` `render_queue`, `send_now_keys`, `queue_rows`; `MAX_QUEUE_ROWS` = 4 |
| 16 | `Editor::remember_cleared`, `cleared`, `CLEARED_DRAFTS`; `dispatch/mod.rs` `clear_or_quit`, `clear_on_double_escape` |
| 19 | `state/ui.rs` `TypedDraft`, `QueuedInput::typed` / `shown`, `ConversationUi::submitted`; `dispatch/mod.rs` `submit`, `send_turn`, `send_now`, `take_back_queue`; `composer.rs` `render_queue` |
| 20 | `components/vim.rs` `VimOutcome::Vertical` and `VimOutcome::Search`; the screen turns them into `ComposerAction::Up/Down` and the `history_search` screen action |
| 21 | `Editor::walk` (other sessions by time, then the open session by time), used by `history_prev`, `history_next`, `history_position` |
| 23 (part) | `dispatch/mod.rs` `restore_unanswered_prompt`; Up after an interrupt recalls the prompt through the history (test only) |
| 24, 25 | tests only (`a_childs_view_never_takes_back_the_parents_queue`, `left_leaves_the_queue_alone`) |

Tests: `components/editor.rs` (unit and property tests), `dispatch/composer_keys_tests.rs`
(one test per acceptance criterion and per difference; each cites its cell, difference and
probe), `testing/snapshot_tests.rs` (`queued_*`, `history_rule_*`), and updated older tests in
`dispatch/tests.rs`, `dispatch/ergonomics_tests.rs`, `components/vim.rs`,
`tests/interactive.rs`.

## Behaviour changes that changed existing tests (deliberate)

- `escape_never_discards_the_draft_and_ctrl_c_clears_then_asks_to_quit` is now
  `a_single_escape_keeps_the_draft_and_ctrl_c_clears_then_asks_to_quit` (Δ15, owner direction).
- `input_is_queued_while_a_turn_is_active_and_sent_afterwards`: Alt+Up takes all, the queue is
  flushed as one message (Δ1, Δ5).
- `history_search_finds_older_inputs_and_can_be_cancelled`: end keys (Δ14).
- `rewind_conflicts_ask_before_forcing_and_a_draft_blocks_esc_esc`: Esc Esc clears (Δ15).
- `up_takes_back_queued_input_and_esc_returns_all_of_it` became
  `up_takes_back_all_queued_input_and_esc_leaves_the_queue_to_be_sent` (Δ1, Δ4).
- vim `j_and_k_at_the_edges_browse_the_history` became
  `j_and_k_at_the_edges_are_the_composers_up_and_down` (Δ20).
- `tests/interactive.rs` `queued_input_steering_and_interrupting`: send now and Esc (Δ4, Δ6).

## Remaining work

Everything below needs the daemon or the protocol; none of it is TUI-only.

- Δ22 `!` shell mode: the mode itself is missing (parity row `T-BANG-01`, daemon: run a user
  shell command into context). Its history and take-back rules follow it.
- Δ23 second half: removing the interrupted turn when the prompt is given back or recalled.
  craft's conversation rewind is a fork into a new session (`session.rewind`, ADR 0021), which
  a plain Esc or Up must not trigger; an in-place conversation rewind is a daemon change.
- Δ19 leftovers: image chips (image input does not exist), and placeholders in recalled
  history entries (the history stores the text as sent).
- Δ25: what Left does with a queue waits for the hub to define backgrounding with a queue.
- Send now does not move running shell commands or subagents to the background (daemon, `MSG-27`).
- A daemon-owned queue (visible to other clients, exact tool-round delivery) needs a protocol
  addition; nothing was changed in the daemon.
- Run `scripts/research/probe-composer-keys.sh` (owner) and adjust the cells marked unverified
  in the tests: Q2 (cursor after take-back), H1/H2 (`History n/m`), H4, M3, E1, E3, E4, S1, V2.

## How to verify

```bash
cargo fmt --all --check
cargo clippy -p craft-tui --all-targets --all-features -- -D warnings
cargo test -p craft-tui
UPDATE_DOCS=1 cargo test -p craft-tui --test docs   # only to regenerate the key tables
```

## Progress

Exact state at the last push:

**Done and verified**

- Code for Δ1–Δ12, Δ14, Δ15, Δ17, Δ18; in part Δ13 (recall edge: Up enters at the end, Down at
  the start), Δ20 (vim `k`/`j` only) and Δ23 (prompt back on an interrupt before any output).
- `cargo test -p craft-tui --lib`: **442 passed, 0 failed** (this includes every new test in
  `dispatch/composer_keys_tests.rs` and `components/editor.rs`, and the timing-sensitive
  `animation_frames_stay_within_the_budget`, which failed once under load at 29 s for 300
  frames and passed on the rerun; it was not changed).
- Insta snapshots accepted after reading every diff. Changed: the busy rule
  (`ctrl+enter sends now` became `ctrl+x ctrl+s sends now`) in `animation_reduced`,
  `agent_result_expanded`, `finished_notice`, `spawn_block`; the queued rows and the placeholder
  in `queued_80x24`, `queued_120x40`; the send-now row in `shortcuts_*`. New: `queued_60x20`,
  `history_rule_80x24`, `history_rule_60x20`.
- `cargo fmt --all` applied.
- Prose docs: `docs/tui/keybindings.md`, `docs/tui/design.md` §2 and §4, the §2.2 rows of
  `docs/tui/claude-code-parity.md`, `CHANGELOG.md`.

**Not done yet (do these next, in order)**

1. (Done.) `UPDATE_DOCS=1 cargo test -p craft-tui --test docs` regenerated the key and command
   tables in `docs/tui/keybindings.md` and `docs/tui/design.md`; the test passed (1 passed).
2. (Done.) `cargo test -p craft-tui --test interactive --test flows`: 8 passed and 9 passed,
   0 failed (this includes the rewritten `queued_input_steering_and_interrupting`). The other
   files in `tests/` (architecture, controls, fake_hub_smoke, hub, hub_feed, permissions,
   subagents) were **not run** on this branch.
3. `cargo fmt --all --check` passes. Clippy: skipped by owner decision; it was never run on
   this branch.
4. Merge `origin/worktree-agent-aaa3567c50192b347` (at `d602019` when last fetched; there was no
   `integration-wave-2` tag). **Not done.** Expected conflicts: `docs/tui/claude-code-parity.md`
   (other rows only), `CHANGELOG.md`. Then rerun fmt and the targeted tests.
5. Δ12 was not demonstrated failing before its fix; the test exists and passes.

**Left, not started**: Δ16, Δ19, Δ20 `/`, Δ21, Δ22, Δ23 rewind half, Δ24, Δ25.
