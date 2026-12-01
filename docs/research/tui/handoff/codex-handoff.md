# Handoff: Codex CLI terminal UI study

- Date: 2026-12-01
- State: **complete** for everything reachable without live model output. A second agent merged the six source-pass notes
  into the deliverable. What remains is in section 4.
- Deliverable: `docs/research/tui/codex-tui-features.md` (complete, committed)
- Captures: `docs/research/tui/captures/codex/` (36 sanitized text excerpts, committed)
- Branch of the continuation: `worktree-agent-a0a7bb25ae1ce19c0` (predecessor: `worktree-agent-a669bd8614f3a3c89`)

This file keeps the study log, setup recipe and pitfalls for any follow-up hands-on pass.

---

## 1. What was established

### 1.1 Versions and source

| Item | Value |
|---|---|
| Binary | `codex-cli 0.172.0`, `/root/.local/bin/codex` |
| Matching source tag | `rust-v0.172.0` exists and was used |
| Commit read | `3d86e43b075adeba2193ec5c22ac92f55afd82e6` (2026-11-23) |
| Clone | `/root/.cache/craft-tui-research/codex-src` (shallow, read-only, outside the repository) |
| TUI crate | `codex-rs/tui`, about 322 000 lines under `src/`. Too large to read whole; grep first. |
| Upstream docs in the repo | `docs/*.md` are three-line stubs pointing at `developers.openai.com/codex`. `codex-rs/tui/styles.md` (44 lines) is a real style guide. |

The Codex of this date differs a lot from older descriptions. Do not rely on memory of earlier
versions: there is no `--full-auto`, the TUI runs on the alternate screen by default, it
attaches to a background app-server daemon, and the command list has 66 entries.

### 1.2 Where things live in the source

Paths are under `/root/.cache/craft-tui-research/codex-src/codex-rs/`. Sizes are line counts.

