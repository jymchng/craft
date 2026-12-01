# Craft implementation fact sheet (for the Claude Code parity matrix)

Source of truth: branch `main` at commit `42a1a47` (2026-12-01), read with
`git show main:<path>` / `git grep main`. Facts come from code first, docs
second. `has` means the code exists and is wired end to end in the daemon
and/or TUI; `partial` means it exists with a stated limit or is wired on one
side only; `missing` means no code (or only an `unavailable` placeholder).

Reading guide for the caller:

* `README.md` on main is stale ("TUI skeleton only"). The TUI is real.
* The Opus "implementation wave" listed in `prds/02-wave-plan.md` status log
  (skills, MCP, approval modes, `session.compact`, model switch, `model.list`,
  `session.usage`, `workspace.list_files`, `workspace.diff`, delegate tool) is
  NOT merged on main. `git grep` for `session.compact`, `list_files` (protocol),
  `PermissionMode`, `plan_mode` finds nothing in protocol/application code.
* `craft-tui` `design.md` section 14 ("Capabilities Craft is missing") is
  accurate against code.

## 1. Crates present on main

`craft-application craft-artifacts craft-cli craft-client craft-config
craft-daemon craft-domain craft-execution craft-git craft-observability
craft-permissions craft-protocol craft-provider-testing craft-provider
craft-runtime craft-server craft-storage craft-tools craft-tui`.

Absent: `craft-mcp`, `craft-skills`, `craft-workflows`, `craft-worker`
(out-of-process worker).

## 2. Capability rows (daemon + TUI)

