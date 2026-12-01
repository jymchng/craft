# Handoff — "DeepSeek harness" TUI desk study (COMPLETE)

- Date: 2026-12-01
- State: **complete.** The deliverable is `docs/research/tui/deepseek-harness-tui-features.md`
  (same branch). This file records what was done, what remains uncertain and how to continue.
- Constraints that applied: read-only desk study; nothing from the studied projects was installed,
  built or run; no TUI launched; no credentials looked for or used; no model API contacted.

## 1. Confirmation

Only `git clone --depth 1`, one `git fetch --depth 1` of a tag, `git ls-remote`, `git ls-tree`,
`git log`, file reads (Read / grep / sed / ls / wc) and web page fetches were used against third-party
projects. No `cargo`, `npm`, `pnpm`, `pip`, `make` or project script was run. Four read-only
delegated readers helped (dsh-TUI, official harness, Codewhale gaps, candidate identification); none
installed or executed anything, and their reports were integrated by the lead.

## 2. Identification (settled, confidence stated)

| Rank | Subject | Why |
|---|---|---|
| Primary (about 50%) | **Codewhale** (`codewhale-hq/CodeWhale`, ex `Hmbown/DeepSeek-TUI`; Rust, ratatui, MIT, about 41.2k stars, v0.10.5) | The official DeepSeek Harness has no TUI, so the rule falls to the most widely used, actively maintained DeepSeek-focused full-TUI agent. Reasonix (about 36.1k) is archived since 2026-11-12 |
| Second (about 40%) | **`dsh` (official `deepseek-ai/deepseek-harness`) + dsh-TUI** (`ccch1mneyyy/dsh-TUI`, TypeScript / Ink, MIT, about 8.5k stars, v0.20.2) | "DeepSeek Harness" is the exact name of the official product; dsh-TUI is the widely used terminal front end for it. Its "officially recommended" claim is self-reported and uncorroborated |
| Other (about 10%) | Deep Code (about 2.2k), Whale (unmaintained), dsh-code, deepy and others | Small or unmaintained; see candidate table in §1.2 of the deliverable |

The owner should confirm. All three of the top subjects are inventoried (deliverable §3A, §3B, §3C).

## 3. Sources read (pinned)

Shallow clones under `/root/.cache/craft-tui-research/deepseek-src/` (re-clone if the cache is gone):

| Directory | Repository | Commit | Version |
|---|---|---|---|
| `deepseek-harness/` | `deepseek-ai/deepseek-harness` | `841f76d3c51966375ebed9b25512ebce4ac02079` (2026-11-28) | tag `dsh-v0.2.3-alpha.3` |
| `dsh-tui/` | `ccch1mneyyy/dsh-TUI` | `9f4906d72f72cbe9dfe58c2abed55ddfbe83fd3e` (2026-12-01) | 0.20.2 |
| `codewhale/` | `codewhale-hq/CodeWhale` | `3e383b6b1d4c3b32835c408568104ce5d4fd6107` (2026-12-01) | 0.10.5 |

Intermediate working parts live in `/root/.cache/craft-tui-research/parts/` (outside the repository).

## 4. What is in the deliverable

| Section | Content |
|---|---|
| 1 | Identification: candidates table (13 rows), choice, confidence |
| 2, 2.1 | Method, versions, inventory index with row counts per area |
| 3A | dsh-TUI: 17 subsections (launch, layout, composer, slash commands, keys, sessions, rendering and reasoning, tools, approval and plan, planning and sub-agents, context / cost / DeepSeek, model, MCP / plugins, theming and notifications, mouse / vim / accessibility, headless and update) |
| 3B | Official harness: entry modes, removed first-party TUI (two tables), complete built-in command registry, permission presets, approvals, sandbox, plan / todo / goal / compaction / sub-agents / jobs / skills / MCP / hooks / schedule, sessions and checkpoints, Web UI model, DeepSeek specifics, archived TUI decisions, issues |
| 3C | Codewhale: 107 slash commands, complete keybindings, rendering and reasoning, approvals, sessions, context, sub-agents and Fleet, Auto-Review and sandbox, notifications, receipts and managers, history cells, source-verified claims, DeepSeek pricing and cache |
| 4 | 16 distinctive features with why, plus anti-patterns |
| 5 | Weaknesses: issue numbers per project and self-documented limits |
| 6 | Mapping hints (client-only vs daemon / protocol) |
| 7 | Open questions |

## 5. Remaining uncertainty (see deliverable §7)

- Owner's intended subject (§2 above).
- Official harness: rewind / undo / file checkpoints and price display looked for in READMEs only;
  about 20 archived TUI notes and most `docs/subsystems/*.md` unread.
- dsh-TUI: full shortcut-remap list, architecture doc, pricing file lines 200–357.
- Codewhale: most rows are Documented, not source-confirmed; §3C.27 lists the ones that were.
- Issue trackers read through summarised pages; keyword filters did not apply, so IME, SSH, copy,
  flicker themes are unconfirmed for Codewhale and the harness (harness tracker shows 0 issues).
- Star counts and activity dates are from summarised GitHub pages; nothing was observed on a screen.

## 6. If continuing

1. Get the owner's decision on the subject; then deepen that subject's weakest rows (Documented to
   Source) starting with approval keys, steer / queue routing and thinking fold for dsh-TUI.
2. Read the remaining archived harness TUI notes:
   `ls .agents/notes/archived/{feature,bug-fix,architecture,simplification,testing} | grep -i tui`.
3. Read GitHub issues with working filters (flicker, tmux, SSH, IME, Windows) on Codewhale and
   dsh-TUI.

## 7. Pitfalls

- A worktree-isolated agent must pass `git` and `clone` destinations as plain commands with literal
  absolute paths; compound shell commands may be refused.
- `https://github.com/deepseek-harness/turtle-ui` is a 404.
- WebFetch returns 403 for datacamp.com and thenewstack.io; GitHub pages are summarised, so counts
  and dates are approximate.
- Codewhale's TUI crate is about 477k lines; start from docs, then grep. Slash commands are
  registered three ways (`CommandInfo` literals, a `registration!` macro, constants); cross-check
  with `Cmd…Description` keys in `en.json`.
- Docs under `.agents/notes/archived/` in the harness are frozen history, not current authority.
- Codewhale docs follow `main` and can be ahead of the latest release.