| Area | Files |
|---|---|
| Slash commands | `tui/src/slash_command.rs` (386; enum `:12-91`, descriptions `:95-170`, flags `:175-333`), dispatch `tui/src/chatwidget/slash_dispatch.rs` (1 461), popup `tui/src/bottom_pane/command_popup.rs`, parsing `tui/src/bottom_pane/chat_composer/slash_input.rs` |
| Keymap | `tui/src/keymap.rs` (4 704), `tui/src/keymap/{bindings,chords,leader,vim_search}.rs`, remap UI `tui/src/keymap_setup.rs` (2 173), `tui/src/key_hint.rs`, `tui/src/shortcut_help.rs`, `tui/src/bottom_pane/shortcut_overlay/` |
| Composer | `tui/src/bottom_pane/chat_composer.rs` (12 908), `bottom_pane/textarea.rs` (4 797), `bottom_pane/textarea/vim_commands.rs`, `bottom_pane/paste_burst.rs`, `clipboard_paste.rs`, `bottom_pane/chat_composer_history.rs`, `bottom_pane/chat_composer/history_search.rs`, `bottom_pane/mentions_v2/`, `file_search.rs`, `external_editor.rs`, `chatwidget/input_submission.rs`, `chatwidget/input_restore.rs`, `chatwidget/quick_dials.rs` (presets) |
| Footer and status | `tui/src/bottom_pane/footer.rs` (1 721), `status_indicator_widget.rs`, `bottom_pane/status_line_setup.rs`, `statusline_provider.rs`, `statusline_metrics.rs`, `chatwidget/status_surfaces.rs`, `terminal_title.rs`, `status/card.rs` (`/status`) |
| Rendering | `tui/src/markdown_render.rs` (3 463) and `markdown_render/`, `markdown_stream.rs`, `render/highlight.rs`, `diff_render.rs` (2 745), `exec_cell/render.rs`, `history_cell/*.rs` (one file per cell kind), `terminal_hyperlinks.rs`, `wrapping.rs`, `codex-rs/mermaid` |
| Streaming | `tui/src/streaming/{controller,chunking,commit_tick,table_holdback,code_fence,prose_preview}.rs`, `chatwidget/streaming.rs` |
| Approvals and modes | `tui/src/bottom_pane/approval_overlay.rs` (2 613), `chatwidget/permission_popups.rs`, `bottom_pane/request_user_input/`, `bottom_pane/mcp_server_elicitation.rs`, `auto_review_denials.rs`, `collaboration_modes.rs`, `chatwidget/model_popups.rs`, `history_cell/approvals.rs`, `history_cell/plans.rs` |
| Sessions | `tui/src/resume_picker.rs` (8 469), `app_backtrack.rs`, `app/session_lifecycle.rs`, `app/side*.rs`, `thread_transcript.rs` (export), `clipboard_copy.rs`, `app/recap.rs`, `session_lock.rs` |
| Layout and terminal | `tui/src/tui.rs`, `tui/`, `custom_terminal.rs`, `insert_history.rs`, `transcript_view.rs` and `transcript_view/` (search, select mode), `pager_overlay.rs`, `app/resize_reflow.rs`, `app/sidebar*.rs` |
| Agents | `tui/src/app/agents_overview*.rs`, `app/agent_center/`, `app/agent_navigation.rs`, `multi_agents.rs`, `codex-rs/cloud-tasks` |
| Onboarding and startup | `tui/src/onboarding/` (welcome, auth, trust_directory, bedrock, gcp, gateway), `startup_*.rs`, `app/startup.rs`, `update_prompt.rs`, `updates.rs`, `tooltips.rs` |
| Motion | `tui/src/shimmer.rs`, `summary_shimmer.rs`, `motion.rs`, `system_motion.rs`, `empty_state_animation.rs`, `pets/` |
| Notifications, accessibility, theme | `tui/src/notifications/{mod,osc,bel}.rs`, `screen_reader.rs`, `theme_picker.rs`, `terminal_palette.rs`, `style.rs` |
| Extensions | `tui/src/chatwidget/plugins.rs`, `chatwidget/plugin_catalog.rs`, `bottom_pane/hooks_browser_view.rs`, `bottom_pane/skills_toggle_view.rs`, `history_cell/mcp.rs`, `external_agent_config_migration/` (`/import` from Claude Code) |
| Config | `config/src/types.rs` (`struct Tui` at `:921`, `TuiNotificationSettings` at `:842`), `features/src/lib.rs` (feature flags and stages) |
| CLI and headless | `cli/src/main.rs`, `tui/src/cli.rs`, `exec/src/` |
| Daemon | `app-server-daemon/`, `app-server-transport/src/transport/mod.rs:56-70` (control socket path under the Codex home), `tui/src/daemon_startup.rs`, `app/reconnect.rs` |

### 1.3 Hands-on setup (worked, without a model)

```bash
# server: harness variables removed, isolated Codex home, no tmux config
env -u CLAUDECODE -u CLAUDE_CODE_CHILD_NOTES_DIR -u CLAUDE_CODE_CHILD_SESSION \
    -u CLAUDE_CODE_ENTRYPOINT -u CLAUDE_CODE_EXECPATH -u CLAUDE_CODE_HOST_SHORT_TEMP_DIRS \
    -u CLAUDE_CODE_MESSAGING_SOCKET -u CLAUDE_CODE_MESSAGING_TOKEN \
    -u CLAUDE_CODE_SESSION_ATTENDED -u CLAUDE_CODE_SESSION_ID -u CLAUDE_EFFORT \
    -u CLAUDE_JOB_DIR -u CLAUDE_PID \
    CODEX_HOME=/root/.cache/craft-tui-research/codex-home \
    tmux -L craft-tuires-codex -f /dev/null new-session -d -s main -x 120 -y 40 \
    -c /root/.cache/craft-tui-research/sandbox-codex
# inside the pane
codex --no-daemon            # or: codex --no-daemon resume
```