| topic | status | evidence | note |
|---|---|---|---|
| Agent loop, streaming, tool calling | has | `crates/craft-runtime/src/agent/{turn,runner,model,tools}.rs`; daemon `compose/runtime.rs` | provider adapters: Anthropic + OpenAI-compatible (`craft-provider/src/adapters/`) |
| Durable sessions, event log, replay, reconnect | has | `craft-storage`, `craft-application/src/services/{session,event,hub}.rs`; methods `event.replay/list/ack/snapshot` | client reattach proven by SDK e2e; real-TUI kill/reattach test (AC-017) not yet |
| Session list / resume / archive | has | TUI `/sessions`, `/resume`, `/archive`; protocol `session.list/resume/archive/unarchive` | `screens/sessions.rs` filters recent/active/waiting/background + search |
| Session fork (whole history) | has | TUI `/fork [title]` -> `session.fork`; builtin.rs `session.fork` | |
| Session fork at turn/checkpoint, own git worktree | partial | `craft-protocol/src/methods/session.rs` `new_worktree`, CLI `session fork --turn/--checkpoint/--worktree` | exists in protocol + CLI; TUI `/fork` sends only a title |
| Session rename | partial | protocol `session.update` (title, description, tags, metadata) | no TUI command or CLI `session rename`; only `session.update` |
| Session export | missing | `diagnostics.export` is "Not yet" (implementation-status.md); CLI `diagnostics export` calls it | CLI `session transcript` prints the transcript; no markdown/file export of a conversation |
| Session clear / new | has | TUI `/clear` (new session, same workspace), `/new` | history stays durable |
| Child sessions / session tree | has | `session.tree`, TUI `/agents`, `/back`, `Tab` on delegation | |
| Approvals (once) | has | `craft-permissions/src/broker.rs`; daemon `adapters/approval.rs`; TUI `screens/conversation/prompt.rs`, `screens/approvals.rs` | |
| Approve for session/workspace/project | partial | TUI offers scopes only if `request_payload_summary.offered_scopes`; `craft-server/src/dispatch/handlers/permission.rs:119` rejects any scope other than `once` | effectively once-only today (grant machinery exists in `craft-permissions/src/grant.rs`) |
| Approval modes (default / acceptEdits / auto / bypass) | missing | no `PermissionMode` in code; `craft-config` `[permissions] default_policy` is install-wide; status line has no mode segment | design.md section 6: "an approval-mode indicator" not shown, no source |
| Plan mode | missing | `/plan` is `CommandDefinition::unavailable` in `commands/builtin.rs` | "needs a plan mode enforced by the application" |
| Permission rules (allow/ask/deny) | partial | `craft-config/src/model.rs` `[[permissions.rules]]` (11 categories; deny > ask > allow); `craft-permissions/src/engine.rs`, matcher/{command,path,network,shell}.rs; daemon `adapters/approval.rs` `configured_rules` | config-file only; shell-aware matcher is strong (`ls; rm` not matched by `ls *`) |
| Permission rule edit/list at runtime (`/permissions`) | missing | `permission.update_policy` "Not yet"; `/permissions` unavailable | no read-only listing method |
| Tool allow/deny list per session | partial | `SessionConfig.tool_permissions` in `craft-domain/src/entities/session.rs`; read in `craft-runtime/src/agent/turn.rs:354` | settable via `session.create/update`, no UI |
| Built-in tools | partial | `craft-tools/src/builtin/mod.rs`: `fs_read fs_write fs_edit fs_list fs_glob fs_grep shell_run shell_bg_start shell_bg_logs shell_bg_stop git_status git_diff git_log git_commit http_fetch` | missing vs Claude Code: web search, notebook edit, TodoWrite/task list, AskUserQuestion, subagent (`Task`) tool, plan-exit tool, Skill tool |
| Todo / task list tool | missing | `git grep -i todo` in `craft-tools`, `craft-runtime` finds nothing | |
| Checkpoints (runtime recovery) | has | `craft-runtime/src/agent/checkpoint.rs`, events `checkpoint.created/restored`, `checkpoint.list/get` | recovery checkpoints, not file snapshots |
| Rewind / restore files to a prior turn | missing | `checkpoint.create` and `workspace.snapshot/restore` "Not yet"; `craft-git/src/snapshot.rs` exists but unwired; no TUI rewind command or Esc-Esc | |
| Replay (debug) | partial | `replay.*` all "Not yet" in server; CLI `replay` commands exist | PRD 04 feature, not a user rewind |
| Compaction | partial | `craft-runtime/src/context/compaction.rs`, `agent/turn.rs:~389` builds context with `CompactionStrategy::Summarize` (provider summarizer, pinned facts, custom event `context.compacted`, never deletes history) | automatic only; `/compact` unavailable (no trigger method); no context-usage meter |
| Context usage / `/context` | missing | design.md: no model window in TUI; no `/context` | `model.list` "Not yet" |
| Model switching | partial | `SessionConfig.model/provider` set at `session.create` (CLI `session create --provider --model`); `session.update` accepts only title/description/tags/metadata; `turn.start` per-turn `configuration` rejected (`craft-server/.../handlers/turn.rs:44`) | `/model` unavailable; `model.list`, `provider.list` "Not yet" in server (CLI `model list` exists but server answers unsupported) |
| Reasoning effort / thinking | partial | `SessionConfig.reasoning_effort`; provider adapters map it (anthropic wire.rs:250, openai wire.rs:212) | settable at create only; no TUI control (no `/effort`, no Alt+T) |
| Fast mode / output style | missing | no code | |
| Subagents: spawn / delegate | partial | `craft-application/src/services/orchestration.rs` (child = durable session, delegation record, events `agent.delegated/completed/failed`); `agent.spawn/list/get/cancel/inspect` implemented | `agent.delegate` "Not yet"; no model-facing delegate/Task tool (`git grep delegate` in `craft-tools`/`craft-runtime` = none); acceptance-matrix: child result reporting to parent not implemented; steer inbox ignored by `AgentRunner` at the time |
| Named/custom agent definitions (tools allowlist, model) | partial | `craft-domain/src/entities/agent.rs`, `craft-runtime/src/agent/profile.rs` (instructions, skills, tools, `max_delegation_depth`) | no file-based loader, no `/agents` create UI |
| Agent view in TUI | partial | `screens/tasks.rs` Agents tab (`session.tree` + delegations), Enter opens child, `/back` | read-only, no agent hub, no per-agent transcript view beyond opening the child session |
| Background processes / shell | has | tools `shell_bg_*`; `craft-execution` `ProcessManager`; daemon `adapters/process.rs`; events `process.started/output/exited/failed/terminated`; TUI `/tasks` Processes tab | TUI view is read-only (never stops/signals); `process.start/stop/signal` "Partial" (needs `ProcessControl` backend); `process.logs` "Not yet" |
| Event triggers / Monitor tool | missing | no code | |
| Scheduled / loop / cron | missing | `ExecutionMode::Scheduled` exists only as an enum value (`craft-domain/src/entities/session.rs:32`); wave plan: "cron/recurrence is not implemented" | no `/loop`, no scheduler |
| Goal (`/goal`) | missing | `git grep goal` in crates: no feature code | PRD 05 `goal_flow` workflow planned, `craft-workflows` absent |
| Workflows engine | missing | PRD 05 / Wave 7; `workflow.list` "Not yet" | |
| MCP client | missing | only config schema `[[mcp.servers]]` (`craft-config/src/model.rs:497`), `ToolCategory::Mcp`, CLI `diagnostics mcp`; no `craft-mcp` crate | `/mcp` absent |
| Hooks (user lifecycle hooks) | missing | no hook config in `craft-config`/`craft-domain`; `craft-runtime/src/agent/hooks.rs` is internal collaborators (cost estimator, capture) | |
| Skills | partial | `SkillProvider` trait only (`craft-runtime/src/context/contributors.rs:102`), `AgentProfile.skills`; `skill.list` "Not yet"; no `craft-skills` | no `/skills`, no loader |
| Custom slash commands / prompt templates | missing | no file-based commands; only in-process Rust `TuiExtension` (`craft-tui/src/extensions/mod.rs`) | extensions register commands/keys/screens/themes, no dynamic loading |
| Plugins / marketplace | missing | no code | |
| Instruction files | partial | `ProjectInstructions` (`craft-runtime/src/context/contributors.rs:111`) reads `AGENTS.md`, `CLAUDE.md`, `.craft/instructions.md` from workspace root; wired in `craft-daemon/src/compose/runtime.rs:178`; per-file and total byte caps | no user-global file, no parent-directory walk, no `@import`, no `#` quick-add, no `/memory`, no `/init` generating one (CLI `craft init` creates dirs/config only) |
| Git: worktree workspaces | has | `craft-git/src/{worktree,workspace}.rs`; daemon `adapters/workspace_ops.rs` provisions `GitWorktree` workspaces; fork `new_worktree` | |
| Git: status/diff for agent | has | tools `git_status/git_diff/git_log/git_commit` | |
| Workspace file listing for `@` | missing | `workspace.list_files` not in protocol | TUI `@` completes only paths seen in session file reads/changes |
| Workspace diff panel (uncommitted changes) | missing | `workspace.diff` not in protocol; `design.md` section 14; TUI shows per-tool `FileChange` diffs in transcript only | |
| Usage / tokens | partial | `craft-daemon/src/adapters/usage.rs` (`StoreUsageSink`, per-turn totals); TUI status segment `tokens` from `Turn.token_usage`; end-of-turn summary line | no `session.usage` method, no `/usage`, no rate-limit display |
| Cost | partial | `Turn.cost_usage` + `CostEstimator` trait (`craft-runtime/src/agent/hooks.rs`); TUI segment `cost` | `git grep CostEstimator` in `craft-daemon` = none: no pricing wired, so cost is absent in practice (budget by cost not enforced) |
| Notifications | partial | TUI toasts (info 4s, warn 6s, error until dismissed), log in `/status`, `bell` config; | no desktop/OSC notification, no hook-driven notify |
| Auth / login / account | missing | n/a (daemon tokens only: `auth.*`, `~/.craft` token file) | provider credentials via config references |
| Doctor | has | CLI `craft doctor`, `craft diagnostics ...` | no TUI `/doctor` |
| IDE integration | missing | no code | protocol (JSON-RPC over unix socket/WS/HTTP+SSE) is the extension path |
| Remote / mobile clients | partial | protocol + `craft-client` SDK; remote executor `craft-execution/src/remote` | no web/mobile client |
| Sandbox / container execution | has | `craft-execution/src/{local,container,remote}`; `[shutdown] process_policy` | execution mode, not a TUI toggle |

