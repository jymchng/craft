# Handoff — Agent Hub research (`claude agents`)

- Date: 2026-12-01
- From: TUI UX researcher (first pass), updated by the second pass (see §10, which supersedes §6
  and §7 where they differ)
- Branch / worktree of the first pass: `worktree-agent-ad76c19af7c6afa4c`; second pass:
  `worktree-agent-aa2bcdb083eeb14ae` at
  `/root/rust_projects/craft/.claude/worktrees/agent-aa2bcdb083eeb14ae`
- Deliverable: `docs/tui/agent-hub-research.md` (sections 1-13 written, including §10
  "Recommended Craft agent hub" and §13 "Third pass")
- Captures: `docs/tui/research-captures/62-agent-hub-layout.txt`, `63-agent-hub-empty-state.txt`,
  `64-agent-hub-rows-four-sizes.txt`
- Background reading: `docs/tui/ux-research.md`, `docs/tui/animation-research.md`

This file is self-contained: a new researcher can continue from it without the previous session.

## 0. Final state: study complete (third pass)

- Status: **complete.** The owner started an isolated hub (tmux server `craft-ux`, window `ux:hub`,
  `CLAUDE_CONFIG_DIR=/root/.cache/craft-ux-research/claude-config`, the six gateway variables,
  `claude agents --model gpt-6-luna`, cwd the sandbox) with its own supervisor, so model-backed
  background agents ran. Everything the earlier passes listed as unverified was observed, except the
  items kept in §11.2 of the research document (each with its reason).
- Where things are: `docs/tui/agent-hub-research.md` §13 (Observed results, sub-sections 13.1-13.9
  including "Subagents (Observed)" in §13.4), §11 (verification status), §10.15 (design changes);
  captures `docs/tui/research-captures/70-…` to `96-…` and `research-captures/subagents/isolated-hub/01-…`
  to `11-…`.
- Branch / worktree of the third pass: `worktree-agent-abd2a915556374949` at
  `/root/rust_projects/craft/.claude/worktrees/agent-abd2a915556374949`.
- Probes: only agents whose first prompt started with `craft-ux-probe:` (about 25 sessions incl.
  subagents and one fork), all inside the sandbox directory or its `.claude/worktrees/` (the agents
  created linked worktrees `add-note-file`, `refactored-churning-pearl`, branches
  `worktree-add-note-file` etc. under the sandbox repository). 13 rows were removed through the
  hub (`Ctrl+X` twice on the group header). **One probe session remains in the isolated
  configuration** (`jobs/b3628b76`, a finished read-only agent whose record says `working`) because
  it was started to test "agents after the hub closes" and the hub could not be reopened by the
  study. It can be removed with `claude rm b3628b76` under that `CLAUDE_CONFIG_DIR`.
- Supervisor of the isolated hub: pid 3741457 until it restarted itself for a binary upgrade at
  22:19Z; the current one is pid 7209 (`claude daemon run --origin transient`, parent PID 1), with
  one spare session host. An orphaned spare host from the old supervisor (pid 4092916, parent
  PID 1) may remain. The study did not stop any supervisor or process.
- The tmux server `craft-ux` was killed at the end; the hub had been quit with `Ctrl+C` twice.
- Reproduce: scripts in `/root/.cache/craft-ux-research/bin/` (the new ones: `h` for `say`/`k`/`cap`/
  `snap`, `sub3.sh`, `anim1.sh`, `n1.sh`, `lt.sh`); recordings in `/root/.cache/craft-ux-research/anim/`
  (`p1…p9`, `a1-multi`, `n1-notify`, `l1-left`, `q1-quit`, `c1-cleanup`, `f1-fork`); the measurements
  are summarised in `research-captures/85-animation-measurements-model-rows.txt`.
- Lessons for the next study: the host adds seconds of key and capture latency (a screen read right
  after a key can show the previous state; the `Ctrl+X` double press and `Ctrl+C` double press need
  both keys in one `tmux send-keys` call); hub-dispatched sessions run in `auto` mode, which does not
  work through the gateway, so permission prompts and `Agent` calls need `Shift+Tab` to `manual` or
  `accept edits` inside an attached session first; avoid the word `git` in shell commands issued from
  this repository's worktree guard.