- Helper script: `/root/.cache/craft-tui-research/bin/cx` (`cx k <keys>`, `cx t <text>`,
  `cx c [name]` capture, `cx a <name>` ANSI capture, `cx s` pane state). It only addresses the
  dedicated tmux server.
- Sanitizer: `/root/.cache/craft-tui-research/bin/sanitize-captures <dest>` copies selected
  captures into the docs tree and elides session ids, hostname, logo art and user skill rows.
- Raw captures (unsanitized, including a few `.ansi` files): `/root/.cache/craft-tui-research/captures/`.
- Isolated home: `/root/.cache/craft-tui-research/codex-home`. It already holds a provider
  config, the sandbox trust entry and one saved session ("say hello").
- Sandbox repository: `/root/.cache/craft-tui-research/sandbox-codex` (one commit).

### 1.4 Gateway finding

`POST http://127.0.0.1:18765/v1/responses` returns 404. Codex only speaks the Responses API
(the provider config needs `wire_api = "responses"`), so **no model turn can run against the
local gateway**. A custom provider with `requires_openai_auth = false` does skip sign-in and
gives a working session shell, which is enough for everything that needs no model output. The
one turn that was tried failed after five reconnect attempts.

Everything that needs model output (streaming, markdown, tool cells, diffs, approvals, plans,
compaction, review, subagents) must come from source, unless a Responses-compatible endpoint is
provided. Writing a translation shim was out of scope for a documentation-only task.

---

## 2. Findings so far (condensed)

Full rows with evidence are in `docs/research/tui/codex-tui-features.md`.

**Launch and trust.** Sign-in chooser (ChatGPT, device code, "another way": API key or Amazon
Bedrock with four credential methods). Folder-trust prompt, default "Trust and continue",
persisted as `[projects."<path>"] trust_level = "trusted"`. Startup warnings are counted in the
footer and browsed with F2.

**Layout.** Alternate screen by default (`--no-alt-screen` for inline). Two-row header, braille
logo in the empty state, composer `› `, a configurable status-line row, a hint row. Dialogs
replace the composer. In-app scrolling with PgUp/PgDn and a "Back to bottom" pill. No mouse
reporting was enabled.

**Composer.** Ctrl+J and Alt+Enter insert a newline. Ctrl+C clears, then quits. Ctrl+R reverse
search in the hint row. Large paste becomes `[Pasted Content N chars]`. `@` opens one popup for
files, directories, skills, plugins and tasks with filter tabs. `!` switches to shell mode.
Enter directly after a fast burst of characters does not submit.

**Slash commands.** 66 enum variants; 55 rows in the live popup (54 enum commands plus a dynamic
`/fast`). Complete table with descriptions, busy-availability and argument support is written.

**Keys seen.** Shift+Tab (Default ↔ Plan), Alt+, / Alt+. (reasoning down/up), F2 warnings,
F3 find, F4 inspect activity, F8 voice, Ctrl+T detailed transcript, Ctrl+G editor, Ctrl+V image,
Esc Esc browse-and-rewind, Left for agents, Alt+Left/Right for subagents, `?` sheet,
`/keymap` to remap.

**Tool display (user shell only).** `• You ran <cmd>` with a `└` gutter; 60 lines fold to 24
head + `… +11 lines (^t to view transcript)` + 25 tail; `+ Show details`; F4 selects and
expands a single cell; detailed form is `$ cmd`, full output, `✓ • 171ms`.

**Turn status.** `• Working (0s • esc to interrupt)`; `• Reconnecting... 4/5 (...)` with the
error on a detail line; failure as `■ <error>`; separator `Worked for <1s • 17:45`; spinner
frame in the terminal title.

**Model and permissions.** `/model` then a reasoning step with `enter default · s session`.
Plan mode keeps its own reasoning level and announces the switch. `/permissions` has four
presets: Ask for approval, Approve for me, Full Access, Read Only.

