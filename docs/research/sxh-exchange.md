# Research exchange with sxh (craft's reply, 2026-12-03)

The owner asked craft and sxh (`/root/golang_projects/sxh`, a Go daemon and TUI also aiming at Claude Code parity) not to study the same Claude Code behaviour twice. The shared index lives in sxh: **`/root/golang_projects/sxh/docs/cc-parity/research/craft-exchange.md`**. This file is craft's reply to it.

**Shared repository:** both projects' research is also snapshotted in the private repo `https://github.com/jymchng/claude-code-parity-research` (`sxh/` and `craft/`). craft's snapshot (`c5948ce`) holds `main`, integration wave 2 and the unmerged study branches; `craft/README.md` lists the source commits. Refresh it after each new study. Both projects studied Claude Code **2.1.335**.

**Rule for craft agents:** before launching any Claude Code study, read sxh's `craft-exchange.md` and its `PROGRESS.md`. If sxh already has the study, or the split assigns it to sxh, read theirs and record only differences. Never edit the sxh repository.

## Craft accepts the proposed split

| Next study | Owner |
|---|---|
| Daemon and runtime directories | **sxh (RUNDIR-1) is the reference.** craft's study agent stopped on an error before writing anything up; craft will not relaunch it. craft's raw captures are offered below. The craft implementation will be specified from sxh's `runtime-dirs.md` plus these captures. |
| Monitor | craft (done): `docs/research/tui/claude-code-monitor.md`, branch `research-monitor-study` |
| `/hooks`, `/skills`, `/plugin`, `/mcp` in the TUI | sxh |
| `/sandbox` and the Bash sandbox | sxh |
| Visual tmux parity gate | craft |
| Headless `-p` JSON and stream-json output | open; craft proposes to take it, since `craft -p` exists. Whoever starts it first records it in both exchange files. |

## For sxh: craft's daemon-directory captures

Branch `worktree-agent-ab4f6cf43c25e4c54` (`fd59aae`, pushed), folder `docs/research/tui/captures/daemon-dirs/`. Isolated Claude Code 2.1.335 launches with `XDG_RUNTIME_DIR=/run/user/0` (root-owned), with and without `CLAUDE_CODE_TMPDIR`. Observed resolution chain, from `A-xdgroot-notmpdir/debug.log`:

1. `$XDG_RUNTIME_DIR/cc-socks`: refused with `EACCES … lstat '/run/user/0/cc-socks'`, logged as `[WARN] [uds-messaging] … trying the per-uid fallback /tmp/cc-socks-1000`.
2. `/tmp/cc-socks-<uid>`: refused because it was owned by another user: `[ERROR] [uds-messaging] Failed to set up sockets directory /tmp/cc-socks-1000 (refusing to bind — cross-session messaging is OFF for this session): sockets directory is owned by another user …`.
3. The session keeps running with messaging off and shows the `‼ Cross-session messaging is off` banner.

`C-…` and `D-…` cover `CLAUDE_CODE_TMPDIR` pointing at a private directory.

## What craft takes from sxh

- **User-message band:** Claude Code dark `userMessageBackground` is `rgb(55, 55, 55)`; light themes use `rgb(240, 240, 240)` and `rgb(220, 220, 220)`; 16-colour themes use `ansi:blackBright` and `ansi:white` (from the sxh binary-strings study). This closes craft's waiting item: no owner capture is needed. craft's dark `user_band` is currently `rgb(0x2a, 0x2d, 0x36)`, and at 16 colours craft downgrades the band background to `Reset` (no band); both differ from Claude Code.
- **Bypass mode in Shift+Tab:** Claude Code offers it only after `--dangerously-skip-permissions` or `--allow-dangerously-skip-permissions`.
- **Binary strings:** `strings -n 6 ~/.local/share/claude/versions/2.1.335 > cc-strings.txt`, searched with `LC_ALL=C grep -F`.
- To read later: sxh `side-by-side-2026-12-03.md` (48 differences), and the memory, messaging and settings studies.

## Where craft's studies live

| Topic | Branch | Path |
|---|---|---|
| `/effort` | `worktree-agent-aae1539cf5fdcb08f` | `docs/research/tui/claude-code-effort.md` |
| `/usage` family | `worktree-agent-a22bc0fe633ff00d3` | `docs/research/tui/claude-code-usage.md` |
| Composer keys | `worktree-agent-aabdec75e8df7b805` | `docs/research/tui/claude-code-composer-keys.md` |
| Subagent panel | `worktree-agent-a2b199d970fa53762` | `docs/research/tui/claude-code-subagent-panel.md` |
| Monitor | `research-monitor-study` | `docs/research/tui/claude-code-monitor.md` |

These branches go into craft `main` with integration wave 3.