## 3. TUI facts (`crates/craft-tui`)

Modules: `actions animation app client commands components dispatch events
extensions layouts navigation screens state terminal testing themes`.
Architecture: typed `TuiAction` + central dispatcher, command/keybinding/theme/
screen registries (`app/registries.rs`), headless snapshot tests (`testing/`),
benches (`benches/render.rs`). Docs: `docs/tui/design.md`, `keybindings.md`
(generated and test-checked), `configuration.md`.

### 3.1 Screens / overlays (`screens/mod.rs::builtin`)

| screen | route | what it is | evidence |
|---|---|---|---|
| Conversation | `conversation` | transcript + composer + status line + approval prompt | `screens/conversation/*` |
| Sessions browser | `sessions` | tabs recent/active/waiting/background, search `/`, open, new `n`, archive `x` | `screens/sessions.rs` |
| New session form | `new-session` | title, workspace, project, execution mode, first message | `screens/new_session.rs` |
| Approvals | `approvals` | pending approvals of every session | `screens/approvals.rs` |
| Tasks | `executions` | Processes tab + Agents tab (child sessions), read-only | `screens/tasks.rs` |
| Command palette | `palette` | fuzzy search over registry, recents, unavailable ones dimmed with reason | `screens/palette.rs` |
| Help | `help` | keys + commands generated from registries | `screens/help.rs` |
| Status / Config | `status`, `config` | connection, session, notification log; TuiConfig in effect (read-only) | `screens/info.rs` |
| Detailed transcript | `detail` (Ctrl+O toggle) | everything expanded | `transcript.detail` command |