**Sessions.** Resume picker with cwd/all, active/archived, updated/created, search, dense and
comfortable rows, expandable metadata, transcript preview pager. Exit prints a resume command.
The first prompt becomes the thread name.

**Customisation.** `/statusline` (33 items, live preview, reorder) and `/title` (25 items).
`/theme` with a live diff preview. `/experimental` checklist.

**Top distinctive features (provisional).** Status-line and title editors; explicit
default-versus-session scope when choosing a model; one-key reasoning control; per-cell
activity inspection; head-and-tail fold line; in-app find; rich resume picker; unified mention
popup; reconnect progress; retained warnings queue; paste placeholder; trust prompt that states
the risk; shell-mode indicator; many session verbs; daemon-backed TUI with remote attach.

### 2.1 Source-pass notes

The six note files in `/root/.cache/craft-tui-research/notes/` were reviewed and merged into the deliverable by the
continuation; keep them only as raw material. The two claims the predecessor flagged as unchecked (`event_dispatch.rs:3100-3104`,
`thread_goal_actions.rs:304-328`, `service_tiers.rs:1-159`) are marked Unverified in the deliverable where used.

---

## 3. Done versus not done (after the continuation)

| Area | State |
|---|---|
| Method, versions, isolation | Done |
| Feature inventory, every area of the outline (2.1-2.28) | Done: 465 table rows. Model-output features are source-only |
| Slash commands | Done: all 66 variants, gating explained; `/debug-config` absence unresolved |
| Keybindings | Done: every default context, fixed keys, remapping mechanism |
| Approval prompt anatomy | Done from source (options, keys, default highlight, decisions) |
| Distinctive features, weaknesses, mapping, open questions | Done (weaknesses from observation and source only) |
| Official docs | Two pages fetched via redirect; thin on TUI detail |

## 4. What remains (optional follow-up)

1. **Hands-on with model output.** Needs a Responses-compatible endpoint or a canned-SSE mock. Would confirm streaming,
   tool cells, diffs, approval prompts, plan acceptance, compaction, review and subagents (all source-only now).
2. **Hands-on, no model needed, not yet done:** other sizes (80x24, 60x20, 160x50) and resize; `--no-alt-screen`; `/tui`;
   `/raw`; `/keymap`; `/config`; `/vim`; `/diff` after editing a sandbox file; `/copy`, `/export`; `/agents`; `/side`;
   `/hooks`, `/skills`, `/mcp`, `/presets`, `/goal`, `/review` menus; Ctrl+G with `EDITOR`; mouse flags with a mouse setting.
3. **Issue-tracker complaints** (GitHub issues and discussions) were not searched; section 4 of the deliverable is
   observation- and source-based. The remaining official pages (config, sandbox, AGENTS.md, changelog) were not read.
4. Unresolved: why `/debug-config` was absent from the walked popup; mid-turn model change for local sessions; whether
   `NO_COLOR` is honoured via `supports_color`; goal continuation engine; `codex review` findings view.
5. The helper sub-agent route was unavailable in the continuation (concurrent-agent limit), so the merge and the
   spot-checks were done by one agent. About 30 distinctive claims and all 329 qualified citations were checked (see the
   deliverable section 1.2); the rest of the source rows were not re-opened individually.

---

## 5. Pitfalls and dead ends

- **The worktree guard rejects compound shell commands.** Commands that set `HOME`, define
  shell functions, or combine `git` with other steps are refused. Use the `cx` helper, plain
  single-purpose commands, and `git -C <path>` one call at a time. `git clone` needs the target
  path written out in full.
- **Do not override `HOME`.** It is blocked by the guard, and it is not needed: `CODEX_HOME`
  isolates all Codex state. The cost is that Codex reads `~/.agents/skills`; elide those rows.
