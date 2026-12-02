# HANDOFF: WP12 T6 "Client surfaces" (Memory UI Engineer)

- Worktree: `/root/rust_projects/craft/.claude/worktrees/agent-a3b0f239e013dd182`
- Branch: `worktree-agent-a3b0f239e013dd182`
- Head before this file: `feed4db` (merge of `integration-wave-1`). The commit that adds this file is the new head.

## Merge state

| Merge | State |
|---|---|
| Base T3 (`worktree-agent-a0cd8a7569671ccc3`) | reset to it, then built on it |
| T2 (`worktree-agent-a51dc2f790dd5b579`) | merged in `f3435c4`. Conflicts resolved by keeping both sides. `docs/architecture/memory.md` is the union: T2's instruction memory became §12 |
| CLI half (`worktree-agent-a45896cd98b9da907`, a subagent's branch) | merged in `0d002be` with no conflicts |
| `integration-wave-1` | merged in `feed4db`, with 3 conflicts |

The 3 conflicts in the `integration-wave-1` merge:

- `crates/craft-protocol/tests/debugging.rs`: the method count is now `87 + NEW + 7 + 2 + 3 + 1 + 11`. **Not verified yet.**
- `docs/api/events.md`: the generated count kept this branch's side. **Must be re-blessed.**
- `docs/api/implementation-status.md`: the generated count kept this branch's side, and the `auth.token.list` idempotency kept HEAD's `natural`, where wave-1 says `read_only`. **Must be re-blessed.**

## T6 scope: done

- **TUI `/memory [instructions|memories]`** (`crates/craft-tui/src/screens/memory.rs`).
  - **Instructions tab**, from `instructions.resolve`:
    - shows scope, the `└ @` import tree, size, label, trust, activation, globs and diagnostics;
    - Enter (or `e`) opens a user, project or local file through `Effect::OpenFile`;
    - managed files are read-only;
    - the file is checked in `terminal/external.rs::check_local_file`: it must be absolute, contain no `..`, and exist on this machine.
  - **Memories tab**:
    - `memory.list` with status `any`, with filters `s` (scope), `t` (type) and `h` (deleted);
    - Enter opens a detail view (`memory.get` and `memory.revisions`); Enter on a revision views it;
    - `e` edits the body via `Effect::EditMemory` and `memory.update` with `expected_revision`;
    - `d` deletes and `r` restores, each after a confirmation;
    - the list stays live through `memory.changes`, which is polled after a live `memory.*` event and every 3 s while the overlay is open;
    - on `cursor_expired` or `cursor_invalid` it re-lists, then continues from `resync_from`.
- **`/remember [type] <text>`** (`screens/remember.rs`):
  - defaults are scope `project` and type `project`;
  - `memory.save` is sent with an idempotency key;
  - on `already_exists`, the response's `near_duplicates` are listed under the form, and Enter on one sends `memory.update` instead.
- **Transcript lines** (`state/memory.rs::TranscriptNote`, `Entry::Note` in `screens/conversation/transcript.rs`):
  - `Loaded <path>`, `Saved`, `Updated`, `Deleted` and `Restored memory: name (scope)`, `Recalled N memories`, and claim_failed lines;
  - shown dim, never with a body, and placed after the item they followed.
- **Gating**: `Caps::memory` (`MemoryCaps`) is built from the server's method list.
- **CLI `craft memory`** (from the subagent), in `crates/craft-cli/src/commands/memory/`:
  - subcommands: `list`, `show`, `save`, `edit`, `rm`, `restore`, `export`, `import`, `instructions`;
  - all accept `--json`;
  - tests are in `crates/craft-cli/tests/memory.rs`.
- **Docs**:
  - new: `docs/getting-started/memory.md`;
  - `docs/tui/design.md`: §3.1, §8, §14 and §14.1, and the generated commands block;
  - `docs/tui/keybindings.md`: hand-written rows, and the generated block via `UPDATE_DOCS=1`;
  - `docs/tui/claude-code-parity.md`: the WP12 rows, with evidence;
  - `docs/api/cli-output.md`: the CLI part.

## Remaining

- **Done after the handoff was first written:** the generated docs were re-blessed (`CRAFT_BLESS=1`, both craft-server tests pass), and the `debugging.rs` method count was fixed to `... + 1 + 11 + 1` (137 methods: `auth.token.list`, 11 memory methods and `instructions.resolve`); craft-protocol `debugging` and `registry` pass.
- ~~Re-bless the generated docs after the wave-1 merge.~~ This was running when the session stopped:
  `CRAFT_BLESS=1 cargo test -p craft-server --test status_doc --test event_conformance`
- **Verify the method count:** `cargo test -p craft-protocol --test debugging --test registry`. If the count is wrong, fix the formula; most likely it should not have the `+ 1`.
- **Final gates on the merged tree** (not yet run after the wave-1 merge):
  - `cargo fmt --all`
  - `cargo clippy -p craft-tui -p craft-cli --all-targets --all-features -- -D warnings`
  - `cargo test -p craft-tui -p craft-cli --all-features`
- **Not built** (recorded in the parity doc and design §14):
  - hub row "wrote N memories" and `m`;
  - `/context` rows per instruction file;
  - `/init`;
  - the memory settings toggle (no `memory.settings.*` method exists);
  - `memory.search`.
- `README.md` could link `docs/getting-started/memory.md`; this was not done.

## Tests (last results before the wave-1 merge)

- **craft-tui**: `cargo test -p craft-tui --all-features`, lib 356 passed, 2 failed. Both failures were looked at:
  - `snapshot_command_palette_and_slash_completion`: the slash-completion snapshot changed because the `/memory` arguments widen the column. It was reviewed and accepted in `af672e3`.
  - `animation_frames_stay_within_the_budget`: timing-based, and failed on the heavily loaded machine. Re-run it alone to confirm it is flaky.
- **Other craft-tui targets**, all passing:
  - `--test memory`: 5 passed;
  - `--test docs` (with `UPDATE_DOCS=1`), `--test controls`, `--test architecture`.
- **Clippy** for craft-tui: clean (`7acc758`).
- **craft-cli**: the subagent reported clippy clean and every test passing (lib 102; memory 11; cli_args 11; daemon 11; direct 12; e2e 15; headless 18). This was before the wave-1 merge.

## Next commands

```bash
cd /root/rust_projects/craft/.claude/worktrees/agent-a3b0f239e013dd182
CRAFT_BLESS=1 cargo test -p craft-server --test status_doc --test event_conformance
cargo test -p craft-protocol --test debugging --test registry
cargo fmt --all
cargo clippy -p craft-tui -p craft-cli --all-targets --all-features -- -D warnings
cargo test -p craft-tui -p craft-cli --all-features
git add -A ':!Cargo.lock' && git commit -m "docs(api): re-bless generated tables after integration-wave-1"
```

Do not commit `Cargo.lock` changes made by local builds.

## Update: final gates after the wave-1 merge (all green)

- `cargo fmt --all`: clean (committed `166aaea`).
- `cargo clippy -p craft-tui -p craft-cli --all-targets --all-features -- -D warnings`: clean.
- `cargo test -p craft-tui -p craft-cli --all-features`: every craft-cli suite passes (lib 102, cli_args 11, daemon 11, dependency_rule 3, direct 12, e2e 15, headless 18 + 1 ignored, memory 11). craft-tui lib: the slash-completion snapshots (60x20, filtered 80x24) changed only by the new `/memory` row and were accepted (`788e8ac`); `animation_frames_stay_within_the_budget` failed once under load and passes when run alone (timing, not behaviour). The other craft-tui suites passed before the merge and were not affected.
- Note: something outside this task flipped the file mode of most files in this worktree to 755 (`git status` shows mode-only changes). They were not committed; `git -c core.fileMode=false status` shows only `Cargo.lock`.
- Re-run `cargo test -p craft-tui --all-features --lib --tests` after `788e8ac`: all green (lib 358, every integration suite including `memory` 5).