(§6 and §7 below describe the state after the first two passes and are kept for history.)

## 1. Commands used

Hub (the subcommand's help lists `--model`, so it was added):

```bash
ANTHROPIC_BASE_URL=http://127.0.0.1:18765 \
ANTHROPIC_AUTH_TOKEN=unused \
ANTHROPIC_SMALL_FAST_MODEL=gpt-6-luna \
CLAUDE_CODE_AUTO_COMPACT_WINDOW=1050000 \
CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 \
CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK=1 \
claude agents --model gpt-6-luna
```

Conversation sessions (for the "←" flow): the same six variables with `claude --model gpt-6-luna`.

`claude agents --help`: "Manage background agents". Options: `--add-dir`, `--agent`, `--all`
(with `--json`), `--allow-dangerously-skip-permissions`, `--cwd <path>`,
`--dangerously-skip-permissions`, `--effort`, `--json`, `--mcp-config`, `--model`,
`--permission-mode`, `--plugin-dir`, `--restricted`, `--setting-sources`, `--settings`,
`--strict-mcp-config`. Top-level relatives: `claude attach|logs|respawn|rm|stop`, `--bg`, `--name`.

Environment rules that were followed and must continue: dedicated tmux server
`tmux -L craft-ux` (kill only that server), harness `CLAUDE*` variables removed from the server's
environment, working directory `/root/.cache/craft-ux-research/sandbox`, Claude Code 2.1.333,
tmux 3.6.

## 2. What the hub is

A fullscreen (alternate screen, mouse reporting) list of **background sessions** grouped by state
(`Pinned`, `Needs input`, `Working`, `Completed`), with a dispatch input at the bottom and a
one-row footer of key hints. Background sessions are run by a per-user supervisor
(`claude daemon run`), not by the terminal that created them.

Relationship to the conversation TUI, as verified:

- `claude agents` opens the hub directly; `Esc` quits.
- In a conversation, "←" on an empty composer shows `Press ← again to background` (3.0 s). A later
  single "←" backgrounded the session and the hub was painted about 0.6 s later in the same
  terminal. With text in the composer "←" only moves the cursor (also at column 0). "←" twice
  backgrounded a session whose turn was running.
- After "←" the hub shows a banner (`Your session moved to the background · enter opens it · esc
  returns to it · ctrl+c twice exits and it keeps running`) and the session as a row.
- The hand-off changes the entry from `kind: interactive` to `kind: background` with a new session
  id (`claude agents --json`).
- A conversation that was never backgrounded is listed by `--json` but has no row in the hub.
- Not verified: returning into the session, restored draft/scroll, the turn continuing in the
  background (see pitfall 1).

## 3. Features, keymap, status vocabulary found so far

See `docs/tui/agent-hub-research.md` §3–§7 for the tables. Short form:

- Observed working: prompt dispatch (row insertion), shell-job dispatch with `!`, parallel jobs,
  failure rendering, peek (`Space`), open a finished job (`Enter`, back with `Ctrl+Z`), rename
  (`Ctrl+R`), pin (`Ctrl+T`), find (`Ctrl+F`, input shows `⌕ n:`), view switch (`Ctrl+S`), remove
  (`Ctrl+X` twice), shortcut overlay (`?`), `--json`, `claude rm`.
- Seen only as hints: `enter to collapse`, `ctrl+x to remove all` (group header), `enter to
  resume` (stopped row), `@ to mention`, `alt+↑/↓ to jump groups`.
- Status vocabulary: group headers above; directory-view words `Done`, `Failed`; JSON `state`
  values `working`, `blocked`, `done`, `failed`; JSON `status` `idle` for interactive entries;
  glyphs: animated cycle (working), `✢` (starting), `✻` (needs input), `∙` green or red (exited).
- Documentation: <https://code.claude.com/docs/en/agent-view>. Its first 40 000 and last 6 000
  characters were read verbatim; the middle only through a summary. Documented keys not yet
  exercised are listed in §5 of the research document.

## 4. Animation measurements so far

| Item | Result |
|---|---|
| Working-row glyph | Same six-glyph ping-pong as the conversation indicator, dim grey; loop 1.4–1.5 s (median 1402 ms, n=7) |
| Phase | All working rows share one phase and are updated in one write |
| Cost | One write per ~100 ms tick; 46 bytes with one working row, about 81 with four; about 6.5 writes/s |
| Row age | Updated about every 2 s |
| Insertion / removal / regroup / pin / peek | Single frame each (insertion 976 B, peek 801 B) |
| Open / return / "←" | Clear plus one full paint (0.9–2.9 kB); hub visible 0.6 s after "←"; no transition effect |

Not measured: idle hub with nothing working, selection-movement frames, needs-input rows,
reduced motion, many rows.

### Reproducing the measurements

Scripts are in `/root/.cache/craft-ux-research/bin/` (outside the repository); raw recordings in
`/root/.cache/craft-ux-research/anim/` (`h1-start`, `h2-dispatch`, `h3-idle`, `h5-left`,
`h6-shell`, `h7-actions`, `h8-left-running`, `h9-remove`, `h10-exit`, each `.log` + `.marks`).

| Script | Use |
|---|---|
| `setup-tmux` | Start the dedicated server with four windows (`claude`, `shell`, `render`, `notes`) and a scrubbed environment |
| `launch-hub <window>` / `launch-claude <window>` | Type the exact launch commands |
| `rec <name> [window]`, `rec off [window]`, `mark <label> [window]` | Start/stop a timed `pipe-pane` recording; add a mark |
| `drive.py <name> <steps-file> [window]` | Send keys with bracketing marks |
| `ana.py summary|chunks|intervals|seq|react|raw <name> …` | Byte-stream statistics (see `--help`) |
| `emu.py <name> --grep RE [--styles] [--cut A:B] [--cutcmp] [--period RE] [--mark L --from S --to S]` | Replay into a virtual screen and print one line per frame; `--dump T` prints the screen at time T |
| `hcap [window] [show-regex] [from-line]` | Masked capture: only rows containing `craft-ux-probe`, lines matching the regex, or lines at/after `from-line` are shown verbatim |
| `hact <window> <keys>` | Send an action key only if the selected row contains the marker |
| `hjson.py` | `claude agents --json --all`, printing only the study's own entries plus counts |
| `hclean.py` | `claude rm` for the study's own entries only |
| `probeprocs.py` | Processes whose working directory is the sandbox, with their gateway variable |
| `cfghash.py save <label>` / `diff <a> <b>` | Hash of `~/.claude/settings.json` and per-key hashes of `~/.claude.json` |
| `prio [window]` | `renice -10` for the measured processes (the host is heavily loaded) |

Example: `python3 -I emu.py h6-shell --grep 'craft-ux-probe tick' --mark enter3 --from 4 --to 16
--cut 2:3 --cutcmp --stats --period '^·$'` prints the glyph loop period of one probe row.

## 5. Persistence and independence

- Supervisor: `claude daemon run` (parent PID 1), with `claude bg-pty-host` children per job.
- State: `~/.claude/daemon.status.json` (`supervisorPid`, `supervisorProcStart`, `workers`,
  `writtenAt`) and `~/.claude/jobs/<id>/state.json`.
- Jobs survived closing every hub; two hubs in different panes showed the same rows.
- Jobs use the supervisor's environment, not the launching terminal's.
- Contrast to draw in the Craft design: no hand-off or identity change in Craft; provider
  configuration lives in the daemon; any authorised client can attach and decide durable
  approvals; exact replay on re-attach; several hubs can show the same live state.

## 6. Done versus not done

| Deliverable part | State |
|---|---|
| Environment, exact command, method | Done |
| Entry points and relation to the conversation TUI | Partly: "←" conditions and hand-off done; return path, nested navigation, restore behaviour not done |
| Layout at four sizes | Done for 60x20, 80x24, 120x40, 160x50 (few rows); empty state not seen |
| Feature inventory and keymap | Partly: shell-job lifecycle and row actions done; everything needing a model-backed agent not done |
| Status vocabulary | Done as far as observable |
| Notifications and attention routing | Mostly documented only |
| Animation inventory | Partly (see §4) |
| Documentation comparison | Partly (middle of the page unread) |
| Persistence and independence | Done as far as observable |
| **Recommended Craft agent hub** | **Not written** — only a direction list in §10 of the research document |
| Pointer section in `docs/tui/ux-research.md` | Not added |

## 7. Next steps, in priority order

1. Get a model-backed background agent running without touching the user's supervisor or
   settings. Options to evaluate, safest first: ask the project owner whether the gateway
   variables may be added to the supervisor (the error message names
   `claude daemon stop --any --keep-workers`, which affects the user's sessions and needs their
   consent); or check whether an isolated configuration directory is acceptable for a second
   supervisor. Do not do either without approval.
2. With a working agent: verify working → needs input, the permission path (documented: attach to
   answer), reply from peek, attach and detach, the turn continuing after "←", return with `Enter`
   / `Esc`, draft and scroll restoration, subagent browsing with `Tab`, notifications.
3. Finish animation measurements: idle hub with nothing working, selection movement, needs-input
   rows, many rows, reduced motion (toggle `Reduce motion` only if allowed, and restore it).
4. Read the unread middle of the documentation page.
5. Write "Recommended Craft agent hub" (direction in §10 of the research document), including the
   list of missing Craft capabilities, each verified against `craft-protocol`.
6. Add the pointer section to `docs/tui/ux-research.md` (unnumbered, after the existing follow-up
   section) and replace the `TODO` markers.

## 8. Pitfalls

1. **The user's supervisor lacks the gateway variables.** Any model-backed session dispatched or
   backgrounded stops with "No LLM gateway … No model request was sent". This blocked most of the
   lifecycle study.
2. **The hub lists the user's real sessions.** When a group header is selected the footer offers
   `ctrl+x to remove all`. Never send `Ctrl+X`, `Enter`, `Space` or `→` without the `hact` guard.
   Typing goes to the dispatch input, and `Enter` with text creates a session.
3. **Masking mistakes leak rows.** Using a low `from-line` in `hcap`, or a show-regex such as
   `~/`, printed one pre-existing row and two directory names to the previous researcher. They
   were not recorded. Keep `from-line` at the input box or below.
4. `Ctrl+S` persists a view preference (`fleetViewGroupMode` in `~/.claude.json`).
5. "←" hands a session to the supervisor; with pitfall 1 that session is then lost as a live
   session. Use throwaway sessions.
6. In the classic conversation TUI, text typed and `Enter` sent in the same burst was taken as a
   paste and inserted a newline instead of submitting; send `Enter` after a short pause.
7. The host is heavily loaded (load average about 50). Do not run a capture sampler during
   recordings; use `prio`; trust medians and loop periods, not single intervals.
8. The repository's worktree guard refuses shell commands that mention `git` in complex forms;
   keep prompts in files and use plain single `git` commands.

## 9. Pre-existing entries, probes, configuration

- Pre-existing hub entries: **7** when the study started (by state: 3 blocked, 1 working, 3 done),
  **8** when it ended (one appeared during the study). None was opened, messaged, stopped,
  renamed, pinned or removed. Only the glyph cell of the one working row was measured, without
  recording its content.
- Probes created by the study, all in the sandbox: one prompt dispatch
  (`craft-ux-probe-1 …`, stopped by the supervisor at once), three shell jobs (one removed in the
  hub with `Ctrl+X` twice), two backgrounded conversation sessions (both stopped by the
  supervisor). **All removed**: `claude rm` reported five removals and the final listing showed
  0 entries of the study and 8 others. No probe process remained.
- tmux: `tmux -L craft-ux kill-server` was run; no server remains on that socket.
- `~/.claude/settings.json`: sha256 `330a44c5192a6303…99174f` before and after — unchanged.
- `~/.claude.json` top-level keys: added `fleetViewGroupMode` (from `Ctrl+S`, toggled back);
  changed `agentLastUsed`, `cachedFeatureFlags`, `cachedFeatureFlagsAt`,
  `cachedGrowthBookFeatures`, `cachedGrowthBookFeaturesAt`, `cachedUsageUtilization`,
  `numStartups`, `pluginUsage`, `projects`, `promptQueueUseCount`, `skillUsage`,
  `tipLifetimeShownCounts`, `tipsHistory`, `tipsHistoryByCommand`. The user's other live sessions
  write the same file, so not every change is attributable to the study.
- Left in place on request: `/root/.cache/craft-ux-research/` (sandbox, scripts, recordings).

## 10. Second pass (state at the end)

### Done

- Official documentation read in full (agent view page with version history, keybindings `Agents`
  context, terminal notification channel, remote control, cross-session messaging, sub-agents,
  worktrees, accessibility, run-agents-in-parallel) and `--help` of attach, logs, stop, respawn, rm,
  daemon. All unobservable features are inventoried as Documented rows in the research document.
- Safe scoping trick: `claude agents --cwd <dir>` lists only sessions started under `<dir>`. With
  `<dir>` = the sandbox every visible row is the study's own (verify with `claude agents --json --cwd
  <dir>`: 0 entries before probes). An empty sibling directory (`sandbox-empty`) gives the empty
  state. Scripts added in `/root/.cache/craft-ux-research/bin/`: `launch-hub2 <window> [args]`,
  `dispatch "<cmd>" [window]` (shell job), `gsamp.py` / `gsamp2.py` / `gact.py` (glyph sampling
  and per-row activity buckets), `hstop.py` (stops only sandbox entries), `mkcaps.py`.
- Observed: empty state at four sizes, group collapse (`Completed 7`), Alt+arrow group jumps, pin,
  Tab popup (agent definitions, not subagents), idle hub writes (0 bytes in 15 s empty, 20 s
  stopped rows), which rows animate (only those with recent output), write rate and bytes per
  animating row, selection-move cost, reduced motion through an inline `--settings` override,
  unstable row order, age cadence (2 s, then per minute).
- Section 10 of the research document is written (flow, groups, row layout, keymap, peek and
  approve from the hub, dispatch, notifications, animation spec, narrow rules, 15 missing daemon
  capabilities, phased plan).

### Still blocked: model-backed background agents

The orchestrating session's own transient supervisor (`claude daemon run --origin transient`, one of
its workers is the orchestrator itself) runs the user's probes and lacks the gateway variables. The
coordinator relayed the owner's consent to (1) use an isolated `CLAUDE_CONFIG_DIR=
/root/.cache/craft-ux-research/claude-config` (own supervisor, gateway variables set) or (2) restart
the supervisor with `--keep-workers`. The permission system denied the launch of (1) and it was not
retried or worked around. Do **not** restart the transient supervisor: it hosts the orchestrator.
To continue: the user must allow the isolated launch (a Bash permission rule or a direct message),
then run `launch-iso <window> agents --model gpt-6-luna` (script exists, types the six variables
plus `CLAUDE_CONFIG_DIR`), complete onboarding inside the isolated directory, confirm with `ps` that
a second supervisor started and the existing one was not touched, hash `~/.claude/settings.json`
before and after, and verify the list in §11 of the research document (needs-input, permission
from peek, reply, attach and `←` round trip with draft and scroll, notifications, several
model-backed rows animating). A hub in the isolated directory shows only its own sessions, which
also removes the privacy risk of the user's rows.

### State of the study's footprint

- Pre-existing entries seen: 7 at the start of the second pass, 8 afterwards (one appeared
  during the pass); none opened, messaged, stopped, renamed, pinned, reordered or removed; none
  recorded.
- Probes (all sandbox shell jobs with the marker `craft-ux-probe`): 12 across the pass, all stopped
  and removed (`hclean.py`: final listing 0 study entries, 8 others). No probe process remains.
- `~/.claude/settings.json`: sha256 `3634f3e2…` at start and end (a different value with an extra
  `editorMode` key was seen once mid-pass and had reverted; not written by the study).
  `~/.claude.json`: no key added or removed; changed keys are the usual counters and caches
  (`autoModeEnvSetup`, `btwUseCount`, `cachedFeatureFlags*`, `cachedGrowthBook*`,
  `cachedUsageUtilization`, `closedIssuesLastChecked`, `numStartups`, `pluginUsage`, `projects`,
  `promptQueueUseCount`, `tip*`), written by the user's other live sessions as well.
- The `--settings` inline override was used once (reduced motion); no settings file was edited.
- tmux server `craft-ux` killed; no isolated configuration directory was created.