Routes declared but with no screen in `builtin()`: `home`, `workspaces`, `artifacts`, `settings` (`navigation/mod.rs` route consts).
No theme picker, no model picker, no permissions dialog, no rewind menu, no
plan-approval dialog, no agent hub, no diff panel screen, no onboarding/trust dialog.

### 3.2 Conversation / transcript

* Entries: user band (`❯`), assistant Markdown (`●`, streaming caret), reasoning
  summary line (`∴`), tool call+result paired with glyph/state/duration, command
  execution, folded reads/searches ("Read 3 files, ran 1 search"), `FileChange`
  with numbered diff, approval request/response, agent delegation+result, error,
  end-of-turn summary (duration, tokens, cost). (`design.md` section 3.1)
* Progressive disclosure: 3-line previews (config `tool_preview_lines`), Ctrl+O
  detail view, item focus (Ctrl+Up/Down, Alt+J/K), Enter expand, Tab opens child
  session. Full tool output on demand: missing (`ToolExecutionId` -> `ToolInvocationId` gap).
* Markdown via `pulldown-cmark` (tables with narrow fallback, lists, quotes,
  links as `text (url)`, images as `[image: alt]`); syntax highlighting via
  `syntect` off the render path (`components/highlight.rs`).
* Live token streaming: `item.delta` through `stream.notify` (`client/intake.rs`, intake
  handles deltas only). `tool.execution.output` and `process.output` events update the
  running-tool body (`state/session.rs`, test in `dispatch/tests.rs`); daemon-side live
  tool output delivery to the hub was still listed as dropped in the wave-plan log.
* Virtualised, anchored scrolling with "N new" indicator; mouse wheel only (config
  `mouse`, default `false`). No click, drag, text selection or copy action (clipboard
  capability is detected in `terminal/mod.rs` but no copy command exists).
* Scrollback is TUI-managed (alternate screen); no native-scrollback mode.

### 3.3 Composer (`components/editor.rs`, `screens/conversation/composer.rs`, `completion.rs`)

has: multi-line soft wrap, growth to 1/3 screen, readline/emacs keys, kill ring
(Ctrl+K/U/W/Y), undo (Ctrl+Z), history Up/Down and Ctrl+R search, bracketed paste
with `[paste #n: N lines]` collapse (Alt+V expands), `/` completion with
descriptions + "did you mean", `@` path completion (session-seen paths only),
local input queue shown above composer (edit Alt+Up, `/unqueue`), steer running
turn (Alt+S / Ctrl+Enter / `/steer`), draft/cursor parked per session, backslash+Enter newline.

missing: vim mode, image paste/attach (`artifact_ids` inputs rejected by server:
"artifact inputs are not supported yet"), `!` shell prefix, `#` memory prefix,
external editor (Ctrl+G is the palette here), prompt stash, Shift+Tab mode cycling,
`?` shortcuts overlay (help is F1), voice, `/btw` side question.

### 3.4 Approval prompt (`screens/conversation/prompt.rs`)

has: replaces composer while pending; title, requester, subject (command/path/url),
risk-based default focus (Reject for high/critical), digit options 1-5, `a`/`s`/`r`,
optional comment (`c`), countdown from `expires_at`, `1 of N`, auto-close when decided
elsewhere, read-only when the client lacks approver rights, <40x10 degraded notice.
partial: "approve for session/workspace/project" depends on server offering scopes (it does not).
missing: edit-before-approve, per-tool permission dialogs for plan approval, always-allow rule creation.