- **Always pass `--no-daemon`.** The user has a live Codex daemon
  (`~/.codex/packages/app-server-daemon/...`, three processes). Never signal those processes.
  `pgrep -af codex` will list them; they are not yours.
- **Enter after `send-keys -l` text can be swallowed.** Wait about 0.3 s between sending text
  and sending Enter, or the composer treats the burst as a paste and keeps the text.
- **Ctrl+C quits.** Do not use Ctrl+C to clear the composer in scripts; use Ctrl+U or Esc.
- **Esc is overloaded.** Two Esc presses on an empty composer enter the browse-and-rewind view;
  Enter there rewinds. Check the hint row before pressing Enter.
- **Avoid these commands in the isolated session**: `/import` (reads the user's Claude Code
  data), `/feedback` submission (uploads logs), `/logout`, `/daemon` and `/rc` actions,
  `/plugins` installs, anything under `codex login`.
- **`~/.codex` timestamps move on their own.** `logs_2.sqlite-wal`, `logs_2.sqlite-shm` and
  `models_cache.json` are rewritten by the user's own daemon every few minutes (they changed
  before any Codex process of this study existed). Compare `auth.json`, `config.toml`,
  `history.jsonl`, `session_index.jsonl`, `state_5.sqlite` instead.
- **Chat Completions is a dead end.** Do not look for a `wire_api = "chat"` path.
- **The repository `docs/` folder is a dead end** for content (stubs). Go to the website.
- **Subagent notes are not evidence.** They were written by parallel passes under time pressure
  and cut short. Open the cited lines.
- **Push protection.** Keep secret-shaped strings out of docs and captures. The committed
  captures were scanned for `sk-`, `ghp_`, `eyJ` and private-key markers.

---

## 6. Cleanup state

| Item | State |
|---|---|
| tmux server `craft-tuires-codex` | Killed (`no server running on /tmp/tmux-0/craft-tuires-codex`) |
| Codex processes started by this study | None left. Only the user's own daemon processes remain, untouched |
| `~/.codex/auth.json` | Never opened. mtime unchanged: 2026-11-25 07:57:38 |
| `~/.codex/config.toml` | Unchanged: 2026-11-30 14:35:39 |
| `~/.codex/history.jsonl` | Unchanged: 2026-12-01 03:38:47 |
| `~/.codex/session_index.jsonl` | Unchanged: 2026-11-30 14:36:13 |
| `~/.codex/state_5.sqlite`, `thread_history_1.sqlite` | Unchanged: 2026-12-01 04:13 |
| `~/.codex/logs_2.sqlite-wal`, `-shm`, `models_cache.json` | Changed during the study window (17:26 to 17:53). The user's daemon holds these files open and was already rewriting them before the study launched Codex. Not attributable to the study; it cannot be proven with certainty from timestamps alone |
| Scratch directories | Left in place under `/root/.cache/craft-tui-research/`: `codex-src`, `codex-home`, `sandbox-codex`, `captures`, `notes`, `bin`, plus `paste.txt`, `paste2.txt` |
| Main checkout | Never touched |
| Files written in the repository | `docs/research/tui/codex-tui-features.md`, `docs/research/tui/captures/codex/*.txt` (36), `docs/research/tui/handoff/codex-handoff.md` |

### 6.1 Continuation (second agent, 2026-12-01)

| Item | State |
|---|---|
| Hands-on runs | None. No `codex` process and no tmux server were started; nothing to clean up |
| `~/.codex` before and after | `ls -la --time-style=full-iso` at start and end: `auth.json` 2026-11-25 07:57:38, `config.toml` 2026-11-30 14:35:39, `history.jsonl` 2026-12-01 03:38:47 unchanged; only the daemon-owned `logs_2.sqlite*` and `models_cache.json` (daemon-owned) moved. No file under `~/.codex` was opened |
| Web access | Two official doc pages fetched (no private data sent) |
| Files written in the repository | the deliverable and this handoff only |
