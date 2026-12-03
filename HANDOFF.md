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
| 20 (part) | `components/vim.rs` `VimOutcome::Vertical`; the screen turns it into `ComposerAction::Up/Down` |
| 23 (part) | `dispatch/mod.rs` `restore_unanswered_prompt` |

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

- Δ16 cleared-draft ring (in memory, ten entries) instead of the persistent history.
- Δ19 paste placeholders kept in queued and recalled entries.
- Δ20 vim NORMAL `/` for history search.
- Δ21 session-first history ordering.
- Δ22 `!` shell mode (out of scope).
- Δ23 second half: remove the interrupted turn (rewind) when the prompt is given back, and Up
  after an interrupt restoring and rewinding.
- Δ24 a test for take-back in a child view; Δ25 `←` with a queue.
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

- Code for Δ1–Δ12, Δ14, Δ15, Δ17, Δ18 is written; Δ13 (recall edge), Δ20 (vim `k`/`j` only) and
  Δ23 (prompt back on an interrupt before output) are written in part, as the table above says.
- `cargo check -p craft-tui --all-targets` passes on this commit.
- **Not yet run**: `cargo test -p craft-tui` (the first `--lib` run was in progress when this
  was written), so the new tests in `dispatch/composer_keys_tests.rs` and
  `components/editor.rs` are unverified, and the insta snapshots are not accepted yet
  (`queued_*`, `shortcuts_*`, any screen with the busy rule or queued rows will differ; new:
  `queued_60x20`, `history_rule_80x24`, `history_rule_60x20`).
- **Not yet done**: `UPDATE_DOCS=1 cargo test -p craft-tui --test docs` (the generated key and
  command tables in `docs/tui/keybindings.md` and `docs/tui/design.md` are stale: new scope
  `component:composer-prefix`, `composer.prefix`, Ctrl+P/Ctrl+N, changed titles), `cargo fmt`,
  clippy, and the merge of `origin/worktree-agent-aaa3567c50192b347` (at `d602019`, merge 9
  still pending there; no `integration-wave-2` tag yet).
- Prose docs (`keybindings.md`, `design.md` §2 and §4, parity §2.2 rows, `CHANGELOG.md`) are
  written and describe the implemented behaviour.
- Left (not started): Δ16, Δ19, Δ20 `/`, Δ21, Δ22, Δ23 rewind half, Δ24, Δ25.

Next steps, in order: run the lib tests and fix failures; review and accept snapshot diffs
(`INSTA_UPDATE=always cargo test -p craft-tui snapshot`, then read every changed `.snap`);
`tests/` (interactive, flows, docs with `UPDATE_DOCS=1`); fmt; clippy; merge the integration
branch; rerun the gates; final commit and push.