### 3.5 Status line (`layouts/status.rs`), configurable segments in order

`state elapsed approvals model queue workspace processes agents tokens cost mode attachment clients loading connection`.
Not shown (no source): context usage, rate limits, approval-mode, lines +/-.
Header shows `child N` inside a child session. `workspace` shows directory + git branch.

### 3.6 Animation / theme / config

* Animation clock 80 ms: spinner frames, shimmer sweep, blinking running-tool marker,
  completion flash, streaming caret; modes `full|reduced|off`; `reduced_motion`;
  unfocus freeze. (`animation/mod.rs`, design.md section 10)
* Themes: `dark light high-contrast monochrome` + custom `ThemeSpec` (token overrides);
  `/theme [id]` cycles/sets; colour-depth adaptation, `NO_COLOR`, ASCII glyph fallback.
* `TuiConfig` fields (configuration.md): theme, custom_themes, keybindings, default_screen,
  ascii, color, mouse, bell, reduced_motion, animations, toast_secs, refresh_secs,
  status_line, markdown, syntax_highlighting, expand_tool_output, tool_preview_lines,
  text_measure, composer_max_rows, paste_collapse_lines, alternate_screen,
  keyboard_enhancement, extensions.
* SURPRISE: `craft` CLI does not yet pass `TuiConfig` to the TUI. `crates/craft-cli/src/commands/tui.rs`
  `tui_options()` returns `TuiOptions::default()` with a `HOOK(tui-config)` comment.
  The TUI config is therefore programmatic only; users cannot set theme/keybindings from the config file today.
* Kitty keyboard protocol auto-enabled for Shift+Enter/Ctrl+Enter when the terminal answers.
* Responsive: 40x10 minimum notice; layouts tested at 60x20, 80x24, 120x40, 160x50.

## 4. Slash commands that exist (`commands/builtin.rs`, generated table in design.md section 7)

| command | effect | availability |
|---|---|---|
| `/help` | open help | has |
| `/sessions` | session browser | has |
| `/resume [session id]` (`/open`) | open a session or pick | has |
| `/approvals` | pending approvals overlay | has |
| `/tasks` | processes + child agents overlay (needs open session) | has |
| `/agents` | child agents list (needs open session) | has |
| `/new [title]` | create session / open form | has (needs create capability) |
| `/clear` | new session in same workspace | has |
| `/back` | return to parent session | has (inside a child) |
| `/interrupt` | stop running turn | has |
| `/cancel` | cancel running + queued turns (confirm) | has |
| `/steer [text]` | guide the running turn | has |
| `/archive` | archive session (confirm) | has |
| `/fork [title]` | fork this session | has |
| `/mode <foreground\|background>` | execution mode | has |
| `/background`, `/foreground` | shortcuts for `/mode` | has |
| `/attach`, `/detach` | attach/detach this client | has |
| `/history` | load older page of history | has |
| `/unqueue` | drop locally queued inputs | has |
| `/theme [id]` | switch theme | has |
| `/status` | connection/session/notifications | has |
| `/config` | TuiConfig in effect (read-only) | has |
| `/refresh` | reload sessions/approvals/session | has |
| `/stop` | cancel newest pending request | has |
| `/retry` | retry last failed request | has |
| `/exit` (`/quit`, `/q`) | leave; sessions keep running | has |
| `/model` | choose model | listed, UNAVAILABLE (reason shown) |
| `/permissions` | rules | listed, UNAVAILABLE |
| `/plan` | plan mode | listed, UNAVAILABLE |
| `/compact` | compaction | listed, UNAVAILABLE |

Palette-only (no slash): `nav.palette`, `nav.conversation`, `nav.back`, `app.refresh` (Ctrl+L), `app.clear_or_quit`.
Not present at all: `/init /memory /mcp /hooks /skills /agents(create) /context /cost /usage /doctor /rewind /resume(by name) /rename /export /copy /login /logout /review /pr /add-dir /vim /terminal-setup /ide /bug /output-style /loop /goal /plan /todos`.
Unknown input yields `unknown command ... (did you mean /x?)`.

