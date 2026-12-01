# OpenCode TUI study: handoff

Date: 2026-12-01. Subject: OpenCode `v2.4.3` (source commit `4e517ca4987fd57daffef1b47dd16c31c165b114`).
Deliverable: `docs/research/tui/opencode-tui-features.md`. Captures: `docs/research/tui/captures/opencode/`.

## Status

Complete for the requested scope. The earlier researcher stopped before hands-on, docs, complaints and the CLI/mini
sections; those are now done. Nothing is marked TODO in the deliverable.

| Part | State | Where |
|---|---|---|
| Method, versions, isolation | Done | §1 |
| Launch, CLI, service discovery, `--standalone` / `--server`, `serve`, `pair`, `run`, `mini` | Done (source + observed) | §2.1, §2.9 |
| TUI config keys, slash commands, 251 keybinding ids, leader | Done (source, palette observed) | §2.2–§2.4 |
| Composer, session view, app shell | Done (source; `!`, slash popup, palette observed) | §2.5–§2.7 |
| Hands-on observations (25) | Done | §2.8, `captures/opencode/` |
| Server-side behaviour (permissions, agents, commands, revert, compaction, share, LSP/formatter, events) | Done (source) | §2.10 |
| Official docs cross-check | Done | §2.11 |
| Coverage map with row counts | Done | §2.12 |
| Distinctive features, weaknesses (33 issue themes), Craft mapping, open questions | Done | §3–§6 |

## Findings that change earlier assumptions

- `/init` and `/review` exist (server commands); `/goal` and `/automation` too. The earlier source-only list was wrong.
- The TUI config file is `cli.json` (global only), not `tui.json`.
- The earlier "frecency has no effect" claim was wrong for file and reference entries.
- `session.child.next/previous` and which-key are confirmed dead ids.
- The empty provider list was not the models-fetch flag. With `settings.apiKey` and `baseURL` including `/v1`, the
  TUI shows and uses the model. Raw `opencode api GET /api/provider|model|command|plugin` still returned empty lists in
  `--standalone` one-shots; cause unknown (§2.8, §6 item 2).
- Share is removed in 2.x; LSP has no runtime in V2.

## Not exercised (source or docs only)

Mouse, selection and clipboard; terminal notifications and sounds; IME; resize; update flow; `@` file mentions and
attachments in the live TUI; rename; steer versus queue; interrupt take-back; message-level "Revert"; the
non-git `/undo` path; first-run onboarding (the isolated home already had a provider).

## How to resume hands-on (isolated)

Scripts live outside the repository in `/root/.cache/craft-tui-research/scripts/`:
`oc-env.sh` (sets `HOME`, `XDG_*`, `TMPDIR`, disables update and free models, unsets `CLAUDE*`, `cd /tmp/craft-oc-sandbox`),
`oc-run.sh`, `oc-run-pw.sh` (reads a server password from a file, deleted after use), `oc-key.sh` and `oc-cap.sh`
(send keys then capture to `captures/opencode/`). The isolated config is
`/root/.cache/craft-tui-research/opencode-home/config/opencode/opencode.json` (provider `craftgw`, base URL
`http://127.0.0.1:18765/v1`, dummy key, `shell` and `edit` set to `ask`).

Rules that mattered:

- Always pass `--standalone` or `--server <isolated url>`. The machine owner's own `opencode serve --service` listens
  on the fixed default port and must never be contacted.
- Keep the sandbox outside any tree that has a `.opencode` or `opencode.json` ancestor (`/tmp/craft-oc-sandbox`), or set
  `OPENCODE_DISABLE_PROJECT_CONFIG=1` (that variable did not break provider loading).
- Use tmux server `-L craft-tuires-opencode` started through `env -i`. Expect 3 to 8 s screen latency when the machine
  load is high.
- Record `stat` of `~/.opencode`, `~/.config/opencode`, `~/.local/share/opencode`, `~/.local/state/opencode` before and
  after. Result this time: identical (before/after files in `/root/.cache/craft-tui-research/opencode-{before2,after2}.txt`).

## Suggested next steps for Craft

1. Read §3.1 and §5 of the deliverable. The highest-value daemon additions suggested by OpenCode are: a staged
   undo/revert with a snapshot store, a durable per-session inbox (steer/queue), plan mode as permission preset plus
   instruction swap, manual compaction, and server-side attention state.
2. Decide for multi-client attach: presence, "answered by", first-answer-wins feedback. Craft's durable replay is
   already stronger than OpenCode's volatile feed.
3. If more study is wanted: run the mouse and clipboard checks under a real terminal emulator, and test `@`
   mentions, steer/queue and interrupt take-back with a gateway model that calls tools reliably.