## 5. Keybindings that exist (`docs/tui/keybindings.md`, `commands/builtin.rs` table)

Global:

| key | action |
|---|---|
| Ctrl+C | clear draft; empty draft: press twice within 800 ms to leave |
| Ctrl+Q | exit (sessions keep running) |
| Ctrl+L | refresh |
| Ctrl+S | sessions browser |
| Ctrl+T | tasks (processes/agents) |
| Alt+A | pending approvals |
| F1 | help |
| F2 / Ctrl+G | command palette |

Composer:

| key | action |
|---|---|
| Enter | send / run slash command |
| Ctrl+J, Alt+Enter, Shift+Enter (kitty), `\`+Enter | new line |
| Tab | complete command/path |
| Up / Down | popup, transcript focus, text, history at first/last line |
| Esc | close popup, leave history search / focus, interrupt running turn; never discards draft |
| Alt+S, Ctrl+Enter | steer running turn now |
| Alt+Up | edit newest queued input |
| Ctrl+P / Ctrl+N | history prev / next |
| Ctrl+R | history search |
| Alt+V | expand collapsed pastes |
| Ctrl+O | toggle detailed transcript |
| Ctrl+Up/Down, Alt+K/J | focus previous/next transcript item |
| PgUp / PgDn | scroll |
| Ctrl+Home / Ctrl+End | oldest / newest |
| Editing: Ctrl+A/E, Ctrl+B/F, Alt+B/F, Ctrl+W, Alt+D, Alt+Backspace, Ctrl+K, Ctrl+U, Ctrl+Y, Ctrl+Z, Ctrl+H, Ctrl+D | readline-style (not rebindable) |

Transcript focus: Enter toggle expand, Tab open child session.
Approval prompt: `a` approve once, `s` approve for session, `r` reject, `c` comment, Enter confirm focused, `1`-`5` pick, Up/Down/`j`/`k` move, Esc cancel.
Lists/overlays: `j/k`, Up/Down, `g/G`, Home/End, PgUp/PgDn, Tab/Shift+Tab switch tab, Enter activate, Esc/`q` close. Sessions: `/` search, `n` new, `x` archive. Dialog: `y` confirm, `n`/Esc cancel.
Mouse: wheel scroll only, opt-in.
Absent vs Claude Code: Shift+Tab (mode cycle), Esc Esc (rewind), Ctrl+B (background a command), Alt+P (model), Alt+T (thinking), Ctrl+V (image paste), Ctrl+E/Ctrl+X Ctrl+E (editor), Ctrl+D exit (is delete-forward), `?`, `!`, `#`, vim keys, Ctrl+X Ctrl+K.
User rebinding: `TuiConfig.keybindings` `{scope, chord, command}`, `command: "none"` unbinds (config file path not wired from CLI, see 3.6).

## 6. CLI facts (`crates/craft-cli`)

* Binary `craft`; no subcommand opens the TUI (requires running daemon; never auto-starts it; exit 3 with hint).
* Global flags: `--config`, `--log-level`, `--json`, `-q/--quiet`, `--no-color`, `--timeout`, `--socket`, `--url`, `--token-file`.
* Output formats: human tables (`output/table.rs`), `--json` (one document, NDJSON for streams). Exit codes 0 ok, 1 error, 2 usage, 3 unreachable, 4 auth, 5 not found, 6 conflict, 7 unsupported, 8 timeout, 130 interrupted.
* Subcommands: `version init doctor diagnostics{sessions,workers,database,events,processes,providers,mcp,session,export} daemon{start,stop,restart,status,logs,install,uninstall} project{create,list,get} workspace{create,list,get} session{create,list,show,attach,resume,fork,archive,unarchive,interrupt,cancel,terminate,transcript,events,tree,send} turn{start,list,get,interrupt,cancel,steer} agent{list,get} process{list,get,logs} permission{list,approve,reject} provider{list} model{list} config{show,validate,migrate} execution{get,timeline} replay{create,get,compare,run,cancel} completions`.
* Headless/non-interactive: partial. `craft session send <id> <text|--stdin> --wait [--timeout] [--idempotency-key] [--queue]` starts a turn and streams events until final; `--json` gives NDJSON. There is no `craft -p "prompt"` / `craft exec`, no `--output-format`, no `--resume/--continue`, no `--model`, `--permission-mode`, `--allowedTools`, `--max-turns`, no stdin-piped one-shot that creates a session itself (a session must exist: `session create` then `send`).
* `session create` flags: `--title --project --workspace --mode --provider --model --tag --instructions`.
* `session attach` streams durable events (`--from SEQ`, `-f`, `--type`, `--access`).
* `permission approve --scope once|session|workspace|project` exists in the CLI; server rejects non-`once` (see 2).
* `craft completions <shell>` (clap_complete).

## 7. Protocol facts (`crates/craft-protocol`, `docs/api/implementation-status.md`)

* JSON-RPC 2.0 over unix socket, WebSocket, HTTP (+ SSE `GET /sse/sessions/{id}/events`); `stream.notify` ephemeral frames for clients that negotiate `streaming`.
* 112 methods registered: 75 implemented, 9 partial, 28 not yet (generated table, test-enforced).
* Namespaces implemented: `system auth client project workspace(create/get/list/delete) session(create..tree, fork, clone, attach, resume, interrupt, cancel, terminate, set_execution_mode) turn(start/get/list/interrupt/cancel/steer) item permission(list/get/approve/reject) runtime agent(list/get/spawn/cancel/inspect*) process(list/get; start/stop/restart/signal partial) event(replay/list/ack/snapshot) diagnostics(run/session) transcript execution(list/get) provider_invocation tool_invocation checkpoint(list/get)`.
* "Not yet": `workspace.update/snapshot/restore`, `permission.update_policy`, `agent.delegate`, `process.logs`, `provider.list`, `model.list`, `tool.list`, `skill.list`, `workflow.list`, `artifact.get/list/read`, `diagnostics.export`, `execution.timeline`, `trace.get`, `span.get`, `checkpoint.create`, all `replay.*`, `retention.*`, `redaction.request`.
* Durable event kinds (event_types.rs): `agent.{spawned,started,progress,completed,failed,delegated}`, `checkpoint.{created,restored}`, `execution.{created,started,completed,failed,interrupted,recovered,retried,branched}`, `item.{created,started,updated,completed,failed,cancelled,delta}`, `message.{created,updated,finalized,redacted}`, `permission.{requested,evaluated,approved,rejected,expired}`, `process.{started,output,exited,failed,terminated}`, `provider.{request.prepared,request.sent,first_token,invocation.*,retry.scheduled}`, `replay.*`, `runtime.{created,started,heartbeat,stalled,failed,recovering,restarted,terminated}`, `session.{created,updated,archived,deleted,attached,detached,forked,status.changed,execution_mode.changed}`, `tool.execution.{started,output,completed,failed,cancelled}`, `turn.{created,queued,started,completed,failed,interrupted,cancelled}`, `worker.{assigned,lease.*,lost,recovered}`. `context.compacted` is a runtime custom event (`agent/turn.rs` `custom_event`), absent from the protocol/domain event catalogs.
* Item kinds rendered by the TUI: user/assistant message, reasoning summary, tool call/result, command execution, file read/change, search result, approval request/response, agent delegation/result, status update, error.

## 8. Items worth flagging to the parity matrix

1. The biggest daemon gaps for parity: approval modes + plan mode, runtime model/effort switch, compaction trigger, file rewind, MCP, skills, hooks, custom commands, subagent tool, scheduling, event triggers, `/goal`.
2. Most are planned (wave plan capability backlog, Opus wave in flight) but unmerged; matrix should mark them `missing` today and cite the backlog.
3. Four TUI commands (`/model /permissions /plan /compact`) are deliberately listed-but-disabled with the named missing capability, a design stance (no cosmetic toggles).
4. Strong, Claude-Code-like areas: transcript rendering, tool/diff display, approval prompt, queue + steer, history search, paste collapse, palette, themes/accessibility, animation, snapshot-tested layouts, durable detach/reattach.
5. Approve-for-session buttons exist in UI/CLI but the server accepts only `once`.
6. `craft-cli` does not wire user config into the TUI (`HOOK(tui-config)`), so config/theme/keybinding customisation is not reachable by end users yet.
7. No one-shot headless prompt mode (`-p`/`exec`) and no `--resume/--continue`.
8. `README.md` and `docs/development/acceptance-matrix.md` (AC-017 "TUI is a skeleton") are stale relative to `crates/craft-tui`.
