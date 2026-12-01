# OpenCode TUI — feature inventory and Craft mapping

- Status: **complete study** (source, official docs, issues, and hands-on in an isolated tmux session).
  Hands-on coverage is partial by design (tiny synthetic prompts; mouse, notifications, IDE and update flows were not
  exercised); see §2.12 for what was observed per area. Handoff: `docs/research/tui/handoff/opencode-handoff.md`.
- Date: 2026-12-01
- Subject: OpenCode `v2.4.3` (opencode.ai; `github.com/anomalyco/opencode`, formerly `sst/opencode`)
- Related: `docs/tui/ux-research.md` (Claude Code study, same labelling idea),
  `docs/research/opencode-architecture.md` (server/client architecture notes, V1 vs V2)
- Why this study matters for Craft: OpenCode is Craft's closest architectural analogue (a long-lived server plus
  attachable clients, child sessions, a durable inbox, staged revert). Read §3 (distinctive features) and §5
  (mapping) first; §2.8–§2.10 hold the evidence for multi-client attach, child sessions, revert and agent switching.

Evidence labels used in every table:

| Label | Meaning |
|---|---|
| **Observed** | Seen in this study by running the installed binary in an isolated environment: non-interactive CLI subcommands, and the interactive TUI under tmux (§2.8). |
| **Source** | Read in the upstream source at tag `v2.4.3`, commit `4e517ca4987fd57daffef1b47dd16c31c165b114`. Paths are relative to `packages/tui/src` unless they start with `packages/`. |
| **Source (delegated)** | Same commit, read by a delegated source-reading pass and reported with `path:line`. The lead author did not re-open every cited line. Treat as high-confidence but spot-check before relying on an exact constant. |
| **Documented** | Stated by official documentation (URL given). |
| **Reported** | Stated in a GitHub issue or a public discussion (issue number given); not reproduced here. "V" = the issue body was read, "S" = search snippet only. |
| **Unverified** | Believed, not confirmed. |

Nothing below is taken from memory of older OpenCode versions. OpenCode V1 (the Go/Bubble Tea TUI and the early
OpenTUI one) differs a great deal from 2.x; several features people associate with OpenCode (`/share`, `/init`,
`/details`, an `attach` subcommand, an LSP block in the sidebar) are **absent** from the 2.4.3 TUI source.

---

## 1. Method and versions

### 1.1 Versions

| Item | Value | Evidence |
|---|---|---|
| Installed binary | `opencode v2.4.3`, a single ELF executable (about 275 MB, Bun-compiled; stack traces show `/$bunfs/root/…`) | Observed (`opencode --version`, error output) |
| Source read | tag `v2.4.3` = commit `4e517ca4987fd57daffef1b47dd16c31c165b114`, shallow clone | `git ls-remote --tags`, `git rev-parse HEAD` |
| TUI package | `packages/tui` (`@opencode/tui` 2.4.3), 585 files; SolidJS on OpenTUI (`@opentui/core`, `@opentui/keymap`), 60 fps target, Kitty keyboard protocol requested | Source `app.tsx:255-267`, `packages/tui/package.json` |
| Second UI in the same package | `packages/tui/src/mini/*` (about 17 k lines): the "minimal interactive interface" behind `opencode mini`, with its own prompt, permission and scrollback code | Source (file listing); behaviour in §2.9.4 |
| Other packages relevant to a TUI study | `packages/cli` (entry points, service management, `run`), `packages/cli-rs` (Rust port of the CLI/client paths), `packages/client` (event stream, data stores used by the TUI), `packages/theme`, `packages/schema` (events, permissions, config), `packages/core` (agents, permissions, snapshots), `services/site/src/docs/content/*.mdx` (docs source) | Source (file listing) |

### 1.2 What was done

| Channel | Result |
|---|---|
| Source code (TUI) | Read directly by the lead: `config/keybind.ts` (all 251 keybind definitions), `config/index.tsx` (TUI config schema), `app.tsx` (application command table, layout root, title, reconnect overlay), `routes/session/index.tsx:1130-1750` (session command table). Three delegated passes read the composer, the session view and the app shell in full (§2.5–§2.7). Spot-checks in this pass: child-session navigation keys, which-key, frecency (§6 item 12). |
| Source code (CLI, mini, core) | A delegated pass read `packages/cli/src` (entry points, service discovery, `run`, `serve`), `packages/tui/src/mini/*`, and the permission, agent, command, snapshot/revert, compaction, config and event code in `packages/core/src` and `packages/schema/src` (§2.9, §2.10). |
| Official docs | A delegated pass read the V2 docs source in the clone and `curl`ed every documentation URL (§2.11). |
| Issues | A delegated pass collected complaint themes from `anomalyco/opencode` (33 themes, §4). |
| Hands-on, CLI | `--help` for 23 subcommands, `debug paths`, `debug agents --standalone`, `api --standalone`, `serve`, `run --format json`. |
| Hands-on, interactive TUI | Achieved in a second session: custom Anthropic-compatible provider through the local gateway, 25 observations in §2.8 (home, session, palette, slash list, agent switch, permissions, shell mode, undo/redo, subagent and child view, timeline, fork, export, compact, diff viewer, multi-client attach). |

### 1.3 Isolation used for the hands-on part

| Concern | What was done |
|---|---|
| OpenCode directories | `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME`, `XDG_CACHE_HOME`, `HOME` and `TMPDIR` all pointed under one scratch directory outside the repository. Source confirms every global path derives from these (`packages/util/src/global-roots.ts:4-18`; `packages/cli-rs/crates/local/src/paths.rs`), and `opencode debug paths` printed only scratch paths (capture `01-debug-paths-isolated.txt`). |
| Background service | Every server-backed command used `--standalone` (a private child server, `serve --stdio --port 0`, tied to the parent by a stdin lease: `packages/cli/src/services/standalone.ts`). One command was run without it by mistake (`debug config`): it tried to start a managed service on the fixed default port, found the port owned by the machine owner's real service, and exited with an error without connecting (capture `03-managed-service-port-clash.txt`). |
| Network | `OPENCODE_DISABLE_AUTOUPDATE=1`, `OPENCODE_DISABLE_MODELS_FETCH=1`, `OPENCODE_DISABLE_FREE_MODELS=1`, `OPENCODE_DISABLE_CLAUDE_CODE=1`. No prompt was ever sent to any model. |
| tmux | Dedicated server `tmux -L craft-tuires-opencode`, started through `env -i` so no harness variable reached it; killed at the end. |
| Second session (hands-on) | The sandbox repository was recreated at `/tmp/craft-oc-sandbox` (no `.opencode` or `opencode.json` in any ancestor) because the first sandbox sat below a home directory that contains a real `~/.opencode`. All `XDG_*`, `HOME` and `TMPDIR` pointed under `/root/.cache/craft-tui-research/opencode-home`; `OPENCODE_DISABLE_AUTOUPDATE`, `OPENCODE_DISABLE_FREE_MODELS`, `OPENCODE_DISABLE_CLAUDE_CODE` were set; `CLAUDE*` variables were unset; the TUI always ran with `--standalone` or `--server http://127.0.0.1:<isolated port>`. The models catalog was allowed to be fetched (the first session had disabled it; that was not the cause of the empty raw-API provider list, §2.8). The machine owner's own `opencode serve --service` (default port) was running throughout and was never contacted. Modification times of `~/.opencode`, `~/.config/opencode`, `~/.local/share/opencode`, `~/.local/state/opencode` were recorded before and after and were identical. The tmux server was `-L craft-tuires-opencode` and was killed at the end. |
| Known leak (first session) | Project-config discovery walks the ancestors of the working directory. The sandbox lived below the machine owner's home, so the isolated server listed the real `~/.opencode` directory as a config source (read only; capture `04-config-sources.txt`). Nothing was written there. A future run should place the sandbox outside the home tree or set `OPENCODE_DISABLE_PROJECT_CONFIG=1`. |

### 1.4 Limits

- Hands-on used `tmux send-keys`, so mouse behaviour, clipboard, terminal notifications, IME and resize were not
  exercised; every statement about them is source-derived. The machine load average was about 40 during the
  hands-on part, so latencies are not OpenCode's. Captures are plain text; colours and animation timing are
  source-derived.
- OpenTUI internals (textarea editing keys, markdown renderer, clipboard backends, notification escape sequences,
  theme-mode detection, the `@opentui/keymap` leader implementation) are **not** in the OpenCode repository and were
  not read.
- `new-designs` is an experiment flag that defaults to **on** (`config/index.tsx:415-419`); the source keeps a legacy
  branch for most dialogs. Tables describe the default (on) path unless they say "legacy".
- V2 is young (public beta around July 2026); many V1 issues were bulk-closed as "not planned", so issue state is a
  weak signal (§4).

---

## 2. Feature inventory

### 2.1 Launch, CLI surface and client/server modes

All rows **Observed** from `--help` output of the installed binary unless marked. Capture: `02-cli-subcommands.txt`.

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Default launch | Starts the full TUI in a directory, attached to the **background service** (a long-lived `opencode serve --service` process) | `opencode [directory]` | Observed (help; the machine's own service process was visible in `ps`) |
| Private server | Runs the TUI against a child server that dies with the TUI | `--standalone` | Observed (help) + Source `packages/cli/src/services/standalone.ts:17-33` (child gets a random 32-byte password, `--stdio --port 0`; EOF on stdin ends its lease; `SIGTERM`, force kill after 3 s) |
| Attach to a given server | Connects the TUI to any server URL | `--server <url>` | Observed (help). There is **no `attach` subcommand** in 2.4.3. |
| Auto-approve | Approves every permission that is not explicitly denied | `--auto` | Observed (help); Source `context/permission.tsx:13-15` |
| Resume | Continue the last session / a given session (created if missing) | `--continue`/`-c`, `--session`/`-s <id>` | Observed (help); Source `app.tsx:709-746` (`--fork` is also consumed by the TUI) |
| Initial prompt | Fills and auto-submits the composer | `--prompt <text>` | Observed (help); Source (delegated) `routes/home.tsx:54-82` |
| Global flags | `--help`, `--version`, `--wizard` ("Start wizard mode for a command"), `--completions <shell>`, `--log-level <level>`, `--print-logs` (server logs need `--standalone`) | flags | Observed |
| Minimal interface | A second interactive UI ("mini") with scrollback replay | `opencode mini [--continue] [--session] [--fork] [--replay/--no-replay] [--replay-limit N (default 200)] [--model] [--agent] [--prompt]` | Observed (help); behaviour in §2.9.4 |
| Headless run | One-shot run with a message | `opencode run [message…] [--continue] [--session] [--fork] [--worktree[=name]] [--model provider/model#variant] [--agent] [--format default\|json] [--file] [--title] [--archived] [--thinking] [--auto]` | Observed (help; `--format json` run in §2.8); behaviour in §2.9.3 |
| Server | "Start the v2 API and web server" | `opencode serve [--hostname] [--port] [--cors <origin>]… [--service] [--stdio]` | Observed (help). There is **no `web` subcommand**; the server itself serves the web UI. |
| Service management | Start/restart/status/stop the background server; get/set/unset its configuration | `opencode service <start\|restart\|status\|stop\|get\|set\|unset>` | Observed (help) |
| Fixed default service port | The managed service listens on a fixed default port (49374 on this machine) on `127.0.0.1`; a second home directory on the same machine collides and must run `opencode service set port <port>` | — | Observed (error text, capture 03) |
| Pairing | Prints one-time links to connect a browser or app; can go through a public tunnel | `opencode pair [--url <external>] [--remote] [--yes]`; in the TUI `/pair` (alias `/web`) | Observed (help); Source `app.tsx:1116-1124` |
| Raw API client | Calls the running server by OpenAPI operation id or method + path | `opencode api [-d body] [-H name:value] [--param k=v] <operation \| METHOD path>` | Observed (used: `GET /api/config`, `GET /api/provider`, `GET /api/model`) |
| Sessions from the shell | `list` (`-n`, `--format table\|json`), `delete`, `export`, `import` | `opencode session …` | Observed (help) |
| Diagnostics | `debug agents`, `debug config` (configuration sources), `debug heap-dump`, `debug paths` | `opencode debug …` | Observed |
| Credentials | `auth list\|login\|logout\|export\|import\|switch` | `opencode auth …` | Observed (help) |
| MCP | `mcp list\|add\|auth\|logout` | `opencode mcp …` | Observed (help) |
| Plugins | `plugin list\|add\|check\|update\|remove` | `opencode plugin …` | Observed (help) |
| Statistics | "Shareable usage statistics": `--days`, `--year`, `--all`, `--project`, `--models`, `--tools`, `--cost`, `--full`, `--limit`, `--json`; in the TUI `/stats` | `opencode stats` | Observed (help); Source `feature-plugins/system/stats.tsx:200` |
| Editor protocol | Agent Client Protocol server | `opencode acp [--login]` | Observed (help) |
| Remote machines | `machine add\|list\|remove` (one-time join string) | `opencode machine …` | Observed (help) |
| Reload | Reloads configuration in the running server; in the TUI `/reload` | `opencode reload` | Observed (help); Source `app.tsx:1146-1161` |
| Update / uninstall | `upgrade [target] [--method curl\|npm\|pnpm\|bun\|yarn\|vp\|brew\|winget]`; `uninstall [--dry-run] [--force]` (keeps session data, configuration and state) | `opencode upgrade`, `opencode uninstall` | Observed (help) |
| Global paths | `home`, `data`, `cache`, `config`, `state`, `tmp`, `bin` (= `cache/bin`), `log` (= `data/log`), `repos` (= `data/repos`), `db` (= `data/opencode.db`) | `opencode debug paths` | Observed (capture 01) |
| Default agent permissions | Built-in `build` agent: `*`/`*` **allow**, then `skill` `*@sha256:*` ask, `read` `*.env` and `*.env.*` ask, `read` `*.env.example` allow, `question` allow. With defaults the TUI shows **no** shell or edit prompts | `opencode debug agents` | Observed (capture `05-debug-agents-build.txt`) |
| Terminal title | `OpenCode` on home; `OC \| <title>` (title cut to 40 chars) in a session; `OC \| <plugin route>` | config `terminal.title` (default on) | Source `app.tsx:655-681` |
| Suspend | `ctrl+z` suspends the renderer and sends `SIGTSTP`; resumes on `SIGCONT`. Not on Windows, where `ctrl+z` becomes input undo | key | Source `app.tsx:1246-1257`, `config/index.tsx:299-307` |
| Exit epilogue | On exit the TUI prints a session epilogue (and the updated version, if any) to stdout | — | Source `app.tsx:488-493`; exact format in §2.7 group O |
| Startup route overrides (debug) | `OPENCODE_STORY`, `OPENCODE_ROUTE` (JSON route), `OPENCODE_FAST_BOOT`, `OPENCODE_DRIVE` (simulated renderer) | env | Source `app.tsx:279-282, 373-388` |

Details of service discovery, health checks, auto-start, `--standalone` versus `--server`, `serve`, `pair`, `run`
and `mini` are in §2.9. Remaining gaps for this area: the first-run screen on a machine with no credentials (the
isolated home had a configured provider, so no onboarding was shown); the full `OPENCODE_*` list (about 40 variables
with meanings are in the helper note, the important ones are named in §2.9.1); `acp`, `machine` and `pair --remote`
behaviour beyond the flag specs.

### 2.2 TUI configuration schema

**Source** `config/index.tsx:70-260` (schema) and `:292-344` (defaults). The file that holds these keys was not
established (the TUI receives a `Config.Interface` with `get`/`update`/`path` from the CLI; the user-level config
directory contains `cli.json` and `service.json` on an existing installation — which file carries the TUI keys is
**Unverified**). The TUI watches the file and applies changes live (`config/index.tsx:372-398`).

| Key | Values (default) | Effect |
|---|---|---|
| `theme.name` | string (`opencode`) | Theme name |
| `theme.mode` | `system` \| `dark` \| `light` | Colour mode; `system` follows the terminal |
| `keybinds.<command id>` | string \| key object \| array \| `false` \| `"none"` | Per-command override; unknown ids are an error (`config/keybind.ts:348-358`) |
| `plugins[]` | package name/path or `{package, options}` | TUI plugins, in order |
| `leader.timeout` | integer ms (`2000`) | How long the leader key waits for the next key |
| `scroll.speed` | number ≥ 0.001 (3 when acceleration is off) | Distance per scroll tick |
| `scroll.acceleration` | boolean | Accelerated scrolling |
| `attention.notifications` | boolean (`false`) | System notifications |
| `attention.sound`, `.volume`, `.sound_pack`, `.sounds.<event>` | boolean (`false`), 0–1 (`0.4`), string (`opencode.default`), path per `default \| question \| permission \| error \| done \| subagent_done` | Attention sounds |
| `diffs.source` | `branch` \| `committed` \| `working` \| `turn` (`branch`) | Initial diff-viewer source |
| `diffs.wrap` | `word` \| `none` (`word`) | Wrapping in diffs |
| `diffs.tree`, `.single`, `.fullscreen` | boolean | Diff viewer: file tree, single-patch mode, open full screen |
| `diffs.view` | `auto` \| `split` \| `unified` | Diff layout |
| `terminal.title` | boolean (`true`) | Update the window title |
| `terminal.copy` | `manual` \| `select` (`select`; `manual` on Windows) | Copy on selection or on demand |
| `prompt.editor` | boolean (`true`) | Include the IDE's active file/selection as context |
| `prompt.paste` | `compact` \| `full` (`compact`) | Large pastes as placeholders or full text |
| `prompt.image_preview` | boolean (off when unset) | Image thumbnails above the prompt |
| `session.sidebar` | `auto` \| `hide` (`auto`) | Sidebar visibility |
| `session.scrollbar` | boolean (`false`) | Transcript scrollbar |
| `session.submit_scroll` | `bottom` \| `keep` (`bottom`) | Jump to latest on submit |
| `session.thinking` | `show` \| `hide` (`hide`) | Reasoning shown expanded or as one line |
| `session.grouping` | `auto` \| `none` (`auto`) | Group related transcript items |
| `session.verbosity` | `low` \| `medium` \| `high` (`low`) | Transcript detail level |
| `session.image_preview` | boolean | Images in the transcript |
| `session.tps` | boolean (`true`) | Output tokens per second |
| `session.markdown` | `source` \| `rendered` (`rendered`) | Show or conceal Markdown markers |
| `session.new_location` | `launch` \| `inherit` (`launch`) | Directory for new sessions |
| `session.permissions` | `prompt` \| `autoaccept` (`prompt`) | Prompt for or auto-accept permission requests |
| `tabs.mode` | `auto` \| `on` \| `off` (`auto`; off inside the `herdr` multiplexer) | Session tabs |
| `tabs.scope` | `global` \| `cwd` (`cwd`) | One tab set, or one per working directory |
| `tabs.layout` | `horizontal` \| `vertical` (`horizontal`) | Tab strip or vertical rail |
| `tabs.indicators` | `status` \| `numbers` (`status`) | Status icons or tab numbers |
| `mini.*` | `thinking`, `tools`, `shell_output`, `turn_summary`, `footer`, `splash` (`show` \| `hide`); `work_spinner` (14 named spinners, default `block-soft-slide`); `mono` (monochrome ASCII); `replay`; `replay_limit` | Settings of the mini interface |
| `debug.devtools`, `.timing`, `.turn_tokens` | boolean; boolean; boolean \| `verbose` | DevTools bar, time-to-first-draw, per-turn token diagnostics |
| `experimental.<flag>` | boolean. Flags read in source: `new-designs` (default on), `session-find`, `client-mcp` | Experiments |
| `animations` | boolean (on when unset) | Interface animations |
| `highlights` | boolean | Show release highlights once after an update |
| `mouse` | boolean (`true`) | Terminal mouse capture |
| `cursor.style`, `.blinking` | `block` \| `underline` \| `line` \| `default` (`block`); boolean (`true`) | Prompt cursor |

Many of these have a matching unbound toggle command reachable from the palette (for example `app.toggle.animations`,
`app.toggle.diffwrap`, `app.toggle.paste_summary`, `session.toggle.thinking`, `session.verbosity.cycle`,
`terminal.title.toggle`); the command writes the config file through `config.update` (`app.tsx:1258-1332`).

### 2.3 Slash commands — complete built-in list (TUI side)

**Source**: every occurrence of a `slash:` registration outside `mini/` at commit `4e517ca` (40 names). A slash
command is a keymap command with a `slash` field; the same command usually has a palette entry and a keybind id.
Server-defined ("custom") commands are fetched per location and appear in the same `/` list; they are not listed here
(the server built-ins `/init`, `/review`, `/goal`, `/automation` are in §2.8 and §2.10.3).

| Command | Aliases | Command id (default key) | What it does | Evidence |
|---|---|---|---|---|
| `/sessions` | `/resume`, `/continue` | `session.list` (`<leader>l`) | Session switcher dialog | `app.tsx:785-793` |
| `/new` | — | `session.new` (`<leader>n`) | Go to the home screen for a new session, keeping agent and model | `app.tsx:795-820` |
| `/clear` | — | `session.clear` | Same as `/new` but also closes the current tab | `app.tsx:822-847` |
| `/open` | `/projects`, `/project` | `open.menu` (`ctrl+o`) | Recent sessions and projects | `app.tsx:849-860` |
| `/models` | — | `model.list` (`<leader>m`) | Model picker | `app.tsx:924-932` |
| `/agents` | — | `agent.list` (`<leader>a`) | Agent picker | `app.tsx:970-977` |
| `/usage` | — | `usage.show` | Usage limits dialog | `app.tsx:979-986` |
| `/mcps` | — | `mcp.list` | MCP servers dialog | `app.tsx:988-995` |
| `/variants` | `/thinking`, `/effort` | `variant.list` (cycle: `ctrl+t`) | Model variant (reasoning effort) picker; toast "No variants available" when the model has none | `app.tsx:1014-1029` |
| `/speed` | `/fast` | `speed.list` | Model speed picker; only registered when the current model has speeds | `app.tsx:1031-1051` |
| `/connect` | `/login`, `/auth` | `provider.connect` | Connect an integration (provider), then the model picker | `app.tsx:1062-1074` |
| `/highlights` | — | `opencode.highlights` | Release highlights; only when the build ships highlights | `app.tsx:1075-1085` |
| `/settings` | — | `opencode.settings` | Settings dialog | `app.tsx:1087-1095` |
| `/status` | — | `opencode.status` (`<leader>s`) | Status dialog | `app.tsx:1097-1104` |
| `/update` | — | `opencode.update` | Update OpenCode; only when an updater is available | `app.tsx:1105-1115` |
| `/pair` | `/web` | `server.pair` | Pair a device (browser or app) | `app.tsx:1117-1124` |
| `/restart` | — | `service.restart` | Restart the managed service; only when the TUI manages one | `app.tsx:1125-1145` |
| `/reload` | — | `location.reload` | Reload configuration on the server | `app.tsx:1147-1161` |
| `/debug` | — | `opencode.debug` | Debug info dialog | `app.tsx:1163-1170` |
| `/themes` | — | `theme.switch` | Theme picker | `app.tsx:1172-1179` |
| `/help` | — | `help.show` | Help dialog | `app.tsx:1203-1210` |
| `/exit` | `/quit`, `/q` | `app.exit` (`ctrl+c`, `ctrl+d`, `<leader>q`) | Exit | `app.tsx:1221-1226` |
| `/rename [title]` | — | `session.rename` (`ctrl+r`) | No argument: dialog. With text: set title. Empty argument: regenerate title | `routes/session/index.tsx:1173-1187` |
| `/timeline` | — | `session.timeline` (`<leader>g`) | "Jump to message" dialog | `routes/session/index.tsx:1189-1196` |
| `/find` | — | `session.find` (`<leader>f`, `super+f`) | Find in session; needs `experimental.session-find` | `routes/session/index.tsx:1198-1210` |
| `/fork` | — | `session.fork` | Fork dialog (full session or before a message) | `routes/session/index.tsx:1212-1227` |
| `/compact` | — | `session.compact` (`<leader>c`) | Compact (summarise) the session with the current model and variant | `routes/session/index.tsx:1229-1251` |
| `/undo` | — | `session.undo` (`<leader>u`) | Revert the last user message and its file changes; prompt text returns to the composer | `routes/session/index.tsx:1253-1278` |
| `/redo` | — | `session.redo` (`<leader>r`) | Clear the staged revert; enabled only while one exists | `routes/session/index.tsx:1280-1295` |
| `/copy` | — | `messages.copy` (`<leader>y`) | Copy the last assistant message | `routes/session/index.tsx:1406-1447` |
| `/export` | — | `session.export` (`<leader>x`) | Export transcript: Markdown or JSON, options dialog, clipboard or file | `routes/session/index.tsx:1479-1521` |
| `/terminal` | — | `session.terminal` | New embedded terminal in the right pane | `component/session-frame.tsx:245-255` |
| `/cd <dir>` | — | `session.cd` | Change the session's working directory (moves the session) | `component/prompt/index.tsx:270-314` |
| `/editor` | — | `prompt.editor` (`<leader>e`) | Edit the prompt in `$VISUAL` / `$EDITOR` | `component/prompt/index.tsx:578-610` |
| `/skills` | — | `prompt.skills` | Skill picker; inserts a skill chip | `component/prompt/index.tsx:611-648` |
| `/worktrees` | — | `session.move` | Workspaces / git worktrees dialog | `component/prompt/index.tsx:649-658` |
| `/plugins` | — | `plugins.list` | Plugin manager | `feature-plugins/system/plugins.tsx:340` |
| `/stats` | — | (plugin route) | Usage statistics screen | `feature-plugins/system/stats.tsx:200` |
| `/btw <question>` | — | `session.aside` | One-shot side question answered from session context, not added to the conversation | `feature-plugins/prompt/btw.tsx:52-58` |
| `/diff` | — | `diff.open` | Diff viewer panel | `feature-plugins/system/diff-viewer.tsx:1319` |

Absent from the 2.4.3 TUI: `/share`, `/unshare` (the keybind table keeps the ids with the note "session sharing was
removed": `config/keybind.ts:126-128`) and `/details`. **Correction by observation:** `/init` and `/review` are present as
server-defined commands (§2.8), as are `/goal` and `/automation`. `/thinking` exists only as an alias of
`/variants`; hiding or showing reasoning is the unbound command `session.toggle.thinking`.

Commands without a slash name that matter for parity (palette or key only): `session.background` (`ctrl+b`, move
blocking tools to the background), `session.interrupt` (`escape`, twice), `session.queued_prompts` (`<leader>q`),
`prompt.queue` (`<leader>return`), `session.copy` (transcript), `session.copy.id`, `session.verbosity.cycle`,
`session.sidebar.toggle` (`<leader>b`), `terminal.toggle` (`<leader>t`), `session.pin.toggle` (`ctrl+f` in the session
list), `theme.switch_mode`, `theme.mode.lock`, `docs.open`, `app.console`, `app.debug`.

### 2.4 Keybindings and the leader key

**Source** `config/keybind.ts` (table below generated mechanically from that file; "Line" is the line number at the
commit). 251 command ids.

- **Leader**: `ctrl+x` (`keybinds.leader`), written `<leader>` in bindings. After the leader the TUI waits
  `leader.timeout` ms (default 2000) for the next key. While the leader is pending the prompt text and border are
  drawn muted (`component/prompt/index.tsx:194-195`). `escape` clears a pending sequence and `backspace` pops one key
  from it (Source (delegated) `context/keymap.tsx:66-150`).
- **Binding syntax**: comma-separated alternatives in one string (`"ctrl+c,ctrl+d,<leader>q"`); multi-key sequences
  (`gg`); a key object `{name, ctrl, shift, meta, super, hyper}`; a binding object with `event: press|release`,
  `preventDefault`, `fallthrough`; an array of any of these; `false` or `"none"` to unbind.
  Aliases `enter`, `esc`, `pgup`, `pgdown` are accepted.
- **Modes and layers**: bindings live in layers bound to a mode (`base`, `modal`, `menu`, `composer`, `autocomplete`,
  or `global`); the same key can therefore mean different things (`ctrl+d` is exit, delete-char, delete session,
  kill shell, interrupt subagent, half-page in the diff viewer). Command enablement, not key uniqueness, resolves
  collisions: `<leader>q` is both `app.exit` and `session.queued_prompts`.
- **Tabs versus quick slots**: `<leader>1`…`<leader>9` select session tabs when tabs are enabled and "quick switch"
  slots of pinned sessions when they are not (`app.tsx:1359-1369`).
- **Which-key**: eleven `which-key.*` ids are defined, but the delegated pass found no panel implementation in the
  repository (§2.7 group Q).
- **Dead bindings**: `session.child.next` / `session.child.previous` (`right` / `left`) have defaults but no command
  registered in `packages/tui/src` (§2.6 topic 6); `diff.toggle`, `diff.expand*`, `diff.collapse`,
  `diff.switch_focus`, `session.share`, `session.unshare` are kept only so old config files still parse.

#### Leader and application

| Command id (config key under `keybinds`) | Default | Description (upstream) | Line |
|---|---|---|---|
| `leader` | `ctrl+x` | Leader key for keybind combinations | 46 |
| `app.exit` | `ctrl+c`, `ctrl+d`, `<leader>q` | Exit the application | 48 |
| `app.clear` | `ctrl+l` | Clear the screen in mini | 49 |
| `app.debug` | *(unbound)* | Toggle debug panel | 50 |
| `app.console` | *(unbound)* | Toggle console | 51 |
| `app.scrap` | *(unbound)* | Open scrap screen | 52 |
| `app.toggle.animations` | *(unbound)* | Toggle animations | 53 |
| `app.toggle.file_context` | *(unbound)* | Toggle file context | 54 |
| `app.toggle.diffwrap` | *(unbound)* | Toggle diff wrapping | 55 |
| `app.toggle.paste_summary` | *(unbound)* | Toggle paste summary | 56 |
| `command.palette.show` | `ctrl+p` | List available commands | 57 |
| `help.show` | *(unbound)* | Open help dialog | 58 |
| `docs.open` | *(unbound)* | Open documentation | 59 |
| `opencode.settings` | *(unbound)* | Open settings | 60 |
| `server.pair` | *(unbound)* | Pair device | 61 |
| `service.restart` | *(unbound)* | Restart service | 62 |
| `location.reload` | *(unbound)* | Reload configuration | 63 |
| `theme.switch` | *(unbound)* | List available themes | 93 |
| `theme.switch_mode` | *(unbound)* | Switch between light and dark theme mode | 94 |
| `theme.mode.lock` | *(unbound)* | Lock or unlock theme mode | 95 |
| `opencode.status` | `<leader>s` | View status | 103 |
| `opencode.debug` | *(unbound)* | View debug info | 104 |
| `plugins.toggle` | `return` | Toggle plugin | 289 |
| `terminal.suspend` | `ctrl+z` | Suspend terminal | 295 |
| `terminal.title.toggle` | *(unbound)* | Toggle terminal title | 296 |
| `plugins.list` | *(unbound)* | Open plugin manager dialog | 297 |

#### Panes, sidebar and terminal

| Command id (config key under `keybinds`) | Default | Description (upstream) | Line |
|---|---|---|---|
| `session.sidebar.toggle` | `<leader>b` | Toggle sidebar | 96 |
| `pane.focus.left` | `<leader>left` | Focus session pane | 97 |
| `pane.focus.right` | `<leader>right` | Focus right pane | 98 |
| `terminal.select` | `<leader>down` | Select terminal | 99 |
| `terminal.toggle` | `<leader>t` | Toggle terminal pane | 100 |
| `terminal.close` | `<leader>up` | Close terminal pane | 101 |
| `session.toggle.scrollbar` | *(unbound)* | Toggle session scrollbar | 102 |

#### Sessions, tabs and navigation

| Command id (config key under `keybinds`) | Default | Description (upstream) | Line |
|---|---|---|---|
| `session.export` | `<leader>x` | Export session to editor | 106 |
| `session.copy` | *(unbound)* | Copy session transcript | 107 |
| `session.copy.id` | *(unbound)* | Copy session ID | 108 |
| `session.move` | *(unbound)* | Manage workspaces | 109 |
| `session.new` | `<leader>n` | Create a new session | 110 |
| `session.list` | `<leader>l` | List all sessions | 111 |
| `open.menu` | `ctrl+o` | Open recent sessions and projects | 112 |
| `session.tab.next` | `ctrl+tab`, `alt+down` | Switch to next open session tab | 113 |
| `session.tab.previous` | `ctrl+shift+tab`, `alt+up` | Switch to previous open session tab | 114 |
| `session.tab.history.back` | *(unbound)* | Go back in session tab history | 115 |
| `session.tab.history.forward` | `ctrl+i` | Go forward in session tab history | 116 |
| `session.tab.next_unread` | `alt+shift+down` | Switch to next unread session tab | 117 |
| `session.tab.previous_unread` | `alt+shift+up` | Switch to previous unread session tab | 118 |
| `session.tab.close` | `<leader>w` | Close current session tab | 119 |
| `session.tab.reopen` | `ctrl+shift+t` | Reopen last closed session tab | 120 |
| `session.timeline` | `<leader>g` | Show session timeline | 121 |
| `session.find` | `<leader>f`, `super+f` | Find in session | 122 |
| `session.fork` | *(unbound)* | Fork session from message | 123 |
| `session.rename` | `ctrl+r` | Rename session | 124 |
| `session.delete` | `ctrl+d` | Delete session | 125 |
| `session.share` | *(unbound)* | Deprecated: session sharing was removed | 127 |
| `session.unshare` | *(unbound)* | Deprecated: session sharing was removed | 128 |
| `session.interrupt` | `escape` | Interrupt current session | 129 |
| `session.background` | `ctrl+b` | Background blocking session tools | 130 |
| `session.compact` | `<leader>c` | Compact the session | 131 |
| `session.aside` | *(unbound)* | Ask a side question | 132 |
| `session.cd` | *(unbound)* | Change working directory | 133 |
| `session.queued_prompts` | `<leader>q` | Manage queued prompts | 134 |
| `queued_prompt.undo` | `ctrl+u` | Undo queued prompt | 135 |
| `queued_prompt.delete` | `ctrl+d` | Delete queued prompt | 136 |
| `session.toggle.exploration_grouping` | *(unbound)* | Toggle related tool call grouping | 137 |
| `session.verbosity.cycle` | *(unbound)* | Cycle transcript verbosity | 138 |
| `session.child.first` | `down` | Toggle subagent picker | 139 |
| `session.child.next` | `right` | Go to next child session | 140 |
| `session.child.previous` | `left` | Go to previous child session | 141 |
| `session.parent` | `up` | Go to parent session | 142 |
| `session.pin.toggle` | `ctrl+f` | Pin or unpin session in the session list | 143 |
| `session.quick_switch.1` | `<leader>1` | Switch to session in quick slot 1 | 144 |
| `session.quick_switch.2` | `<leader>2` | Switch to session in quick slot 2 | 145 |
| `session.quick_switch.3` | `<leader>3` | Switch to session in quick slot 3 | 146 |
| `session.quick_switch.4` | `<leader>4` | Switch to session in quick slot 4 | 147 |
| `session.quick_switch.5` | `<leader>5` | Switch to session in quick slot 5 | 148 |
| `session.quick_switch.6` | `<leader>6` | Switch to session in quick slot 6 | 149 |
| `session.quick_switch.7` | `<leader>7` | Switch to session in quick slot 7 | 150 |
| `session.quick_switch.8` | `<leader>8` | Switch to session in quick slot 8 | 151 |
| `session.quick_switch.9` | `<leader>9` | Switch to session in quick slot 9 | 152 |
| `session.tab.select.1` | `<leader>1`, `ctrl+1` | Switch to session tab 1 | 153 |
| `session.tab.select.2` | `<leader>2`, `ctrl+2` | Switch to session tab 2 | 154 |
| `session.tab.select.3` | `<leader>3`, `ctrl+3` | Switch to session tab 3 | 155 |
| `session.tab.select.4` | `<leader>4`, `ctrl+4` | Switch to session tab 4 | 156 |
| `session.tab.select.5` | `<leader>5`, `ctrl+5` | Switch to session tab 5 | 157 |
| `session.tab.select.6` | `<leader>6`, `ctrl+6` | Switch to session tab 6 | 158 |
| `session.tab.select.7` | `<leader>7`, `ctrl+7` | Switch to session tab 7 | 159 |
| `session.tab.select.8` | `<leader>8`, `ctrl+8` | Switch to session tab 8 | 160 |
| `session.tab.select.9` | `<leader>9`, `ctrl+9` | Switch to session tab 9 | 161 |
| `session.tab.select.10` | `<leader>0`, `ctrl+0` | Switch to session tab 10 | 162 |
| `stash.delete` | `ctrl+d` | Delete stash entry | 164 |
| `session.page.up` | `pageup`, `ctrl+alt+b`, `kppageup` | Scroll messages up by one page | 184 |
| `session.page.down` | `pagedown`, `ctrl+alt+f`, `kppagedown` | Scroll messages down by one page | 185 |
| `session.line.up` | `ctrl+alt+y` | Scroll messages up by one line | 186 |
| `session.line.down` | `ctrl+alt+e` | Scroll messages down by one line | 187 |
| `session.half.page.up` | `ctrl+alt+u` | Scroll messages up by half page | 188 |
| `session.half.page.down` | `ctrl+alt+d` | Scroll messages down by half page | 189 |
| `session.first` | `ctrl+g`, `home`, `alt+home`, `kphome` | Navigate to first message | 190 |
| `session.last` | `ctrl+alt+g`, `end`, `kpend` | Navigate to last message | 191 |
| `session.message.next` | *(unbound)* | Navigate to next message | 192 |
| `session.message.previous` | *(unbound)* | Navigate to previous message | 193 |
| `session.message.user.next` | *(unbound)* | Navigate to next user message | 194 |
| `session.message.user.previous` | *(unbound)* | Navigate to previous user message | 195 |
| `session.messages_last_user` | `alt+end` | Navigate to last user message | 196 |
| `messages.copy` | `<leader>y` | Copy message | 197 |
| `session.undo` | `<leader>u` | Undo message | 198 |
| `session.redo` | `<leader>r` | Redo message | 199 |
| `session.toggle.thinking` | *(unbound)* | Toggle thinking blocks visibility | 200 |

#### Models, agents, variants

| Command id (config key under `keybinds`) | Default | Description (upstream) | Line |
|---|---|---|---|
| `model.dialog.provider` | `ctrl+a` | Open provider list from model dialog | 165 |
| `model.dialog.favorite` | `ctrl+f` | Toggle model favorite status | 166 |
| `model.dialog.usage` | `ctrl+u` | Open usage limits from model dialog | 167 |
| `model.list` | `<leader>m` | List available models | 168 |
| `model.cycle_recent` | `f2` | Next recently used model | 169 |
| `model.cycle_recent_reverse` | `shift+f2` | Previous recently used model | 170 |
| `model.cycle_favorite` | *(unbound)* | Next favorite model | 171 |
| `model.cycle_favorite_reverse` | *(unbound)* | Previous favorite model | 172 |
| `mcp.list` | *(unbound)* | List MCP servers | 173 |
| `usage.show` | *(unbound)* | View usage limits | 174 |
| `provider.connect` | *(unbound)* | Connect integration | 175 |
| `agent.list` | `<leader>a` | List agents | 176 |
| `agent.cycle` | `shift+tab` | Next agent | 177 |
| `agent.cycle.reverse` | *(unbound)* | Previous agent | 178 |
| `variant.cycle` | `ctrl+t` | Cycle model variants | 179 |
| `variant.list` | *(unbound)* | List model variants | 180 |
| `speed.cycle` | *(unbound)* | Cycle model speeds | 181 |
| `speed.list` | *(unbound)* | List model speeds | 182 |

#### Prompt and text input

| Command id (config key under `keybinds`) | Default | Description (upstream) | Line |
|---|---|---|---|
| `prompt.editor` | `<leader>e` | Open external editor | 92 |
| `prompt.submit` | *(unbound)* | Submit prompt | 202 |
| `prompt.queue` | `<leader>return` | Queue prompt | 203 |
| `prompt.editor_context.clear` | *(unbound)* | Clear editor context | 204 |
| `prompt.images.view` | `<leader>i` | View image attachments | 205 |
| `prompt.skills` | *(unbound)* | Open skill selector | 206 |
| `prompt.stash` | *(unbound)* | Stash prompt | 207 |
| `prompt.stash.pop` | *(unbound)* | Pop stashed prompt | 208 |
| `prompt.stash.list` | *(unbound)* | List stashed prompts | 209 |
| `prompt.clear` | `ctrl+c` | Clear input field | 211 |
| `prompt.paste` | `ctrl+v` (default action not prevented) | Paste from clipboard | 212 |
| `input.submit` | `return` | Submit input | 213 |
| `input.newline` | `shift+return`, `ctrl+return`, `alt+return`, `ctrl+j` | Insert newline in input | 214 |
| `input.move.left` | `left`, `ctrl+b` | Move cursor left in input | 215 |
| `input.move.right` | `right`, `ctrl+f` | Move cursor right in input | 216 |
| `input.move.up` | `up` | Move cursor up in input | 217 |
| `input.move.down` | `down` | Move cursor down in input | 218 |
| `input.select.left` | `shift+left` | Select left in input | 219 |
| `input.select.right` | `shift+right` | Select right in input | 220 |
| `input.select.up` | `shift+up` | Select up in input | 221 |
| `input.select.down` | `shift+down` | Select down in input | 222 |
| `input.line.home` | `ctrl+a` | Move to start of line in input | 223 |
| `input.line.end` | `ctrl+e` | Move to end of line in input | 224 |
| `input.select.line.home` | `ctrl+shift+a` | Select to start of line in input | 225 |
| `input.select.line.end` | `ctrl+shift+e` | Select to end of line in input | 226 |
| `input.visual.line.home` | `alt+a` | Move to start of visual line in input | 227 |
| `input.visual.line.end` | `alt+e` | Move to end of visual line in input | 228 |
| `input.select.visual.line.home` | `alt+shift+a` | Select to start of visual line in input | 229 |
| `input.select.visual.line.end` | `alt+shift+e` | Select to end of visual line in input | 230 |
| `input.buffer.home` | *(unbound)* | Move to start of buffer in input | 231 |
| `input.buffer.end` | *(unbound)* | Move to end of buffer in input | 232 |
| `input.select.buffer.home` | `shift+home` | Select to start of buffer in input | 233 |
| `input.select.buffer.end` | `shift+end` | Select to end of buffer in input | 234 |
| `input.delete.line` | `ctrl+shift+d` | Delete line in input | 235 |
| `input.delete.to.line.end` | `ctrl+k` | Delete to end of line in input | 236 |
| `input.delete.to.line.start` | `ctrl+u` | Delete to start of line in input | 237 |
| `input.backspace` | `backspace`, `shift+backspace` | Backspace in input | 238 |
| `input.delete` | `ctrl+d`, `delete`, `shift+delete` | Delete character in input | 239 |
| `input.undo` | `ctrl+-`, `super+z` | Undo in input | 240 |
| `input.redo` | `ctrl+.`, `super+shift+z` | Redo in input | 241 |
| `input.word.forward` | `alt+f`, `alt+right`, `ctrl+right` | Move word forward in input | 242 |
| `input.word.backward` | `alt+b`, `alt+left`, `ctrl+left` | Move word backward in input | 243 |
| `input.select.word.forward` | `alt+shift+f`, `alt+shift+right` | Select word forward in input | 244 |
| `input.select.word.backward` | `alt+shift+b`, `alt+shift+left` | Select word backward in input | 245 |
| `input.delete.word.forward` | `alt+d`, `alt+delete`, `ctrl+delete` | Delete word forward in input | 246 |
| `input.delete.word.backward` | `ctrl+w`, `ctrl+backspace`, `alt+backspace` | Delete word backward in input | 247 |
| `input.select.all` | `super+a` | Select all in input | 248 |
| `prompt.history.previous` | `up` | Previous history item | 249 |
| `prompt.history.next` | `down` | Next history item | 250 |
| `prompt.autocomplete.prev` | `up`, `ctrl+p` | Move to previous autocomplete item | 283 |
| `prompt.autocomplete.next` | `down`, `ctrl+n` | Move to next autocomplete item | 284 |
| `prompt.autocomplete.hide` | `escape` | Hide autocomplete | 285 |
| `prompt.autocomplete.select` | `return` | Select autocomplete item | 286 |
| `prompt.autocomplete.complete` | `tab` | Complete autocomplete item | 287 |

#### Composer picker (subagents, shells, scripts, terminals)

| Command id (config key under `keybinds`) | Default | Description (upstream) | Line |
|---|---|---|---|
| `composer.subagent.up` | `up` | Previous subagent | 252 |
| `composer.subagent.down` | `down` | Next subagent | 253 |
| `composer.subagent.select` | `return` | Navigate to subagent | 254 |
| `composer.subagent.interrupt` | `ctrl+d` | Interrupt subagent | 255 |
| `composer.shell.up` | `up` | Previous shell | 256 |
| `composer.shell.down` | `down` | Next shell | 257 |
| `composer.shell.select` | `return` | View shell output | 258 |
| `composer.shell.kill` | `ctrl+d` | Kill shell command | 259 |
| `composer.script.up` | `up` | Previous script | 260 |
| `composer.script.down` | `down` | Next script | 261 |
| `composer.script.cancel` | `ctrl+d` | Cancel script | 262 |
| `composer.terminal.up` | `up`, `k` | Previous terminal | 263 |
| `composer.terminal.down` | `down`, `j` | Next terminal | 264 |
| `composer.terminal.select` | `return` | Select terminal | 265 |

#### Dialogs and permission prompt

| Command id (config key under `keybinds`) | Default | Description (upstream) | Line |
|---|---|---|---|
| `dialog.select.prev` | `up`, `ctrl+p` | Move to previous dialog item | 267 |
| `dialog.select.next` | `down`, `ctrl+n` | Move to next dialog item | 268 |
| `dialog.select.page_up` | `pageup` | Move up one page in dialog | 269 |
| `dialog.select.page_down` | `pagedown` | Move down one page in dialog | 270 |
| `dialog.select.home` | `home` | Move to first dialog item | 271 |
| `dialog.select.end` | `end` | Move to last dialog item | 272 |
| `dialog.select.submit` | `return` | Submit selected dialog item | 273 |
| `dialog.prompt.submit` | `return` | Submit dialog prompt | 274 |
| `dialog.integration.rename` | `ctrl+r` | Rename integration account | 275 |
| `dialog.integration.delete` | `ctrl+d` | Delete integration account | 276 |
| `dialog.integration.copy` | `tab` | Copy authorization link | 277 |
| `dialog.worktree.generate` | `tab` | Generate worktree name | 278 |
| `dialog.move_session.new` | `ctrl+a` | New worktree | 279 |
| `dialog.move_session.move` | `ctrl+m` | Move session to worktree | 280 |
| `dialog.move_session.delete` | `ctrl+d` | Delete worktree | 281 |
| `dialog.move_session.refresh` | `ctrl+r` | Refresh worktrees | 282 |
| `permission.prompt.fullscreen` | `ctrl+f` | Toggle permission prompt fullscreen | 288 |
| `dialog.mcp.toggle` | `space` | Toggle MCP server | 290 |
| `dialog.plugins.error` | `space` | View plugin error | 291 |
| `dialog.plugins.update` | `ctrl+u` | Update plugin from plugin dialog | 292 |
| `dialog.plugins.check` | `ctrl+r` | Check for plugin updates from plugin dialog | 293 |

#### Diff viewer

| Command id (config key under `keybinds`) | Default | Description (upstream) | Line |
|---|---|---|---|
| `diff.open` | *(unbound)* | Open diff viewer | 64 |
| `diff.close` | `escape`, `q` | Close diff viewer | 65 |
| `diff.down` | `j`, `down` | Move diff viewer down | 66 |
| `diff.up` | `k`, `up` | Move diff viewer up | 67 |
| `diff.page.down` | `pagedown`, `ctrl+f` | Page diff viewer down | 68 |
| `diff.page.up` | `pageup`, `ctrl+b` | Page diff viewer up | 69 |
| `diff.half_page.down` | `ctrl+d` | Scroll diff viewer down half a page | 70 |
| `diff.half_page.up` | `ctrl+u` | Scroll diff viewer up half a page | 71 |
| `diff.first` | `gg`, `home` | Go to the start of the diff | 72 |
| `diff.last` | `shift+g`, `end` | Go to the end of the diff | 73 |
| `diff.toggle` | *(unbound)* | Deprecated: file tree is mouse-controlled | 75 |
| `diff.expand` | *(unbound)* | Deprecated: file tree is mouse-controlled | 76 |
| `diff.expand_all` | *(unbound)* | Deprecated: file tree is mouse-controlled | 77 |
| `diff.collapse` | *(unbound)* | Deprecated: file tree is mouse-controlled | 78 |
| `diff.switch_focus` | *(unbound)* | Deprecated: keyboard navigation always controls the diff | 79 |
| `diff.next_hunk` | `]` | Jump to next diff hunk | 80 |
| `diff.previous_hunk` | `[` | Jump to previous diff hunk | 81 |
| `diff.next_file` | `n`, `alt+down` | Jump to next diff file | 82 |
| `diff.previous_file` | `p`, `alt+up` | Jump to previous diff file | 83 |
| `diff.toggle_file_tree` | `b` | Toggle diff viewer file tree | 84 |
| `diff.single_patch` | `s` | Toggle single patch view | 85 |
| `diff.switch_source` | `d` | Switch diff viewer source | 86 |
| `diff.toggle_view` | `v` | Toggle diff viewer split or unified view | 87 |
| `diff.toggle_fullscreen` | `f` | Toggle diff viewer full screen | 88 |
| `diff.mark_reviewed` | `m` | Toggle selected diff file reviewed | 89 |
| `diff.help` | `?`, `shift+?`, `shift+/` | Show more diff viewer shortcuts | 90 |

#### Which-key panel

| Command id (config key under `keybinds`) | Default | Description (upstream) | Line |
|---|---|---|---|
| `which-key.toggle` | `ctrl+alt+k` | Toggle which-key panel | 299 |
| `which-key.layout.toggle` | `ctrl+alt+shift+k` | Switch which-key layout | 300 |
| `which-key.pending.toggle` | `ctrl+alt+shift+p` | Toggle which-key pending preview | 301 |
| `which-key.group.previous` | `ctrl+alt+left`, `ctrl+alt+[` | Previous which-key group | 302 |
| `which-key.group.next` | `ctrl+alt+right`, `ctrl+alt+]` | Next which-key group | 303 |
| `which-key.scroll.up` | `ctrl+alt+up`, `ctrl+alt+p` | Scroll which-key up | 304 |
| `which-key.scroll.down` | `ctrl+alt+down`, `ctrl+alt+n` | Scroll which-key down | 305 |
| `which-key.page.up` | `ctrl+alt+pageup` | Page which-key up | 306 |
| `which-key.page.down` | `ctrl+alt+pagedown` | Page which-key down | 307 |
| `which-key.home` | `ctrl+alt+home` | Jump to first which-key binding | 308 |
| `which-key.end` | `ctrl+alt+end` | Jump to last which-key binding | 309 |

### 2.5 Input composer

**Source (delegated)** at commit `4e517ca`. Scope read in full: `component/prompt/*`, `prompt/*`, `feature-plugins/prompt/*`, `feature-plugins/home/footer.tsx`, `routes/home.tsx`, `context/editor.ts`, `editor.ts`, `editor-zed.ts`, `clipboard.ts`, `util/selection.ts` and the queued-prompt code in `routes/session/index.tsx`. Topic numbers below are referenced from other sections as "§2.5 topic N".

Base for all paths: `/root/.cache/craft-tui-research/opencode-src/packages/tui/src/`. `P` = `component/prompt/index.tsx`, `AC` = `component/prompt/autocomplete.tsx`, `S` = `routes/session/index.tsx`. Everything below was read in source; nothing was run.

#### 1. Multiline input, sizing, placeholder, cursor

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Textarea rows | `minHeight={1}`, `maxHeight = max(6, floor(termHeight/3))`; grows with content, then scrolls | — | P:1831-1832, P:1732 |
| Newline / submit | Newline `input.newline` (`shift+return,ctrl+return,alt+return,ctrl+j`); submit `input.submit` (`return`) fires textarea `onSubmit` | keys | config/keybind.ts:213-214, P:1848-1853 |
| Placeholder (normal) | `Ask anything… "<example>"`; example picked at random on mount and on sessionID change | — | P:1680, P:361, P:438-446 |
| Placeholder (shell) | `Run a command… "<example>"`; re-randomised on entering shell mode | — | P:1677, P:1026 |
| Example lists | Home only: normal `"Fix a TODO in the codebase"`, `"What is the tech stack of this project?"`, `"Fix broken tests"`; shell `"ls -la"`, `"git status"`, `"pwd"` | — | routes/home.tsx:19-22 |
| Session composer placeholder | None. Session route passes no `placeholders`, so `placeholderText` is `undefined` | — | S:1813-1826, P:1676-1679 |
| Placeholder truncation | Width `termW-5` if termW<44, else `min(75, termW-4)-5`; cut with `Locale.takeWidth` | — | P:1683-1684 |
| Cursor style | `cursorStyle={cursorStyle()}` = `{style, blinking}` from config; defaults `"block"`, `true`. Cursor colour `theme.text.base`; set to `background.raised.base` (invisible) when disabled | config `cursor.style`, `cursor.blinking` | P:1833, P:349-352, P:1915, config/index.tsx:323-325, 410-413 |
| Padding | Horizontal padding 1 if termW<44 else 2; home prompt `maxWidth={75}` | — | P:1749-1750, routes/home.tsx:104 |
| Muted state | Text and border go muted while leader key is active or `props.muted` | leader | P:194-195, P:1829-1830, P:1645 |
| Focus rules | Blurred and unfocusable when `visible===false`, disabled, or any dialog is open; refocuses itself otherwise | — | P:769-781 |
| Hidden during Find | Session prompt is hidden, not unmounted, so draft, cursor and undo history survive | — | S:1812-1814 |
| External append | Server event `tui.prompt.append` inserts `evt.data.text` and moves cursor to buffer end (only if directory matches) | server event | P:342-347 |

#### 2. Submit / steer / queue while busy

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Default delivery | `submit(delivery = "steer")`. Schema: steer "delivers before the agent's next model call, even mid-work"; queue "waits until the agent finishes its current work, then delivers one queued item at a time" | `return` | P:1155, packages/schema/src/session-inbox.ts:11-14 |
| Queue | `prompt.queue` calls `submit("queue")` | `<leader>return` | P:475-488, config/keybind.ts:203 |
| Queue refusals | Shell mode, exit word, or built-in argument slash: toast `"This prompt cannot be queued"`. Pending editor context: `"Editor context cannot be queued"`. Empty text: no-op | — | P:1183-1184, P:1198-1201, P:1217-1220 |
| Queue inside autocomplete | Only if the selected row is `queueable` (server command): completes it, then queues | `<leader>return` | P:483, AC:774-778, AC:500 |
| Send API | Normal prompt: `data.session.prompt({sessionID,text,files,agents,skills,delivery,gate,prepare})`, admitted optimistically and rolled back on rejection | — | P:1422-1436 |
| Double-submit guard | `submitting` flag blocks overlapping submits | — | P:1154-1170 |
| Snapshot and restore | Composer is cleared synchronously before the first await. On failure a toast shows and the snapshot is restored only if the composer is still empty | — | P:1238-1270 |
| Blank Enter in session | Commits composer agent + model (`session.switchAgent`, `session.switchModel`), then `onEmptySubmit` promotes the first queued prompt to steer | `return` on empty | P:1359-1367, S:1820-1824 |
| Pending steer row | Pending user message has `theme.border.base` left border instead of agent colour. Click opens dialog `"Pending steer"` with `"Move to queue"` / `"Delete"` | mouse | S:2554, S:2566, S:2582-2597 |
| Queued dock | Above composer: `"<N> queued · <first prompt, newlines→spaces>"`; click opens list | mouse | S:1749-1751, S:2667-2697 |
| Queued prompts dialog | Title `"Queued prompts"`, placeholder `"Search queued prompts"`, row footer `"i of N"`, footer hint `steer` / `enter`. Enter = steer now; delete; undo = cancel and put text back in composer | `session.queued_prompts` `<leader>q` (enabled only when queue non-empty); `queued_prompt.delete` `ctrl+d`; `queued_prompt.undo` `ctrl+u` | S:804-859, S:1543-1549, config/keybind.ts:134-136 |
| Undo refusal | If composer is in shell mode with text: toast `"Leave shell mode before undoing a queued prompt"` | — | S:838-841 |
| Inbox API | `session.inbox.update({sessionID,inboxID,delivery:"steer" or "queue"})`, `session.inbox.cancel({sessionID,inboxID})`; single-flight per inboxID; failure toast `"Failed to <steer/queue/delete/undo> pending prompt"` | — | S:776-803 |
| `/undo` on a pending prompt | Cancels the inbox item and restores it to the composer instead of reverting | `/undo` | S:1266-1267 |
| Restore target | `appendToSessionPrompt`: appends after existing text with `"\n\n"`, to the mounted composer or else to the stashed draft | — | component/prompt/draft-stash.ts:37-47, prompt/history.tsx:44-69 |
| New session | Client-minted ID, `data.session.create(...)`, immediate navigation; sends gate on the create request plus `session.environment`. On failure the draft is saved to home and the tab closes or navigates home; toast `"Creating a session failed"` / `"Failed to set up session"` | first submit on home | P:1278-1335, P:1442-1458 |
| Guards | No model selection: toast `"Connect an integration to send prompts"` (3000 ms) and `DialogIntegration` if not connected. Unavailable model: toast title `"Model unavailable"` | — | P:320-329, P:1223-1236 |
| Scroll on submit | Jumps to bottom unless `session.submit_scroll === "keep"` | config | S:1817-1819 |

#### 3. Shell mode

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Enter | Key `!` while mode is normal, autocomplete hidden, and `visualCursor.offset === 0` (cursor at start; text may follow) | `!` | P:1007-1032 |
| Exit | `escape` (priority 1); `ctrl+c` only when text is empty; `backspace` at offset 0; automatically after submit | keys | P:1034-1063, P:1375 |
| Indicators | Metadata row shows only `"Shell"`; border colour `theme.categorical[1][400]` (new designs) or `theme.text.action.primary.selected`; footer hint `esc exit shell mode` (`esc shell` if termW<44); editor trait `status: "SHELL"`; tab is not captured | — | P:1646-1651, component/prompt/metadata.tsx:30, feature-plugins/prompt/footer.tsx:125-132, prompt/traits.ts:16-28 |
| API | `client.api.session.shell({sessionID, command})`; creates a session first when on home | `return` | P:1369-1375 |
| Model check | Skipped for shell in an existing session (`usesModel`) | — | P:1228-1229 |
| Output | Transcript message of type `shell` rendered by `ShellDisplay`; errors `"Command cancelled"`, `"Command timed out"`, `"Command exited with code N"`. Separate `DialogShellOutput` pages output at 64 KiB | — | S:2515-2529, S:3196, component/dialog-shell-output.tsx:15 |
| Backgrounding | `session.background` ("Background blocking tools") calls `client.api.session.background({sessionID})`; enabled only while status is `running`, prompt focused, autocomplete hidden | `ctrl+b` | P:561-577, config/keybind.ts:130 |
| Live counts | Footer shows `"N script(s) · N subagent(s) · N shell(s)"` prefixed by the `session.child.first` shortcut (`down`); click opens that tab | mouse / `down` | feature-plugins/prompt/footer.tsx:24-31, 68-85, 161-163 |
| History | Entry stored with `mode: "shell"`; recalling it re-enters shell mode | up/down | P:1245, P:1092 |
| Stash | Stash keeps mode; restoring re-applies it | — | P:933-936, P:947 |

#### 4. Slash autocomplete

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Trigger | A `/` at text index 0, with no whitespace and no second `/` in the query. Evaluated on content change when cursor offset > 0 | type `/` | prompt/display.ts:33-41, AC:809-816 |
| Sources | (a) Keymap commands that have `slash`, one row per name and per alias; (b) server commands from `data.location.command.list(location)`, marked `queueable`. No separate skill or MCP-prompt source in the `/` list | — | AC:483-503 |
| Ordering, no query | All rows, sorted `localeCompare` on display, padded to longest + 2; description = `command.description ?? command.title` | — | AC:505-512, AC:557-559 |
| Ordering, with query | `fuzzysort` over name, description (commands only) and aliases; `threshold 0`, `limit 10`; score ×2 when display starts with `/<query>`; result sliced to 10 | — | AC:561-584 |
| Frecency | Multiplier `score * (1 + frecency)` applies only to options that have `path`. No skill/agent/reference/command option sets `path`, so it is inert here. Files are ranked by the server | — | AC:547-549, AC:578-579 |
| Built-in, no arguments | Selecting runs `command.run` immediately; the typed token is removed first | `return` / `tab` / click | AC:490, AC:624-630, AC:748-756 |
| Built-in with arguments | Selecting inserts `/<name> `. On submit `argumentSlash` matches name or alias, clears the prompt, calls `command.run(arguments)`; not added to history | — | AC:475-481, P:175-185, P:1206-1210 |
| Server/custom command | Selecting inserts `/<name> `. On submit, if the head name is in the server list: `client.api.session.command({sessionID,name,text,files,agents,skills,delivery})` after committing agent+model | — | P:1211-1214, P:1376-1393 |
| Argument completion | Only `session.cd` returns `"directory"`. No `/rename` completion in these files | `/cd <text>` | P:2051, prompt/directory-completion.ts:29-51 |
| `/cd` directory mode | `client.api.file.list({location, path})`, directories only, case-insensitive basename prefix match; dot-dirs hidden unless the query has text. Supports `~`, `~/x`, `..`, `../..`, absolute `/x`. An exact-value row is added when the query ends on a directory | — | prompt/directory-completion.ts:7-89, AC:344-369 |
| `/cd` recents | With empty query: up to 10 recent directories per project, description `"recent"`. `ctrl+d` twice removes one; confirm text `"Press ctrl+d to confirm"` | `ctrl+d` | P:2052-2074, prompt/directory-recents.ts:19-34, AC:637-647, AC:732-737 |
| Keys | prev `up,ctrl+p`; next `down,ctrl+n` (wraps); hide `escape`; select `return`; complete `tab` (expands a directory instead of selecting); `prompt.clear` (`ctrl+c`) dismisses and removes the command token | keys | AC:671-739, config/keybind.ts:283-287 |
| Popup | Absolute, above the prompt, width = prompt width, height `min(10, count, anchor.y)`, zIndex 100. Hover moves selection, mouse-up selects. Anchor position polled every 50 ms | mouse | AC:121-134, AC:828-833, AC:860-866, AC:942-944 |
| Auto-hide | When the cursor moves to or before the trigger, or whitespace appears between trigger and cursor | — | AC:796-806 |
| Empty states | `"No matching commands"`, `"Searching…"`, `"No matching directories"`, `"Could not search directories. Keep typing to try again."` | — | AC:838-849 |
| Keymap mode | Pushes keymap mode `"autocomplete"` while visible; traits capture `escape, navigate, submit, tab` | — | AC:115-119, prompt/traits.ts:17-22 |

#### 5. `@` mentions

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Trigger | Last `@` before the cursor, preceded by start or whitespace, with no whitespace after it | type `@` | prompt/display.ts:22-31, AC:818-823 |
| Files | `client.api.file.find({query, limit: 20, location})`; results kept in server order (comment: "fff already fuzzy ranked") | — | AC:370-397, AC:547-549 |
| Other sources | Skills (`data.location.skill.list`, label `skill`), references (`data.location.reference.list`, non-hidden, label `reference`, description = git repository or path), agents (non-hidden, `mode !== "primary"`, label `agent`). Order: fuzzied skills+references+agents first, then files; sliced to 10 when a query exists | — | AC:416-473, AC:550-584 |
| Fuzzy for non-files | `fuzzysort`, `threshold 0.5`, limit 10, description not matched | — | AC:561-570 |
| Line ranges | Syntax `path#N` or `path#N-M` (no `L`). Regex `^(\d+)(?:-(\d*))?$` after the last `#`; end kept only if > start. Chip text `@path#N-M`; URI `file://…?start=N&end=M`. Ignored for directories | type | prompt/parse.ts:1-11, AC:258-288 |
| Directories | `tab` rewrites to `@dir/` and keeps searching; `return` attaches the directory | `tab` / `return` | AC:649-669, AC:718-729 |
| Reference alias | When the query's first segment equals a reference name, only that alias row is shown and file search is skipped | — | AC:292-298, AC:337-338, AC:543-545 |
| Insertion | Replaces the trigger..cursor range with `@<text>` plus a space if the next char is not a space; creates a virtual extmark | — | AC:172-204 |
| Dedupe | Same file URI: existing part's mention is moved, not duplicated. Same skill cannot be added twice | — | AC:179, AC:209-218, AC:232 |
| Rendering | Virtual extmarks (atomic chips), type `"prompt-part"`. Styles: `extmark.file` = warning colour bold; `extmark.agent` = `categorical[0]` bold; `extmark.skill` = `categorical[1]` bold; `extmark.paste` = warning background, page-colour text, bold | — | P:335-338, P:1895-1897, packages/theme/src/tui/syntax.ts:13-22 |
| Chip sync | On every content change, parts are rebuilt from live extmarks; deleting a chip removes its part; undo restores chip plus part from extmark data | — | P:844-931 |
| Empty states | `"Searching…"`, `"Could not search files. Keep typing to try again."` (error colour), `"No matching files, agents, or references"` | — | AC:846-850 |
| Editor-pushed mention | IDE `at_mentioned` notification inserts an `@file#start-end` chip at the cursor; path made relative to the location directory when inside it | IDE | AC:300-324, AC:762-764 |
| Sent form | `files`, `agents`, `skills` arrays with `mention {start,end,text}` in cell offsets | — | P:1422-1429, prompt/mention.ts:85-104 |

#### 6. Paste and attachments

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Bracketed paste | `onPaste` decodes bytes, CRLF and CR → LF, `preventDefault()`, then handles insertion itself through a serial queue | terminal paste | P:1854-1877 |
| Stale-paste abort | Async paste is dropped if session, mode or text changed meanwhile, or the composer is disabled/destroyed | — | P:371-390 |
| Empty paste | 0-byte paste dispatches `prompt.paste` (clipboard read); comment cites Windows Terminal <1.25 image-only clipboard | — | P:1865-1870 |
| Clipboard paste | `prompt.paste`: reads the clipboard preferring `image/png` then `text/plain`. Image → attachment named `"clipboard"`; text → same path as a terminal paste | `ctrl+v` (`preventDefault: false`) | P:499-522, clipboard.ts:24-53, config/keybind.ts:212 |
| Clipboard errors | `"Clipboard read timed out"`, `"Clipboard read is not supported on this system"`, `"Clipboard content exceeded configured read or image conversion limits"` | — | clipboard.ts:29-36 |
| Text normalisation | ANSI stripped, `\r\n?` → `\n`, trimmed for the placeholder decision | — | P:1504-1505 |
| Large-paste placeholder | If `lineCount >= 3` or `length > 150`, and `prompt.paste !== "full"`: inserts chip `[Pasted ~N lines]` plus a space; real text kept in `prompt.pasted` | config `prompt.paste` = `"compact"` / `"full"` | P:1519-1532, config/index.tsx:145-147 |
| Re-paste expands | Pasting identical content right after its own placeholder expands the placeholder instead | paste twice | P:1521-1529 |
| Click expands | Left-click on a pasted placeholder replaces it with its text | mouse | P:1900-1913, P:1491-1501 |
| Expansion on send / copy / editor | Placeholders expand to real text on submit, when copying a selection from the textarea, and before the external editor opens | — | P:1186-1196, P:1881-1892, P:586 |
| File-path paste / drag-drop | Pasted text is tried as a file path: surrounding quotes stripped, `file://` URLs decoded, backslash escapes removed (non-win32); `http(s)://` ignored | paste / drop | component/prompt/local-attachment.ts:30-36, 93-117 |
| Multiple paths | Shell-style split (quotes, escapes, whitespace); `#` lines dropped when `file://` is present; max 32 paths; every path must resolve or the whole paste is treated as text | — | component/prompt/local-attachment.ts:5, 38-47, 119-170 |
| Accepted types | By extension: `.avif .gif .jpeg .jpg .pdf .png .svg .webp`; anything else is plain text | — | component/prompt/local-attachment.ts:73-82, 177-179 |
| Size limit | `MAX_LOCAL_ATTACHMENT_BYTES = 20 * 1024 * 1024`, shared budget across one multi-file paste | — | component/prompt/local-attachment.ts:6, 40-46, 84-91 |
| SVG | Read as text and inserted as a pasted-text chip `[SVG: <filename or "image">]` | — | P:1510-1513, component/prompt/local-attachment.ts:180-184 |
| Image / PDF chips | `data:` URI attachment with chip `[Image N]` or `[PDF N]`, N = highest existing + 1. An identical image reuses its existing label | — | prompt/attachment.ts:15-19, 77-97, P:1537-1573 |
| Local-server optimisation | When `terminalEnvironment.localServer === true`, a file with a local path is sent with `source: {type:"uri", uri:"file://…"}` | — | component/prompt/local-attachment.ts:63-71 |
| Inline preview | Shown only when `config.prompt.image_preview` is truthy and images exist: up to 3 thumbnails, height `clamp(4..8, floor(termH/4))`, width 2×height, `fit="cover"`, then a `+N more` box; fallback `"No preview"`. Click opens the viewer | config `prompt.image_preview`; mouse | P:425-436, P:1757-1824 |
| Image viewer | Dialog (xlarge, centred) titled `"Image i of N"`; `left`/`right` cycle with wrap; image height `max(3, termH-8)`; footer shows chip text or `"Image i"`, `"No preview"` on failure | `prompt.images.view` `<leader>i` (enabled only when images attached) | P:523-529, component/dialog-image-preview.tsx:13-85 |
| Restoring sent images | `media:<hash>` refs are read back into `data:` URIs; missing ones are dropped with toast `"An image in this message is no longer stored, so it can't be restored"` / `"N images in this message are no longer stored, so they can't be restored"` | undo / interrupt take-back | prompt/codec.ts:45-61, prompt/restore.ts:16-38 |

#### 7. History

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Storage | `<state>/prompt-history.jsonl`, one JSON `PromptInfo` per line (`text, files, agents, skills, pasted, mode`). `<state>` = `$XDG_STATE_HOME/<app>` or `~/.local/state/<app>` | — | prompt/history.tsx:104, app.tsx:348-353, packages/util/src/global-roots.ts:8-16 |
| Limit | `MAX_HISTORY_ENTRIES = 50`; file rewritten on load (self-heal) and on trim; otherwise appended | — | prompt/history.tsx:71, 105-112, 134-138 |
| Scope | Global: one provider, one file, not per session or project | — | prompt/history.tsx:100-142 |
| Dedupe | Skips append when JSON-identical to the last entry | — | prompt/history.tsx:88-91, 122 |
| What is recorded | Every non-empty submit (prompt, shell, server command). Not built-in argument slashes or exit words. Also a cleared draft (see §14) | — | P:1368, P:1202-1210, P:1575-1588 |
| Previous | If cursor offset ≠ 0: on the first visual row jump to offset 0, otherwise move the cursor up. Only at offset 0 does it recall; cursor lands at offset 0 | `up` | P:1065-1099 |
| Next | Mirror: jump to end, or move down; only at end-of-text does it advance; cursor lands at end | `down` | P:1101-1139 |
| Draft preservation | Leaving index 0 snapshots the current draft (with chips); returning to 0 restores it | — | prompt/history.tsx:155-168 |
| Edited-entry lock | If a recalled entry was edited (text differs) and input is non-empty, navigation is refused and the key falls through | — | prompt/history.tsx:158, P:1089, P:1129 |
| Disabled when | Autocomplete visible or prompt disabled | — | P:1069-1072 |
| `down` overload | `input.move.down` layer keeps `down` moving the cursor while not on the last visual row, because `down` also toggles the subagent picker | — | P:1141-1152 |

#### 8. Stash and draft persistence

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Stash push | Saves `{prompt incl. mode, timestamp}`, clears the composer, mode → normal; enabled only with text | `prompt.stash` (default `none`; palette "Stash prompt") | P:941-952, config/keybind.ts:207 |
| Stash pop | Restores and removes the newest entry | `prompt.stash.pop` (default `none`) | P:954-963 |
| Stash list | Dialog `"Stash"`, newest first: title = first line truncated to 50, description = relative time (`just now`, `Nm ago`, `Nh ago`, `Nd ago`, else datetime), footer `~N lines` when multi-line. Select restores and removes. Delete needs two presses: `"Press <key> again to confirm"` | `prompt.stash.list` (default `none`); `stash.delete` `ctrl+d` | component/dialog-stash.tsx:9-90, config/keybind.ts:164 |
| Stash file | `<state>/prompt-stash.jsonl`, `MAX_STASH_ENTRIES = 50` | — | prompt/stash.tsx:14, 40 |
| Draft per tab | In-memory `Map<sessionID or undefined, {prompt, cursor}>`. Saved on unmount if text exists; restored on mount with cursor; consumed on take. Not persisted to disk | session/tab switch | component/prompt/draft-stash.ts:5-20, P:746-767 |
| Typed during session creation | Text typed on home while create is in flight is re-stashed under the new session ID | — | P:1444-1453 |
| Create failure | Draft (current text or the submitted entry) saved under the home key | — | P:1320-1327 |

#### 9. External editor

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Lookup | `process.env.VISUAL`, falling back to `process.env.EDITOR`; neither set → error `"Set $VISUAL or $EDITOR to open an external editor"` | `prompt.editor` `<leader>e`, `/editor` | editor.ts:15-16, P:578-582, config/keybind.ts:92 |
| Temp file | `path.join(os.tmpdir(), `${Date.now()}.md`)`; removed in `finally` | — | editor.ts:17-18, 36 |
| Spawn | Editor string split on `" "`, file appended; stdio inherited; `shell: true` on win32; cwd = project directory (unless `/`), else default location, else cwd | — | editor.ts:22-27, P:591-594 |
| Terminal handover | `renderer.suspend()` before, `renderer.resume()` after | — | editor.ts:19, 37 |
| Exit handling | Non-zero exit → `"Editor exited with code N"` / `"signal S"`; toast title `"Failed to open editor"`. Empty file → no change | — | editor.ts:28-34, P:595-598 |
| Content normalisation | One trailing `\n` or `\r\n` is stripped only when the body is single-line | — | prompt/content.ts:10-22 |
| Pasted placeholders | Expanded to real text before editing; `pasted` reset to `[]` afterwards | — | P:586, P:603-606 |
| Attachments / mentions | Realigned by searching each chip's text in the edited content (longest text first, minimal-movement assignment). Chips whose text was deleted are dropped; attachments without mention text are kept | — | prompt/mention.ts:20-83, 139-169 |
| `/export` | `session.export` (`<leader>x`) is at S:1480+; inside the range you already read, not re-read here | — | S:1480-1483, config/keybind.ts:106 |

#### 10. Editor context / IDE integration

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Discovery 1: env port | `CLAUDE_CODE_SSE_PORT`, falling back to `OPENCODE_EDITOR_SSE_PORT` → `ws://127.0.0.1:<port>` | env | context/editor.ts:117-120, 361-371 |
| Discovery 2: lock files | `~/.claude/ide/<port>.lock` JSON with `transport` (absent or `"ws"`), `workspaceFolders[]`, `authToken`. Picks the longest workspace folder containing the session directory, tie → newest mtime. Auth header `x-claude-code-ide-authorization` | — | editor.ts:41-81, context/editor.ts:390-398 |
| Discovery 3: Zed | Only when `ZED_TERM === "true"` or `TERM_PROGRAM` is `zed`, and no websocket found. Polls Zed's sqlite every 1000 ms. DB path: `OPENCODE_ZED_DB`, `~/Library/Application Support/Zed/db/0-stable/db.sqlite`, `~/.local/share/zed/db/0-stable/db.sqlite` | — | context/editor.ts:121, 177-210, 284-288, editor-zed.ts:187-195 |
| Zed query | Read-only: active item in active pane (`items`/`panes`/`workspaces`/`editors`), workspace scored by containing cwd; `editor_selections` byte offsets converted to 1-based line/character; text from `editors.contents` or the file | — | editor-zed.ts:41-87, 89-131, 219-264 |
| Protocol | JSON-RPC 2.0 over WebSocket. Sends `initialize` (`protocolVersion "2025-11-25"`, `clientInfo {name:"opencode", version:"0.0.0"}`), then `notifications/initialized`. Handles `selection_changed` and `at_mentioned` | — | context/editor.ts:9, 217-262 |
| Reconnect | Backoff `min(1000 * 2^(attempt-1), 10_000)` ms. Opening a session calls `editor.reconnect(session directory)`, which clears the selection unless preserved from a just-created session | — | context/editor.ts:276-309, S:368, P:1443 |
| Footer label | Basename (or `dir/index.ext` for `index.*`) + `#L` or `#L1-L2` + ` +N` for extra ranges; middle-truncated to `max(12, min(48, floor(termW/3)))`. Colour `theme.hue.accent[500]` while pending, muted once sent | — | P:149-160, P:235-257, P:2032-2045 |
| How it is sent | A pending selection is sent before the prompt as `client.api.session.synthetic({sessionID, text, resume: false})`, then marked sent. Not re-sent until the selection changes | on submit | P:1215-1216, P:1405-1417, P:1437, context/editor.ts:147-151 |
| Text, file only | `<system-update>Note: The user opened the file "<path>". This may or may not be relevant to the current task.</system-update>\n` | — | P:164-165 |
| Text, selection | `<system-update>Note: The user selected [Selection i: ]#L[-L] from "<path>". ```<text>```\n\n … This may or may not be relevant to the current task.</system-update>\n` | — | P:167-172 |
| Clear | `prompt.editor_context.clear` (palette "Remove editor context", default bind `none`, enabled only with context): records a dismissed key and clears the selection. Home mount also clears | palette | P:331-334, P:489-498, routes/home.tsx:50-52 |
| Disable | Config `prompt.editor: false` (default on) | config | P:227, config/index.tsx:142-144 |

#### 11. Prompt footer / metadata

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Metadata row (inside box) | `<Agent> [auto] · <model> <provider> · <variant> · <speed>  <limit>`. Agent is titlecased agent id in agent colour; `auto` when `local.permission.mode === "autoaccept"`; variant bold in warning colour | — | component/prompt/metadata.tsx:44-130, P:1613-1618, P:1922 |
| Narrow fallbacks | termW<44 drops agent and provider. Otherwise tries: full → without `auto` → provider's last ` / ` segment → no provider → truncated model (min width 9) | — | component/prompt/metadata.tsx:147-181 |
| Limit label | Only for models served by OpenCode Console when running low: `"$X left"` or `"Limit reached"` (error colour when danger) | — | component/usage.tsx:62-68, P:1632-1643 |
| Colour by agent | Left border and agent label use `local.agent.color(agent.id)`, tinted in by a fade-in; `theme.border.base` when muted | — | P:1644-1650, P:1666 |
| First-reveal fade | Agent, model, variant fade in once per `local` instance when animations are on | — | P:103, P:1652-1665 |
| Status slot: running | Spinner (`blocks` style, interval 40 ms, agent colour) or static `[⋯]` when animations are off, then `esc interrupt` / `esc again to interrupt` | — | P:1976-1992, P:1713-1731 |
| Status slot: workspace | `"Creating worktree"`, `"Creating session"`, `"Submitting prompt"` with 1–3 cycling dots (1 s); `(new worktree)` | — | component/prompt/move.tsx:32, 53, 147, 160-167, P:1993-2009 |
| Status slot: location | `<~-abbreviated dir>[:<branch>]`; hidden while the session is not idle. Hover highlights; click opens menu `"Working directory"`: `Copy path`, `Open folder` ("in system file manager"), `Workspaces` | mouse | P:1686-1711, P:2010-2028, ui/working-directory-actions.tsx:16-56 |
| Right side: session data | Context usage `"<tokens> (<pct>%)"` and cost as `Intl` USD currency, joined by ` · `; shown when they fit | — | feature-plugins/prompt/footer.tsx:11-14, 32-46, 149-159, util/session.ts:46-66 |
| Right side: hints | With no session data: `<agent.cycle key> agents` and `<command.palette.show key> commands`. Dimmed while the session does not own input | — | feature-plugins/prompt/footer.tsx:102-123 |
| Hide on arm | `showDetails = interrupt === 0 or termW >= 80`: usage and hints hide while esc is armed on narrow terminals | — | P:1667-1671 |
| Plugin slots | `prompt.footer`, `prompt.footer.status`, `prompt.footer.file`; `/btw` spinner appends to `prompt.footer.status` | — | P:1964-2046, feature-plugins/prompt/btw.tsx:29-41 |

#### 12. `/btw` and goal

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| `/btw` command | id `session.aside`, title "Ask a side question", description "One-shot answer from the session's context without adding to the conversation" | `/btw <question>`, palette | feature-plugins/prompt/btw.tsx:52-58 |
| Preconditions | Not on a session route → toast `"Open a session first"`. No argument → prompt dialog titled `/btw`, placeholder `"Ask anything"` | — | feature-plugins/prompt/btw.tsx:60-67 |
| API | `client.session.generate({sessionID, prompt: instructions + "\n\n" + question})`. Instructions tell the model to answer concisely in markdown and call no tools (generate runs no tool loop) | — | feature-plugins/prompt/btw.tsx:16-22, 69-70 |
| Pending UI | Counter-driven spinner labelled `/btw` in the footer status slot | — | feature-plugins/prompt/btw.tsx:27-40, 68, 78 |
| Answer dialog | Large, centred; header `/btw` + question on one line; markdown body; max height `max(8, floor(termH*0.6))`. `c` copies (`copy response` → `✓ copied`); scroll `up/k`, `down/j`, `pageup`, `pagedown`, `home`, `end` | keys | feature-plugins/prompt/btw.tsx:89-190 |
| Goal state source | Goal plugin RPC `Goal.Definition`: `rpc.get({sessionID})`, event `changed`, refetch on `server.connected`. A server without the plugin errors silently → no goal shown | — | feature-plugins/prompt/goal.tsx:16-52 |
| `/goal` itself | Not defined in the TUI; it is a server command. The dialog drives it via `client.session.command({sessionID, name: "goal", text: "pause"/"resume"/"clear"})` | `/goal <objective>` | feature-plugins/prompt/goal.tsx:130-139 |
| Footer indicator | `◎ goal` (muted), `◎ goal paused` (warning), `◎ goal met` (success); hover highlights; click opens dialog | mouse | feature-plugins/prompt/goal.tsx:54-95 |
| Goal dialog | Title `"Goal"`: objective, `◎ Active/Paused/Met`, optional reason. Keys `p` pause (active), `r` resume (paused), `x` clear; scroll `up/k`, `down/j`, page, `home`, `end`. Failure toast `"Failed to update the goal"`. No-goal toast `"No goal is set. Start one with /goal <objective>."` | keys | feature-plugins/prompt/goal.tsx:98-211 |
| Timeline | Goal continuations are hidden from the timeline; notices with source `goal` use icon `◎` | — | feature-plugins/prompt/goal.tsx:66-69, S:2312 |

#### 13. `/cd`, `/worktrees`, `/skills`, `/editor`

| Command | Behaviour | Evidence |
|---|---|---|
| `/cd <dir>` (`session.cd`, "Change working directory") | Empty → toast `"Directory is required"`. Expands `~` and `~/`, resolves against the session or current directory. No session: `client.api.location.get({location:{directory}})`, sets the location for the next session, shows the pending directory in the footer. With session: `client.api.session.move({sessionID, directory: input})` — passes the raw input, not the resolved path. Failure toast `"Failed to change directory"`. Touches the per-project recents | P:270-314 |
| `/worktrees` (`session.move`, "Manage workspaces", default bind `none`) | Opens `DialogWorkspaces`. On home, choosing "new" defers creation to the first submit (footer `(new worktree)`), then `client.api.worktree.create({projectID, name})`. Choosing an existing directory navigates to home with that location. Failures: `"Unable to determine current project"`, `"Creating workspace failed"` | P:649-658, component/prompt/move.tsx:30-113, 137-144 |
| `/skills` (`prompt.skills`, default bind `none`) | Dialog `"Skills"` (large) listing name + description. Select inserts `@<skill id> ` as a skill chip at the cursor; duplicates ignored. States: `"Loading skills…"`, `"No skills available"`, `"No skills found"`, `"Could not load skills"` + `"Close and reopen Skills to try again."` | P:611-648, component/dialog-skill.tsx:15-93 |
| `/editor` (`prompt.editor`, `<leader>e`) | See §9 | P:578-610 |

#### 14. Interrupt, Ctrl+C, exit

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Esc (first) | `session.interrupt`, enabled only while status is `running`. No-op if autocomplete is visible or prompt unfocused. In shell mode it exits shell mode instead. Otherwise increments a counter and hint becomes `esc again to interrupt` (warning colour; flash tween 0.22 s from level 0.75) | `escape` | P:530-560, P:110-147 |
| Arm window | `setTimeout(..., 5000)` resets the counter to 0. Timers are not cancelled, so an earlier timer can disarm a later press | — | P:548-550 |
| Esc (second) | Counter ≥ 2 → `client.api.session.interrupt({sessionID, resume: true})` | `escape` ×2 within 5 s | P:552-557, P:398 |
| Take-back on early interrupt | If the composer is empty, nothing is pending, and the model produced no text or tool call: waits (`experimental.session.wait`), restores the last user prompt to the composer, then `session.revert.stage({files:false})` + `session.revert.commit` so the message disappears | — | P:393-423 |
| Ctrl+C with text | `prompt.clear`, bound only when text is non-empty. A draft is saved to history first if trimmed text ≥ 20 chars (`DRAFT_RETENTION_MIN_CHARS`) or it has pasted parts, files or agents | `ctrl+c` | P:999-1005, P:102, P:1575-1588 |
| Ctrl+C empty | `app.exit` is bound only when the prompt is unfocused or empty → exits. Other default exit keys: `ctrl+d`, `<leader>q` | `ctrl+c` | app.tsx:1372-1378, config/keybind.ts:48 |
| Ctrl+C in shell mode, empty | Exits shell mode (priority-1 layer) | `ctrl+c` | P:1041-1047 |
| Ctrl+C with selection | Copies the selection (or just clears it under copy-on-select outside an editor) before any binding; toast `"Copied to clipboard"` | `ctrl+c` | util/selection.ts:65-87, app.tsx:605-615 |
| Exit words | Trimmed text exactly `exit`, `quit` or `:q` → `exit()`; cannot be queued | `return` | P:1185, P:1202-1205 |
| `/exit` | Aliases `quit`, `q` | slash | app.tsx:1221-1224 |

#### 15. Home screen

| Element | Behaviour | Evidence |
|---|---|---|
| Logo | Hidden if termH<12; `go` mark if termW<22; stacked if termW<44; else side by side (left muted, right bold) | component/logo.tsx:54-76 |
| Update line | Under the logo, logo width, clickable: `/update to install v<ver>`, `/exit restart to use v<ver>`, or `remote server update available` (click dismisses) | routes/home.tsx:128-178 |
| Prompt | `maxWidth 75`; disabled while a global form (MCP elicitation) is open, with the form overlaid at the bottom | routes/home.tsx:104-123 |
| Tips | None. No tip strings exist in `packages/tui/src` (count 0). The only rotating text is the placeholder examples in §1 | grep; routes/home.tsx:19-22 |
| Footer visibility | Shown only if termH ≥ 14 and termW ≥ 44; vertical padding 0 if termH<16 | feature-plugins/home/footer.tsx:82-87 |
| MCP indicator | `⊙ N MCP` (dot green when N>0 connected, else muted) or `⊙ N MCP failed` (red); `/mcps` hint at termW ≥ 64; click dispatches `mcp.list`. Hidden when no servers | feature-plugins/home/footer.tsx:15-50 |
| Plugin failures | `⊙ N plugin(s) failed` (red); `/plugins` hint at termW ≥ 80; click dispatches `plugins.list` | feature-plugins/home/footer.tsx:52-75 |
| Version | `context.app.version`, right-aligned, at termW ≥ 64 | feature-plugins/home/footer.tsx:96-101 |
| LSP indicator | None in the home footer | feature-plugins/home/footer.tsx:77-105 |
| Slots | `home.footer`, `home.footer.status` | feature-plugins/home/footer.tsx:95, 114 |
| `--prompt` | Fills the composer, then auto-submits once model, catalog and agent are ready | routes/home.tsx:54-82, context/args.tsx:20-27 |
| Route prompt | `route.prompt` seeds the composer (home and session) | routes/home.tsx:64-69, S:404-410 |
| What's-new dialog | `DialogHighlights` may open on home when the prompt is empty and no start args are given | app.tsx:755-770 |

#### 16. Accessibility-relevant behaviour

| Feature | Behaviour | Evidence |
|---|---|---|
| IME | Submit is double-deferred (`setTimeout` ×2), then `plainText` is re-read and synced, so the last composed character (comment: Korean hangul) is not lost | P:1173-1179, P:1848-1853 |
| Wide chars | All offsets are editor cells via `measureEditText(text, {widthMethod: renderer.widthMethod})`; grapheme boundaries via `Intl.Segmenter`; string-index mentions from the web composer are converted to cells | P:218, prompt/display.ts:3-20, prompt/mention.ts:85-104 |
| Non-Latin layouts | Ctrl+C copy also matches Kitty `baseCode` 99/67 | util/selection.ts:77-78 |
| Animations off | Config `animations: false`: spinner becomes static `[⋯]`, no metadata fade, no interrupt flash | P:224, P:1979, P:1653 |
| Narrow terminals | Breakpoints 44 (padding, agent/provider, hints, home footer), 64, 80 | P:1749, component/prompt/metadata.tsx:158-159, feature-plugins/home/footer.tsx:7-13 |
| Screen-reader / reduced-motion mode | Not found in `packages/tui/src` | grep |

#### 17. Surprises

| Item | Evidence |
|---|---|
| A fully typed no-argument built-in such as `/models`, submitted with autocomplete closed, is not dispatched: `argumentSlash` matches only commands with `slash.arguments`, so it goes to the model as plain text unless it is also a server command | P:175-185, P:1197-1214 |
| Frecency is written on every file mention but has no effect on ranking in this version | AC:255, AC:578 |
| `<leader>q` is the default for both `app.exit` and `session.queued_prompts`; they are separated only by enablement | config/keybind.ts:48, 134 |
| When terminal suspend is unsupported, `ctrl+z` is added to `input.undo` | config/index.tsx:299-307 |
| Normal mode always captures `tab` (agent cycle); shell mode captures nothing | prompt/traits.ts:16-28 |
| Blank Enter has a side effect: commits agent/model and promotes a queued prompt | P:1359-1367 |
| A pending `/undo`, an early interrupt, and queued-prompt undo all funnel text back into the composer, appended after existing text | component/prompt/draft-stash.ts:37-47 |
| A second, separate composer implementation exists under `mini/` (`mini/footer.prompt.tsx`, extmark type `"run-direct-prompt-part"`); not covered here | mini/footer.prompt.tsx:810 |
| `routes/session/dialog-execute.tsx` is not composer-related: it is the detail dialog for the `execute` tool (code + output; `c` copy code, `o` copy output; status `Receiving code…` / `Running` / `Completed · <dur>` / `Failed · <dur>`) | routes/session/dialog-execute.tsx:26-98 |

#### Persisted state touched by these files

| Name | Location | Contents |
|---|---|---|
| `prompt-history.jsonl` | `<state>/` | JSONL `PromptInfo`, max 50, global (prompt/history.tsx:71, 104) |
| `prompt-stash.jsonl` | `<state>/` | JSONL `{prompt, timestamp}`, max 50 (prompt/stash.tsx:14, 40) |
| `frecency.jsonl` | `<state>/` | JSONL `{path (absolute), frequency, lastOpen}`, max 1000; score `frequency / (1 + ageDays)` (prompt/frecency.tsx:10, 33-36, 42) |
| storage key `directory-recents` | `<state>/<channel>/tui/directory-recents.json` | `{projects: {<projectID>: [{directory, usedAt}]}}`, max 10 per project; file-locked, atomic write, watched for reload (prompt/directory-recents.ts:13-27, context/storage.tsx:49-60) |
| Draft stash | memory only | `Map<sessionID or undefined, {prompt, cursor}>` (component/prompt/draft-stash.ts:10) |
| Editor temp file | `os.tmpdir()/<Date.now()>.md` | Deleted after use (editor.ts:17, 36) |
| Read-only external | `~/.claude/ide/*.lock`, Zed `db.sqlite`, env `CLAUDE_CODE_SSE_PORT`, `OPENCODE_EDITOR_SSE_PORT`, `OPENCODE_ZED_DB`, `ZED_TERM`, `TERM_PROGRAM`, `VISUAL`, `EDITOR` | Never written |

No `kv` or `local` writes occur in the scoped files; `local` is read only (agent, model, variant, speed, `permission.mode`).

#### Not found / uncertain

- Clipboard platform tools (osascript, wl-paste, xclip, PowerShell): not in this repo. `clipboard.ts` delegates to `@opentui/core` `createHostClipboard()` (0.9.9), and `node_modules` is absent from the clone.
- Home-screen tips: none exist in `packages/tui/src` at this tag.
- `/rename` argument completion: not in the scoped files; only `session.cd` has argument autocomplete.
- MCP prompts, MCP resources, or symbols as autocomplete sources: not present. Whether the server command list includes MCP prompts or skills is server-side and was not checked.
- `/goal <objective>` definition: server-side; only the dialog's `session.command` calls are visible.
- `/export` open-in-editor path: not re-read (S:1480+ is in the range you already covered).
- `DialogWorkspaces` internals, including `dialog.move_session.move` (`ctrl+m`): not read; only its use from `move.tsx`.
- `ShellDisplay` rendering detail (S:3196) and the textarea's built-in editing keys (inside `@opentui/core`): not read.
- Line numbering base for websocket `selection_changed` ranges: taken as given by the IDE; only the Zed path is visibly 1-based.
- `<app>` directory name under the XDG state root: `roots(app)` argument not traced.
- Default of `prompt.image_preview`: no default is set in `resolve`; the code tests truthiness, so unset behaves as off.

### 2.6 Session view: transcript, tools, permissions, forms, sidebar, diff viewer, child sessions

**Source (delegated)** at commit `4e517ca`. Scope read in full: `routes/session/*`, `component/session-frame.tsx`, `component/terminal-pane.tsx`, `feature-plugins/sidebar/*`, `feature-plugins/system/diff-viewer*`, `component/patch-diff.tsx`, `util/{permission,form,diff,collapse-tool-output,tool-display,filetype,todo,session,scroll}.ts` and related dialogs. Referenced from other sections as "§2.6 topic N".

All listed files read in full by me (subagent limit blocked delegation). Paths relative to `packages/tui/src`. Aliases: `S` = routes/session/index.tsx, `MP` = routes/session/message-parts.tsx, `GV` = routes/session/group-view.tsx, `SF` = component/session-frame.tsx, `PM` = routes/session/permission.tsx, `FM` = routes/session/form.tsx, `DV` = feature-plugins/system/diff-viewer.tsx. Key defaults cited from config/keybind.ts only where a file uses the id.

#### 1. Layout

| Feature | Behaviour | Invoked | Evidence |
|---|---|---|---|
| Frame | Row: session pane (flexGrow) + one right pane: `panel`, `sidebar` or `terminal`. Priority: panel > explicitly opened sidebar > terminal > auto sidebar | n/a | SF:112-117, 262-398 |
| Session pane stack | transcript scrollbox, then 1-row status line (right-aligned), then bottom stack: queued dock, slot `session.composer.top`, Composer, then one of permission / form / location-missing / find+prompt | n/a | S:1666-1829 |
| Padding | paddingBottom 1; left/right 1 when terminal width < 44, else 2. Content width = pane width − 4 | n/a | S:270, 1670-1672 |
| Row spacing | Every transcript row `marginTop=1` | n/a | S:1850 |
| Sidebar width | `SESSION_SIDEBAR_WIDTH = 42` | n/a | ui/layout.ts:1 |
| Sidebar auto-show | `wide` = terminal width − vertical tabs width > 120. Shown when `session.sidebar` (default `"auto"`) is auto and wide. Never in child sessions | config `session.sidebar` | SF:106-111 |
| Sidebar toggle | Writes `session.sidebar` = `"hide"` / `"auto"`; opening closes panel and deselects terminal. Title "Hide sidebar" / "Show sidebar" | `session.sidebar.toggle` `<leader>b` | SF:118-130, 186-195 |
| Sidebar overlay (narrow) | Not wide: absolute full-area overlay, right-aligned, backdrop `RGBA(0,0,0,70)` | same toggle | SF:385-397 |
| Close overlay | Layer priority 10, enabled when sidebar visible, width ≤ 120, no permission/form; title "Close sidebar" | `escape`, `ctrl+c` | S:265-269 |
| Panel presentations | `"panel"` (docked) or `"fullscreen"`. Forced fullscreen when width < `SESSION_PANEL_SPLIT_MIN_WIDTH` = 64 + 44 = 108. `toggleFullscreen` no-op when it cannot split. One panel at a time | plugin `ui.panel.open(name, {presentation})` | context/panel.tsx:11-43; ui/layout.ts:5-9; plugin/api.tsx:253 |
| Fullscreen panel | Session pane `visible=false`; right pane width = available width | n/a | SF:92, 279-281, 330 |
| Panel vs terminal vs sidebar | Opening panel closes sidebar and deselects terminal; selecting terminal closes panel | n/a | SF:93-105 |
| Pane width | Default floor(total/2); stored in storage `"layout"` (`paneWidth`, legacy `terminalWidth`). Clamp: `max(min(24, half), min(width, max(half, total − 44)))` | n/a | SF:41-56; ui/layout.ts:22-26 |
| Drag resize | Handle 2 cols wide at `available − size − 1`, 1 col highlights on hover/drag (`background.raised.high`). Shown when not fullscreen, pane is terminal/panel, available ≥ 3. Width from mouse = `termWidth − x − 1`. Drag continues outside handle | left drag | SF:268-270, 382-384; ui/pane-resize.ts:49-74; ui/pane-resize-handle.tsx |
| Reset width | Two clicks on handle < 300 ms apart: reset to default | double-click | ui/pane-resize.ts:51-59 |
| Pane focus | `activePane` session / right. Titles "Focus session pane" / "Focus right pane". Enabled when terminal or panel shown and no dialog | `pane.focus.left` `<leader>left`, `pane.focus.right` `<leader>right` | SF:131-180 |
| Focus guard overlay | Right pane focused: transparent overlay over session pane. Click focuses session; wheel forwarded to transcript | mouse | SF:300-323 |
| Prompt muted | `promptMuted` when session pane not active; composer picker force-closed | n/a | SF:291; S:245-247 |
| Scrollbar | Off by default; track 1 col with paddingLeft 1 | config `session.scrollbar`; `session.toggle.scrollbar` (unbound) | S:253, 1683-1693, 1314-1327 |
| Scroll speed | `scroll.acceleration` true: `MacOSScrollAccel`; else `scroll.speed`; default 3 | config `scroll.*` | util/scroll.ts:20-28 |
| Scroll commands | "Page up/down" = ±`scroll.height/2`; "Half page" = ±`height/4`; line = ±1 | `session.page.*`, `session.half.page.*`, `session.line.*` | S:1046-1089 |
| Tabs constants | `SESSION_TABS_COMPACT_WIDTH=5`, `SESSION_TABS_COMPACT_BREAKPOINT=12`, `SESSION_SIDEBAR_MAX_WIDTH=72` (tabs UI not in scope) | n/a | ui/layout.ts:2-4 |

#### 2. Message rendering

| Feature | Behaviour | Invoked | Evidence |
|---|---|---|---|
| User block | Left border only (SplitBorder chars), colour = session agent colour (default agent `"build"`), or `border.base` while pending. Background raised, padding 1/1/2/2, hover darkens | n/a | S:2553, 2564-2607 |
| User text | Plain text, not markdown. `http(s)://` URLs underlined in `markdown.link` colour as `<a href>` | n/a | S:2609-2612; find-view.tsx:318-372; ui/link.tsx:48-55 |
| Skill chips | `" skill "` (accent bg, bold) + `" {name} "` | n/a | S:2613-2634 |
| Attachment chips | `" file "` or `" dir "` (mime `application/x-directory`) + name, else URI, else `"attachment"` | n/a | S:2635-2659 |
| Image thumbnails | Only when `session.image_preview`. Max 3; height = clamp(floor(termH/4), 4..8); width = 2 × height; `"+N more"`; fallback `"No preview"`; `protocol="auto"`, `fit="cover"` | click opens `DialogImagePreview` | S:2842-2901 |
| Timestamps | None in transcript rows. Times only as dialog footers (Timeline / Fork) | n/a | dialog-timeline.tsx:24 |
| Pending steer | Message in transcript with neutral border. Click: dialog "Pending steer" with "Move to queue" / "Delete" | click | S:2582-2597 |
| Queued prompts | `delivery:"queue"` messages removed from transcript. Dock above composer: `"{n} queued · {first text}"` | click dock | routes/session/rows.ts:64-67; S:2667-2698, 1749-1751 |
| Queued dialog | Title "Queued prompts", placeholder "Search queued prompts", row footer `"{i} of {n}"`. Enter = steer (`session.inbox.update delivery:"steer"`); delete = `inbox.cancel`; undo = cancel + restore to composer. Hint "steer enter". Error "Leave shell mode before undoing a queued prompt" | `session.queued_prompts`; `queued_prompt.delete` ctrl+d; `queued_prompt.undo` ctrl+u | S:776-860 |
| Empty submit | Empty prompt + enter steers first queued prompt | enter | S:1820-1824 |
| Assistant text | `<markdown>` paddingLeft 3, trimmed, hidden if blank. `streaming` = message not completed. Tables `style:"grid"`, `cellPaddingX:1` | n/a | MP:201-238 |
| Markdown mode | `"rendered"` (default) sets `conceal=true`; `"source"` shows raw markup | config `session.markdown` | S:254; MP:231 |
| Mermaid | Code-block renderer for `mermaid` via `@opencode/merman` | fenced block | plugin/builtins.ts:15, 29; packages/merman/src/plugin.ts |
| LaTeX | Code-block renderer for `latex` and `math` | fenced block | plugin/builtins.ts:14, 30; packages/latex/src/plugin.ts |
| Tree-sitter | `addDefaultParsers(parsers.parsers)`. 34 filetypes: python rust go cpp csharp bash c java kotlin ruby php scala html vue hcl json yaml haskell css julia lua ocaml clojure swift toml nix diff elixir fsharp r make vim xml agda. markdown/javascript/typescript use opentui built-ins | n/a | S:139; parsers-config.ts:2 |
| Extension map | `filetype()`: no input returns `"none"`; `.js/.jsx/.tsx/.mjs/.cjs` map to `"typescript"` | n/a | util/filetype.ts:3-135 |
| Link click | Plain left click (no ctrl/alt/shift, no drag) opens URL. Modified clicks left to terminal | click | app.tsx:1461-1463; ui/link.tsx:42-61 |
| Session-ID links | `ses_…` in paragraphs/headings becomes underlined `@{session label}` (rendered mode); click navigates. Not for current, archived, or missing sessions, nor table cells. Code span links only if exactly an ID | click | ui/session-link.tsx:16-90 |
| Thinking mode | `"show"` / `"hide"`, default `"hide"`. Command titles "Collapse thinking" / "Expand thinking" | config `session.thinking`; `session.toggle.thinking` (unbound) | S:252, 1296-1313; context/thinking.ts:1-20 |
| Thinking, show mode | Header `"Thought: {duration}"`; while streaming spinner `"Thinking"`. Body: left border, paddingLeft 1, markdown with every syntax style forced to muted fg. Header colour = warning at alpha 0.6 | n/a | MP:45-199; thinking-syntax.ts |
| Thinking, hide mode | One line: `"+ Thought: {title} · {n} steps · {duration}"`; running: spinner + `"Thinking: {title}"` or `"Thinking"`. Icon `+` / `-`. Steps shown when > 1. Click expands bodies (paddingLeft 3, left border) | click | GV:161-193, 357-388 |
| Thinking title | First `**Title**` block of the reasoning text | n/a | context/thinking.ts:9-14 |
| Redacted reasoning | `"[REDACTED]"` stripped; empty result renders nothing | n/a | MP:147-150 |
| Assistant footer | Row when finish is not `tool-calls` / `unknown`, or error, or retry. Text: `{Agent}` (agent colour; muted on error) + ` · {model name}` (width ≥ 28) + ` · {duration}` (width < 28 or ≥ 36) + ` · {x.x} tok/s` + ` · interrupted` | n/a | rows.ts:415-418; S:2180-2238 |
| tok/s | `session.tps` default true. Σ(output + reasoning tokens) ÷ Σ(streamed − (firstToken ?? created)) seconds over the turn's steps. `toFixed(1)`. Shown only in the footer row, so after a step ends | config `session.tps` | S:2228-2230; config/index.tsx:331; packages/util/src/session-turn.ts:43-56 |
| Duration format | `850ms`, `12.4s`, `3m 5s`, `2h 10m`, `1d 4h` | n/a | packages/util/src/duration.ts |
| Turn-usage row | Only with `debug.turn_tokens`. `"+ Tokens: {n} step(s) · latest: {x} new · {y} cached · {z} total"` + ` · ! {n} likely cache bust(s)`. Expanded table: Step / New / Cached / Total; `"verbose"` lists tool calls. Bust line: `"! Likely cache bust: {n} fewer cached tokens than the previous step"` | click row | S:1904-2062; rows.ts:425-437 |
| Step error | `"Error: {message}"` error colour, paddingLeft 3. Hidden when message is `"Step interrupted"` or retry pending | n/a | S:2197-2215 |
| Execution error | `idle` message error, `"Error: …"`; skipped when it repeats the last shown step/compaction error | n/a | S:2132-2139; rows.ts:385-389 |
| Free-limit notice | `"You've used today's free messages. They reset at {time}."` / `"Upgrade to OpenCode Go → /connect · Switch model → /models"` | n/a | S:2711-2725 |
| Go upsell dialog | On `provider.free-limit` with empty prompt: prompt restored, `DialogGoUpsell` at most once per 86,400,000 ms; "don't show" persisted in storage `go-upsell` | n/a | S:649-775 |
| Retry banner | `"⚠ Retrying in {s}s · attempt {n} · {error}"`; at 0: `"Retry due"`. 1 s interval, warning colour | n/a | S:2727-2752 |
| Compaction | Horizontal rule with centre label: spinner (running) or `✗` (failed) + `"Compaction"` or `"Provider compaction"` + `"· cancelled"` + `"· {in} in · {out} out"`. Body: summary markdown or error text | `/compact`, `<leader>c` | S:2345-2416 |
| Compaction queued | Rule + `"◇ Compaction queued"` | n/a | S:2418-2430 |
| Revert banner | `"{n} message(s) reverted"`; rows `{A / D / M} {path} +a -d`; `"{redo key} or /redo to restore"` | click = redo | S:2432-2513 |
| Switch notices | `"↳ Moved to {dir}"`; `"Switched agent from X to Y"` / `"Switched agent to Y"`; model switch via `switchLabel` | n/a | S:2240-2268 |
| System / synthetic notice | Icon `◈` (`◎` when source is goal), text = description, default `"Instructions updated"` | n/a | S:2286-2315 |
| Completion notice | Source subagent / shell / codemode: `"↳ {Actor} finished"` or `"! {Actor} failed / cancelled"` + ` · {description}` truncated. Actor: `"Shell"`, `"Script"`, or titlecased agent | click opens child (subagent only) | S:2276-2333 |
| Skill message | `"→ Skill {name}"` | n/a | S:2336-2343 |
| User shell message | Shell block; errors `"Command cancelled"`, `"Command timed out"`, `"Command exited with code {n}"` | n/a | S:2515-2532 |
| Background hint | `"Press {key} to move running work to the background"` after 3000 ms of a running shell tool | `session.background` ctrl+b calls `session.background` | S:143, 2064-2095, 1522-1531 |

#### 3. Streaming, scroll, virtualisation

| Feature | Behaviour | Invoked | Evidence |
|---|---|---|---|
| Delta application | Store: `text.text += delta`; `*.ended` replaces with final text. No TUI-side throttle or batch constant found | n/a | packages/client/src/solid/data.ts:1223-1232, 1306-1317 |
| Row creation | First non-blank text/reasoning delta appends the part row; `tool.input.started` appends tool row | n/a | rows.ts:278-306 |
| Footer row lifecycle | Added on `retry.scheduled`, `step.ended` (not tool-calls/unknown), `step.failed`; removed on `step.started` | n/a | rows.ts:307-322 |
| Sticky scroll | `stickyScroll = !navigationMessage && !navigationSlack`, `stickyStart="bottom"`, content `layoutMode:"list"` | n/a | S:1694-1697 |
| Away from bottom | `scrollTop < scrollHeight − viewport.height` (or newer rows unmounted, or navigation active) | n/a | S:526-538 |
| Jump to latest | `"Jump to latest ↓"`, right-aligned in the 1-row line, hover colour. Click: clear navigation, remount tail, sticky + scroll after 50 ms | click; `session.last` | S:1015-1029, 1732-1746 |
| Submit scroll | Submit jumps to bottom unless `session.submit_scroll === "keep"` | config | S:1817-1819 |
| Mount budget | `TRANSCRIPT_TAIL_ROWS = 40`, `TRANSCRIPT_BACKFILL_CHUNK = 60`. Weight: plain row 1; collapsed group 1; expanded group 1 + children; ungrouped kind = leaf count | n/a | S:147-148, 432-446; mount-budget.ts |
| Reveal older | Wheel-up or scroll command with `scrollTop ≤ viewport.height`: mount 60 more weight above. None hidden: fetch older history page | scroll | S:470-485, 1700-1705 |
| Reveal newer | Within one viewport of the mounted bottom: mount 60 more below | scroll | S:486-506 |
| History page size | `messagePageLimit = 20`; bridge pages `[20, 40, 140]`; `loadMore({all:true})` uses 200 | n/a | packages/client/src/solid/data.ts:95-98, 2240 |
| Group boundary | While the oldest row is a group and more history exists, keep loading older pages | n/a | rows.ts:32-45 |
| First message | Loads all history (abortable); shows `"Loading session history…"`; then mounts head (60) and scrolls to 0 | `session.first` | S:1091-1159, 1729-1731 |
| Scroll restore | Per session tab: saves anchor (part or group + screenY) when away from bottom; restores on reopen | n/a | S:560-637 |
| Message navigation | Target aligned to viewport top (assistant −1 row); spacer box `session-navigation-slack` added below so it can reach the top | `session.message.*` (unbound), timeline | S:861-910; message-navigation.ts |
| Resize | Width/height change clears message navigation | n/a | S:328-337 |
| Spinner | 10 braille frames `⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏`, interval 80 ms | n/a | component/spinner-frames.ts; component/spinner.tsx:34 |
| Background shell poll | `shell.output` every 1000 ms while running; `limit` 1,048,576 | n/a | S:3168, 3279 |
| Session not found | Toast `"Session not found: {id}"` 5000 ms; closes tab or goes home | n/a | S:358-366 |

#### 4. Tool renderers

Name mapping: `bash`→`shell`, `task`→`subagent`, `apply_patch`→`patch` (util/tool-display.ts:1-6). Dedicated set: shell, glob, read, grep, webfetch, websearch, write, edit, subagent, execute, patch, todowrite, question, skill; everything else generic (MP:23-43).

Shared shells:

| Feature | Behaviour | Evidence |
|---|---|---|
| Inline row | paddingLeft 3, icon column width 2. Not `complete`: spinner + pending text. Colour: permission pending = warning; failed = error; hover = base (when clickable); else muted | S:2989-3058; MP:240-317 |
| Inline error | Failed: click toggles the error text under the row | S:3045-3051; MP:310-314 |
| Denied | Error containing `QuestionRejectedError`, `rejected permission`, `specified a rule` or `user dismissed`: strikethrough, not red | S:3012-3018; MP:280, 290 |
| Block | Left border, raised bg, padding 1/1/2/2, gap 1. Title muted (warning while its permission is pending). Spinner variant drops leading `"# "`. Error text appended. Hover darkens only when clickable | S:3083-3166 |
| Permission highlight | Only when the first pending request of this session targets that tool part; off in autoaccept | S:2978-2987 |
| Tool images | Image file content shows thumbnails under the tool (same rules as user images) | S:2829-2840, 2903-2912 |
| Diagnostics | From `metadata.diagnostics[path]`: severity 1 only, first 3: `"Error [{line+1}:{col+1}] {message}"`. Appended to write and edit blocks | S:3851-3875, 4074-4088 |
| Diff style | `diffs.view` `unified` / `split`; otherwise auto: content width > 120 → split, else unified. Wrap from `diffs.wrap` (default `"word"`). Line numbers on | S:255, 3653-3659, 3926-3930 |

Per tool:

| Tool | Form | Pending text | Label / body | Click | Evidence |
|---|---|---|---|---|---|
| shell | Block | `"Writing command…"` | `"$ {cmd}"`; with workdir ≠ `.`: `"$ cd {dir} && {cmd}"`; running: spinner + command without `$`. Output muted, ANSI stripped | Toggle expand when overflow or it has a shellID | S:3170-3354 |
| shell collapse | n/a | n/a | 10 lines total; `maxChars = 10 × max(20, width − 8 − (running ? 2 : 0))`. Command capped at 2 lines ending `…`. Output keeps the tail under `"({n} earlier line(s))"`. No "expand" text | n/a | S:3292-3299; util/collapse-tool-output.ts:26-95 |
| shell background | n/a | n/a | Badge `" Background "`; output hidden until expanded; truncation prefix `"[earlier output omitted]"` | n/a | S:3179, 3282-3291, 3348-3350 |
| shell stopped | n/a | n/a | Output shown normally, only the notice as error | n/a | S:3188-3194 |
| read | Inline `→` | `"Reading file…"` | `"Read {path}"` + `":{offset or 1}-{offset+limit−1}"`. Lines `"↳ Loaded {path}"` for `metadata.loaded` | none | S:3405-3441 |
| write | Block when completed | `"Preparing write…"` (inline `←` `"Write {path}"`) | `"# Wrote {path}"` + full content with line numbers and highlighting (no collapse) + diagnostics | none | S:3356-3390 |
| edit | Block | `"# Preparing edit…"` (spinner while streaming) | `"← Edit {path}"` + diff of `metadata.files[0].patch` + diagnostics | none | S:3647-3709 |
| patch | Blocks, one per file | `"Patching"` | `"# Created"` / `"# Deleted"` / `"← Patched"` + path; diff unless delete or patch lacks `@@`, then `"+a -d line(s)"`. Failure header `"# Patch failed"` | none | S:3711-3778, 3921-4005 |
| glob | Inline `✱` | `"Finding files…"` | `Glob "{pattern}" in {path} ({n} match / matches)` | none | S:3392-3403 |
| grep | Inline `✱` | `"Searching content…"` | `Grep "{pattern}" in {path} ({n} match / matches)` | none | S:3443-3454 |
| webfetch | Inline `%` | `"Fetching from the web…"` | `"WebFetch {url}"` | none | S:3456-3462 |
| websearch | Inline `◈` | `"Searching web…"` | `Web Search "{query}"` or `Web Search via {Provider} "{query}"`. Provider name cross-fades on retry: fade 80 ms, resize 60 ms, fade 80 ms | none | S:3464-3487; component/retry-provider.tsx:19-21 |
| subagent | Inline | `"Delegating…"` | `"{Agent} Subagent — {description} · {model}"`, or `"Continue subagent — …"`. Icon `│` running, `↳` continuation, `✓` done. Spinner while part or child session runs | Opens child session | S:3489-3536 |
| execute | Inline + list | `"execute"` | Icon `✓` / `✗` / `│`. Nested calls `"› {tool} [k=v, …]"`; error output preview 4 lines prefixed `"↳ "`; changed files as patch blocks | Row opens `DialogExecute`; nested call toggles its inputs | S:3540-3645 |
| todowrite | Block when completed with todos | `"Updating todos…"` (inline `⚙`) | `"# Todos"` + items; else `"Cleared todos"` / `"Todo update failed"` | none | S:3780-3804 |
| todo markers | n/a | n/a | `[✓]` completed, `[•]` in_progress (warning colour), `[-]` cancelled (strikethrough), `[ ]` pending | n/a | util/todo.ts:25-30; component/todo-item.tsx |
| question | Block when answered | `"Asking questions…"` (inline `→`) | `"# Questions"` + question / answers joined `", "` or `"(no answer)"`; else `"Asked {n} question(s)"` | none | S:3806-3840 |
| skill | Inline `→` | `"Loading skill…"` | `Skill "{name}"` | none | S:3842-3849 |
| generic (list, lsp, codesearch, multiedit, plan tools, MCP, others) | Inline `✓` / `✗` | tool name | `"{tool} [k=v, …]"` (primitive inputs only). Spinner while streaming/running | Expands `key: value` lines (JSON for non-strings) + `output: …` | S:2921-2976 |

#### 5. Grouping and verbosity

| Feature | Behaviour | Invoked | Evidence |
|---|---|---|---|
| Verbosity | `low` (default) / `medium` / `high`. Command title `"Verbosity: {Level}"` cycles | config `session.verbosity`; `session.verbosity.cycle` | grouping/session.ts:31-32; S:257, 1342-1356 |
| Group kinds | `activity`, `reasoning`, `exploration`, `instructions` | n/a | grouping/session.ts:21 |
| Exploration tools | `read`, `glob`, `grep`, `webfetch`, `websearch` | n/a | grouping/session.ts:78 |
| low | Every run of non-text parts (tools, thoughts, instruction loads) wrapped in one activity summary; reasoning/exploration subgroups nested inside | n/a | grouping/session.ts:85-97 |
| medium | Adjacent thoughts group; adjacent exploration tools group; instruction loads group; other tools stand alone. All collapsed | n/a | same |
| high | Same grouping as medium; exploration and instructions groups start expanded | n/a | S:259-261 |
| Question | Never grouped | n/a | grouping/session.ts:86 |
| Grouping switches | Reasoning grouped only when thinking = hide. Exploration grouped unless `session.grouping === "none"`. Titles "Show tool calls individually" / "Group related tool calls" | `session.toggle.exploration_grouping` (unbound) | S:256, 262-263, 1328-1341 |
| Activity header | Icon `+` / `−`. Label counts finished work in order: `"{n} command(s), {n} edit(s), {n} thought(s), {n} read(s), {n} tool(s), {n} instruction(s)"`. Nothing finished yet: `"Thinking…"` or `"Preparing / Running {command / code / toolname}…"`. Spinner when collapsed and active. `execute` counts its finished nested calls | click | GV:201-231; activity-summary.ts:47-95 |
| Exploration header | `"Exploring: "` / `"Explored: "` + `"{n} read(s), {n} search(es), {n} fetch(es)"`. Icon `✱` running, `→` done | click | GV:114-158 |
| Instructions header | `"◈ Instructions: {n} file(s)"` (distinct paths) | click | GV:234-264 |
| Blocked tools | Tool waiting on permission stays visible below the group even when collapsed | n/a | GV:291-308; grouping/session.ts:163-176 |
| Expand state | Saved per session tab; header keeps its viewport row on toggle. Selection in progress suppresses the click | mouse only; no key found | S:1616-1624; GV:266-283 |

#### 6. Subagents / child sessions

| Feature | Behaviour | Invoked | Evidence |
|---|---|---|---|
| Enter child | Click task row, completion notice, subagents-tab row, or session-ID link | click; picker + enter | S:3515-3518, 2321-2325; composer/subagents-tab.tsx:170-177, 231-234 |
| Child view bottom | Composer picker always shown (default tab `subagents`) in place of the prompt; no prompt in a child session | n/a | S:240-241, 1756, 1769 |
| Leave child | Picker close navigates to parent | `escape`, `ctrl+c`, click `esc`; `session.parent` `up` | S:1757-1763, 1550-1566; composer/index.tsx:63-64 |
| Picker toggle | Opens on first busy tab: scripts > subagents > shell > subagents. Title "Toggle subagent picker" | `session.child.first` `down`; click footer live counts | S:1532-1542; composer/tabs.ts:37-42 |
| Next / previous child | Keybind defaults exist (`right` / `left`) but no command registered in packages/tui/src | n/a | config/keybind.ts:140-141 |
| Sidebar | Hidden in child sessions | n/a | SF:108 |
| Child permissions in parent | Root session prompts for requests of all descendants; child view only its own | n/a | S:204-218 |
| Child forms | Root: own + descendants + global. Child view: global forms only | n/a | S:219-225 |
| Subagents tab rows | `"{tree prefix}{Agent}: {title}"` + right `"Running"`. Prefix `├─ ` / `└─ ` / `│  `. Current session highlighted. Max height 5 | up/down, mouse hover | composer/subagents-tab.tsx:43-70, 204-262; util/session.ts:28-41 |
| Active filter | Default active only; label `"show inactive"` / `"show active"`. Empty: `" No active subagents"` / `" No inactive subagents"` | `ctrl+a` | composer/subagents-tab.tsx:41, 69, 134, 180-189, 209 |
| Interrupt | `session.interrupt` if running + `experimental.job.cancel` for its jobs. Hint `"interrupt"` | `composer.subagent.interrupt` ctrl+d | composer/subagents-tab.tsx:190-200 |
| Up at first row | Closes picker (subagents, shell, scripts tabs) | `up` | composer/subagents-tab.tsx:152-156 |
| Task row detail | No tool count or current-tool text in the task row | n/a | S:3507-3522 |

#### 7. Permission prompt

| Feature | Behaviour | Invoked | Evidence |
|---|---|---|---|
| Placement | Replaces prompt in the bottom stack. Hidden while the composer picker is visible | n/a | S:1768-1779 |
| Queue | One at a time; shown request stays until answered, then next. Remount keyed by id | n/a | S:214-218, 1771 |
| Box | Raised bg, left border `background.action.primary.focused`, `maxHeight 15` | n/a | PM:501-524 |
| Header | `"△ Permission required"` + line `{icon} {title}` (title line hidden for shell) | n/a | PM:200-215 |
| Options | `"Allow once"`, `"Always allow"` (only when `request.save` non-empty), `"Reject"`. Default selection: first | n/a | PM:232-240; util/permission.ts:162-168 |
| Always | No separate confirm step. While "Always allow" is selected the body becomes: `"This will always allow {action} for this project."` (save = `["*"]`) or `"This will always allow the following patterns for this project."` + `"- {pattern}"` lines. Enter replies `always`. Labels `"Confirm"` / `"Cancel"` exist but are unused here | select option | PM:223-231, 244-247; util/permission.ts:154-160 |
| Reply API | `data.session.permission.reply({sessionID, requestID, decision: "once" / "always" / "reject", message?})` | n/a | PM:136-140 |
| Reject | Request from a session with a parent: opens feedback stage. Otherwise replies `reject` at once | Reject | PM:248-254 |
| Reject stage | `"△ Reject permission"`, `"Tell OpenCode what to do differently"`, textarea, `"enter confirm"`, `"esc cancel"` (both clickable). Enter sends reject + message. Esc returns. ctrl+c clears text first, then cancels | n/a | PM:272-405 |
| Keys | `left` / `h`, `right` / `l` move; `return` select; `escape` and `app.exit` keys = Reject (or minimise when fullscreen) | n/a | PM:440-496 |
| Fullscreen | Portal, absolute `top = −termHeight + 1`, `bottom 1`, `left 2`, `right 2`. Hint `"ctrl+f fullscreen"` / `"ctrl+f minimize"` | `permission.prompt.fullscreen` ctrl+f | PM:454-464, 498, 514-523, 599-603, 617-621 |
| Hints | `"⇆ select"` (more than one option), `"enter confirm"`. Width < 80: options and hints stack vertically | n/a | PM:428, 542-551, 604-611 |
| Mouse | Hover selects option; click selects and submits | mouse | PM:583-587 |
| edit | Icon `→`, title `"Edit {path}"`. Body: diff from `files[0].patch` / `.diff` / `metadata.diff`; split when terminal width > 120 (or `diffs.view`), wrap `word`, scrollable. Fallback: raw `patchText` as `diff` code. Else `"No diff provided"` | n/a | PM:22-111; util/permission.ts:32-44 |
| read / list | Icon `→`, `"Read {path}"` / `"List {path}"`, line `"Path: {path}"` | n/a | util/permission.ts:46-54 |
| glob / grep | Icon `✱`, `Glob "{p}"` / `Grep "{p}"`, line `"Pattern: {p}"` | n/a | util/permission.ts:56-64 |
| shell (bash) | Icon `#`, title `"Shell command"` (not shown), line `"$ {command}"` or `"- {resource}"` lines, base colour | n/a | util/permission.ts:66-73; PM:186-190 |
| subagent (task) | Icon `#`, `"{Agent} Subagent"`, line `"◉ {description}"` | n/a | util/permission.ts:75-83 |
| webfetch | Icon `%`, `"WebFetch {url}"`, `"URL: {url}"` | n/a | util/permission.ts:85-92 |
| websearch | Icon `◈`, `Web Search [via {Provider}] "{query}"`, `"Query: {query}"` | n/a | util/permission.ts:94-102 |
| lsp | Icon `→`, `"LSP {operation} {path}:{line}:{char}"`; lines `Operation:`, `Path:`, `Position:` | n/a | util/permission.ts:104-119 |
| external_directory | Icon `←`, `"Access external directory {dir}"` (wildcard trimmed); body label `"Patterns"` + `"- {resource}"` | n/a | util/permission.ts:121-129, 146-152; PM:171-179 |
| doom_loop | Icon `⟳`, `"Continue after repeated failures"`, `"This keeps the session running despite repeated failures."` | n/a | util/permission.ts:131-137 |
| fallback | Icon `⚙`, `"Call tool {action}"`, `"Tool: {action}"` | n/a | util/permission.ts:139-143 |
| Auto-accept | Mode = `--auto` arg or `session.permissions` (`prompt` / `autoaccept`). In autoaccept every request (including descendants) is answered `once` automatically; no prompt; failure retried and toasted | `--auto`; config | context/permission.tsx:13-15; S:213, 277-294 |
| Auto indicator | Word `"auto"` in the prompt metadata row | n/a | component/prompt/metadata.tsx:62-63; component/prompt/index.tsx:1922 |
| Semantics | Roles/labels for simulation: dialog `"Permission required: {title}"`, listbox `"Permission choices"`, textbox `"Rejection reason"` | n/a | PM:268-270, 504-509, 555-559 |

#### 8. Form / question UI

| Feature | Behaviour | Invoked | Evidence |
|---|---|---|---|
| Placement | Replaces prompt (after permissions). First form only. Title muted; optional `metadata.message` line | n/a | S:1780-1787; FM:770-784 |
| Field types | `string` (free text, or options), `number`, `integer`, `boolean` (Yes / No), `multiselect`, `external` (URL to acknowledge). Conditional fields via `when` (`eq` / other) | n/a | util/form.ts:36-61; FM:99-112 |
| Single mode | Exactly one field that is boolean or string-with-options: no tabs; picking replies at once | n/a | FM:113-119, 291-294 |
| Tabs | Field labels truncated to 24 + `"Submit"`. Too wide for `termWidth − 8`: text `"Field {i} of {n} · {a}/{n} completed"` or `"Review"` | click tab; `left` / `h`, `right` / `l`, `tab`, `shift+tab` | FM:120-124, 785-849, 659-684 |
| Option rows | `"{i}. {label}"` + description line. Multi: `"[✓]"` / `"[ ]"`. Single picked: `" ✓"` | `1`-`9`, `up` / `k`, `down` / `j`, `return`, `space` (multi) | FM:915-976, 720-757 |
| Custom answer | Extra row `"Type your own answer"` when `custom`. Typing a printable key or paste on that row starts editing. In edit: `return` commit (single: advance / reply), `escape` close, `tab` / `shift+tab` commit and move, `up` on first visual row leaves edit | type / paste | FM:245-257, 347-381, 557-642, 977-1059 |
| Text fields | Textarea 1-6 rows. Placeholder: field placeholder, `name@example.com`, `https://example.com`, `YYYY-MM-DD`, `YYYY-MM-DDTHH:MM:SSZ`, `{min}-{max}`, `at least {min}`, `at most {max}`, else `"Type your answer"`. `return` / `tab` commit and advance. `escape` dismisses the form | n/a | FM:169-186, 887-912 |
| External field | Title, description, URL (click opens browser). Status: `"Open or copy the URL, complete the external action, then confirm."`, then `"Complete the external action, then press enter to confirm."`, then `"✓ Acknowledged"`. Error `"Could not open the browser. Copy the URL and continue manually."`. Toast `"Copied URL to clipboard"` | `return`, `c` | FM:479-513, 851-880 |
| Review tab | `"{label}: {value}"`; `"(required)"`, `"(not answered)"`, `"(none)"`, `"Acknowledged"`, `"(acknowledgement required)"`. Max height `max(3, termH − 14)` | `return` submit; `up` / `k`, `down` / `j` scroll | FM:142, 701-719, 1065-1125 |
| Hints | `"⇆ tab"`, `"↑↓ select"`, `"↑↓ scroll"`, `"enter {submit / continue / I finished / open link / done / edit / toggle / confirm}"`, `"c copy"`, `"esc dismiss"` or `"esc close"`. enter / c / esc hints clickable | n/a | FM:197-211, 1127-1170 |
| Clear / paste | `prompt.clear` (ctrl+c): clear text; when empty close edit (or dismiss a text field). `prompt.paste` (ctrl+v) | n/a | FM:540-578 |
| Dismiss | `escape` or `app.exit` keys: `data.session.form.cancel({sessionID, formID}, location)` | n/a | FM:469-473, 653-658 |
| Submit | `data.session.form.reply({sessionID, formID, answer: {key: value}}, location)`; unanswered keys omitted. Blocker: `"External action must be acknowledged: {label}"` | n/a | FM:271-275, 515-536 |
| Validation strings | `"Answer required"`, `"Select at least one option"`, `"Expected text"`, `"Must be at least / at most {n} characters"`, `"Must match pattern: {p}"`, `"Invalid pattern: {p}"`, `"Expected an email address"`, `"Expected a URL"`, `"Expected a date (YYYY-MM-DD)"`, `"Expected a date and time"`, `"Select an available option"`, `"Expected a number"`, `"Expected an integer"`, `"Must be at least / at most {n}"`, `"Expected yes or no"`, `"Expected selections"`, `"Select at least / at most {n}"`, `"Select only available options"` | n/a | util/form.ts:72-110 |
| Draft keep | Answers kept in a module map across remount (tab switch) while the form is still pending | n/a | FM:55-58, 213-230 |

#### 9. Find in session

| Feature | Behaviour | Invoked | Evidence |
|---|---|---|---|
| Gate | Only when `experimental["session-find"] === true` and the prompt is mounted | config | config/index.tsx:422-425; S:1201 |
| Open | Takes the prompt's place (prompt hidden, not unmounted). Closes when a permission / form / composer replaces the prompt | `/find`; `session.find` `<leader>f`, `super+f` | S:1197-1210, 1008-1013, 1801-1826 |
| UI | Input placeholder `"Find in session..."`; line `"Find · {i} of {n}"` or `"Find · No matches"`; hints `"enter next"`, `"shift+enter previous"` (width ≥ 50), `"esc close"` | n/a | find-view.tsx:70-141 |
| Keys | `return` / `down` next; `shift+return` / `up` previous; `escape` close. Wraps around | n/a | find-view.tsx:51-58; S:979-987 |
| Matching | Literal, case-insensitive (query regex-escaped, flags `giu`). No regex or case options. Incremental | n/a | find.ts:36-45 |
| Scope | User prompts, assistant text, compaction summaries. Not reasoning, not tool output | n/a | find.ts:11-34 |
| Counting | Counts matches as rendered (concealed markup excluded). Mounts all rows first | n/a | find.ts:57-74; S:922-946 |
| Highlight | All matches `theme.find.background.match`; current `find.text.current` on `find.background.current`. Current match centred vertically | n/a | find-view.tsx:164-169; S:964-968 |

#### 10. Timeline, fork, message dialogs

| Feature | Behaviour | Invoked | Evidence |
|---|---|---|---|
| Timeline | Title `"Timeline"`, placeholder `"Search timeline"`, size large. User messages newest first, footer = time. Moving the cursor scrolls the transcript to that message. Select opens Message Actions | `/timeline`; `session.timeline` `<leader>g` | dialog-timeline.tsx; S:1188-1196 |
| Fork | Title `"Fork session"`. Options `"Full session"` + user messages (newest first). Calls `client.api.session.fork({sessionID, before: messageID})`, navigates to the new session with that message's prompt restored. Spinner `"Forking session…"`, toast `"Forked session"` | `/fork`; `session.fork` (unbound) | dialog-fork.tsx; S:1211-1227 |
| Message Actions | Title `"Message Actions"`, placeholder `"Search actions"` | click a user message; timeline select | dialog-message.tsx:23-27; S:2599-2600 |
| "Jump to" | Description `"view message in session"`; closes dialog only | n/a | dialog-message.tsx:28-33 |
| "Revert" | `"undo messages and file changes"`: `client.api.session.revert.stage({sessionID, messageID})`, then prompt text appended to composer | n/a | dialog-message.tsx:34-49 |
| "Copy" | `"message text to clipboard"`: user text, or assistant text parts joined `\n` | n/a | dialog-message.tsx:50-75 |
| "Fork" | `"create a new session"`: fork before that message (user messages only) | n/a | dialog-message.tsx:76-85 |

#### 11. Undo / redo

| Feature | Behaviour | Invoked | Evidence |
|---|---|---|---|
| Undo | Target = last non-empty user message before the current revert boundary. Pending message: cancel inbox item. Otherwise: restore prompt, `session.interrupt`, `experimental.session.wait`, `session.revert.stage({sessionID, messageID})`, append text to composer. None: toast `"Nothing to undo"` (3000 ms) | `/undo`; `session.undo` `<leader>u` | S:1252-1278 |
| Repeat undo | Each undo moves the boundary one user message earlier | n/a | S:182-187, 1258 |
| Transcript after undo | Messages at or after the boundary are dropped from rows; banner shown after the last row (see section 2) | n/a | rows.ts:68-70; S:1717-1722 |
| Redo | `client.api.session.revert.clear({sessionID})`; restores everything at once. Enabled only while a revert exists | `/redo`; `session.redo` `<leader>r`; click banner | S:1279-1295, 2453-2462 |
| Commit | Sending a new prompt while a revert exists first calls `session.revert.commit({sessionID})`; error label `"Failed to commit revert"` | submit | component/prompt/index.tsx:1397-1404 |
| Interrupt take-back | Interrupt before any answer: `revert.stage({files:false})` + `revert.commit`, prompt returned to composer, no banner | n/a | component/prompt/index.tsx:400-422 |
| Side effects | Sidebar todo list, context usage and `/copy` respect the boundary | n/a | util/todo.ts:33-43; util/session.ts:46-52; S:1413 |

#### 12. Sidebar

Order from plugin/builtins.ts:21-25: Context, Limit, MCP, Todo, then footer slot. No LSP section and no modified-files section in these files.

| Section | Behaviour | Invoked | Evidence |
|---|---|---|---|
| Container | Width 42, raised bg, padding 1/1/2/2; title fixed; content scrolls (vertical bar overlays at right); footer fixed | n/a | routes/session/sidebar.tsx:22-77 |
| Title | Session title bold, shimmer while a rename is pending; with animations off: DIM instead | n/a | routes/session/sidebar.tsx:32-49 |
| Context | `"Context"`, `"{tokens} tokens"` (locale grouping), `"{p}% used"`, `"${x.xx} spent"` (only when cost > 0). Hidden when no usage and no cost | n/a | feature-plugins/sidebar/context.tsx |
| Limit | `"Limit"`, `"{$} remaining"`; error colour when out or reached. Hidden when no limit applies to the selected model | n/a | feature-plugins/sidebar/limit.tsx |
| MCP | `"MCP"`. Rows `"• {name}  {status}"`: `Connected`, `Connecting`, `Error`, `Disabled`, `Sign in`. Dot colour: success / error / muted / warning | click row opens `DialogMcp` (details when failed) | feature-plugins/sidebar/mcp.tsx:15-21, 50-88 |
| MCP collapse | Collapsible only with more than 2 servers: `▼` / `▶`; collapsed text `" ({n} active, {m} error(s))"`. State persisted in plugin storage `view` | mouse down on header | feature-plugins/sidebar/mcp.tsx:6, 26-48 |
| Todo | `"Todo"` + items from latest completed `todowrite`. Collapsible with more than 2: collapsed `" ({n} remaining)"` | mouse down on header | feature-plugins/sidebar/todo.tsx |
| Getting started card | Shown when terminal height ≥ 22, no connected provider, not dismissed. `"⬖ Getting started"`, `"✕"`, `"OpenCode includes free models so you can start immediately."`, `"Connect from 75+ providers to use other models, including Claude, GPT, Gemini etc"`, `"Connect provider   /connect"` | click `✕` dismisses (persisted); click row dispatches `provider.connect` | feature-plugins/sidebar/footer.tsx:9-75 |
| Location | `"{path}:{branch}"`, max width 38, hover brightens | click opens menu `"Working directory"`: `"Copy path"`, `"Open folder"` (`in system file manager`), `"Workspaces"` (`to another working directory`) | feature-plugins/sidebar/footer.tsx:77-113; ui/working-directory-actions.tsx |
| Version | Not in the sidebar footer (version text is in the home footer) | n/a | feature-plugins/home/footer.tsx:97-99 |

#### 13. Diff viewer

| Feature | Behaviour | Invoked | Evidence |
|---|---|---|---|
| Open | In a session: docked panel `"diff"`, or fullscreen when `diffs.fullscreen === true`; running again closes it. Outside a session: full-screen plugin route (zIndex 2500) with return route | `/diff`; `diff.open` (unbound); palette "Open diff viewer" | DV:1311-1361, 242-257 |
| Sources | `branch` = `"All"` (Branch + local changes); `committed` = `"Committed"` (Branch commits only); `working` = `"Uncommitted"` (Local changes only); `turn` = `"Last turn"` (Latest session turn; session only) | `diff.switch_source` `d`; click header | DV:80-89, 104 |
| Initial source | prop, else in-memory last source, else `diffs.source`, else `branch` | config | DV:105-106 |
| Fetch | turn: `client.session.diff({sessionID, context: 12})`. Others: `client.vcs.diff({location, mode, base?, context: 12})`; base from `client.vcs.base({location})` or the chosen branch | n/a | DV:53, 146-170 |
| Turn refresh | Refetch when session status goes running → idle | n/a | DV:172-178 |
| Source dialog | Title `"Diff source"`; rows label + description; extra row `"Base"` with base name or `"Choose…"` | n/a | DV:783-815 |
| Base picker | Title `"Base branch"`, placeholder `"Search local and remote branches"`, footer `"Remembered until the TUI exits"`; search debounce 150 ms, limit 100. Strings `"Loading branches…"`, `"Could not load branches. Reopen the picker to try again."`, `"No branches found"`. Kept per location + current branch, in memory | n/a | DV:259-302, 117-120 |
| Header | `"{label} · {detail}"` + `"{reviewed}/{total}"`. Detail: `"vs HEAD"`, `"vs {base}"`, `"Resolving diff…"`, `"Base not reported"`, `"Base or diff unavailable"`, `"Diff unavailable"` | n/a | DV:184-192, 860-903 |
| Layouts | Compact (docked, or width < 88 = 30 + 4 + 54): no tree, flush cards, footer row. Full: tree + cards inset 2 | n/a | DV:45-51, 334-340 |
| File tree | Width `clamp(floor(width/4), 30, 40)`; shown when not compact, `diffs.tree` (default true) and files > 0 | `diff.toggle_file_tree` `b` | DV:342-347, 697-708 |
| Tree rows | Directories first, then by name. Single-child directory chains merged `a/b/c`. Markers `▾ ` / `▸ ` directory, `≡ ` file; rails `│ `. Status column `M` / `A` / `D` / `?`, `✓` when reviewed. Selected bold | click file jumps; click directory toggles; no keyboard tree navigation | diff-viewer-file-tree.tsx:146-162, 253-258; diff-viewer-file-tree-utils.ts:86-115; config/keybind.ts:75-79 |
| Split / unified | Split possible when patch pane width ≥ 100. Then: override, else stored `split` / `unified`, else split (`"auto"` = split when it fits). Below 100: unified. Added / deleted files always unified | `diff.toggle_view` `v` | DV:45, 348-353, 739-750, 1098 |
| Diff rendering | Line numbers, tree-sitter highlight by extension, wrap `"char"`. Hunks split; between hunks a row with the `@@` header | n/a | DV:1090-1115; component/patch-diff.tsx:76-96; util/diff.ts:40-54 |
| Large new files | Pure-added patch over 3000 lines: 128-line chunks; only chunks near the viewport mount (±1); no wrapping; whole file highlighted once | n/a | component/patch-diff.tsx:23-25, 116-202; util/diff.ts:18-38 |
| File card | Sticky 2-row header: path, `✓`, `+{a}` `-{d}` (or `"Image"`). Half-block gap between cards | n/a | DV:52, 1003-1057, 1192-1214 |
| Single patch | Only the selected file's card; file navigation switches card | `diff.single_patch` `s`; config `diffs.single` | DV:344, 493-503, 709-730 |
| Reviewed | Toggles reviewed: card collapses to header, colours muted, count updates. Single mode: advances to next file; on last file a second press does nothing. In memory only; reset when the file list changes | `diff.mark_reviewed` `m`; right-click menu | DV:357, 369-376, 547-573, 687-696 |
| File menu | Right-click a card header or tree file row: one item `"Mark complete"` / `"Mark incomplete"`, width `min(19, W)`. `return` runs; `escape` / `ctrl+c` or click outside closes | right-click | diff-viewer-file-menu.tsx; DV:575-581 |
| Images | Extensions `png, jpg, jpeg, webp, gif`. Loaded with `client.file.read({path, location})`. `"Working tree preview"`, height `clamp(floor(H/4), 3, 8)`, `"{w} x {h}"`, `"Click to enlarge"`. Strings `"Loading image…"`, `"Could not load image"`, `"Could not decode image"` | click opens preview dialog | diff-viewer-image.tsx; DV:206 |
| No patch | `"Committed image preview unavailable. The working-tree image is not shown."`; `"Deleted image. The previous revision is not available for preview."`; `"No patch available for this file."` | n/a | DV:1068-1073 |
| Navigation | Lines `j` / `down`, `k` / `up`; page `pagedown` / `ctrl+f`, `pageup` / `ctrl+b`; half page `ctrl+d`, `ctrl+u`; first `gg` / `home`; last `shift+g` / `end`; hunks `]`, `[`; files `n` / `alt+down`, `p` / `alt+up` | keys | DV:588-686; config/keybind.ts:65-83 |
| Fullscreen | Toggles panel presentation; saved to `diffs.fullscreen` only when it actually changed | `diff.toggle_fullscreen` `f` | DV:751-765 |
| Close | Titles "Close diff viewer" | `diff.close` `escape` / `q`; `app.exit` keys | DV:583-594, 774-780 |
| Help | Dialog `"Diff shortcuts"`, close label `"esc close"`. Groups Review / Scroll / View; unbound shows `"unbound"`; row `"right-click  File menu (heading or tree)"` | `diff.help` `?`; click hint | DV:817-852, 1216-1309 |
| Hints | Tree footer `"? help"`. Compact footer: `"{<leader>left} focus prompt"` (docked) or `"{esc} close"` + `"{?} see all"`. Full without tree: `"?"` at top right | click | DV:1131-1176 |
| States | `"Loading diff…"`; `"Could not load diff. Choose a base branch from Diff source, or select Uncommitted."`; `"Could not load diff. Reopen the diff viewer to try again."`; `"Committed comparison unavailable without base metadata. Choose a base branch from Diff source."`; `"No changes to show"`; tree `"No files"` | n/a | DV:906-931; diff-viewer-file-tree.tsx:124 |
| Preferences | `tree`, `single`, `view`, `fullscreen` written to config `diffs.*` | n/a | DV:207-213, 304 |
| Move-changes dialog | `DialogWorkspaceFileChanges`: title `"File Changes Found"`, message `"Do you want to move these changes with the session?"`, list (max 8 rows) `{A / D / M} path +a -d`; footer `"cancel esc"` / `"confirm enter"`; legacy buttons `no` / `yes` (left/right, enter). Caller not traced | n/a | component/dialog-workspace-file-changes.tsx |

#### 14. Terminal pane and composer tabs

| Feature | Behaviour | Invoked | Evidence |
|---|---|---|---|
| Availability | Offered unless `server.info().capabilities.persistentPty === false` | n/a | context/session-terminals.tsx:66-87 |
| New terminal | `client.api.experimental.persistentPty.create({sessionID, args: [], cwd: session dir, title: "Terminal", env: {}})`, then select + focus. Title "New terminal" | `/terminal`; `session.terminal` | SF:245-255; context/session-terminals.tsx:102-114 |
| Toggle | Shows last terminal or creates one; hides if shown. Titles "Show terminal pane" / "Hide terminal pane" | `terminal.toggle` `<leader>t` | SF:198-219 |
| Select | Opens composer picker on the Terminals tab | `terminal.select` `<leader>down` | SF:220-232; S:243 |
| Close pane | Deselects the terminal (pane hidden; PTY stays on the server) | `terminal.close` `<leader>up` | SF:233-244 |
| Emulator | `EmbeddedTerminalRenderable` from `@opentui/core`; starts 80 × 24; size = pane width − 2 cols × pane height rows; offset left 1 | n/a | component/terminal-pane.tsx:1, 19, 271-299 |
| Connection | `persistentPty.snapshot({ptyID})` (base64 checkpoint written first), then `client.persistentPty.connect({ptyID, cursor, attachmentID, takeover: true})` WebSocket. Binary = output. JSON: `attached`, `resized`, `replay_complete`, `controller_changed`, `exited` | n/a | component/terminal-pane.tsx:181-262 |
| Input | `persistentPtyFrame(size, data)`; buffered until replay completes. Resize frame sent when controller | n/a | component/terminal-pane.tsx:72-95, 271-274 |
| Key forwarding | Key interceptor priority 100: when the terminal is focused every key goes to the terminal except the leader key and keys during an active leader sequence | n/a | component/terminal-pane.tsx:146-156 |
| Leave focus | `<leader>left`, or click the session pane. Selection copy keys intercept first (priority 101) | n/a | SF:164-173, 318-321; app.tsx:608-615 |
| Theme | Writes OSC 4 palette (16 colours), OSC 10 and OSC 11 from theme tokens | n/a | component/terminal-pane.tsx:322-350 |
| Render throttle | Extra render at most every 16 ms on output | n/a | component/terminal-pane.tsx:203-207 |
| Errors | `"Terminal connection failed"`, `"Terminal disconnected"`, `"Persistent terminal server is out of date; restart OpenCode"`, toast `"Unable to load terminal"` | n/a | component/terminal-pane.tsx:237-259; SF:35 |
| Persistence | Selected terminal per session in persistent storage `session-terminal-selection`; list in memory, refreshed on `persistent-pty.added / removed / updated` and reconnect; pane width in `layout` | n/a | context/session-terminals.tsx:28-65 |
| Composer picker | Tabs in order `Subagents`, `Shell`, `Scripts` (only while root session has running code-mode jobs), `Terminals` (only when available). Active bold; `"esc"` at right; hint `"tabs ←/→"`. Each list max height 5 | `left` / `right`, click label; `escape` / `ctrl+c` close | composer/tabs.ts:7; composer/index.tsx:56-137 |
| Shell tab | Running shells of the session; row = first command line. Empty `" No shell commands"`. Hints `"output"`, `"kill"` | `return` / click opens output; `ctrl+d` calls `client.api.shell.remove` | composer/shell-tab.tsx |
| Scripts tab | Running `codemode` jobs; row = first non-empty code line (else job title, else `"Script"`) + elapsed (`{n}s` under 60 s). Hint `"cancel"` | `ctrl+d` calls `experimental.job.cancel`; rows hover only | composer/scripts-tab.tsx; util/session.ts:85-103 |
| Terminals tab | Rows = foreground process or title; last row `"+ New terminal"` | `up` / `k`, `down` / `j`, `return`, click | composer/terminals-tab.tsx; config/keybind.ts:263-265 |
| Shell output dialog | Title `"Shell output"`; status `Running` / `Timed out` / `Killed` / `Exited` / `Exited · code {n}`. Last 64 KiB; polls every 1000 ms. Strings `"Earlier output omitted · showing recent output"`, `"Loading output…"`, `"No captured output. Output redirected to files is not shown here."`, `"Shell output is no longer available."`, `"Unable to read shell output. Retrying…"`. Footer `follow end`, `copy command c`, `copy output o`, `✓ copied` | `up` / `down`, `pageup` / `pagedown`, `home`, `end`, `c`, `o` | component/dialog-shell-output.tsx |
| Execute dialog | Title `"execute"`; status `"Receiving code…"`, `"Running"`, `"Failed · {d}"`, `"Completed · {d}"`. Sections `"Code"` (TypeScript, numbered) and `"Output"` (JSON highlighted when parseable). Strings `"Waiting for code…"`, `"No output"`, `"Waiting for output…"`. Follows the live tool | same keys; `c` copy code, `o` copy output | routes/session/dialog-execute.tsx |

#### 15. Mouse interactions

All click handlers below (except option buttons) ignore the click while text is selected (`renderer.getSelection()?.getSelectedText()`).

| Target | Action | Evidence |
|---|---|---|
| Transcript wheel | Scroll; reveals older / newer rows | S:1700-1705 |
| "Jump to latest ↓" | Hover colour; click to bottom | S:1736-1738 |
| User message | Hover darken; click opens Message Actions (or Pending steer); link click wins | S:2572-2601 |
| Queued dock | Hover; click opens queued dialog | S:2678-2680 |
| Image thumbnail | Left click opens preview | S:2871-2875 |
| Inline tool row | Hover (when clickable); click = tool action or toggle error | S:3043-3053 |
| Block tool | Hover + click when it has an action (shell expand) | S:3105-3110 |
| Nested execute call | Hover; click toggles inputs | S:3557-3562 |
| Thinking / group headers | Hover; click toggles | MP:81; GV:149-151, 180-182, 216-218, 253-255 |
| Turn-usage row | Hover; click toggles table | S:1967-1972 |
| Completion notice | Hover; click opens child | S:2319-2325 |
| Revert banner | Hover; click redo | S:2451-2462 |
| Markdown links / session links | Plain left click opens URL / session | app.tsx:1461-1463; ui/session-link.tsx:83-90 |
| Permission options | Hover selects; click submits; reject-stage `confirm` / `cancel` clickable | PM:381, 395, 583-587 |
| Form | Tab hover/click; option hover/down selects, up picks; URL click; hint clicks | FM:812-833, 862-865, 925-930, 979-984, 1154-1167 |
| Composer picker | Tab label click; `esc` click; row hover selects; row click acts (not scripts) | composer/index.tsx:99, 108; composer/subagents-tab.tsx:230-234; composer/shell-tab.tsx:128-132; composer/terminals-tab.tsx:87-91 |
| Sidebar | MCP / Todo header mouse-down toggles; MCP row click; onboarding `✕` and connect row; location hover/click | feature-plugins/sidebar/mcp.tsx:29, 56; todo.tsx:25; footer.tsx:48, 66, 100-102 |
| Pane divider | Hover highlight, drag resize, double-click reset | ui/pane-resize-handle.tsx; ui/pane-resize.ts |
| Focus overlay | Click focuses session; wheel forwarded | SF:308-321 |
| Panel body | Mouse down focuses panel | component/panel-host.tsx:34 |
| Terminal pane | Mouse down takes control (sends size frame) | component/terminal-pane.tsx:276 |
| Diff viewer | Source header click; tree row hover/click/right-click; card header right-click; wheel clears selection; image click; help hint click; footer hint click; menu hover/click/outside click | DV:878-882, 839-843, 984, 1005, 1153-1157; diff-viewer-file-tree.tsx:77-83, 183-192; diff-viewer-file-menu.tsx:51-78; diff-viewer-image.tsx:66, 82 |
| Crash screen buttons | Mouse down selects, up runs | component/error-component.tsx:157-158 |
| Right click (app) | Copies selection when copy mode is manual | app.tsx:1453-1459 |

#### 16. Copy

| What | How | Evidence |
|---|---|---|
| Selected text | Copy-on-select on drag release when `terminal.copy` is `"select"` (default; `"manual"` on win32); manual mode: right-click. Toast `"Copied to clipboard"`. Selection not cleared | app.tsx:605-606, 1453-1465; util/selection.ts:34-63 |
| Last assistant message | Text parts joined (or completed compaction summary). Toasts `"Message copied to clipboard!"`, `"No assistant messages found"`, `"No text content found in last assistant message"`, `"Failed to copy to clipboard"` | `/copy`, `messages.copy`; S:1405-1447 |
| One message | Message Actions "Copy" | dialog-message.tsx:50-75 |
| Session ID | `"Session ID copied to clipboard!"` | `session.copy.id`; S:1448-1459 |
| Transcript | Markdown via `experimental.session.export`; `"Session transcript copied to clipboard!"` | `session.copy` (unbound); S:1460-1477, 3885-3915 |
| Export | Options dialog (markdown / JSON, thinking, tools, sanitize; copy or file `session-{uuid}.md / .json` in cwd or tmp). `"Copied to clipboard"` | `/export`, `<leader>x`; S:1478-1521 |
| Shell command / output | `c`, `o` in shell output dialog | component/dialog-shell-output.tsx:99-121 |
| Execute code / output | `c`, `o` in execute dialog | routes/session/dialog-execute.tsx:77-107 |
| Form URL | `c`; toast `"Copied URL to clipboard"` | FM:488-498 |
| Working directory | Sidebar menu "Copy path"; toast `"Path copied to clipboard"` | ui/working-directory-actions.tsx:26-34 |
| Code block | No dedicated code-block copy found | n/a |

#### 17. Context / cost

| Where | Content | Evidence |
|---|---|---|
| Formula | tokens = input + output + reasoning + cache.read + cache.write of the last assistant message with usage (before revert boundary). percent = `round(tokens / model.limit.context × 100)`; omitted when the model limit is unknown | util/session.ts:46-61 |
| Sidebar | `"{tokens} tokens"` (locale grouping), `"{p}% used"`, `"$x.xx spent"` | feature-plugins/sidebar/context.tsx:29-37 |
| Prompt footer | `"{tokens} ({p}%)"` with K / M (`12.3K`, `1.2M`; ≥ 999,950 becomes M) + `" · $x.xx"` | feature-plugins/prompt/footer.tsx:36-45; util/session.ts:63-66; util/locale.ts:19-27 |
| Cost | `Intl.NumberFormat("en-US", USD)`; shown only when cost > 0. No subscription-provider special case in these files | feature-plugins/sidebar/context.tsx:5-8, 36; feature-plugins/prompt/footer.tsx:44 |
| Compaction | `"{in} in · {out} out"`: in = input + cache read + cache write; out = output + reasoning | S:2359-2366 |
| Limit | Sidebar `"{$} remaining"` | feature-plugins/sidebar/limit.tsx:31 |
| Debug tokens | Turn-usage row (section 2) | S:1904-2027 |

#### 18. Header / footer

| Feature | Behaviour | Evidence |
|---|---|---|
| Session header | None in the session view. Title appears only in the sidebar (and the terminal epilogue title, truncated to 50) | S:199-203, 1666-1833 |
| Prompt footer, left | `"{down key} {n} script(s) · {n} subagent(s) · {n} shell(s)"` (hover; click opens picker) + goal status + `" · {usage} · {cost}"` | feature-plugins/prompt/footer.tsx:24-100 |
| Prompt footer, fallback | With no live / goal / usage: `"{agent.cycle key} agents"` | feature-plugins/prompt/footer.tsx:102-111 |
| Prompt footer, right | `"{command.palette.show key} commands"`. Usage and shortcut shown only if they fit `width − 8 − min(28, floor(width/2))`; with no usage, shortcuts need width ≥ 44 | feature-plugins/prompt/footer.tsx:52-60, 113-123, 149-159 |
| Dimmed hints | Hints DIM when the session pane does not own input | feature-plugins/prompt/footer.tsx:104-105 |
| Shell mode | `"esc exit shell mode"`; width < 44: `"esc shell"` | feature-plugins/prompt/footer.tsx:125-132 |
| Not in footer | No cwd, branch, LSP count, MCP count or pending-permission indicator in this footer plugin | feature-plugins/prompt/footer.tsx |

#### 19. Accessibility-relevant

| Feature | Behaviour | Evidence |
|---|---|---|
| No-animation | `animations: false`: spinners become static `"⋯"` (+ label); compaction spinner becomes `"⋯"`; title shimmer off (DIM while pending); provider cross-fade off | component/spinner.tsx:26-28; S:2374; routes/session/sidebar.tsx:39-45; S:3479 |
| Width thresholds | < 28 footer drops model; < 36 footer drops duration; < 44 padding 1 and shell hint short; < 50 find hints trimmed; < 80 permission / reject rows stack; < 88 diff viewer compact; patch pane < 100 unified only; < 108 panel fullscreen only; ≤ 120 sidebar overlay and unified tool diffs | S:1671, 2222-2227; find-view.tsx:128; PM:283, 428; DV:45-51; ui/layout.ts:9; SF:106; S:3658 |
| Height thresholds | Sidebar onboarding needs ≥ 22 rows; crash screen subtext ≥ 18, footer ≥ 20 | feature-plugins/sidebar/footer.tsx:16; component/error-component.tsx:105-106 |
| ASCII fallback | `todoMarker(status, ascii)` has `[x]` / `[>]` variants, but `TodoItem` never passes `ascii` | util/todo.ts:25-30; component/todo-item.tsx:15 |
| Semantic labels | Permission prompt carries role/label metadata (`dialog`, `listbox`, `option`, `textbox`, `button`) for the simulation layer | PM:312-316, 504-509, 568-575 |
| Crash screen | Hard-coded light / dark palette independent of theme | component/error-component.tsx:17-42 |

#### 20. Other / surprising

| Feature | Behaviour | Evidence |
|---|---|---|
| "Page" scroll | "Page up/down" moves half the transcript height; "Half page" a quarter | S:1052-1087 |
| "Always allow" | No confirmation step; preview text appears on selection only | PM:223-247 |
| Child navigation keys | `session.child.next` / `previous` bound by default but unimplemented in the TUI package | config/keybind.ts:140-141 |
| Child forms | A child session's own forms are not listed in its own view (global only) | S:219-225 |
| Queued prompts | Not in transcript at all until delivered | rows.ts:64-67 |
| tok/s | Config text says "while the model streams", but the value renders only in the post-step footer row | config/index.tsx:175-177; S:2228 |
| Diff "auto" | In the diff viewer, `auto` means split whenever the pane is ≥ 100 wide; tool diffs use > 120 content width | DV:351-353; S:3658 |
| Diff reviewed marks | Not persisted; reset on source switch or refetch | DV:369-376 |
| Session location missing | Prompt replaced by `"Session location unavailable"` + path (middle-truncated to 72) + `"Choose another directory to continue this session."` + button `"Choose directory"`; picks directory or creates worktree, then `session.move` | routes/session/location-missing.tsx |
| Crash screen | `"OpenCode crashed"`, `"An unexpected error stopped the session."`, panel `" Error "`, buttons `Copy report` (c) / `Restart` (r) / `Quit` (q), `" Stack trace "`, `" ↑↓ scroll "`. Copies a pre-filled GitHub issue URL (max 6000 chars, stack truncated with `"… (truncated)"`). Footer strings: `"Copy the report and open a GitHub issue to help us fix this."`, `"Report copied — paste it into a new GitHub issue."`, `"Clipboard write failed. Try again or report the crash manually."`, `"OpenCode {version}"` | component/error-component.tsx |
| Error details dialog | Actions `investigate` (i: go home with a prefilled prompt) and `copy details` (c, then `✓ copied`); `"Reference: {ref}"`; max height 20; esc = back | component/dialog-error-details.tsx |
| CLI prompt auto-submit | A prompt passed by argument is submitted once session, model and agent are ready | S:639-646 |
| Rename | `/rename {title}` sets the title; `/rename` with empty argument regenerates it; no argument opens dialog | S:1173-1187 |
| Free-limit recall | On free / Go limit failure the last user prompt is put back in an empty composer | S:662-697 |

#### Not found / uncertain

- OSC 8 emission: links use `<a href>` and `renderer.getLinkAt`; the escape sequence itself is in opentui, not verified.
- Throttling / batching of stream deltas: none in the read files; opentui `<markdown streaming>` internals not inspected.
- Child-session header / footer with "parent / prev / next" hint strings: not found in packages/tui/src (non-mini).
- `"esc interrupt"` hint: exists at component/prompt/index.tsx:143 (`"interrupt"` / `"again to interrupt"`); surrounding logic not read (outside scope).
- `UsageLimitNotice` text (component/usage.tsx), `DialogImagePreview`, `DialogMcp`, `DialogGoUpsell`, `DialogExportOptions`, `GoalStatus`: not read.
- LSP and modified-files sidebar sections: no such plugin in feature-plugins/sidebar or plugin/builtins.ts.
- Timestamps on transcript messages: none found.
- Keyboard way to expand tool output / groups / thinking rows: none found (mouse only), apart from verbosity and thinking toggles.
- Per-code-block copy button: none found.
- Hiding cost for subscription providers: no such logic in the read files (cost shown when > 0).
- Who calls `DialogWorkspaceFileChanges`: not traced.
- `switchLabel` (model switch text) and `FilePath` truncation rules: not read.
- Merman / LaTeX rendering details: only plugin registration read.

### 2.7 App shell: keymap, dialogs, pickers, tabs, themes, animation, notifications, connection, plugins, storage

**Source (delegated)** at commit `4e517ca`. Scope: `context/*`, `ui/*`, `component/dialog-*`, `component/session-tabs*`, `theme/*`, `plugin/*`, `attention.ts`, `packages/client/src/solid/connection.ts` and related files. Referenced from other sections as "§2.7 group X".

Source root: `/root/.cache/craft-tui-research/opencode-src/packages/tui/src`. Evidence paths are relative to it; other packages are prefixed `packages/…`.

Read in full: every file in the brief except those listed under "Not found / uncertain". Not delegated (subagent limit hit), so all rows are from direct reads.

"ND" = behaviour under the `new-designs` experiment (default on). "Legacy" = experiment off.

#### A. Keymap, leader, which-key, palette, help

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Keymap engine | `createDefaultOpenTuiKeymap(renderer)` from `@opentui/keymap`, plus addons: comma bindings, base-layout fallback, esc clears pending sequence, backspace pops pending sequence, managed textarea layer, timed leader | automatic | context/keymap.tsx:66-150 |
| Key name aliases | Binding strings rewrite `enter→return`, `esc→escape`, `pgdown→pagedown`, `pgup→pageup` | keybind config strings | context/keymap.tsx:80-88 |
| Modes | Mutually exclusive mode stack stored in keymap data key `opencode.mode`; base mode `base`. Current mode = last pushed entry whose `enabled()` is true. A layer requires its mode unless `mode: "global"` | `keymap.mode.push(mode, active?)` | context/keymap.tsx:41, 224, 465-498 |
| Mode names seen | `base`, `modal` (any dialog open), `menu` (tab context menu), `composer`, `autocomplete`, `global` | — | ui/dialog.tsx:388-392; component/session-tabs.tsx:379 (others via grep only) |
| Layers | `Keymap.createLayer(() => ({mode, enabled, target, priority, commands, bindings}))`. Named command (`id`) takes config keybinds for that id, else its `bind` string; `bind: false` unbinds. Inline command (no id) needs `bind`. Palette and slash commands need an id | code | context/keymap.tsx:211-320 |
| Interactivity gate | A layer is disabled when the enclosing `InteractivityProvider` is disabled (for example an unfocused panel) | automatic | context/keymap.tsx:223; context/interactivity.tsx:1-20 |
| Leader key | Trigger = first binding of keybind `leader` (default constant `ctrl+x`). `registerTimedLeader` with name `leader` | press leader, then key | context/keymap.tsx:137-144; config/keybind.ts:41 |
| Leader timeout | `leader.timeout` ?? legacy `leader_timeout` ?? `2000` ms. Settings row range 250–10000, step 250 | config `leader.timeout` | context/keymap.tsx:143; component/dialog-config.tsx:299-310 |
| Leader miss | A leader sequence with no reachable command is consumed, so its last key is not typed into the focused input | automatic | context/keymap.tsx:145-148 |
| Leader-active signal | `useLeaderActive()` = first pending token is `leader`; read by prompt and terminal pane | automatic | context/keymap.tsx:361-364; component/prompt/index.tsx:194 |
| Shortcut formatting | Leader token shown as the configured leader string. Aliases: `up ↑`, `down ↓`, `left ←`, `right →`, `pageup pgup`, `pagedown pgdn`, `delete del`; modifier `meta → alt` | footers, palette | context/keymap.tsx:500-519 |
| Managed textarea layer | 36 `input.*` commands (move, select, delete, word, undo/redo, newline, submit…) bound only while the focused editor is a Textarea and not an Input | focus | context/keymap.tsx:92-135 |
| Dispatch with argument | `dispatch(id, input)` passes the slash-command argument to `run(input, event)` | slash commands, toast actions | context/keymap.tsx:68-77, 239 |
| Keymap state API | `commands` (reachable), `pending` `[{key, token}]`, `active` `[{key, title, description, group, continues}]`; exposed to plugins | plugin `keymap.pending/active/commands` | context/keymap.tsx:410-443; plugin/api.tsx:211-216 |
| which-key panel | Only 11 keybind ids exist (`which-key.toggle` `ctrl+alt+k`, `.layout.toggle`, `.pending.toggle`, `.group.previous/next`, `.scroll.up/down`, `.page.up/down`, `.home`, `.end`). No command handler or renderer exists in `packages/tui/src` or elsewhere in the repo | — | config/keybind.ts:299-309 (repo-wide grep: only config, docs, tests) |
| Command palette | Command `command.palette.show`. `DialogSelect` title "Commands", search in title, placeholder "Search commands", `flat`, `filterThreshold 0.7` | palette keybind | component/command-palette.tsx:63-73; context/keymap.tsx:53 |
| Palette contents | Reachable commands with `palette` set, minus the palette itself. Row title = `title ?? id`; search text = id + description; footer = all bindings | — | component/command-palette.tsx:17-36 |
| Palette, empty query | "Suggested" category first (commands whose `suggested` is true), then all commands grouped by `group` | — | component/command-palette.tsx:49-61 |
| Palette, with query | Also searches every settings row (footer `Settings · <category>`); selecting one opens Settings focused on it. Row footer becomes `<group> · <bindings>` | type | component/command-palette.tsx:26, 37-50 |
| Palette select | `dialog.clear()` then `command.run()` | enter / click | component/command-palette.tsx:30-33 |
| Help dialog | Title "Help", close label "esc/enter". Body: "Press {palette shortcut} to see all available actions and commands in any context." Button `ok` | `help.show`, `/help` | ui/dialog-help.tsx:10-38 |

#### B. Dialog framework and toasts

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Sizes | `medium` 60, `large` 88, `xlarge` 116 columns; max width = terminal width − 2 | `dialog.setSize` | ui/dialog.tsx:30-34, 80-81 |
| Overlay | Full-screen absolute box, `zIndex 3000`, backdrop `RGBA(0,0,0,150)`. Top padding = height/4 unless centered | — | ui/dialog.tsx:61-70 |
| Insets | `DIALOG_INSET = 3`, `DIALOG_LIST_INSET = 4`; paddingTop 1, gap 1, paddingBottom 1 | — | ui/dialog.tsx:26-28, 83, 161-166 |
| "Stack" | `replace()` always sets a one-entry stack and calls `onClose` of the entries it removes. There is no push API; "back" is done by `replace` to the previous dialog | `dialog.replace(el, onClose, {key, size})` | ui/dialog.tsx:468-487, 544 |
| Esc | Clears a text selection if one exists; otherwise pops the top entry and calls its `onClose` | `escape` in mode `modal` | ui/dialog.tsx:417-431 |
| Ctrl+C | Clears selection; else clears the focused editor's text if non-empty; else closes | `ctrl+c` | ui/dialog.tsx:432-452 |
| Click outside | Mouse-up on backdrop calls `dialog.clear()`, unless the mouse-down started with a selection active. Clicks inside do not close | mouse | ui/dialog.tsx:51-79 |
| Focus restore | Blurs and remembers the focused renderable on first open; refocuses after 1 ms on close if it is still in the tree | automatic | ui/dialog.tsx:394-411, 469-472 |
| Reset | Size → `medium`, centered → false on `replace` and `clear` | automatic | ui/dialog.tsx:461-465, 476-478 |
| Copy inside dialogs | `terminal.copy = select` (default off Windows): copy on selection release. Otherwise right-click copies the selection | mouse | ui/dialog.tsx:519-538 |
| Header | Title (bold in legacy) and a muted clickable `esc` label. Optional muted description line under ND | — | ui/dialog.tsx:92-129 |
| Footer | `secondary` actions left, `primary` right. An action with `command` shows its first shortcut and hides if none. Below 60 columns the left group stacks. ND draws a raised band with hover highlight | mouse click triggers | ui/dialog.tsx:277-372 |
| Buttons row | Right-aligned; active one highlighted; hover sets active, click runs | mouse / dialog keys | ui/dialog.tsx:198-239 |
| Select: filter | `fuzzysort` over keys `title`, `category`, `searchText`; score = title×2 + category + searchText; optional threshold. Disabled options are dropped | type | ui/dialog-select.tsx:215-236 |
| Select: grouping | Grouped by `category` in insertion order. `flat` flattens while a filter is active; a `search` prop always flattens | — | ui/dialog-select.tsx:238-249 |
| Select: height | List max height = `min(rows, floor(termHeight/2) − 6)` | — | ui/dialog-select.tsx:279, 285 |
| Select: navigation | `dialog.select.prev/next` (wrap), `page_up/page_down` (±10, also wrap), `home`, `end`, `submit` | up/ctrl+p, down/ctrl+n, pageup, pagedown, home, end, return | ui/dialog-select.tsx:413-417, 493-548; config/keybind.ts:267-273 |
| Select: sections | `alt+up` / `alt+down` jump to previous/next category when `sectionNavigation` | alt+up/down | ui/dialog-select.tsx:574-589 |
| Select: mouse | Hover moves selection, mouse-down selects, mouse-up submits; wheel scrolls (config scroll acceleration) | mouse | ui/dialog-select.tsx:802-818, 785 |
| Select: row style | Legacy: selected row bg `action.primary.focused` + bold; current item marker `●`. ND: left bar `┃` on selected row; current marker `▪` | — | ui/dialog-select.tsx:934-947, 957, 983-985 |
| Select: title truncation | 61 characters with `…` by default; `truncateTitle: "left"` or `false` | — | ui/dialog-select.tsx:962-966 |
| Select: empty states | "No items available"; with a filter "No results found" | — | ui/dialog-select.tsx:766, 773 |
| Select: search input | Placeholder "Search" by default; focused after 1 ms; ND `searchInTitle` puts it in the header row | — | ui/dialog-select.tsx:669-699 |
| Select: actions | Footer shows title + all bindings, only when the command has a binding. `selection: "none"` = dialog-level. `disabled`, `hidden`, function titles | per dialog | ui/dialog-select.tsx:198-213, 623-667 |
| Select: detail row | ND: reserved row under the list for the selected option's `detail` (string or view) | — | ui/dialog-select.tsx:849-863 |
| Select: value choice | `‹ value ›` on the active row (cycles with ←/→); `  value ↵` when enter opens a picker | — | ui/dialog-select.tsx:875-882 |
| Select: initial focus | `current` item is selected and centred on open; typing resets to first match | — | ui/dialog-select.tsx:174-190, 394-411 |
| Prompt dialog | One-line textarea, placeholder "Enter text". Submit command `dialog.prompt.submit`. `busy`: input blurred, spinner "Working…" (legacy footer "processing…"). ND shows a "Submit" button. Esc = "Back" when `onCancel` is set | return | ui/dialog-prompt.tsx:34-180 |
| Confirm dialog | Buttons "Cancel" / "Confirm" (labels title-cased, overridable); default active = confirm. `return` chooses; `left`, `right`, `tab`, `shift+tab` toggle. ND only: `escape` = cancel | — | ui/dialog-confirm.tsx:19-47 |
| Alert dialog | `return` confirms; button `ok` | — | ui/dialog-alert.tsx:20-46 |
| Export options (ND) | Title "Export session". Rows: Format `markdown`/`json`; Location `project`/`temp`; "Options": Thinking and Tools `include`/`exclude` (markdown) or Sanitize `on`/`off` (json). `left`/`right`/`space` change; `return` "save to file"; `c` copy (`dialog.export.copy`) | session export command | ui/dialog-export-options.tsx:39-136 |
| Export options (legacy) | "Export as:" radio `◉`/`○` Markdown / JSON; checkboxes `[x]` "Include thinking", "Include tools", "Sanitize sensitive data"; `tab`/`shift+tab` move; `return` activates; buttons "Copy" / "Export" | — | ui/dialog-export-options.tsx:139-293 |
| Export defaults | format markdown, location project, tools true, sanitize false, thinking = caller default | — | ui/dialog-export-options.tsx:40-46 |
| Export result | Title "Session exported"; ND body "Saved to <path>"; `c` copies path, footer becomes `copied ✓`; `return` closes | — | ui/dialog-export-result.tsx:29-76 |
| Toast position and size | Absolute `top 1`, `right 2`; max width `min(60, termWidth − 6)`; bg `background.raised.high`; left+right split border in the variant colour | — | ui/toast.tsx:47-56, 78 |
| Toast variants | `info`, `success`, `warning`, `error` | — | ui/toast.tsx:11 |
| Toast duration | Default `5000` ms; hovering pauses, leaving resumes with the remaining time | mouse hover | ui/toast.tsx:168, 179-189, 121 |
| Toast action | Affordance `› <label>` (bold on hover) or `x`. Click dismisses and runs the action; a click that ends a text selection is ignored | mouse click | ui/toast.tsx:34-44, 67-70, 191-195 |
| Toast queue | One visible. A new toast replaces the current one immediately unless the current is paused or a queue already exists; then it queues and "+N more" shows | — | ui/toast.tsx:102-106, 167-175 |
| Toast title | Optional bold title line above a word-wrapped message | — | ui/toast.tsx:80-101 |

#### C. Model, variant, speed pickers; recents and favorites

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Model picker | Title "Select model" (or the integration name when scoped), placeholder "Search models", `current` = current model at standard speed | `model.list`, `/models` | component/dialog-model.tsx:198-237 |
| Hidden models | `status === "deprecated"`; speed variants of another model | — | component/dialog-model.tsx:94-103 |
| Sections (connected, no query) | "Favorites", "Recent" (minus favorites), one category per provider name, then ND group "Free" (OpenCode's free models) last | — | component/dialog-model.tsx:142-195 |
| Provider order | `opencode-go` first, then `opencode`, then provider name A–Z; free models first within a provider; otherwise server order | — | component/model-options.tsx:17-36 |
| Search | Own `fuzzysort` on `title`, `category`; favorites sorted first; flat list. ND shows provider name as description | type | component/dialog-model.tsx:131-140 |
| Row trailing | Legacy: "Free" and description "(Favorite)". ND: `*` marker for favorites | — | component/dialog-model.tsx:74-77, 114; component/model-options.tsx:43-46 |
| Connect action | Title "Connect an integration" / "View all integrations" (ND lower-case). Opens the integration dialog, then returns to the picker scoped to that integration | `model.dialog.provider` (ctrl+a) | component/dialog-model.tsx:38-44, 211-222 |
| Favorite action | Toggles favorite; ND title "favorite"/"unfavorite". ND does not reorder until reopened | `model.dialog.favorite` (ctrl+f) | component/dialog-model.tsx:67-69, 223-229 |
| After select | Sets model with `recent: true`. If the model has variants and the current variant is not one of them, opens the variant picker | enter / click | component/dialog-model.tsx:23-36 |
| Free-models picker | ND and no connected provider: title "Free models", description "Connect a provider for access to more models", action "connect provider". Order: favorites, recency, server order | `model.list` | component/dialog-model-free.tsx:11-78; component/dialog-model.tsx:46-53 |
| Model detail row | Price `$in/$out` or "Free"; input modalities; context as `K`/`M`; "Reasoning" if it has variants | ND detail row | component/model-options.tsx:52-121 |
| Free model test | Cost list non-empty and every `cost.input === 0` | — | component/model-options.tsx:38-40 |
| Recents | Max 10, deduped, newest first | select with `recent: true` | model-preference.ts:51-62 |
| Favorites | Unbounded, newest first | toggle | model-preference.ts:64-72 |
| Preference file | `<state>/model.json` `{recent, favorite, variant, speed}`; file lock in `<state>/locks`, atomic write, directory watch with 50 ms debounce (shared live between TUI processes) | — | model-preference.ts:123-206; context/local.tsx:192 |
| Cycle recent | Walks valid recents, wraps; does not reorder recents | `model.cycle_recent`, `_reverse` | context/local.tsx:473-485 |
| Cycle favorite | Wraps; adds the pick to recents. No favorites: info toast "Add a favorite model to use this shortcut" (3000 ms) | `model.cycle_favorite`, `_reverse` | context/local.tsx:486-514 |
| Variant picker | Title "Select variant"; "Default" plus the model's variants; filter hidden under ND | `variant.list`, `/variants` | component/dialog-variant.tsx:12-42 |
| Variant cycle | Default → first → … → last → Default | `variant.cycle` | model-preference.ts:84-92; context/local.tsx:559-563 |
| Variant memory | Saved per `provider/model` (explicit `"default"` is stored so it can override an agent's variant); a model's speeds share it | — | model-preference.ts:197-201; context/local.tsx:548-558 |
| Speed picker | Title "Select speed"; slower speeds, "Standard", faster speeds; footer `<n>× price` | `speed.list`, `/speed` | component/dialog-speed.tsx:14-47 |
| Speed cycle | slower… → standard → faster… → wrap | `speed.cycle` | model-preference.ts:75-82; context/local.tsx:607-611 |
| Speed memory | Saved per standard model; the model then runs at the last speed used | — | context/local.tsx:275-279, 590-606 |
| Default model (new session) | In-memory per (directory, workspace, agent) choice → agent's model → `--model` → config `model` → first valid recent → first model | — | context/local.tsx:220-255, 270-273 |
| Model in a session | In-memory draft per session+agent → the session's server model (if its agent matches) → new-session default | — | context/local.tsx:318-335 |
| Local vs server | Agent and model choices are client-local drafts. They reach the server on submit: `session.switchAgent` (if different) then `session.switchModel`; a blank Enter commits them too | prompt submit | component/prompt/index.tsx:1337-1366 |
| Draft reconciliation | Draft is cleared when `session.model.selected` / `session.agent.selected` confirm the commit; drafts dropped on `session.deleted` | events | context/local.tsx:378-404 |
| No-model labels | "Connect a provider" / "No provider selected"; missing model shows `<modelID> (unavailable)` | — | context/local.tsx:455-472 |

#### D. Agent picker and cycling

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Agent picker | Title "Select agent", placeholder "Search agents"; rows = id + description | `agent.list`, `/agents` | component/dialog-agent.tsx:10-32 |
| Listed agents | `mode !== "subagent"` and not `hidden` | — | context/local.tsx:80-83 |
| Current agent | Session draft → `--agent` (only while no draft entry exists) → session's agent → last local choice; falls back to the first listed. A hidden agent stays current if the session uses it | — | context/local.tsx:111-122 |
| Set agent | Unknown id: warning toast `Agent not found: <id>` (3000 ms). Remembers the outgoing agent's model for the session | picker | context/local.tsx:123-139 |
| Cycle | Next/previous through the listed agents, wrapping | `agent.cycle`, `agent.cycle.reverse` | context/local.tsx:140-150 |
| Agent colour | Agent's own hex colour, else categorical palette by index (step 200 legacy, 400 ND), deduped, modulo | — | context/local.tsx:99-106, 151-158 |
| Model per agent | Each agent keeps its own model selection per session | — | context/local.tsx:173-179, 337-342 |

#### E. Provider connect and auth

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Integration list | Title "Connect an integration". Categories "Popular" (fixed order: `opencode`, `opencode-go`, `openai`, `anthropic`, `claude-agent`, `github-copilot`, `google`) then "Services" (A–Z). `opencode-go` listed only if it already has a credential; MCP-sourced integrations excluded | `provider.connect`, `/connect`, model picker action | component/dialog-integration.tsx:49-57, 71-80, 112-118, 132-174 |
| Row state | Gutter `✓` (success) when connected. Footer "Sign in required →" (warning), or the connection label, `$ENVNAME`, or "N connections". Env-only: description "Environment only", disabled | — | component/dialog-integration.tsx:95-101, 136-150 |
| Empty states | "No integrations available" / "No integrations found" | — | component/dialog-integration.tsx:163-172 |
| Manage accounts | Shown when credentials exist. Title = integration name; "Add account"; category "Connected accounts" sorted by label. Enter on an account: open its sign-in URL, or re-auth, or `credential.activate` | select integration | component/dialog-integration.tsx:177-240 |
| Rename account | Prompt "Rename account", placeholder "Account name" → `credential.update` | `dialog.integration.rename` (ctrl+r) | component/dialog-integration.tsx:242-266 |
| Remove account | Two-step: row turns destructive with "Press <key> again to confirm" → `credential.remove`. Removing the last one: success toast "Disconnected <name>", dialog closes | `dialog.integration.delete` (ctrl+d) | component/dialog-integration.tsx:220-230, 267-288 |
| Method choice | Title "Connect <name>"; non-key methods first, key last; a single method is opened directly. Types: `key` (label default "API key"), OAuth, `command`, `external`; `env` is not offered | select | component/dialog-integration.tsx:82-86, 295-341 |
| Pre-auth form | `method.form` fields asked one dialog at a time, honouring `when` conditions; hidden fields take their default; cancel aborts | — | component/dialog-integration.tsx:909-941 |
| Form: boolean / options | Select with "Yes"/"No" (order follows default) or option labels, plus "Skip" if optional | — | component/dialog-integration.tsx:943-984 |
| Form: custom choice | Numbered list, last entry "Type your own answer" (inline textarea), then "Skip"; footer `select ↑/↓`, `confirm enter`, `cancel esc` | — | component/dialog-integration.tsx:986-1145 |
| Form: text / number | Prompt with validation error shown in red | — | component/dialog-integration.tsx:1147-1190 |
| Form: multiselect | Rows `[x] label` / `[ ] label`, optional "Type your own answer", "Continue" (disabled while invalid) | — | component/dialog-integration.tsx:1192-1237 |
| Form: external link | "Open link" / "Open link again", "I finished" (disabled until opened); "Opening link…" | — | component/dialog-integration.tsx:1260-1297 |
| API key | Prompt placeholder "API key" → `integration.connect.key`; error shown inline. Input is a plain textarea: no masking in source | — | component/dialog-integration.tsx:552-587 |
| OAuth start | "Starting authorization…" → `integration.oauth.connect`; result mode `code` or auto | — | component/dialog-integration.tsx:609-658 |
| OAuth auto (browser / device) | Shows link, instructions, "Waiting for authorization…". Polls `oauth.status` every 500 ms. Browser is opened only on keypress: `return` (ND) or `o` (legacy). `c` copies the device code if instructions match `/[A-Z0-9]{4}-[A-Z0-9]{4,5}/`, else the URL; toast "Copied to clipboard". Footer "copy code"/"copy link", "open link" | keys | component/dialog-integration.tsx:68, 677-768, 853-907 |
| OAuth paste | When `attempt.paste`: prompt placeholder "Redirect URL"; empty enter opens the link; pasted URL → `oauth.complete`; action "copy link" (`dialog.integration.copy`, tab) | — | component/dialog-integration.tsx:695-706, 771-794 |
| OAuth code | Prompt placeholder "Authorization code" with instructions and link → `oauth.complete` | — | component/dialog-integration.tsx:799-851 |
| OAuth failures | Error toast with server message or "Authorization expired". Browser failure: "Could not open the browser. Copy the URL and continue manually." Leaving the dialog unsettled calls `oauth.cancel` | — | component/dialog-integration.tsx:677-684, 736, 747-755 |
| Command method | "Starting command…" → `integration.command.connect`; large dialog shows command output, "Waiting for command to finish…", close label "esc close"; polls `command.status` every 500 ms; expiry "Authentication expired"; cancel on close | — | component/dialog-integration.tsx:414-550 |
| External method | "Connecting…" → `integration.connect.external` | — | component/dialog-integration.tsx:363-390 |
| After connect | Invalidates and re-syncs integrations, models, providers; success toast "Connected <name>"; then the model picker scoped to that integration (or close) | — | component/dialog-integration.tsx:1299-1329 |

#### F. Session list, open menu, tabs, pinned, worktrees

##### Session list

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Dialog | Title "Sessions" (+ " for <project>" when scoped), size large, placeholder "Search sessions" / "Search sessions in <project>" | `session.list`, `/sessions` | component/dialog-session-list.tsx:197-215 |
| Search | Server-side: 150 ms debounce → `session.list({search, limit: 50, order: "desc", parentID: null, archived: false, …scope})`. Local title-substring filter is the fallback | type | component/dialog-session-list.tsx:41, 52-112 |
| Status strings | "Searching sessions…", "Loading sessions…", "Could not search sessions. Change the search to try again.", "Could not load sessions.", "No sessions found", "No sessions available" | — | component/dialog-session-list.tsx:113-124 |
| Scope toggle | All projects ↔ current directory; persisted in storage `session-list` `{allProjects}` (initial: `tabs.scope !== "cwd"`). Footer hint "current directory" / "all projects" `ctrl+a` | `ctrl+a` | component/dialog-session-list.tsx:43-46, 225-236, 300-303 |
| Grouping | "Pinned" (only when tabs are off), "Today", otherwise `Date.toDateString()` of last update | — | component/dialog-session-list.tsx:144-195 |
| Row | Title with timestamp fallback; footer = worktree basename (≤25 chars) when outside the project root; gutter `!` permission / `?` question (warning, bold), spinner when it or a child runs, else quick-slot number | — | component/dialog-session-list.tsx:155-185, 314-332 |
| Pin | Toggle pin; hidden when tabs are enabled | `session.pin.toggle` (ctrl+f) | component/dialog-session-list.tsx:257-262 |
| Delete | Two-step: row turns destructive, title "Press <key> again to confirm"; moving the cursor cancels. Failure toast `Failed to delete session: …` | `session.delete` (ctrl+d) | component/dialog-session-list.tsx:168-175, 251, 263-289 |
| Rename | Prompt "Rename session", placeholder "Session title" → `session.update`; failure toast `Failed to rename session: …` | `session.rename` (ctrl+r) | component/dialog-session-list.tsx:290-298; component/dialog-session-rename.tsx:7-37 |
| Limits | Fixed `limit: 50`; no pagination, no preview pane | — | component/dialog-session-list.tsx:73 |

##### Open menu and worktrees

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Open menu | Title "Open", placeholder "Search sessions and projects…", size large, categories "Sessions" and "Projects", `alt+up/down` between sections | `open.menu`, `/open` | component/dialog-open.tsx:325-353 |
| Recent sessions | `RECENT_LIMIT = 8` (more if needed to show every session awaiting input). Open tabs are excluded unless awaiting input. Order: awaiting input first, then newest. A query widens to all loaded sessions | — | component/dialog-open.tsx:27, 160-176, 198-208 |
| Session by ID | A query matching `/^ses_[0-9A-Za-z]{26}$/` fetches that session directly | type id | component/dialog-open.tsx:141-151 |
| Session row | Footer `<project · dir> · <age>` (age: `now`, `Nm`, `Nh`, `Nd`, `Nmo`, `Ny`); gutter `!`/`?`/spinner, or `▪` if it is an open tab | — | component/dialog-open.tsx:209-236, 498-509 |
| Projects | Deduped by canonical path; footer = home-abbreviated path, plus ` →` for git projects; `●` marks the current one. Select → home route in that directory | enter | component/dialog-open.tsx:238-272, 436-447 |
| Worktrees view | `right` on a git project → title "<Project> / Worktrees", placeholder "Search worktrees…"; `left` or esc returns | right / left | component/dialog-open.tsx:277-323, 385-419 |
| New worktree | Prompt "<Project> / New worktree", placeholder "Worktree name (optional)", "Leave blank for a random name.", busy "Creating worktree…" | `ctrl+n` in worktrees view | component/dialog-open.tsx:416, 451-482 |
| Open-menu status | "Refreshing sessions and projects…", "Loading worktrees…", "Could not refresh sessions and projects.", `No matches · search all sessions with <key>`, "No recent sessions or projects" | — | component/dialog-open.tsx:354-384, 421-435 |
| Worktrees dialog | Title "Worktrees", size xlarge, categories "Current" / "Other"; rows are worktree roots plus session subdirectories, left-truncated | session move command | component/dialog-workspaces.tsx:126-200, 325-342 |
| Move session | `session.move({sessionID, directory})`; only on a session route | `dialog.move_session.move` (ctrl+m) | component/dialog-workspaces.tsx:313-319, 377-379 |
| New worktree (move) | "Name worktree", placeholder "Worktree name", action "generate name" (legacy "generate one"); input slugified, blank → random slug | `dialog.move_session.new` (ctrl+a); `dialog.worktree.generate` (tab) | component/dialog-workspaces.tsx:307-311; component/dialog-worktree-name.tsx:6-40 |
| Delete worktree | Two-step "Press <key> again to confirm"; only managed worktrees. If the server requires force: dialog "Delete worktree?" / "This worktree has file changes. Do you want to delete it anyway?" (confirm `d`). Failure toast "Failed to delete worktree" | `dialog.move_session.delete` (ctrl+d) | component/dialog-workspaces.tsx:226-305, 386-395 |
| Refresh worktrees | `worktree.refresh`; also auto-refreshed once on open and on `worktree.updated` | `dialog.move_session.refresh` (ctrl+r) | component/dialog-workspaces.tsx:95-108, 396-401 |
| Worktree strings | "Loading worktrees…", "No worktrees available", "No worktrees found", "Could not load worktrees", "Close and reopen Worktrees to try again." | — | component/dialog-workspaces.tsx:343-366 |

##### Pinned sessions / quick switch

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Pinned list | `<state>/session.json` `{pinned: string[]}`; pruned on `session.deleted` | pin toggle | context/local.tsx:618-705 |
| Quick slots | First 9 pinned root sessions that still exist | `session.quick_switch.1`…`9` | context/local.tsx:659-667, 706-711 |
| Gating | Quick-switch commands are disabled while tabs are enabled | — | app.tsx:861-868 |

##### Tabs

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Enablement | `tabs.mode` `off`/`on`/`auto` (legacy `tabs.enabled`). `auto` = on unless `HERDR_ENV=1` or `HC_TERMINAL_ID` is set | config `tabs.mode` | config/index.tsx:296, 333-341 |
| Visibility | Strip shows only with ≥1 tab, not on plugin routes, not under a fullscreen panel | — | app.tsx:633-641 |
| Scope and storage | `tabs.scope` `cwd` (per launch directory) or `global`. Storage key `tabs`: `{global: {tabs, unread}, cwd: {[cwd]: …}}`; `unread` kept empty | config `tabs.scope` | context/session-tabs.tsx:34-50, 73-79, 105-116 |
| Tab model | A tab = root session id + cached title. Child sessions map to their root. Deduped; appended at the end. No tab count limit | navigating to a session | context/session-tabs.tsx:118-139, 213-236; context/session-tabs-model.ts:39-44 |
| Data retention | Session data is kept for open tabs, with `limit: 3` | — | context/session-tabs.tsx:140-146 |
| New tab | Home route counts as the "New session" tab; `add()` navigates home in the configured new-session location | `session.new`, `+` click | context/session-tabs.tsx:147-152, 440-453; context/session-tabs-model.ts:8 |
| Close | Records the tab in the closed stack, then goes to the previous tab in navigation history, else right neighbour, else left, else home | `session.tab.close`, `✕`, middle click | context/session-tabs.tsx:358-384, 454-468; context/session-tabs-model.ts:46-57 |
| Reopen | Pops the most recent closed tab that is not open, restores it at its old index, navigates to it. Closed stack max 25, in memory only | `session.tab.reopen`, context menu | context/session-tabs-model.ts:64-93; context/session-tabs.tsx:469-480 |
| History | In-memory navigation history, max 100 entries | — | context/session-tabs-model.ts:121-146 |
| Cycle | Next/previous wrap. Unread variants visit tabs with unread or attention | `session.tab.next/previous`, `…_unread` | context/session-tabs.tsx:489-500; context/session-tabs-model.ts:104-117 |
| Select by number | Tabs 1–10 | `session.tab.select.1`…`10` | app.tsx:915-922; context/session-tabs.tsx:501-505 |
| Unread | Root session only: `time.idle > time.viewed` (server state). Kind `error` if `outcome === "failed"`, else `activity` | — | context/session-tabs.tsx:123-126, 165-172 |
| Unread acknowledgement | When the terminal is focused and the session is viewed: `session.view({sessionID, idle})`. Retry 250 ms × 2ⁿ, max 5000 ms. Runs even with tabs disabled | automatic | context/session-tabs.tsx:53-55, 238-272 |
| Focus detection | Renderer `focus`/`blur` events; any key press also marks focused | — | context/session-tabs.tsx:95-103 |
| Status fields | `attention`: permission beats question (any family member). `busy`: any member running or with non-synthetic pending input. `renaming`, `promptPulse` | — | context/session-tabs.tsx:162-187 |
| Prompt pulse | Counter bumps when a user message is enqueued in a background tab | event `session.inbox.enqueued` | context/session-tabs.tsx:342-349 |
| Deleted elsewhere | `session.deleted` removes the tab and its closed-stack entry; navigates away if it was selected | event | context/session-tabs.tsx:350-356 |
| Prefetch | After 300 ms, messages/pending/permissions/forms are synced for background tabs, one tab at a time | — | context/session-tabs.tsx:53, 294-334 |
| Terminal program status | OSC 7501 records via `renderer.setProgramStatus`: root summary plus one record per pending session (`working` / `blocked` with "Permission needs input" / "Input needs response"; multi: "N sessions need input", "N sessions working") | automatic | context/session-tabs.tsx:189-210; context/program-status.ts:15-75 |
| Horizontal widths | Normal 22, max 32, min 8. If all fit at ≥22 they share space equally (≤32 each). Otherwise the active tab gets up to 22 and the rest ≥8 | — | context/session-tabs-model.ts:33-35, 180-263 |
| Overflow | Hidden-tab counts as `‹N ` and ` N›` (width = digits + 2); the window slides to keep the active tab visible | — | context/session-tabs-model.ts:37; component/session-tabs.tsx:1545-1549, 1751-1755 |
| Add button | ` + ` (3 cells) at the end of the strip; hidden while the new-session tab is active | click | component/session-tabs.tsx:77, 1331, 1756-1785 |
| Indicator cell | Precedence: numbers mode → tab number; `!` permission; `?` question; spinner while running; `+` on the new tab; unread marker `•`; else blank (compact rail: first letter of title) | config `tabs.indicators` `status`/`numbers` | component/session-tabs.tsx:132-203 |
| Indicator options | Spinners `dots` (10 braille frames, 80 ms), `arcs` `◜◝◞◟`, `quadrants` `◴◷◶◵`, `line` `\|/-\\` (120 ms). Unread markers `•`, `●`, `▪`, `■`. These are component props only; defaults `dots` and `•` | — | component/session-tabs.tsx:58-72, 172-180 |
| Indicator colours | Attention `hue.accent[200]`; unread error `text.feedback.error.base`; unread `hue.accent[200]`; running number `hue.interactive[200]` | — | component/session-tabs.tsx:126-130, 1318-1319 |
| Title | Session title → persisted title → "Untitled session"; cut to width with a 4-cell fade at the edge | — | component/session-tabs.tsx:75, 231-239, 1573 |
| Marquee | On hover of an overflowing title: 600 ms delay, then 1 cell per 80 ms, gap ` · `, one cycle, then reset | mouse hover | component/session-tabs.tsx:78-79, 280-334; util/marquee.ts:4 |
| Mouse: select / drag | Left press + release selects. Dragging reorders through a local preview and commits one move on release | mouse | component/session-tabs.tsx:1493-1514, 1666-1670 |
| Mouse: close | `✕` appears at the right of a hovered tab; middle click closes | mouse | component/session-tabs.tsx:1643-1651, 1733-1744 |
| Close hold | After a `✕` click the strip layout is frozen for 5000 ms or until the pointer leaves, so the next tab's `✕` lands under the cursor | mouse | component/session-tabs.tsx:83, 241-278, 1458-1479 |
| Context menu | Right click on a tab: "New session", "Rename", "Copy session ID" (toast "Session ID copied to clipboard"), "Close". Right click on `+`: "Recently closed tabs" (≤10) or "No recently closed tabs". Width 20–50; closes on outside click or `escape`/`ctrl+c` | right click | component/session-tabs.tsx:80, 371-503 |
| Vertical rail | `tabs.layout: vertical`, used only when terminal width ≥ rail width + 64. Default width 42; drag the boundary to resize (min 5, max 72, leaves ≥44 for content); double-click (<300 ms) resets. Stored in storage `layout` `verticalTabsWidth` | config `tabs.layout`; mouse | app.tsx:559-572, 633-634; ui/layout.ts:1-20; ui/pane-resize.ts:49-60 |
| Rail, full | Two rows per tab: indicator + title, then detail `project ⎇ branch` (branch shown only in a worktree off the default branch); "+ New session" row | — | component/session-tabs.tsx:580-593, 1018-1126, 1134-1224; context/session-tabs-model.ts:14-22 |
| Rail, compact | Width < 12: one row per tab, `⌕` search control (opens session list), hover tooltip to the right (≤54 wide) with title and detail | mouse | component/session-tabs.tsx:563-565, 915-965, 1228-1268; component/session-tabs-rail.tsx:20-53; ui/layout.ts:3 |
| Tab motion | Widths, selection and completion animate with `spring({visualDuration: 0.1})`; new tabs grow from width 0; a fully replaced window jumps | — | component/session-tabs.tsx:1379-1436; context/session-tabs-model.ts:159-178 |

#### G. Themes

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Built-in v1 themes (32) | `aura`, `ayu`, `carbonfox`, `catppuccin`, `catppuccin-frappe`, `catppuccin-macchiato`, `cobalt2`, `cursor`, `dracula`, `everforest`, `flexoki`, `github`, `gruvbox`, `kanagawa`, `lucent-orng`, `material`, `matrix`, `mercury`, `monokai`, `nightowl`, `nord`, `one-dark`, `orng`, `osaka-jade`, `palenight`, `rosepine`, `solarized`, `synthwave84`, `tokyonight`, `vercel`, `vesper`, `zenburn` | — | theme/v1.ts:37-70 |
| Built-in v2 themes | `opencode` (default) and `opencode-classic`, from `theme/assets/v2/` | — | theme/index.ts:10-11, 28-38 |
| `system` theme | Generated from the terminal palette; falls back to a custom `system` or `opencode` when no palette is known | theme name `system` | theme/index.ts:48-51 |
| Default and alias | Default `opencode`; name `opencode2` aliases to `opencode` | — | context/theme.tsx:147, 310-312 |
| Priority | defaults < custom files < generated system | — | theme/index.ts:40-52 |
| Custom discovery | `<dir>/themes/*.json` (files or symlinks, sorted) for the global config dir, then `.opencode` in every ancestor from filesystem root down to cwd. Later directories override; theme name = file basename | drop a file | theme/discovery.ts:4-21; util/config-directories.ts:4-6, 38-45 |
| Refresh signal | `SIGUSR2`: palette re-probed at 250 ms and 1000 ms; custom themes re-read at 1000 ms | `kill -USR2` | context/theme.tsx:80-86, 287-297 |
| Format detection | Object with a `theme` key = v1 (migrated to v2 tokens; a different migration under ND). Object with `base` = v2. Anything else is ignored | — | theme/index.ts:63-78, 85-90 |
| v1 format | `{$schema?, defs?, theme}`. 50 colour keys: `primary`, `secondary`, `accent`, `error`, `warning`, `success`, `info`, `text`, `textMuted`, `background`, `backgroundPanel`, `backgroundElement`, `border`, `borderActive`, `borderSubtle`, 12 `diff*`, 14 `markdown*`, 9 `syntax*`. Optional `selectedListItemText`, `backgroundMenu`, `thinkingOpacity` (default 0.6) | — | packages/theme/src/tui/v1.ts:3-76; theme/resolve.ts:38-51 |
| v1 colour values | Hex; a name from `defs` or another theme key; `{dark, light}`; ANSI index 0–255 (fixed xterm table, not the terminal's palette); `"transparent"` or `"none"` → fully transparent. Circular references throw | — | theme/resolve.ts:11-30; theme/color.ts:3-41 |
| v2 format | `{$schema?, base, light?, dark?}` with at least one mode. `base`: `categorical` + full tokens. Each mode: `hue` scales (steps 100–900; `accent`, `interactive`, `neutral` required) plus overrides | — | packages/theme/src/tui/schema.ts:284-325 |
| v2 tokens | `text` (base, muted, faint, selection, action.{primary,secondary,destructive}, formfield, feedback.{error,warning,success,info}), `background` (base, selection, raised.{base,high,max}, action, formfield, feedback), `border.base`, `scrollbar.base`, `diff`, `find`, `syntax` (9), `markdown` (14) | — | packages/theme/src/tui/schema.ts:62-214, 240-282 |
| v2 details | Colour = hex (3/4/6/8 digits), `"transparent"`, or `$reference`. States `$hovered`, `$focused`, `$pressed`, `$selected`, `$disabled`. Surface overrides `@dialog` and `@dialog.@footer` | — | packages/theme/src/tui/schema.ts:14, 27-33, 62-69, 216-219 |
| Startup mode | `renderer.waitForThemeMode(1000) ?? "dark"`, then lock → `renderer.themeMode` → cached palette luminance | — | app.tsx:320; context/theme.tsx:141-150, 196-199 |
| Mode from palette | Default background luminance `0.299r + 0.587g + 0.114b > 0.5` → light | — | theme/system.ts:4-9 |
| Auto switch | Renderer `THEME_MODE` event changes mode when not locked | terminal theme change | context/theme.tsx:274-278 |
| Mode lock | Config `theme.mode` = `dark`/`light` pins; `system` frees. If the theme lacks the requested mode, its first available mode is used | config; `theme.mode.lock`; `theme.switch_mode` | context/theme.tsx:165-172, 252-272, 415-420; app.tsx:1181-1201 |
| System palette query | `renderer.getPalette({size: 16})` after first paint; result cached in storage `system-theme` `{colors}`. Re-probed on terminal sequences `ESC[?997;1n` / `ESC[?997;2n` | theme `system` | context/theme.tsx:139, 191-242, 280-285 |
| System mapping | primary/accent/info = ANSI 6, secondary = 5, error = 1, warning = 3, success = 2; text = default fg; background = default bg with alpha 0; panel/element = generated grays 2/3; borders = grays 6/7/8; diff backgrounds tint bg with green/red at 0.22 (dark) or 0.14 (light) | — | theme/system.ts:11-99 |
| System grays | 12 steps moving from bg towards white (dark) or black (light) by `i/12 × 0.4`; muted text computed from bg luminance | — | theme/system.ts:101-144 |
| Renderer hookup | Sets renderer background and selection colours from tokens | — | context/theme.tsx:335-336 |
| Persistence | Theme name and mode are written to the TUI config (`theme.name`, `theme.mode`), not to state storage | — | context/theme.tsx:256-271, 359-370 |
| Theme picker | Title "Themes", placeholder "Search themes", sorted case-insensitively. Moving the cursor applies the theme; typing applies the first match; closing without confirm reverts | `theme.switch`, `/themes`, Settings → Theme (ND) | component/dialog-theme-list.tsx:7-54 |
| Load failure | Falls back to `opencode` and shows error toast "Failed to load theme: <name>" with the parser message | — | context/theme.tsx:319-326; component/theme-error-toast.tsx:9-17 |
| Surfaces | Dialog content resolves tokens on the `dialog` surface | — | ui/dialog.tsx:49; context/theme.tsx:396-407 |

#### H. Settings dialog and experiments

Behaviour: title "Settings", placeholder "Search settings", threshold 0.7. `left`/`right` step the value; enter steps forward, or under ND opens the picker for Theme. Numbers clamp to min/max. Each change calls `config.update`; changes are ignored while a save is in flight. ND shows the row description under the list. Evidence: component/dialog-config.tsx:388-492. Opened by `opencode.settings`, `/settings`, or a palette search hit.

| Category | Label | Config key | Values (labels) | Dialog default |
|---|---|---|---|---|
| Appearance | Theme | `theme.name` | all theme names | `opencode` |
| Appearance | Color mode | `theme.mode` | system, dark, light | system |
| Appearance | Animations | `animations` | off, on | off (see Q1) |
| Session | Sidebar | `session.sidebar` | hide, auto | auto |
| Session | Scrollbar | `session.scrollbar` | off, on | off |
| Session | Scroll on send | `session.submit_scroll` | bottom ("jump to latest"), keep ("keep position") | bottom |
| Session | Thinking | `session.thinking` | hide, show | hide |
| Session | Markdown | `session.markdown` | source, rendered | rendered |
| Session | Tool grouping | `session.grouping` | none, auto | auto |
| Session | Verbosity | `session.verbosity` | low, medium, high | low |
| Session | Transcript images | `session.image_preview` | off, on | off |
| Session | TPS | `session.tps` | off, on | on |
| Session | New session location | `session.new_location` | launch ("launch directory"), inherit ("active session") | launch |
| Session | Permissions | `session.permissions` | prompt, autoaccept ("auto accept") | prompt |
| Tabs | Mode | `tabs.mode` | off, on, auto | auto |
| Tabs | Scope | `tabs.scope` | cwd ("current directory"), global | cwd |
| Tabs | Layout | `tabs.layout` | horizontal, vertical | horizontal |
| Tabs | Indicators | `tabs.indicators` | status ("status icons"), numbers ("always show numbers") | status |
| Diffs | Layout | `diffs.view` | auto, split, unified | auto |
| Diffs | Wrapping | `diffs.wrap` | none, word | word |
| Diffs | File tree | `diffs.tree` | off, on | on |
| Diffs | Single patch | `diffs.single` | off, on | off |
| Input | Scroll speed | `scroll.speed` | 0.25–10 step 0.25 (2 decimals) | 3 |
| Input | Acceleration | `scroll.acceleration` | off, on | off |
| Input | Mouse | `mouse` | off, on | on |
| Input | Editor context | `prompt.editor` | off, on | on |
| Input | Large pastes | `prompt.paste` | compact, full | compact |
| Input | Image previews | `prompt.image_preview` | off, on | off |
| Input | Leader timeout | `leader.timeout` | 250–10000 step 250 (`N ms`) | 2000 |
| Alerts | Notifications | `attention.notifications` | off, on | off |
| Alerts | Sounds | `attention.sound` | off, on | off |
| Alerts | Volume | `attention.volume` | 0–1 step 0.1 (percent) | 0.4 |
| Alerts | Release highlights | `highlights` | off, on | on |
| Terminal | Window title | `terminal.title` | off, on | on |
| Terminal | Copy behavior | `terminal.copy` | manual, select | select (manual on Windows) |
| Debug | Developer tools | `debug.devtools` | off, on | off |

Evidence for the table: component/dialog-config.tsx:27-382 (36 rows).

| Experiment | Title / description | Config key | Default | Evidence |
|---|---|---|---|---|
| `new-designs` | "New designs" — "Preview the new TUI designs" | `experimental.new-designs` | on | component/dialog-experiments.tsx:20-25; config/index.tsx:416-418 |
| `client-mcp` | "TUI tools" — "Let the agent open terminals in this TUI (requires server support)" | `experimental.client-mcp` | off | component/dialog-experiments.tsx:26-30 |
| `session-find` | "Find in session" — "Search the open session's messages with /find or <leader>f" | `experimental.session-find` | off | component/dialog-experiments.tsx:31-35 |

Experiments dialog: title "Experiments", footer `on`/`off`, enter or `left`/`right` toggles. Only entry point found: the "Experiments" item in the devtools bar. Evidence: component/dialog-experiments.tsx:73-104; component/devtools-bar.tsx:429-437.

#### I. Animations and spinners

Runtime switch: `config.animations ?? true`. Toggle command `app.toggle.animations` (no default key). Evidence: app.tsx:1275-1282.

| Animation | Frames / timing | With `animations: false` | Evidence |
|---|---|---|---|
| Braille spinner | `⠋ ⠙ ⠹ ⠸ ⠼ ⠴ ⠦ ⠧ ⠇ ⠏`, 80 ms per frame | Text `⋯`, or `⋯ <label>` | component/spinner-frames.ts:1; component/spinner.tsx:12-49 |
| Spinner with shimmer | Same frames at 80 ms plus a shimmer sweep over the label | Same `⋯` fallback | component/spinner.tsx:18-21, 42-46 |
| Spinner renderable | Default interval 80 ms; ticks on the renderer's shared animation clock (not a "live" node); per-character colour generator supported | n/a (caller decides) | component/spinner-renderable.ts:31-113 |
| Prompt "working" scanner | Knight-Rider bar: width 8, style `blocks` (`■` active, `⬝` inactive), 40 ms per frame. Cycle = 8 forward + 9 hold + 7 back + 30 hold = 54 frames (2160 ms) | Text `[⋯]` | component/prompt/index.tsx:1713-1730, 1979-1981; ui/spinner.ts:272-329 |
| Scanner colours | 6-step trail from the agent colour: alpha 1.0, 0.9 (brightened ×1.15), then `0.65^(i−1)`. Inactive cells alpha 0.6 (`inactiveFactor`), fading linearly to `minAlpha 0.3` during holds and back during movement | — | ui/spinner.ts:141-244; component/prompt/index.tsx:1716-1728 |
| Scanner `diamonds` style | Glyphs `⬥ ◆ ⬩ ⬪`, inactive `·`; library default (not the prompt's choice) | — | ui/spinner.ts:313-319 |
| Tool-row spinner | Braille frames, 80 ms | `⋯` | routes/session/index.tsx:2374-2376 |
| Interrupt flash | Tween 0.22 s from level 0.75 to 0 when interrupt is armed | No flash | component/prompt/index.tsx:118-131 |
| Generic tween | Default ease smoothstep `p²(3−2p)`; 60 fps shared clock; frame delta capped at 0.05 s | Jumps to target | ui/animation.ts:38, 49-55, 74-89, 181-193, 224 |
| Generic spring | Critically damped; frequency `2π / (visualDuration × 1.2)`; rest thresholds 0.002 | Jumps to target | ui/animation.ts:40-47, 158-179 |
| Shimmer text | 1200 ms loop at 60 fps; front moves `−4 → width+18` with `coast` easing; head 4 cells, tail 18 cells, smootherstep falloff | Not mounted (Spinner falls back) | component/shimmer-text.tsx:11, 25, 37-48 |
| Title shimmer (auto-rename) | While a title is being generated: shimmer 1200 ms loop dimming text by up to 60%; blend in/out 240 ms. On arrival: left-to-right wipe 450 ms with 4-cell feather | Title drawn with DIM attribute while pending; no wipe | component/title-shimmer.tsx:19-22, 112-126, 190-245; component/session-tabs.tsx:1709 |
| Fade-in text | 200 ms left-to-right sweep at 60 fps, 8-cell feather, `coast` easing | Drawn immediately | component/fade-in-text.tsx:15-16, 34-37, 75-83, 108 |
| Tab running sweep | Loop 2800 ms, two fronts half a cycle apart; head 4 cells, tail 18; attack 450 ms, fade-out 500 ms; peak opacity 0.14; 20 fps | No sweep; spinner cell shows static first frame `⠋` | component/tab-pulse.tsx:34-38, 57, 411-420, 689-697; component/session-tabs.tsx:177, 192 |
| Tab completion pulse | 1200 ms, attack 12%, opacity 0.18 | Off | component/tab-pulse.tsx:39-41, 74 |
| Tab edge flash | 800 ms, attack 10%, opacity 0.1; ×2 for a queued-prompt pulse | Off | component/tab-pulse.tsx:42-45, 357-362 |
| Tab unread glow | Ignition 600 ms peaking at 1.5 (attack 30%) then steady; opacity 0.16; tail 12 cells; release 900 ms (first 200 ms drain, swell peak 1.25) | Steady glow shown, no ignition or release | component/tab-pulse.tsx:46-54, 75-89, 378-389 |
| Tab easing helpers | `smootherstep` `p³(p(6p−15)+10)`; `coast` (20% ease-in/out ramps, linear middle) | — | component/tab-pulse.tsx:33, 62-67 |
| Tab indicator fade | Unread marker fades over 0.18 s with a brief brighten | Instant | component/session-tabs.tsx:153-171 |
| Tab number ignition | Level 0.85 → 0 over 0.7 s when running state or prompt pulse changes | Off | component/session-tabs.tsx:214-229 |
| Tab glow text tint | Title/number tint eases over 0.4 s; attention glow dims to 0.7 on the selected tab over 0.2 s | Instant | component/session-tabs.tsx:205-212, 820-833 |
| Title marquee | 600 ms delay, 80 ms per cell, leading-edge fade 0.25 s | Marquee still scrolls; only the fade is instant | component/session-tabs.tsx:78-79, 284, 295-303 |
| Startup loading | Appears after 500 ms, stays at least 3000 ms; bottom-centre chip "Loading plugins…" then "Finishing startup…" | Chip shows `⋯` instead of spinner | component/startup-loading.tsx:5-62 |
| Delayed presence | Generic "show after N ms" helper. Used for the hint "Press <key> to move running work to the background" after 3000 ms of a running shell tool | — | util/delayed-presence.ts:3-34; routes/session/index.tsx:143, 2079-2090 |
| One-cell "seed" spinner | `▪` with brightness levels: intro 80 frames × 40 ms, loop 40 frames × 40 ms (cosine 0.3–1.0); pace slows from 1.25× to 0.5× between 30 s and 60 s | Static `▪` (or the `still` glyph) | ui/one-cell-motion.ts:37-50; component/one-cell-spinner.tsx:45-72 |
| Other one-cell spinners | `block-soft-slide` 100 ms, `block-soft-sweep` 100 ms, `block-low-comet` 40 ms, `block-low-duet` 60 ms, `block-shuttle` 500 ms, `block-bridge` 120 ms, `block-squeeze` 100 ms, `small-toggle` `▫▪` 320 ms, `square-toggle` `□■` 500 ms, `grow-shrink` `▫▫▪■▪` 180 ms, `quadrant-orbit` `▘▝▗▖` 160 ms, `crosshatch` `▧▩▨▩` 240 ms, `density-wave` `░░░▒▓█▓▒` 160 ms; mono fallback `- \ \| /` 120 ms. Used by the mini UI only | Static glyph | ui/one-cell-motion.ts:52-111; ui/subcell.ts:3-37 |
| Launch seed | 21 frames × 40 ms (`▫` ×10 then `▪` ×11), plays once; mini UI only | — | ui/one-cell-motion.ts:104-109 |

#### J. Notifications and sounds

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Master switches | Nothing happens unless `attention.notifications` or `attention.sound` is on (both default off) | config | attention.ts:131; config/index.tsx:311-317 |
| Desktop notification | `renderer.triggerNotification(message, title)`; default title "OpenCode"; title ≤80 chars, message ≤240; ANSI and control characters stripped, newlines collapsed | events below | attention.ts:35-37, 56-63, 141-153 |
| Focus rule | Notifications fire only when the terminal is known to be blurred. Focus state starts `unknown`, which also suppresses them | renderer `focus`/`blur` | attention.ts:78-83, 90-102, 138 |
| Sound rule | Sounds play regardless of focus (`when: "always"`) at `attention.volume` (clamped 0–1) | — | attention.ts:70-76, 154-161; feature-plugins/system/notifications.ts:17 |
| Built-in sounds | `default` and `done` = `bip-bop-01.mp3`; `question` = `bip-bop-03.mp3`; `permission` = `staplebops-06.mp3`; `error` = `nope-03.mp3`; `subagent_done` = `yup-01.mp3` | — | attention.ts:38-45; attention-sounds.bun.ts:2-6 |
| Custom sounds | `attention.sounds.<name>` file path is tried first, then the built-in | config | attention.ts:104-108 |
| Audio backend | OpenTUI `Audio`, created lazily; files cached; all failures are swallowed to debug logs | — | audio.ts:7-43 |
| Question | "Input needs response", sound `question`, title = form title; once per form id | `form.created` | feature-plugins/system/notifications.ts:58-64 |
| Permission | "Permission needs input", sound `permission`; once per request id | `permission.asked` | feature-plugins/system/notifications.ts:65-70 |
| Session done | "Session done", sound `done` (`subagent_done` for a child). Skipped while a direct child is still running | `session.execution.succeeded` / `.interrupted` | feature-plugins/system/notifications.ts:23-32, 46-55, 72-78 |
| Session failed | Error message, sound `error`, plus error toast "Session failed". Skipped for `provider.free-limit` and `provider.go-limit` | `session.execution.failed` | feature-plugins/system/notifications.ts:79-97 |
| Subagents | Subagent sessions never raise a desktop notification, only sounds | — | feature-plugins/system/notifications.ts:11-18 |
| Cross-tab toast | A plugin toast with `sessionID` for a session not in view gets the session title and an "Open" action | — | plugin/api.tsx:126-149 |
| MCP alerts | Warning toast "MCP server needs authentication" / `Connect "<name>" to use its tools.`; error toast `MCP server failed: <name>` / "Run /mcps to view details."; action "Open MCP servers"; once per state change | MCP status | app.tsx:575-603 |
| Usage alerts | Once per model per process: warning `Running low on <model>` (action "View usage") and error `<model> limit reached` (action "Switch model") | selected model's limits | component/usage.tsx:209-252 |

#### K. Connection, reconnect, multi-client

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Transport | One server event stream via `api.event.subscribe`; the first event must be `server.connected` | startup | packages/client/src/solid/connection.ts:97-107 |
| Statuses | `connecting`, `connected`, `reconnecting`, with an attempt counter and last error | — | packages/client/src/solid/connection.ts:5, 44-48 |
| Timeouts | Connect timeout 2000 ms; idle watchdog 45000 ms (server keepalive is every 15 s per the comment) | — | packages/client/src/solid/connection.ts:21-25, 32-35, 81-92 |
| Retry | Fixed 1000 ms delay between attempts; no exponential backoff. The attempt counter resets after a connection that lasted ≥1000 ms | — | packages/client/src/solid/connection.ts:33, 147-182 |
| Managed service | With a managed local service, each disconnect first re-resolves the server (new API/URL/headers); the first retry is immediate | — | packages/client/src/solid/connection.ts:165-175; context/client.tsx:32-42 |
| Event batching | Events are flushed to the UI in batches every 10 ms | — | packages/client/src/solid/connection.ts:65-74 |
| History | Last 50 connection events kept for the debug snapshot | — | packages/client/src/solid/connection.ts:34, 60-63 |
| Reconnect overlay | Full-screen dim (`RGBA(0,0,0,150)`, `zIndex 10000`) with a 48-wide box. Shown after 1000 ms in `reconnecting` or 5000 ms in initial `connecting` | automatic | app.tsx:1421-1442; component/reconnecting.tsx:5-39 |
| Overlay text | Managed: "Restarting service…" / "Your session will resume automatically." Otherwise: "Connection lost…" / "Reconnecting to the server automatically." | — | component/reconnecting.tsx:31-36 |
| Resync after reconnect | Data stores re-sync when status returns to `connected`; server plugin list and the client MCP connection re-run on `server.connected` | — | context/session-tabs.tsx:294-297; plugin/context.tsx:569-570; context/client-mcp.tsx:108 |
| Migration overlay | Polls `experimental.migration.v1.status` every 1000 ms; top-right chip with spinner, label and `n/total`; up to 30 consecutive transient failures tolerated; failure toast "Data migration failed" (10000 ms) | automatic | component/migration-overlay.tsx:13-85 |
| Multi-client: sessions | All session state arrives as server events, so changes by another client appear through the same stores. No presence indicator or "another client is editing" UI was found | — | context/data.tsx:18-27 |
| Multi-client: unread | "Viewed" is server-global; each client reports what its user saw | — | context/session-tabs.tsx:238-240 |
| Multi-TUI: local state | State files are lock-protected, written atomically and watched (50 ms debounce), so tabs, layout, model preferences update live across TUI processes | — | context/storage.tsx:72-90, 114-120 |
| Multi-TUI: tabs | A tab closed by another TUI is not re-admitted; closing it locally still selects a neighbour | — | context/session-tabs.tsx:85-91, 153-161, 212 |
| Client MCP ("TUI tools") | Experiment `client-mcp`: the TUI registers as MCP server `tui` with tools `open_terminal` and `write_terminal`, scoped to the viewed directory; terminals open without stealing focus | config `experimental.client-mcp` | context/client-mcp.tsx:11-105 |

#### L. Plugins, devtools, stats

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Plugin shape | Default export `{id, setup(context)}`; `setup` may return a cleanup. Invalid module: "Invalid V2 TUI plugin module: <spec>" | — | plugin/context.tsx:639-646, 694-695, 741-751 |
| Sources | (1) plugin directories, (2) server plugins that are active with a TUI part, (3) config `plugins` entries (string or `{package, options}`) | — | plugin/context.tsx:96-103, 290-309 |
| Plugin directories | `<global config>/plugins` and `<dir>/.opencode/plugins` from the project root (nearest `.git`/`.hg` ancestor) down to cwd; each sub-directory (or symlink to one) is a plugin, sorted by name | drop a folder | plugin/discovery.ts:8-53; util/config-directories.ts:8-30 |
| Entry point | The package's `tui` entry via `Host.resolve(target).tui`; packages without one are skipped | — | plugin/context.tsx:670-671; packages/plugin/src/host.ts:15, 58 |
| Config directives | `-<selector>` disables matching plugins; a selector (`*`, `<prefix>.*`, exact id) enables built-ins. Config always wins over manual toggles on the next reconcile | config `plugins` | plugin/context.tsx:321-330, 419-422, 648-650 |
| Hot reload | Sources are watched; change events are debounced 100 ms into one serialized reconcile. Missing paths are polled every 500 ms. Unchanged plugins are not restarted | edit a plugin | plugin/context.tsx:255-263, 400-423; plugin/watch.ts:100 |
| Failure handling | A failed import or setup keeps the previous version running ("(previous version still active)"). New failures toast `Plugin failed: <target>` / "Run /plugins to view details." with action "Open plugins" | — | plugin/context.tsx:367-388, 446-456, 472-485 |
| Render isolation | Every slot, route and dialog is wrapped in an error boundary: toast title "Plugin", message `<id> crashed in <where>: <error>`. Bare text outside `<text>` is rejected | — | plugin/api.tsx:450-486 |
| Stalled operations | A setup/cleanup/load step taking >5000 ms logs a warning | — | plugin/context.tsx:118-121 |
| API: basics | `options`, `location`, `app {version, channel}`, `renderer`, `client`, `data`, `attention`, `theme`, `themeMode` | — | plugin/api.tsx:170-185 |
| API: keymap | `layer(factory)`, `dispatch`, `shortcuts(id)`, `commands`, `pending`, `active`, `mode` | — | plugin/api.tsx:197-217 |
| API: storage | `store(key, {initial})` and `memory(key, …)`, namespaced `plugin.<id>.<key>` | — | plugin/api.tsx:218-221 |
| API: dialogs | `ui.dialog.show`, `set({size, centered})`, `clear`, `alert`, `confirm` (true/false/undefined), `prompt`, `select` (options, search, actions) | — | plugin/api.tsx:347-448 |
| API: toast | `ui.toast.show({title, message, variant, duration, sessionID})`; default variant `info` | — | plugin/api.tsx:126-150 |
| API: routes | `ui.router.register({name, render})`, `navigate`, `current`; duplicate name throws "Route already registered: <name>" | — | plugin/api.tsx:228-247 |
| API: panel | `ui.panel.open(name, {presentation})` (session routes only), `close`, `current` | — | plugin/api.tsx:248-262 |
| API: tabs | `ui.tabs.enabled`, `list`, `open`, `focus`, `move`, `close` | — | plugin/api.tsx:263-299 |
| API: model | `ui.model.current()`, `ui.model.variant.list/set` | — | plugin/api.tsx:300-315 |
| API: misc | `ui.format.path` (home-abbreviate); `markdown.registerCodeBlockRenderer(language, render)` | — | plugin/api.tsx:186-196, 225-227 |
| API: slots | `ui.slot({<placement>: path, render})` with exactly one of `prepend`, `append`, `before`, `after`, `replace` | — | plugin/api.tsx:62, 316-330 |
| Slot paths | `app`, `home.footer`, `home.footer.status`, `prompt.footer`, `prompt.footer.status`, `prompt.footer.file`, `session.composer.top`, `session.panel`, `sidebar.content`, `sidebar.footer` | — | packages/plugin/src/tui/context.ts:196-207 |
| Slot mounts | app.tsx:1508; routes/home.tsx:110; feature-plugins/home/footer.tsx:95; component/prompt/index.tsx:1964, 1965, 2032; routes/session/index.tsx:1752; component/panel-host.tsx:36; routes/session/sidebar.tsx:70, 75 | — | (listed) |
| Slot rules | Order = plugin enable order. `replace`: last enabled wins; an ancestor replacement suppresses everything inside it. A claim on an unmounted path appends to the nearest mounted ancestor; replacements of missing paths are dropped | — | plugin/structure.ts:60-151 |
| Panel presentation | Side panel when the session area is ≥108 columns, otherwise forced fullscreen; `toggleFullscreen` | — | context/panel.tsx:11-42; ui/layout.ts:5-9 |
| Built-ins: home / prompt | `opencode.home.footer` → append `home.footer`. `opencode.prompt.footer` → append `prompt.footer`. `opencode.btw` → append `prompt.footer.status`, command `session.aside` (`/btw <text>`) | — | plugin/builtins.ts:17-35; feature-plugins/home/footer.tsx:107-114; feature-plugins/prompt/footer.tsx:137-141; feature-plugins/prompt/btw.tsx:24-58 |
| Built-ins: sidebar | `opencode.sidebar.context`, `.limit`, `.mcp`, `.todo` → append `sidebar.content`; `opencode.sidebar.footer` → append `sidebar.footer` | — | feature-plugins/sidebar/context.tsx:44-48; limit.tsx:39-43; mcp.tsx:95-99; todo.tsx:50-54; footer.tsx:116-122 |
| Built-ins: system | `opencode.notifications` (events only). `opencode.plugins` (`plugins.list`, `/plugins`). `opencode.stats` (route `stats`, `stats.open`, `/stats`). `opencode.diffs` (append `session.panel`, a route, `diff.open`, `/diff`, `diff.*` commands). `opencode.merman` and `opencode.latex` (markdown code-block renderers; latex handles `latex` and `math`). `opencode.storybook` only when `OPENCODE_STORY` is set | — | plugin/builtins.ts:26-34; feature-plugins/system/plugins.tsx:331-356; stats.tsx:182-216; diff-viewer.tsx:1317-1378; packages/latex/src/plugin.ts:4-12; packages/merman/src/plugin.ts:5-8 |
| Plugin manager | Title "Plugins", size large, categories "TUI" and "Server". Built-in plugins hidden unless failed or toggled with `ctrl+a` ("show internal"/"hide internal") | `plugins.list`, `/plugins` | feature-plugins/system/plugins.tsx:44-112, 187-207 |
| Manager rows | Footer: status when not active, `local`, version (7-char hash), `update available`, or `updating`. Gutter `x` for failed, spinner while updating | — | feature-plugins/system/plugins.tsx:98-109, 306-320 |
| Manager actions | Enable/disable a TUI plugin (`plugins.toggle`, return). "view error" (`dialog.plugins.error`, space; or enter on a failed row) opens error details. "update" (`dialog.plugins.update`, ctrl+u) for outdated server packages. "check for updates" (`dialog.plugins.check`, ctrl+r) | keys | feature-plugins/system/plugins.tsx:124-180, 209-253 |
| Error details | Title "TUI plugin error" / "Server plugin error"; `escape` back, `c` copy details, `i` investigate | — | feature-plugins/system/plugins.tsx:257-269; component/dialog-error-details.tsx:58-68 |
| Stats page | Full-screen route. Header "opencode / stats" + month range; logo (hidden under 38 rows); total tokens as 5-row block digits with "TOKENS"; activity calendar (`■` active, `·` empty, 4 shades); metrics "best streak" (days), "active days", "sessions"; footer "opencode.ai". Data: `experimental.session.stats` from 1 January of the current year. `escape` goes back | `stats.open`, `/stats` | feature-plugins/system/stats.tsx:30-180; stats-data.ts:4-18 |
| Stats strings | "Gathering your stats…", "Could not load stats. Reopen /stats to try again.", "Your last N weeks" | — | feature-plugins/system/stats.tsx:117, 170-173 |
| Devtools bar | One row at the bottom. Shown when `debug.devtools` is true, or by default on channel `local`; hidden on the stats route | config `debug.devtools` | app.tsx:500, 1515-1516 |
| Devtools items | Click toggles a 42-wide popup: "Server", "UI", "Theme", "Tools"; "Experiments" opens that dialog. `escape`/`ctrl+c` or an outside click closes | mouse | component/devtools-bar.tsx:63-104, 245-437, 476-485 |
| Devtools: Server | Icon `✓` connected, `↻` reconnecting, `×` after ≥3 attempts. Rows Status, Reconnect, Last error, Version, PID, Address | — | component/devtools-bar.tsx:271-292, 587-591 |
| Devtools: UI | Sampled every 2000 ms, kept 30 s. Event-loop p99 delay, CPU %, RSS MB. Status from the last 6 s: ≥100 ms "high" `●`, ≥20 ms "medium" `⦿`, else "normal" `○`. Toggle "[x] Debug overlay" | — | component/devtools-bar.tsx:21-24, 110-141, 318-338, 569-585 |
| Devtools: Theme | Name, Mode, theme init time; "Switch to <mode>" | — | component/devtools-bar.tsx:343-355; context/theme.tsx:39, 332 |
| Devtools: Tools | "Write debug snapshot" → `<tmpdir>/opencode-debug-<uuid>.json` (mode 0600) with backend, session, last 100 events, MCP, plugins, theme. Toggles "Time to first draw" (`debug.timing`), "Turn token usage" and "(verbose)" (`debug.turn_tokens`). Plus any registered devtools groups | mouse | component/devtools-bar.tsx:143-229, 359-426 |
| Devtools registry | `DevTools.register({id, title}).set(key, value)` publishes key/value groups | code | devtools/index.ts:13-41 |

#### M. Status, debug, usage, MCP, pair dialogs

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Status dialog | Title "Status". "No MCP servers" or "N MCP server(s)" with a coloured `•` per server and text: "Connected", the error, "Disabled in configuration", or `Needs authentication: <error>` | `opencode.status`, `/status` | component/dialog-status.tsx:6-49 |
| Debug dialog | Title "Debug", description "Share this when reporting an issue", size large. Rows: Version `<version> (<channel>)`, Date (ISO), OS, Terminal (`TERM_PROGRAM` + version, " in tmux"/" in screen"), Session ID, Model | `opencode.debug`, `/debug` | component/dialog-debug.tsx:26-36, 63-88; util/system.ts:3-23 |
| Debug copy | Copies all rows as `Label: value` lines; toast "Debug info copied to clipboard"; footer becomes "✓ copied" | `c` (ND) or `return` (legacy) | component/dialog-debug.tsx:38-61 |
| Usage dialog | Title "Usage", description `Workspace: <name> · Resets <when>`, placeholder "Search models". Rows = models with limits, A–Z; the selected row shows `$X left` (red when out). Enter opens the per-model view | `usage.show`, `/usage` | component/usage.tsx:71-136 |
| Usage states | Signed out: "Sign in to OpenCode Console with /connect to see your workspace's usage limits." Loading: "Loading…". None: "No limits apply to your models. Paid models stop only if the workspace runs out of credits." | — | component/usage.tsx:112-133 |
| Usage per model | Header `Usage › <model>`; `$X remaining`, `Resets <when>`; "Limits" list (`•` binding limit, `-` others): `$spent used of $limit` plus scope ("Only you", "Everyone in <workspace>", "You and others", `· All models` …) | enter on a row | component/usage.tsx:139-207; util/usage-limits.ts:123-144 |
| Usage levels | `reached` (limit hit or ≤0 left); `out` (< one full-context request); `low` (< three); else `plenty`. Full-context request cost = context/1M × input price | — | util/usage-limits.ts:65-71 |
| Usage formats | Dollars: whole amounts without cents, `<$0.01` for slivers. Reset: `<time> today`, `<Mon D>`, or `<Mon D>, <time>` | — | util/usage-limits.ts:74-92 |
| Prompt limit label | Nothing while plenty; else `$X left` or "Limit reached" | — | component/usage.tsx:62-68; component/prompt/index.tsx:1642 |
| Limit notice in transcript | Titles: `OpenCode Go <limit> usage limit reached`, `<model> usage limit reached`, "Usage limit reached", `<workspace> is out of credits`; body ends "Switch … with <key> to continue."; Go adds a link to the console Go page | failed turn | component/usage.tsx:255-329 |
| MCP dialog | Title "MCP servers", placeholder "Search MCP servers", sorted by name. Footer status: "Connecting …", "Connected ✓" (bold, success), "Failed !" (error), "Sign in required →" (warning), "Disabled ○" (muted) | `mcp.list`, `/mcps` | component/dialog-mcp.tsx:20-34, 44-81, 145-165 |
| MCP toggle | Action title follows state: "disconnect", "retry", "sign in", "connect". Calls `experimental.mcp.connect` / `.disconnect` | `dialog.mcp.toggle` (space) | component/dialog-mcp.tsx:85-91, 119-138 |
| MCP enter | Needs-auth server with an integration → the integration auth flow, then back to this dialog. Failed server → error details ("view error" hint) | enter | component/dialog-mcp.tsx:93-115, 164-180 |
| Pair dialog | Title "Pair", large, centred. Calls `server.info` + `server.pair`. "Open a link to connect. Links work once and expire in N minutes." Shows "This device" localhost link, "Links" list, and a QR code of the first link. Side-by-side at ≥96 columns | `server.pair`, `/pair` | component/dialog-pair.tsx:11-88 |
| Pair hints | Loopback-only server: "Run `opencode service set hostname 0.0.0.0` to access the service remotely." Loading: "Loading server information…". Error: "Could not load server information" / "Close and reopen Pair to try again." | — | component/dialog-pair.tsx:69-73, 94, 111-118 |
| Go upsell | Shown when a turn fails with `provider.free-limit`, the prompt is empty and restored, no dialog is open, not dismissed forever, and not shown in the last 24 h (storage `go-upsell`). Title "Free limit reached"; "You've used today's free messages." (+ reset time); "OpenCode Go gives you reliable access to the best open-source models for $10/month."; actions "don't show again", "dismiss", "subscribe" (opens `https://opencode.ai/go`, then a connect flow) | automatic | routes/session/index.tsx:649-767; component/dialog-go-upsell.tsx:23-24, 72-73, 144-170 |

#### N. Update flow

| Feature | Behaviour | Invoked by | Evidence |
|---|---|---|---|
| Sources | Client-side updater (subscribe/check/apply) and server events `installation.update-available` / `installation.updated` | — | context/update-notification.tsx:19-27, 126-150 |
| Home banner | Centred, clickable, fades in: `/update to install v<ver>`, `/exit restart to use v<ver>`, or "remote server update available" | automatic | routes/home.tsx:128-172 |
| Banner click | Remote: dismiss. Installed: exit. Otherwise open the update dialog | mouse | routes/home.tsx:153-157 |
| Dedupe | Each `<source>:<version>` is remembered after "Skip" in storage `update-notifications` (last 100) and not shown again | — | context/update-notification.tsx:39-67 |
| Update dialog | Centred. Titles "Update", "Update available", "Updating OpenCode". Buttons "Skip" plus "Update" or "Restart"; `left`/`right`/`tab`/`shift+tab` move, `return` confirms | `opencode.update`, `/update` (only when an updater exists) | component/dialog-update.tsx:43-103; app.tsx:1105-1115 |
| Update states | "Checking for updates…" (spinner); "An update is available. After installing, you'll be prompted to restart OpenCode."; `Installing OpenCode <ver>…`; "Update successful! Restart closes OpenCode, then run opencode to use the new version."; "OpenCode is already up to date."; unavailable message; error text in red | — | component/dialog-update.tsx:105-140 |
| Restart | "Restart" just exits the TUI; the exit banner tells the user to run `opencode` | — | context/update-notification.tsx:99-103 |
| Release highlights | Dialog `What's new in <version>` with title + body items (backticks highlight code). Scroll `up`/`k`, `down`/`j`, `pageup`, `pagedown`, `home`, `end`; `return` closes | `opencode.highlights`, `/highlights`; automatic | component/dialog-highlights.tsx:11-87 |
| Highlights auto-show | Once per stable `x.y.z` version newer than the last seen (storage `highlights` `{seen}`), only on an idle home screen at startup, not with `--prompt`/`--continue`/`--session`, and not when `highlights: false`. A first-ever run records the version silently | automatic | app.tsx:748-770; util/highlights.ts:17-51 |

#### O. Persistence and exit epilogue

| Feature | Behaviour | Evidence |
|---|---|---|
| Storage location | `<state>/<channel>/tui/<key>.json`; locks in `<state>/<channel>/locks` | context/storage.tsx:48-58 |
| Storage semantics | Read synchronously with the given initial value as fallback; updates take a file lock, re-read, mutate, write atomically (`.tmp` + rename, 20 retries of 10 ms on Windows-style errors); directory watch reloads all entries after 50 ms | context/storage.tsx:62-90, 114-120; util/persistence.ts:22-41 |
| Memory store | `storage.memory(key)` is in-process only and survives plugin hot reloads | context/storage.tsx:95-102 |
| Storage keys | `tabs`, `layout` (`verticalTabsWidth`, `paneWidth`, `terminalWidth`), `session-list`, `system-theme`, `highlights`, `update-notifications`, `go-upsell`, `directory-recents`, `session-terminal-selection`; plugin keys `plugin.<id>.<key>` (for example `view`, `getting-started`) | grep of `.store(` call sites; plugin/api.tsx:219 |
| Files directly in `<state>` | `model.json`, `session.json` (pinned), `prompt-history.jsonl`, `frecency.jsonl`, `prompt-stash.jsonl` | context/local.tsx:192, 627; prompt/history.tsx:104; prompt/frecency.tsx:42; prompt/stash.tsx:40 |
| Config-backed | Theme name/mode and every Settings row are written to the TUI config through `config.update` | context/theme.tsx:256-271; component/dialog-config.tsx:446-455 |
| TUI args | `model`, `agent`, `prompt`, `continue`, `sessionID`, `newSessionID`, `fork`, `auto`. The prompt and new-session id are consumed once | context/args.tsx:4-37 |
| Exit | `useExit()` is a function supplied by the host | context/exit.tsx:3-8 |
| Epilogue content | Printed only if there is a session or an installed update. Lines: the ASCII wordmark (indented 2), blank line, optional update line, optional session rows | util/presentation.ts:29-42 |
| Epilogue update line | `  Run opencode to use <version>` ("opencode" and version bold, rest grey) | util/presentation.ts:35-36 |
| Epilogue session rows | Label padded to 10 columns in grey (`ESC[90m`), value bold: `  Session   <title>` and `  Continue  opencode -s <sessionID>` | util/presentation.ts:31, 38-40 |
| Epilogue source | The session route sets `{title, sessionID}` and clears it on unmount | routes/session/index.tsx:201-203 |

#### P. Accessibility-relevant

| Feature | Behaviour | Evidence |
|---|---|---|
| Motion switch | `animations: false` replaces spinners with `⋯` / `[⋯]` and disables sweeps, fades and springs (see section I) | component/spinner.tsx:26-27; ui/animation.ts:75-78 |
| No motion auto-detection | No `NO_COLOR`, reduced-motion, screen-reader or contrast handling found (grep for those terms returned nothing in the non-mini TUI source) | grep |
| Non-colour status cues | Glyphs alongside colour: `!` permission, `?` question, `✓` connected, `x` failed, `•` unread, "Connected ✓", "Failed !", "Disabled ○" | component/dialog-session-list.tsx:326; component/dialog-mcp.tsx:22-33 |
| Numbers instead of icons | `tabs.indicators: numbers` always shows tab numbers | component/session-tabs.tsx:174 |
| Mouse optional | `mouse` setting; every dialog action also has a key shown in the footer | component/dialog-config.tsx:260-269; ui/dialog.tsx:283-288 |
| Light/dark | Follows the terminal, lockable; transparent backgrounds supported | context/theme.tsx:274-278; theme/resolve.ts:14 |
| Terminal status | Blocked/working state published through OSC 7501 for terminals that surface it | context/program-status.ts:15-43 |
| Text widths | Truncation and tab layout use grapheme segmentation and display width | util/locale.ts:36-62 |
| Colour-only cues | Unread glow, running sweep and agent colours have no text alternative beyond the indicator glyph | component/session-tabs.tsx:126-130 |

#### Q. Surprises

| # | Finding | Evidence |
|---|---|---|
| 1 | The Settings dialog shows Animations as "off" when unset (`default: false`), but every runtime consumer treats unset as on (`config.animations ?? true`). The first change in Settings writes `true` | component/dialog-config.tsx:50-58, 408; component/spinner.tsx:26 |
| 2 | The dialog "stack" never holds more than one entry; `replace` is the only way in | ui/dialog.tsx:468-487 |
| 3 | The theme picker's live preview calls `themes.set`, which writes `theme.name` to config on every cursor move and again on revert | component/dialog-theme-list.tsx:20-36; context/theme.tsx:359-370 |
| 4 | API keys are typed into a plain, unmasked textarea | component/dialog-integration.tsx:566-586; ui/dialog-prompt.tsx:159-173 |
| 5 | A new toast replaces the visible one instead of queueing, unless the visible one is hovered | ui/toast.tsx:167-175 |
| 6 | Eleven `which-key.*` keybinds are defined and documented, but nothing in the repo implements the panel | config/keybind.ts:299-309 |
| 7 | Keybind `model.dialog.usage` (ctrl+u) has no consumer; the model dialog only registers `provider` and `favorite` actions | config/keybind.ts:167; component/dialog-model.tsx:210-230 |
| 8 | `theme/assets/opencode.json` (v1) is not loaded by the theme modules; `opencode` comes from `assets/v2/`. Only tests import the v1 file | theme/v1.ts:37-70; theme/index.ts:10-11 |
| 9 | Cycling recents does not reorder the recents list; cycling favorites does add to recents | context/local.tsx:473-514 |
| 10 | Page up/down in select dialogs moves ±10 with wrap-around | ui/dialog-select.tsx:413-417, 510-524 |
| 11 | Reconnect uses a fixed 1 s delay with no backoff | packages/client/src/solid/connection.ts:33, 181 |
| 12 | Tabs default to off inside herdr (`HERDR_ENV`, `HC_TERMINAL_ID`) | config/index.tsx:336-338 |
| 13 | Unread acknowledgement is sent even with tabs disabled, and depends on terminal focus reporting | context/session-tabs.tsx:238-248 |
| 14 | OAuth "auto" mode never opens the browser by itself; the user must press enter (or `o`) | component/dialog-integration.tsx:708-716, 746 |
| 15 | In legacy designs, esc on a confirm dialog closes without calling `onCancel` (plugin `confirm` resolves `undefined`, not `false`) | ui/dialog-confirm.tsx:45; plugin/api.tsx:368-383 |
| 16 | The devtools bar is on by default for channel `local` | app.tsx:500 |
| 17 | The Experiments dialog has no command; it is reachable only from the devtools bar | component/devtools-bar.tsx:429-437 |
| 18 | Marquee scrolling ignores `animations: false` (only its fade respects it) | component/session-tabs.tsx:280-303 |

#### Not found / uncertain

- **which-key panel**: no implementation in the repo. `@opentui/keymap` sources are not vendored, so anything it provides internally (leader timing internals, pending-sequence display) is unverified.
- **Notification escape sequence**: the TUI calls `renderer.triggerNotification`; which OSC (9 / 777 / 99) or bell it emits is inside `@opentui/core`, not in this repo. No bell (`\x07`) use found in the TUI source.
- **`attention.sound_pack`**: resolved to `opencode.default` in config but no consumer found.
- **Theme mode detection mechanism** (OSC 11, mode 2031): done inside OpenTUI (`waitForThemeMode`, `THEME_MODE`, `getPalette`). Only the `?997;1n` / `?997;2n` handler is in TUI source.
- **v1→v2 migration mapping** (`packages/theme/src/tui/v1-migrate.ts`, `v1-migrate-new-designs.ts`), `resolve.ts`, `expand.ts` and the syntax scope rules in `syntax.ts`: not read line by line. "Selected foreground contrast" logic was not located.
- **Tab spinner / unread-marker choice**: props exist with four options each, but no config key selecting them was found (storybook only).
- **Go upsell**: read the trigger and main strings; the subscribe/connect sub-flow (`dialog-go-upsell.tsx:197-448`) and `go-upsell-art.ts` were only skimmed.
- **Plugin `Context` type file** (`packages/plugin/src/tui/context.ts`): only the `SlotMap` section was read; the API table is from the implementation in `plugin/api.tsx`.
- **Feature plugins** (home footer, prompt footer, btw, sidebar *, diff viewer, storybook): only their registrations were extracted, not their UI.
- **`component/devtools-bar.tsx`**: read with styling lines filtered out; colours not reported.
- **`component/retry-provider.tsx`, `component/logo.tsx`, `logo.ts`, `component/dialog-error-details.tsx`**: not read in full (error-details keys taken from a grep).
- **CLI flag names** mapping to `Args` fields live outside the TUI package and were not traced.
- **Multi-client awareness**: no presence or conflict UI found in the files read; behaviour when another client drives the same session is inferred only from the shared event stream, not from an explicit code path.
- **Session list preview / pagination**: none found; fixed `limit: 50`.

### 2.8 Hands-on observations (interactive TUI, isolated)

**Observed** in `tmux -L craft-tuires-opencode`, 140x45, `opencode v2.4.3`, one private `--standalone` server, model
`gpt-6-luna` through the local Anthropic-compatible gateway. The machine load average was about 40, so every
screen took 3 to 8 seconds to settle; timings below are not representative of OpenCode itself. Captures are plain
text (`docs/research/tui/captures/opencode/NN-*.txt`; ANSI colour was not recorded, so colour claims stay
source-derived). Only tiny synthetic prompts were sent, in a throw-away git repository.

| # | Observation | Capture |
|---|---|---|
| 1 | **Home screen**: block-letter logo, a left-barred composer card with a rotating example placeholder (`Ask anything… "Fix broken tests"`, other runs showed `"Fix a TODO in the codebase"` and `"What is the tech stack of this project?"`), a line `Build · gpt-6-luna Local Gateway` (agent, model, provider) inside the card, a footer with `<cwd>:<branch>` on the left and `shift+tab agents  ctrl+p commands` on the right, the version (`2.4.3`) in the corner. | `01-home-140x45` |
| 2 | **Session screen at 140 columns**: a tab strip on the first row (`Single-word reply request  +`), transcript on the left, a right **sidebar** with the session title and a `Context` block (`5,591 tokens`, `3% used`), a left-barred composer card at the bottom, a footer with `5.6K (3%)  ctrl+p commands` and the `<cwd>:<branch>`. User messages carry a left bar; assistant text is unframed; each finished turn ends with a dim footer `Build · gpt-6-luna · 7.3s · 43.9 tok/s` (agent, model, duration, tokens per second). | `02-first-turn-140x45` |
| 3 | **Busy state**: the footer left shows a bar-style progress meter and `esc interrupt` (`■■⬝⬝⬝⬝⬝⬝ esc interrupt`); the composer stays editable. | `11-permission-always-stage` |
| 4 | **Slash popup**: typing `/` opens a ten-row scrolling list above the composer, each row `/name  description`; filtering is fuzzy on name, aliases and description (typing `s` ranks `/skills /stats /status /sessions /settings` first, then others that merely contain the letter). 50 names were seen (below). | `03-slash-popup` |
| 5 | **Command palette** (`ctrl+p`): dialog `Search commands`, grouped (`Suggested`, `Prompt`, `Session`, …), each row with its binding written in leader notation (`ctrl+x l`); entries without a binding are shown bare (`Open settings`, `Fork session`, `Manage workspaces`); toggles show state (`Verbosity: Low`, `Hide sidebar`). | `05-command-palette` |
| 6 | **Agent switch**: `shift+tab` flips `Build` to `Plan` in the composer card; the transcript gets a persistent row `Switched agent from Build to Plan` and a second row `◈ Instructions updated: core/agent`. In Plan, asked to write a file, the model answered it cannot create files and told the user to switch agents. Switching back wrote the file with no prompt (this run's config had no `ask` rule at that moment). | `06-agent-shift-tab`, `07-plan-write-attempt`, `08-permission-edit` |
| 7 | **Tool rows collapse by default**: finished tool work shows as `+ 1 edit`, `+ 1 command, 1 read`, `+ 1 tool` (activity summaries, verbosity `Low`). | `08`, `14`, `19` |
| 8 | **Permission prompt** replaces the composer: `△ Permission required`, `→ Edit second.txt`, a diff preview (`1 + two`), buttons `Allow once   Always allow   Reject`, hints `ctrl+f fullscreen  ⇆ select  enter confirm`. A running tool row above it reads `⠹ Patching second.txt`. For a shell request the body is `$ echo hi`. Moving the selection to `Always allow` changes the body to `This will always allow edit for this project.` (a preview of the saved scope; one `enter` confirms; no separate confirm stage, as the source says). The scope text for `edit` is the whole action for the project, not a path pattern. | `10-permission-prompt`, `11-permission-always-stage`, `14-shell-permission` |
| 9 | **Reject** (`Right Right Enter`) ended the turn immediately; the turn footer read `… · 52.4s · 60.6 tok/s · interrupted`. No feedback field appeared, which matches the source: the feedback stage exists only for requests that come from a child session (§2.6 topic 7). | `15-permission-reject-feedback` |
| 10 | **Background hint**: after a few seconds of a running shell tool the transcript shows `Press ctrl+b to move running work to the background`. | `14-shell-permission` |
| 11 | **Shell mode**: `!` on an empty composer switches the card label to `Shell`, footer hint `esc exit shell mode`; `Enter` ran `ls` immediately (no permission prompt for a user command) and printed `$ ls` plus the output as a transcript block. | `12-shell-mode-input`, `13-shell-mode-run` |
| 12 | **Undo**: `/undo` removed the last turn, deleted `third.txt` from disk, put the prompt text back in the composer and showed a banner `1 message reverted`, `D third.txt -1`, `ctrl+x r or /redo to restore`. `/redo` restored the file. | `16-undo-staged`, `17-redo` |
| 13 | **Subagent**: the model called the `subagent` tool; the parent row collapsed to `+ 1 tool`; the footer showed `↓ 1 subagent`; the child's shell request (`find . -type f …`) appeared **in the parent session's** permission prompt; when the child finished the parent got a row `↳ General finished · Count current directory files` and the parent model reported the result. | `18-subagent-running`, `19-subagent-done` |
| 14 | **Subagent picker**: `down` on an empty composer opens a card with tabs `Subagents  Shell  Terminals` (`tabs ←/→`), `show inactive ctrl+a`; `Enter` on a child opens its transcript read-only (the composer is replaced by the picker; the child's tool output, including full shell listings, is expanded); `escape` returned to the parent. | `20`–`24` |
| 15 | **Timeline** (`/timeline`): `Search timeline` list of user messages, newest first, each with a wall-clock time (`7:03 PM`). **Fork** (`/fork`): `Search`, a `Full session` row, then the same message list (fork before a message). | `26-timeline`, `26-fork` |
| 16 | **Status** (`/status`) showed only `No MCP servers` here. **Help** (`/help`) is one line: `Press ctrl+p to see all available actions and commands in any context.` | `26-status`, `27-help` |
| 17 | **Session list** (`/sessions`): `Search sessions in <project>`, grouped by day, `all projects ctrl+a`, `delete ctrl+d`, `rename ctrl+r`; a session waiting for an answer is marked `!`, the same marker appears on its tab. | `27-sessions` |
| 18 | **Themes and models pickers**: `Search themes` (alphabetical, current one marked), `Search models` grouped by provider (`Local Gateway` > `gpt-6-luna`) with `connect integration ctrl+a` and `favorite ctrl+f`. | `27-themes`, `27-models` |
| 19 | **Export dialog**: `Format ‹ markdown ›`, `Location project`, `Options` `Thinking include`, `Tools include`; `copy c`, `save to file enter`. | `28-export` |
| 20 | **Compact** (`/compact`) replaced the earlier turns with a structured summary rendered in the transcript (headings `Work State`, `Completed`, `Active`, `Blocked`, `Next Move`, `Relevant Files`, `Important Context`). | `29-compact` |
| 21 | **Diff viewer** (`/diff`): docked panel to the right, header `All · vs main`, counter `0/3`, one section per file (`notes.txt  +1 -0`, then the hunk). It first showed `Resolving diff…`, then the files. | `33-diff-viewer` |
| 22 | **Multi-client attach**: one `opencode serve` plus two TUIs started with `--server <url>`. Both TUIs showed the same tab strip, including the other client's new session with the `!` attention marker. A permission request raised in client 1 was visible in client 2 (after opening the session from `/sessions`); answering it in client 2 released the turn and client 1's prompt disappeared and the result appeared in both. No presence indicator, no "answered by" label. | `30-multiclient-c2-sees-pending-permission`, `31-multiclient-c1-after-c2-answers` |
| 23 | **Embedded web UI**: `GET /` on the `serve` port returned the web application HTML **without credentials**; `GET /api/info` returned `UnauthorizedError` without Basic auth and a JSON document with it. | (curl, not captured) |
| 24 | **Headless**: `opencode run --server <url> --format json 'reply with the word ok'` exited 0 and wrote NDJSON events `step_start`, `text`, `step_finish` with `sessionID` and `part`. | `32-run-json.ndjson` |
| 25 | **Shared database**: a standalone server and a separately started `serve` that use the same data directory showed the same sessions (the second server listed the first one's session). Two server processes can therefore share one database. | `27-sessions` vs c1 tab strip |

Slash names seen in the popup (alphabetical; 50): `/agents /auth /automation /btw /cd /clear /compact /connect
/continue /copy /debug /diff /editor /effort /exit /export /fork /goal /help /highlights /init /login /mcps /models
/new /open /pair /plugins /project /projects /q /quit /reload /rename /resume /review /sessions /settings /skills
/stats /status /terminal /themes /thinking /timeline /undo /update /usage /variants /web /worktrees`. Not listed in
this configuration: `/redo` (only while a revert is staged), `/find` (needs `experimental.session-find`), `/speed`
(model without speeds), `/restart` (no managed service), `/share` and `/unshare` (removed). **`/init`, `/review`,
`/goal` and `/automation` come from the server** (built-in server commands, §2.10), not from the TUI.

Hands-on correction of the source-only sections above: §2.3 said `/init` and `/review` were absent; they are present
as server commands.

Provider activation: with `providers.<id>` using `package: "@opencode/ai/providers/anthropic-compatible"`,
`settings.baseURL` (including `/v1`) and `settings.apiKey` set to a dummy value, the **TUI** showed the model
(`Build · gpt-6-luna Local Gateway`) and completed turns. The raw `opencode api --standalone GET /api/provider`,
`/api/model`, `/api/command`, `/api/plugin` calls still returned empty `data` arrays in the same environment. The
difference was not explained (the earlier empty `opencode models` result is therefore not evidence that the
provider was missing). Treat the CLI list commands as unreliable for diagnosis in a `--standalone` one-shot.

### 2.9 Headless, `run`, `mini`, `serve`, attach and multi-client

All rows **Source (delegated)** from the helper note on `packages/cli` and `packages/tui/src/mini` unless marked
Observed or Documented. Paths are relative to the repository root.

#### 2.9.1 Entry points and how a client finds a server

| Feature | What it does | Evidence |
|---|---|---|
| Subcommand set | `upgrade/update`, `uninstall`, `acp`, `api`, `debug`, `auth/login`, `mcp`, `plugin`, `models`, `stats`, `mini`, `run`, `session`, `service`, `reload`, `machine`, `pair`, `serve`, plus the default TUI. **No `attach`, no `web`**; `--server <url>`, `serve` and `pair` replace them (V1 had `attach [url]`, `web`) | `packages/cli/src/index.ts:51-112`; Documented `/docs/cli/commands/` |
| Service discovery contract | A registration file `{id, version, url, pid, password}` written atomically (mode `0600`) at `<state>/service.json`; "that file is the complete discovery contract" | `packages/client/src/effect/service.ts:14-20,142-148`; `packages/cli/src/services/service-registration.ts:22-46` |
| Health and version check | `GET /api/info` with a 2 s timeout; reply PID and version must equal the registered ones; `404` means incompatible protocol; the server answers `503` + `retry-after: 1` while starting or stopping | `packages/client/src/service-probe.ts:53-94`; `packages/server/src/process.ts:223-258` |
| Auto start | If no healthy service: spawn `<self> serve --service` contenders, poll every 25 ms, give up after 120 s; stderr shows `Starting background server...` | `packages/client/src/effect/service.ts:49-127`; `packages/cli/src/commands/handlers/default.ts:53-60` |
| Version mismatch | The TUI and `mini` replace a service of another version (stop with terminal handoff, spawn a new one); other commands reuse any version | `handlers/default.ts:52`; `services/server-connection.ts:55-56,89-99` |
| Unresponsive service | 3 consecutive probe timeouts: terminate and recruit a new one | `packages/client/src/effect/service.ts:75-88` |
| Single owner | The service re-reads its registration every 5 s and shuts down if it was replaced | `services/service-registration.ts:47-73` |
| Fixed port | `49374` (`0xc0de`) for release channels, `0xc0df` for local builds, hash-derived for other channels; Windows remapped. A second registration home on the same machine collides: after 15 s `Managed service port … is already in use by PID …` | `services/service-config.ts:55-69`; `server-process.ts:171-193`; Observed (predecessor capture 03) |
| `--standalone` | Child `serve --stdio --port 0`, random 32-byte password in its environment, lifetime tied to the client's stdin (EOF ends it); `SIGTERM`, force kill after 3 s; no restart recovery hook | `services/standalone.ts:17-33` |
| `--server <url>` | Connects any client command to a URL; password from `OPENCODE_PASSWORD` (legacy `OPENCODE_SERVER_PASSWORD`); version mismatch only warns `Continuing anyway.`; session environment is not sent because the server "may be on another machine"; cannot be combined with `--standalone` | `services/server-connection.ts:32-50,101-116`; `cli/src/env.ts:10-22` |
| Plain `serve` | Port starts at `4096` and increments on conflict; prints `server listening on <url>` and `server password <pw>` (Observed); runs until killed | `packages/server/src/process.ts:175-182`; `server-process.ts:214-220`; Observed |
| Service settings | `opencode service get/set/unset` for `disabled remote hostname port password cors env`; `disabled: true` makes every command start a private server; changing most settings stops the service | `services/service-config.ts:40,261-373`; Documented `/docs/cli/commands/` |
| Auth | HTTP Basic, user `opencode`; one-time pairing tokens are accepted wherever the password is; UI assets are served before auth (Observed) | `packages/server/src/auth.ts:16-61`; `services/web-ui.ts:19-29` |
| Pairing | `opencode pair` (or `/pair`, alias `/web`): one-time link `/auth/connect/<code>` plus a QR code for non-loopback URLs; code valid 5 min, resulting browser session 30 days; `--remote` goes through a public tunnel after consent | `handlers/pair.ts:28-55`; `packages/server/src/pairing.ts:7`; Documented `/docs/cli/web/` |
| Machines | `machine add/list/remove` register remote machines by one-time join string (the TUI can target them) | `commands.ts:567-592` |
| Rust client | `packages/cli-rs` is a not-yet-shipped Rust port of the CLI/TUI that talks to the same TypeScript server and shares sessions, the service and `cli.json` | `packages/cli-rs/README.md:1-36` |

#### 2.9.2 Multi-client semantics (what two attached clients actually share)

| Aspect | Behaviour | Evidence |
|---|---|---|
| Live feed | Every client subscribes to `GET /api/event` (SSE), a server-wide feed across all projects; first frame `server.connected`; heartbeat every 15 s; per-subscriber queue of 4096 events, overflow **fails the stream**. The contract text says: "Volatile by contract: a slow consumer overflows and fails the stream, and events during disconnection are missed." | `packages/protocol/src/groups/event.ts:69-79`; `packages/server/src/event-feed.ts:8,66-70,101` |
| Durable replay | A separate, still `experimental` endpoint `GET /api/experimental/session/:id/log?after=<seq>&follow=true` replays durable session events and emits a `log.synced` marker at the watermark; the subscription is taken before the historical read so nothing is lost in between; ephemeral deltas are never in the log; an `after` beyond the head simply yields the marker (no special invalid/expired cursor handling found) | `packages/protocol/src/groups/session.ts:729-750`; `packages/core/src/bus.ts:852-895`; `packages/schema/src/session-event.ts:172,420,459,503,536,610,721-729` |
| What TUIs use | The TUI and `mini` re-read **projected messages** on connect or reconnect and then follow the volatile feed; neither uses the durable log endpoint | `packages/tui/src/mini/stream-v2.transport.ts:906-914,984-1034,1509-1575` |
| Pending permission | Held in a server-memory map; `permission.asked` goes to every subscriber; the **first reply wins**, the second finds nothing and gets `PermissionNotFoundError`; other clients drop the prompt on `permission.replied` (Observed: client 1's prompt vanished after client 2 answered) | `packages/core/src/permission.ts:160,257-274,334-343,376-377`; `mini/stream-v2.transport.ts:1376-1380` |
| Prompt idempotency | The client-made message `id` is idempotent: same id returns the original inbox item; reuse with other content is `409` | `packages/protocol/src/groups/session.ts:383-388` |
| Presence, locks, client identity | None found: no `presence`, `clientID` or lock concept in server, protocol, schema, core session or permission code | grep over `packages/{core,server,protocol,schema}/src` |
| "Viewed" marker | `POST /api/session/:id/view` records that an idle transition was seen; `session.viewed` is a **durable** event; drives the unread/attention markers | `packages/protocol/src/groups/session.ts:900-912`; `packages/schema/src/session-event.ts:122` |
| Tab state | Tab strip and pinned sessions are client state files under the state directory, lock-protected and watched, so two local TUIs share them (Observed: both showed the same tabs and `!` marker). A saved tab set is also shared between a local and a remote server (issue #47998) | §2.7 group F; Observed; Reported |
| Execution is server-owned | A TUI exiting only detaches; the turn keeps running. Interrupt reasons are `user shutdown superseded inactivity` | `mini/runtime.queue.ts:71-80`; `packages/schema/src/session-event.ts:261` |
| Restart | Execution claims are durable. At boot the managed service resumes unreleased claims with a synthetic message ("The server restarted while you were working. Continue from where you left off without repeating completed work."), up to 10 attempts per turn; "unregistered servers sharing the database never sweep" | `packages/core/src/session/execution/restart.ts:31-37,50,53-78` |
| Idle unload | A project's services unload after `experimental.location_idle_timeout` (default 60 min) unless sessions or jobs run | `packages/schema/src/config/experimental.ts:63-68` |
| Shutdown | 10 s teardown deadline after `SIGTERM`/`SIGINT`, then pending finalizers are printed, 1.5 s log flush, exit 1; a second signal exits at once; `SIGHUP` becomes `SIGTERM` on a TTY | `packages/cli/src/shutdown-deadline.ts:5-42` |

#### 2.9.3 `opencode run` (headless one-shot)

| Feature | Detail | Evidence |
|---|---|---|
| Input | Message words, or piped stdin (read fully when no words; with words, stdin is waited for 1 s and appended); empty is an error | `packages/cli/src/run/run.ts:52,63-73,146-150` |
| Files | `--file` repeatable, 10 MiB each; text inlined in a `<file name="…">` block, images and PDFs sent as `data:` attachments | `run.ts:51,161-193` |
| Session target | `--continue` (newest non-archived top-level session of the current directory), `--session <id>` (create when missing), `--fork`, `--worktree[=name]`, `--title` | `packages/cli/src/session-target.ts:98-189`; `run.ts:60-62,118-121` |
| Delivery | Prompt sent with `delivery: "steer"` and a client-made id; completion waits on `experimental.session.wait`, then on background jobs the prompt started | `run/noninteractive.ts:71,183-254` |
| Permissions | Without `--auto`: prints `! permission requested: <action> (<resources>); auto-rejecting` and rejects with a fixed feedback message. With `--auto`: `once`. Only requests of its own session tree are answered ("other sessions on a shared server must be left alone") | `noninteractive.ts:57-58,84-120` |
| Questions | Question forms are cancelled with feedback so the model continues; any other form cancels and fails the run | `noninteractive.ts:54-55,122-140` |
| Output | Default: assistant text to stdout when not a TTY (else a dim block on stderr), tool lines on stderr; `--format json`: NDJSON `{type, timestamp, sessionID, …}` with `step_start step_finish text reasoning tool_use retry background_wait error` (Observed: `step_start`, `text`, `step_finish`) | `noninteractive.ts:368-504`; Observed |
| Exit | `1` unless the first idle marker after the prompt is `succeeded`; `130`/`143` on signals; a signal cancels the queued item, interrupts the session and its children and removes its shell jobs; never auto-starts a service | `noninteractive.ts:259-331`; `handlers/run.ts:9-16` |

#### 2.9.4 `opencode mini` (second interactive UI)

Own scrollback-based interface: transcript is immutable terminal scrollback, a 4-row mutable footer holds prompt,
status, permission and form UI; no alternate screen, mouse off, 30 fps target. Evidence `packages/tui/src/mini/*`.

| Feature | Detail | Evidence |
|---|---|---|
| Requirements | TTY stdout; piped stdin becomes initial input and keys come from `/dev/tty` | `packages/cli/src/mini.ts:38,185-194`; `mini-host.ts:92-113` |
| Footer views | exactly one of prompt, permission, form (permission wins); prompt routes: composer, queued menu, subagent menu, command, agent, model, variant, settings | `mini/types.ts:300-314` |
| Slash list | built-ins `/editor /settings /new /compact /exit /quit /q` (also `:q`), then server commands | `mini/footer.prompt.tsx:508-545` |
| Palette | Session (editor, status, subagents, compact, new), Agent (switch agent, switch model, pending prompts, variants), System (clear screen, settings, exit) | `mini/footer.command.tsx:417-524` |
| Permission | stage one `once / always / reject`; `always` needs a confirm stage; `reject` opens a text stage whose text is sent as feedback; diff or patch preview | `mini/permission.shared.ts:6-7,36-46,117-199` |
| Subagent view | one tab per child session with status `running completed cancelled error`, per-child interrupt (`composer.subagent.interrupt`) | `mini/types.ts:316-333`; `mini/stream-v2.subagent.ts:1-15` |
| Pending prompts | `steer`, `queue`, `cancel` through the server inbox | `mini/types.ts:100`; `footer.command.tsx:979,989` |
| Tool lines | per-tool one-line summaries and bodies (full table in the source note; shared with `run`): `$ cmd`, `→ Read path`, `← Edit path`, `% Patch N files`, `✱ Glob/Grep`, `◈ websearch`, `# Todos`, `# Batch`, `? question`, `⚙ <mcp tool>` | `mini/tool.ts:914-1103` |
| Settings | thinking, tools, shell output, turn summary, footer details, splash, monochrome, spinner; `cli.json` key `mini`; verbosity presets quiet / default / everything | `mini/footer.command.tsx:707-787`; `mini/verbosity.ts:3-38` |
| Monochrome ASCII mode | disables the Kitty keyboard protocol, rewrites every non-ASCII cell (`→` to `->`, borders to `+ - |`), no startup animation | `mini/mono.ts:17-60,212-277` |
| Replay | on resume renders the last 200 messages (`--replay-limit`, `--no-replay`); on resize re-writes the splash and replays | `mini/stream-v2.transport.ts:906-914`; `runtime.lifecycle.ts:368-390` |
| Exit | detach only; double press of interrupt or exit within 5 s; exit banner prints `Continue opencode mini -s <session_id>` | `mini/runtime.queue.ts:71-80`; `footer.ts:24-26,960-1034`; `splash.ts:183-184` |
| Reconnect | status `reconnecting`, ask the service for a (possibly new) endpoint, wait 250 ms, resubscribe, re-hydrate | `stream-v2.transport.ts:1509-1575` |

### 2.10 Server-side behaviour behind the TUI

**Source (delegated)** unless marked; paths relative to the repository root.

#### 2.10.1 Permissions

| Feature | Detail | Evidence |
|---|---|---|
| Rule model | `{action, resource, effect: allow\|deny\|ask}`, ordered list, wildcards on both fields, **last match wins**, no match means `ask`; several resources combine as `deny > ask > allow` | `packages/schema/src/permission.ts:56-66`; `packages/core/src/permission/policy.ts:78-117` |
| Layers | agent rules then session rules (last match wins); a `deny` there is final; saved approvals can only settle an `ask`; managed `policies` (organisation) override and name their source in the message | `packages/core/src/permission.ts:191-215`; `packages/core/src/managed-policy.ts:10-39` |
| Built-in default | allow everything except `read` on `*.env` / `*.env.*` (ask) and `skill` `*@sha256:*` (ask) (Observed in `debug agents`) | `packages/schema/src/agent.ts:47-63` |
| Request payload | `{id, sessionID, action, resources[], save[]?, metadata?, source{messageID,id}?, message?}` | `packages/schema/src/permission.ts:10-39` |
| Replies | `once`, `always`, `reject` + optional `message`. `reject` without message is a *declined* error that **stops the turn** (Observed: turn marked `interrupted`); `reject` with message becomes tool-failure text and the model continues; either way all other pending requests of that session and assistant message are rejected too | `packages/core/src/permission.ts:300-306,345-366` |
| Always | inserts `request.save` patterns into a per-project table, then auto-approves other pending requests that now evaluate to allow; web fetch saves the origin and `origin/*` | `packages/core/src/permission.ts:369-392,98-109`; `packages/core/src/permission/saved.ts:69-84` |
| Saved approvals API | `GET /api/permission/saved`, `PATCH`/`DELETE /api/permission/saved/:id` (a policy-listing surface the TUI does not expose; issue #50600 asks for a reset) | `packages/protocol/src/groups/permission.ts:44-80` |
| No timeout, closing rejects | requests wait on a deferred without a timeout; closing a project rejects all pending | `packages/core/src/permission.ts:164-177,257-316` |
| Unattended | an `ask` not explicitly allowed becomes deny: "needs approval, and nobody is present to give it" | `packages/core/src/permission.ts:61-67,225-241` |
| `--auto` | no server mode: the TUI maps it to client-side `autoaccept` (answers every ask with `once`; denies still apply); `run --auto` does the same | `packages/tui/src/context/permission.tsx:13-15`; `packages/cli/src/run/noninteractive.ts:104-109` |
| Plugin hook | a `permission/evaluate` hook may change the effect | `packages/core/src/permission.ts:216-224` |

#### 2.10.2 Agents, modes, subagents

| Feature | Detail | Evidence |
|---|---|---|
| Built-in agents | `build` (primary, default), `plan` (primary), `general` (subagent), `explore` (subagent), hidden `compaction`, `title`, `summary` | `packages/core/src/plugin/agent.ts:56-116` |
| `plan` | `edit * deny`, `edit ~/.opencode/plan/* allow`, `question allow`, extra `instructions {selected, unselected}`; blocked edit/write/patch errors are rewritten to "Cannot use <tool> to modify files outside the Plan directory". It is a **permission preset plus instruction injection**, not a separate engine (Observed: the model refused; the transcript showed `Instructions updated: core/agent`) | `packages/core/src/plugin/plan.ts:13-47`; Observed |
| `explore` | `* deny`, then allow `shell grep glob webfetch websearch read external_directory`; `general` denies `question` and `subagent` | `plugin/agent.ts:63-94` |
| Selection is durable | `session.agent.selected` and `session.model.selected` are session events; the TUI renders them as a transcript row (`Switched agent from Build to Plan`, Observed) | `packages/schema/src/session-event.ts:61,72`; Observed |
| Custom agents | markdown `{agent,agents}/**/*.md` in config dirs or `agents` config; `mode primary\|subagent\|all`, `model`, `system`, `permissions[]`, `steps`, `hidden`, `color` (`#RRGGBB`), `disabled`; `default_agent` | `packages/core/src/config/plugin/agent.ts:23-27`; `packages/schema/src/config/agent.ts:9-26`; Documented `/docs/agents/` |
| Subagents | the `subagent` tool returns immediately with a child session id: **always background**; the parent receives a `<background-result>` message each time the child goes idle; follow-ups can target an existing child; child carries `parentID` and inherits project, permissions and cwd; depth limit `experimental.subagent_depth` (default 1: "Subagent depth limit reached (1)…") | `packages/core/src/tool/plugin/subagent.ts:19-96`; `packages/core/src/session/subagent-depth.ts:9-21`; `packages/core/src/session.ts:308-355` |
| Jobs | background work units of kind `shell subagent image video codemode`, status `running completed error cancelled`; `GET /api/experimental/job`, `POST …/job/:id/cancel`; `session.background` moves blocking tools of a session to jobs | `packages/schema/src/job.ts:8-79`; `packages/core/src/session.ts:551-568` |

#### 2.10.3 Commands, skills, MCP

| Feature | Detail | Evidence |
|---|---|---|
| Server built-in commands | `init` (guided `AGENTS.md`), `review [commit\|branch\|pr]`; Observed also `goal` and `automation` | `packages/core/src/plugin/command.ts:29-54,107-111`; Observed |
| Custom commands | markdown `{command,commands}/**/*.md` or `commands.<name>` config: `template description agent model subagent`; placeholders `$ARGUMENTS`, `$1…$N`; `` !`cmd` `` shell interpolation runs at expansion time **outside the permission flow** (docs warn); a command may set the agent and model and run as a subagent; a custom command may replace a built-in | `packages/core/src/config/plugin/command.ts:74-230`; Documented `/docs/commands/` |
| MCP prompts | become commands `<server>:<prompt>` | `packages/core/src/plugin/command.ts:55-102` |
| Skills | `SKILL.md` folders under `skills` in config roots or remote indexes; `/skills` inserts a chip; `skill` permission action; `session.skill.activated` event | `packages/core/src/config/plugin/skill.ts:92,99`; `packages/protocol/src/groups/skill.ts:10` |
| Automations | stored prompts/shell/Code Mode actions fired by `at`, `every`, `cron` or MCP push; REST under `/api/experimental/automation`; `/automation` slash command | `packages/schema/src/automation.ts:26-129` |

#### 2.10.4 Undo, revert, fork, move, compact, share

| Feature | Detail | Evidence |
|---|---|---|
| Snapshot store | a **shadow git repository** at `<data>/snapshot/<project-id>/<hash(realpath worktree)>`, seeded from the project's repository, capturing content-addressed trees scoped to the session directory around every model step; untracked files over 2 MiB skipped; only for git projects (non-git: `/undo` rolls back the conversation only, restore fails "Snapshots are disabled"); no commits or index changes in the user's repository | `packages/core/src/snapshot.ts:86-160,223-224`; Documented `/docs/snapshots/` |
| Revert stage | for each file touched by assistant messages after the chosen message, restore the snapshot taken at that message's start; record `{messageID, preRevertSnapshot, fileDiffs}`; publish `session.revert.staged`; `files:false` moves the boundary without touching files; rejected while the session runs (`BusyError`) | `packages/core/src/session/revert.ts:22-56,83-112`; `packages/core/src/session.ts:263-276` |
| Redo = clear | restores files from the saved pre-revert snapshot and publishes `session.revert.cleared` | `revert.ts:58-73` |
| Commit | sending a new prompt publishes `session.revert.committed {to}`; projection drops the history after the boundary | `revert.ts:75-81` |
| API | `POST …/revert/stage`, `DELETE …/revert`, `POST …/revert/commit` | `packages/protocol/src/groups/session.ts:545-570` |
| Cost | issue #55282: the `session.revert` cell is 78 % of a 687 MB database; #3176 (V1): `git add .` on a 45 GB repository | Reported |
| Fork | `session.fork`: new session with `parentID`, boundary `before <messageID>` or `through` the last message; forking an empty session is an error; adopts the parent's newest instruction state | `packages/core/src/session.ts:359-412` |
| Move | `POST …/move` moves a session to another project directory as an **inbox item** (so it applies at a delivery boundary) | `packages/protocol/src/groups/session.ts:368-379` |
| Compaction | automatic by default: ceiling = window - buffer (default max(15 % of window, 16 000 tokens)), keep the newest 15 000 tokens; a **background summary** starts 60 000 tokens before the ceiling while at least 30 s of prompt-cache lifetime remains; manual: `POST …/compact`; events `session.compaction.started{reason auto\|manual}`, `.delta`, `.ended`, `.failed`; `compaction` is also an inbox item type | `packages/core/src/session/compaction.ts:131-303`; `packages/schema/src/session-event.ts:599-641` |
| Share | **removed in 2.x**: no endpoint, event or handler; only the `share` / `enterprise` config keys, the keybind ids `session.share/unshare` (note "session sharing was removed") and a V1 schema field remain; `/docs/share/` is a 404; the TUI offers `/export` (Markdown or JSON, to clipboard or file) and `opencode session export/import` (JSON, `--sanitize`) instead | `packages/schema/src/config.ts:42-51`; `packages/tui/src/config/keybind.ts:126-128`; Documented |
| Title | agent `title`; input is the first user message (<= 2 000 characters), result's first non-empty line, <= 100 characters; published as `session.renamed` only if the title did not change meanwhile | `packages/core/src/session/title.ts:21-175` |
| Inbox | durable list of admitted work not yet in history: item types `user synthetic compaction move`, each with `delivery steer\|queue`; `GET/DELETE/PATCH …/inbox/:id` | `packages/schema/src/session-inbox.ts:11-60`; `packages/core/src/session/inbox.ts:53-62,527-544` |
| Status model | ephemeral `session.status` (`idle`, `busy`, `retry{attempt,message,next}`); durable lifecycle is `session.execution.*` and `session.retry.scheduled` | `packages/schema/src/session-status-event.ts:9-53` |

#### 2.10.5 LSP, formatter, MCP, other surfaces

| Feature | Detail | Evidence |
|---|---|---|
| LSP | **No runtime in V2.** The `lsp` config key is accepted, an `lsp.updated` event type is defined, the write and edit tools carry "TODO: Add LSP notification and diagnostics after LSP runtime exists", and the docs say V2 "does not run language servers, LSP tools or diagnostics"; the sidebar has no LSP block. Issue #38528 tracks the gap | `packages/schema/src/config/lsp.ts`; `packages/core/src/tool/plugin/write.ts:31`; Documented `/docs/migrate-v1/`; Reported |
| Formatter | runs after file writes and patch application when `formatter` is configured: first matching formatter that exits 0 wins, output ignored, **failure only logged, no client event**; 26 built-in formatters (`prettier biome ruff rustfmt gofmt …`); the TUI never shows that a file was reformatted | `packages/core/src/file-write.ts:82-89`; `packages/core/src/formatter.ts:57-98`; `formatter/builtins.ts:240-268` |
| MCP | `mcp.status.changed`, `.tools.changed`, `.resources.changed` events; `/mcps` dialog toggles servers (`space`); `/status` lists them (Observed: `No MCP servers`) | `packages/schema/src/*`; §2.7 group M; Observed |
| File watcher, VCS | `filesystem.changed`, `vcs.branch.updated`, `worktree.*` events feed the footer branch and the diff viewer | event manifest `packages/schema/src/event-manifest.ts:76-104` |
| Event families on the public stream | session (about 50 types, see below), `permission.*`, `form.*`, `experimental.job.updated`, `shell.*`, `pty.*`, `mcp.*`, `agent/command/config/skill/model/provider/plugin.updated`, `installation.*`, `tui.command.execute`, `tui.prompt.append`, `tui.session.select`, `tui.toast.show` (a remote-control channel for the TUI), `location.shutdown`, `server.connected` | `packages/schema/src/event-manifest.ts:76-104`; `packages/protocol/src/groups/event.ts:15-44` |

Session event types (durable aggregate = `sessionID`, schema version 1): `created deleted forked moved renamed
archived unarchived viewed agent.selected model.selected metadata.updated permissions instructions.updated
usage.recorded usage.updated* message.content.updated inbox.enqueued/delivered/cancelled/delivery.changed
execution.started/succeeded/failed/interrupted step.started/first-token/streamed/ended/failed retry.scheduled
text.started/delta*/ended reasoning.started/delta*/ended tool.input.started/delta*/ended tool.called/progress*/success/failed
shell.started/ended skill.activated synthetic compaction.started/delta*/ended/failed revert.staged/cleared/committed`;
`*` = ephemeral, not in the durable log (`packages/schema/src/session-event.ts`).

### 2.11 Official documentation cross-check

Source: a delegated pass over the V2 docs source in the clone (`services/site/src/docs/content/**/*.mdx`) plus
`curl` of every URL on 2026-12-01 (live Markdown twins of 29 pages matched the v2.4.3 source). **Documented**
unless marked. The V2 docs moved TUI pages under `/docs/cli/*`; old flat URLs redirect, some to V1 pages.

| Topic | What the docs say | Where it matches or differs from the code and the observation |
|---|---|---|
| Entry URLs | `/docs/cli/tui/`, `/docs/cli/keybinds/`, `/docs/cli/config/` (settings, `cli.json`), `/docs/cli/theme/`, `/docs/cli/commands/`, `/docs/cli/web/`, `/docs/cli/acp/`, `/docs/cli/providers/`, `/docs/{agents,commands,permissions,snapshots,compaction,attachments,mcp-servers,skills,instructions,plugins,policies,migrate-v1,troubleshooting}/`. `/docs/share/` and `/docs/mini/` redirect to V1 and are **404**; `/docs/lsp/`, `/docs/ide/` exist only under `/v1/docs/` | Share absence matches source. Mini is documented only inside the CLI pages |
| TUI page | Enter sends; newline `Shift+Enter`/`Ctrl+Enter`/`Alt+Enter`/`Ctrl+J`; Enter while busy **steers**, `Ctrl+X` `Enter` **queues**; `@` file search (line ranges `@src/auth.ts#20-45`); `!` shell mode; `Ctrl+O` recent sessions and projects; tabs on by default (`Ctrl+Tab`, `Ctrl+X W`, `Ctrl+Shift+T`); `/btw`; `F2` recent models; `Shift+Tab` agents (V1 used `Tab`) | Matches source rows in §2.4–2.5 and the Observed `shift+tab` |
| Undo | `/undo` reverts the latest user message and the work after it and returns the prompt; `/redo` restores; sending a prompt accepts the revert; you can also pick an earlier message and choose **Revert** | Matches Observed 12. The message-level "Revert" action was not exercised |
| Snapshots page | capture is **best effort** before and after each model step; scope is the session directory inside a git worktree; tracked and non-ignored untracked files up to 2 MiB; excludes ignored files, files outside the directory and git metadata; stored in a separate internal git object database; rollback rejected while running; `"snapshots": false` disables | Matches `snapshot.ts` |
| Keybinds page | `cli.json` `keybinds`; value is string, comma list, array or `{key,event,preventDefault,fallthrough}`; `"none"`/`false` disables; unknown ids ignored (docs) vs **an error in source** (`config/keybind.ts:348-358`) — a doc/source disagreement; `leader` default `ctrl+x`; `leader.timeout` stated only as examples in V2 (V1: 2000 ms); 241 ids in the table, 251 in the live schema (extra: `session.share`, `session.unshare`, `composer.script.*`, five retired `diff.*`) | The doc notes the diff viewer file tree is **mouse-only**; retired `diff.*` ids are accepted and inert |
| Settings page | one global `~/.config/opencode/cli.json`, hot reload, no project-local file; legacy `tui.json` and `kv.json` migrated once; `OPENCODE_CLI_CONFIG_CONTENT` overlay; every key in §2.2 appears (plus `session.permissions`, `tabs.*`, `terminal.copy`, `mini.*`) | Resolves open question "which file stores the TUI keys": `cli.json` (global only) |
| Themes | default `opencode` (previous `opencode-classic`); 34 built-ins; `system` theme only when the terminal palette is readable; custom JSON themes in `~/.config/opencode/themes/` or `.opencode/themes/`, V2 format `base` tree plus `light`/`dark` with `hue` palettes, `$ref` tokens, categorical hues for agent colours; `theme.json` schema URL is 404 | Observed theme picker listed the same names (the visible part of the list) |
| Commands | markdown or JSON; `$ARGUMENTS`/`$1`; `` !`cmd` `` outside permissions; `@path` in a stored template is not expanded; nearer project overrides global, may replace a built-in; hot reload | Matches `config/plugin/command.ts` |
| Agents | `build`, `plan` (edits denied outside `~/.opencode/plan`), `general`, `explore`; subagents run in child sessions, always background; `steps`, `hidden`, `color`, `request` ("kept but not yet sent") | Matches source and Observed 6, 13 |
| Permissions | rules last match wins, no match asks; `Allow always` saves a **durable, project-scoped** pattern; `Reject` rejects every other pending request in that session and may carry feedback; V1 `always` was session-only and `doom_loop`/`external_directory` asked by default | Matches. The durability is a behaviour change from V1 (issue #50600) |
| Compaction | automatic by default (`auto`, `background`, `keep.tokens` 15 000, `buffer` `15%` min 16 k); manual keybind `session.compact` or API; `/compact` documented only on the ACP page; V1 `tail_turns`/`prune` ignored | `/compact` exists in the TUI (Observed 20) |
| Attachments | text files, directories (non-recursive listing), PNG/JPEG/GIF/WebP, PDF; 20 MiB each; images auto-resized (max 2000 px, 5 MiB base64) | V2 docs mention drag and drop only for desktop and web |
| CLI | V2 docs list no flag tables; there is **no `attach`/`web`** in V2 (V1: `attach [url] --dir -c -s --fork --password --username`, `web`, `--mdns`) | Matches `index.ts`. Docs and `--help` agree on `--server` |
| Web, pairing | the same server serves the web UI; `opencode pair` logs a browser in for 30 days; SSH port-forward recipe; Docker image `ghcr.io/anomalyco/opencode:<version>` | Observed 23 |
| Troubleshooting | log `<data>/log/opencode.log` with `run=` and `role=` fields; `opencode debug heap-dump`; `SIGPROF` writes a 10 s CPU profile, `SIGUSR1` a heap snapshot (not Windows); service files `service.json` in state and config | |
| Enterprise | policies in system config or MDM (`integration.use`, `integration.connect`, `provider.use`); no share settings in V2 | Matches `managed-policy.ts` |
| Migration | V2 accepts `lsp` config **but does not run language servers**; `autoupdate`→`update`, `small_model`→`agents.title.model`, `snapshot`→`snapshots`, `agent`/`mode`→`agents`, `permission`→`permissions` | Matches |
| IDE | V1-only: VS Code/Cursor extension (`Cmd+Esc` opens a split terminal, `Cmd+Option+K` inserts `@File#L37-42`) | The 2.4.3 TUI instead reads IDE lock files (§2.5 topic 10) |

### 2.12 Coverage map by requested area

"Rows" = feature rows (table rows, header excluded) in the named sections, counted by script after the final edit;
the keybinding figure is the 251 command ids, which equals the row count of §2.4. Rows are not unique features
(a feature can have a row in a table of its own area and one in the observation table), so the counts show depth of
coverage, not product size. "Observed" means exercised in §2.8.

| Area | Where | Rows | Hands-on observed |
|---|---|---|---|
| Launch, CLI, exit epilogue | §2.1, §2.7 group O | 42 | `--standalone`, `--server`, `serve`, `run`, version, port clash |
| Layout, sidebar, terminal pane, header and footer | §2.6 topics 1, 12, 14, 18 | 59 | Tab strip, sidebar at 140 columns, footer |
| Composer, `!`, `@`, attachments, history, stash | §2.5 | 201 | `!` shell mode and slash popup; `@` and attachments source only |
| Slash commands (TUI + server) | §2.3, §2.8, §2.10.3 | 44 rows, 50 names | Popup list |
| Keybindings, leader, customisation | §2.4 | 251 ids | Palette bindings and `ctrl+x` notation |
| Rendering: messages, grouping, diffs | §2.6 topics 2, 5 | 54 | Collapsed activity rows, compaction summary |
| Streaming, scroll, virtualisation | §2.6 topic 3 | 19 | Spinner and `esc interrupt` bar only |
| Tool renderers | §2.6 topic 4 | 28 | `edit`, `read`, `shell`, `subagent` rows |
| Forms, find in session | §2.6 topics 8, 9 | 23 | Not exercised |
| Permissions | §2.6 topic 7, §2.10.1 | 38 | Yes |
| Agents, modes, subagents | §2.6 topic 6, §2.7 group D, §2.10.2 | 27 | Yes |
| Sessions: child nav, fork, revert, rename, export, compact, timeline, share, tabs, list | §2.6 topics 10–11, §2.7 group F, §2.10.4 | 89 | Yes, except rename and share |
| Context and cost | §2.6 topic 17 | 7 | Sidebar tokens and percent |
| Model and provider pickers, auth | §2.7 groups C, E | 50 | Model picker |
| File changes, diff viewer, LSP, formatter | §2.6 topic 13, §2.10.5 | 33 | Diff viewer |
| Themes and UI configuration | §2.2, §2.7 groups G, H | 105 (40 config keys, 34 themes) | Theme picker |
| Notifications and sounds | §2.7 group J | 15 | Not exercised |
| Mouse, scroll, selection, copy | §2.6 topics 15, 16 | 35 | Not exercised |
| Command palette, dialogs, toasts, help | §2.7 groups A, B | 61 | Palette, help |
| Editor integration | §2.5 topics 9, 10 | 21 | Not exercised |
| Headless, run, mini, serve, attach, web, multi-client, reconnect | §2.9, §2.7 group K | 65 | Yes |
| Plugins, custom commands, skills | §2.7 group L, §2.10.3 | 45 | Names in the slash list only |
| Diagnostics (status, debug, usage, MCP, pair) | §2.7 group M | 16 | `/status`, `/help` |
| Update flow | §2.7 group N | 9 | Not exercised |
| Animations and spinners | §2.7 group I | 27 | Spinner frames seen |
| Accessibility | §2.5 topic 16, §2.6 topic 19, §2.7 group P | 21 | Not exercised |
| Cross-cutting "surprises" | §2.5 topic 17, §2.6 topic 20, §2.7 group Q | 41 | — |
| Hands-on observations / docs cross-check / complaint themes | §2.8, §2.11, §4 | 25 / 18 / 33 | — |

---

## 3. Distinctive features worth considering for Craft

Ordered by relevance to Craft. Items 1–5 are the areas the study brief singled out (OpenCode being a server plus
attachable clients, like Craft). Each names its evidence section. "Craft has" refers to the protocol facts in
`prds/02-wave-plan.md` (sessions, turns, items, approvals with scopes, session tree and child agents, processes,
execution mode, `stream.notify` deltas, durable replay, fork).

### 3.1 The five focus areas

1. **Multi-client attach with a shared, server-owned session** (§2.9.2, §2.8 row 22).
   - Any number of TUIs, a web UI, `run` and ACP attach to one `serve` process; there is no `attach` command, only
     `--server <url>`. The server owns execution; a client exiting only detaches. A pending permission is visible in
     every client, the first reply wins, and the others drop the prompt (observed).
   - Tab strip and attention markers (`!`) are shared between local TUIs through state files; "viewed" is a durable
     server event.
   - What is missing and where Craft can do better: no presence, no "answered by", no durable replay in the stream the
     TUI uses (the live feed is explicitly volatile; the durable log is an `experimental` endpoint nobody in the TUI
     uses), per-subscriber overflow kills the stream, two servers can share one database. Craft's durable replay and
     cursor semantics already cover the gap; a cheap win is to show who answered an approval and to mark a session
     "needs attention" server-side so every client agrees.
   - Pairing UX worth copying: one-time link plus QR, 5-minute code, 30-day browser session.
2. **Child sessions and subagent navigation** (§2.8 rows 13–14, §2.10.2, §2.6 topic 6).
   - Subagents are *always background*: the tool returns a child session id at once; the parent gets a result message
     each time the child goes idle; follow-ups can target an existing child; default depth limit is 1.
   - The **root session answers approvals for the whole tree** (observed): a child's shell request appears in the
     parent's prompt, so the user never has to open the child to unblock it. Rejecting a child's request opens a
     feedback field.
   - One picker for background work (`down` on an empty composer): tabs Subagents / Shell / Terminals with live
     counts in the footer (`↓ 1 subagent`), per-row interrupt, a read-only child view, `up` or `escape` back. A
     transcript row `↳ General finished · <title>` marks completion.
   - Gaps: `session.child.next/previous` are defined but unimplemented; the sidebar and context numbers regress in
     child views (issues #48548, #64044); parent cost excludes subagent cost (#45417).
3. **Staged, reversible undo with file restore** (§2.8 row 12, §2.10.4).
   - `/undo` stages a revert: files are restored from a shadow git object store taken around every model step, the
     transcript hides the messages, the prompt returns to the composer, a banner lists affected files with counts
     (`D third.txt -1`). `/redo` clears the stage; sending a new prompt commits it. Server API: stage, clear, commit.
     Rejected while the session runs. Works only in git projects.
   - Risks: database growth (the revert cell dominated a 687 MB database, #55282), a reverted turn still sent to the
     model (#54150, V), double-escape interrupt deleting many messages (#66824, V), `git add .` cost on very large
     repositories (#3176, V1).
   - Craft lacks this entirely; it is the largest daemon-side gap this study identifies (§5).
4. **Share** (§2.10.4). OpenCode 2.x **removed** session sharing (no endpoint, event or handler; `/docs/share/` is a
   404; only the config keys `share`, `enterprise.url`, and the keybind ids remain). Replacement is export:
   `/export` (Markdown or JSON, thinking and tools optional, clipboard or file) and `opencode session export|import
   --sanitize`. Lesson for Craft: do not spend protocol surface on hosted sharing; a sanitised export/import pair is
   enough. Privacy complaints about default sharing and off-network title generation (#10416, #17188) explain why.
5. **Agent switching** (§2.8 row 6, §2.10.2).
   - `shift+tab` cycles primary agents (`build`, `plan`, custom ones); the selection is a **durable session event**
     (`session.agent.selected`) rendered as a transcript row, and a second row records that the instruction set
     changed (`Instructions updated: core/agent`). `/agents` or `ctrl+x a` opens a picker; `@agent` mentions in the
     composer call subagents.
   - **Plan is not a separate engine**: it is a permission preset (`edit * deny`, allow only under
     `~/.opencode/plan/`) plus injected instructions, with the tool error rewritten to a friendly message. That is the
     cheapest known design for a plan mode and maps directly onto Craft's approval scopes and execution modes.
   - Per-agent model and permissions, `steps`, colour, hidden and disabled flags, custom agents as markdown files.
   - Model switching is also durable (`session.model.selected`); `F2` cycles recent models.

### 3.2 Other distinctive features

6. **Steer versus queue for prompts sent mid-turn.** `return` while the agent works *steers* (delivered before the
   next model call); `<leader>return` *queues* (delivered when idle, one at a time). Queued prompts sit in a one-line
   dock, can be promoted, deleted or pulled back, an empty `return` promotes the first. It is a **server-side durable
   inbox** (items `user`, `synthetic`, `compaction`, `move`, each with a delivery kind; `PATCH` changes the delivery),
   so every client sees it, and message ids make prompts idempotent (§2.10.4, §2.5 topic 2).
7. **Interrupt take-back.** Interrupting before the model produced any text or tool call removes the message and puts
   the prompt back in the composer (§2.5 topic 14).
8. **Move blocking tools to the background** with `ctrl+b`; hint appears after a few seconds of a running shell tool
   (observed, §2.8 row 10); jobs have a REST surface and cancel endpoint (§2.10.2).
9. **Transcript verbosity levels with activity summaries.** At the default `low` level every run of tools collapses
   to counts (`+ 1 command, 1 read`, observed); a tool waiting for a permission stays visible below the group
   (§2.6 topic 5).
10. **Diff viewer as a dockable panel** with sources All, Committed, Uncommitted, Last turn, Base; file tree,
    split or unified by width, per-file "reviewed" marks (§2.6 topic 13, observed `All · vs main`). "Last turn" needs
    per-turn file diffs, which the revert snapshots provide.
11. **Layered, fully rebindable command system.** Every action is a command id with a default binding, a palette
    entry and often a slash name; a leader key (`ctrl+x`) keeps the default map off terminal and editor keys; palette
    shows bindings in leader notation; toggles write `cli.json`, which is watched and applied live (§2.2–§2.4).
12. **`/btw` side question**: one-shot answer from session context, not added to the conversation (§2.5 topic 12).
13. **Typed form UI** for the `question` tool and MCP elicitation: single and multi select, free text with format
    validation, "type your own answer", review tab, "external action" step (§2.6 topic 8).
14. **Editor context without an extension of its own**: the TUI reads Claude Code IDE lock files and websocket or
    Zed's database and sends the active file or selection as a synthetic message (§2.5 topic 10).
15. **Paste handling**: placeholders for 3+ lines or 150+ characters that expand on click, on re-paste, on send and
    before the external editor; pasted or dropped paths become attachments; images and PDFs become numbered chips
    (§2.5 topic 6).
16. **Session relocation**: `/cd` moves a live session (as an inbox item), `/worktrees` creates or selects a git
    worktree, a vanished directory gets a recovery prompt (§2.5 topic 13).
17. **Private or shared server from the same binary**: `--standalone` with a stdin lease, the default managed
    service found through one registration file with a PID-and-version health check, or `--server <url>`; a
    reconnect overlay says `Connection lost…  Reconnecting to the server automatically.` (observed once during
    attach; §2.9.1).
18. **Server restart recovery**: execution claims are durable; at boot unreleased claims resume with a synthetic
    "The server restarted while you were working…" message, up to 10 attempts (§2.9.2). Compare Craft's explicit
    recovery rules.
19. **Compaction**: automatic with a background pre-summary started 60 000 tokens before the ceiling while the
    prompt cache is still warm; manual `/compact`; structured summary rendered in the transcript (observed, §2.10.4).
20. **Embedded persistent terminal pane** (server-side PTY with snapshot and replay, survives closing the pane;
    optional agent tools `open_terminal`/`write_terminal`) (§2.6 topic 14).
21. **Crash screen** with a pre-filled issue report; **`tui.*` events** (`tui.prompt.append`, `tui.session.select`,
    `tui.toast.show`, `tui.command.execute`) let an API client remote-control a running TUI (§2.10.5).
22. **Monochrome ASCII mini mode** and a scrollback-based interface for low-capability terminals and SSH (§2.9.4).
23. **Fuzzy slash/palette search over name, alias and description** with frecency boosting for file entries
    (§2.8 row 4; `component/prompt/autocomplete.tsx:578`).

### 3.3 Where Craft is already ahead or different

- Durable, cursor-addressed event replay for every client (OpenCode's TUI relies on a volatile stream and
  re-reads projected messages).
- Approvals with scopes are first-class protocol objects in Craft; OpenCode's pending requests live in server memory
  and are lost on restart.
- No hosted-share surface, no 26-formatter or LSP surface to maintain.

### 3.4 Things that look weaker than expected (source-derived or observed; not user complaints)

- No presence or conflict indication when two clients drive one session (§2.9.2).
- Expanding tool output, groups and thinking rows is mouse-only (§2.6 "Not found").
- Reconnect retries every 1 s with no backoff (§2.7 group K).
- `session.child.next` / `previous` and the which-key bindings are defined but have no implementation (confirmed in
  this pass: only `session.child.first` and `session.parent` are registered, `routes/session/index.tsx:1534,1552`).
- A fully typed no-argument built-in such as `/models`, submitted with the suggestion list closed, is sent to the
  model as text (§2.5 topic 17).
- API keys are typed into an unmasked field (§2.7 group Q).
- `/help` is one line (observed) and `/status` shows only MCP.
- "Always allow" for `edit` states the scope as the whole action for the project (observed text), with no way to see
  or reset saved approvals in the TUI although the API lists them.

---

## 4. Weaknesses and complaints from users

All **Reported** unless marked. Counts are comments/reactions at 2026-12-01; the repository has 4195 open issues.
Era: pre-1.0 = Go/Bubble Tea TUI (mid-2025); V1 = 1.x OpenTUI (2025-11 to 2026); V2 = 2.x. **V** = issue body read,
**S** = search snippet only. "NP" = closed as not planned; many V1 issues were bulk-closed between 2026-08 and
2026-10 as not planned or duplicate, so "closed" does not mean fixed. URLs are
`https://github.com/anomalyco/opencode/issues/<n>`.

| # | Theme | Issues (state, comments/reactions, era) | Label |
|---|---|---|---|
| 1 | "Copied to clipboard" toast but the clipboard is unchanged | #4283 (closed NP, 162/138, V1); #13984 (closed dup, 67/43); #7048; #24713 | V, V, S, S |
| 2 | Clipboard fails over SSH + tmux | #15907 (closed, 10/12, V1); #50208 (open, 10/1, V2 2.0.11) | V, V |
| 3 | Forced copy-on-select, no opt-out (V2 added `terminal.copy`) | #10490 (closed, 20/37); #2845 (12/30); #22030 | V, S, S |
| 4 | Mouse capture blocks native selection (multiplexers, Windows Terminal, VS Code); only an all-or-nothing switch; `"mouse": false` makes the wheel send arrows into prompt history | #7926 (closed NP, 12/24); #43676 (open); #5046; #63753 (V2 2.2.7); #35295 | V, V, V, V, S |
| 5 | Terminal not restored on exit: mouse-tracking garbage, bracketed paste, alt-screen | #6912 (closed, 14/21, Windows); #20458; #32336 | V, V, V |
| 6 | tmux breakage: dead input, raw SGR text, hangs on theme detection, layout corruption, typing lag | #16351 (24/13); #24475 (OSC theme query blocks, opentui 0.1.103); #24358; #34782 (tmux 3.7); #8484 (WSL2) | V ×5 |
| 7 | Shift+Enter newline unreliable | #1505 (129/104); #9836 (28/81); #63629 (V2 2.2.7, tmux + Kitty); #43222 | V, V, V, S |
| 8 | Keybinds broken or conflicting; documented bindings that do nothing | #4997 (35/43); #6245 (`ctrl+p` vs VS Code); #51694 (open, V2: which-key has no registered command); #64415 (open, V2: `cli.json` keybinds not hot-reloaded, Home/End not remappable); #61991 (V2 2.2.5: `input.undo`/`input.redo` dead); #59873 | V ×5, S |
| 9 | High CPU and slow rendering, worse in long sessions | #811 (84/14); #6172 (O(n) text buffer); #30086 (55/37); #4804 | V, V, V, S |
| 10 | Memory leaks and OOM | #20695 "Memory Megathread" (150/173, V1); #16697; #5363 ("70gb"); #51761 (V2, 24-28 GB OOM); #61313 (open, V2: transcript heap grows with the full session log) | V, V, S, V, V |
| 11 | Unbounded local database growth | #33356 (closed NP, 47/14: `event` table 13 GB+); #55282 (open: `session.revert` cell is 78 % of a 687 MB database) | V, S |
| 12 | Scrolling: forced auto-scroll while streaming, touchpad feel, freezes while streaming (V2 added `session.submit_scroll`) | #7648 (13/28); #2795; #36043 (no delta batching); #11645; #9846 | V, V, V, S, S |
| 13 | Resize: full transcript re-render, crashes, invisible panes | #54112 (open, V2); #66301 (Windows `setRawMode` errno 32); #51945; #51167 | V, V, S, S |
| 14 | Flicker, blank screen, disappearing text after the OpenTUI rewrite | #3935; #3776 (57/5); #42264 (tree-sitter worker stack overflow blanks streaming text); #4905 | V, V, V, S |
| 15 | SSH: unreadable rendering, crash on disconnect | #54565 (open, V2 2.0.26); #64184 (uncaught EIO, V2 2.3.0); #39923 | V, V, S |
| 16 | `/undo` does not revert files or leaves wrong context; interrupt destroys history | #5474 (31/23); #4704 (23/22); #54150 (open, V2: reverted turn still sent to the model); #66824 (V2 2.4.2, `severity:high`: double-Esc deletes many messages); #56667; #39736 | V ×4, S, S |
| 17 | Snapshot system hammers Git on big repositories | #3176 (closed NP, 23/39: `git add .` on 45 GB / 54K files) | V |
| 18 | Compaction: threshold not configurable, agent stops after compaction, summaries clutter the transcript (V2 added `compaction.buffer`) | #8140 (21/82); #13217; #56435 (open, V2); #11314; #38851 | V, V, V, S, S |
| 19 | Permission UX | #50600 ("Allow always" durable with no opt-out or reset); #44007 (open: `--auto` stalls background tabs); #17076 (multi-file patch approval shows only the first diff); #16367 (serve + attach hangs when a rule is `ask`) | V ×4 |
| 20 | Multiple clients / attach semantics | #10564 (attach did not show pending permissions, V1); #22794 ("only ONE TUI?"); #51014 (open: every TUI instance fires the same notification); #47998 (open: saved tabs shared between local and remote servers) | V ×4 |
| 21 | V2 background-service lifecycle | #54267 (open, 14/4: managed service port already in use); #58111 (healthy service killed after host sleep); #51213 (resumes sessions another server is running); #36688 (TUI crash during post-update restart, reconnect budget about 16 s); #60839 (window returns to the start screen after sleep); #43845; #50246 | V ×5, S, S |
| 22 | `cli.json` handling (V2) | #45067 (saving replaces a symlinked file); #56318 (one invalid field silently discards the whole config); #63672 (wants project-local settings); #63864 | V, V, S, S |
| 23 | Sidebar and subagent visibility regressions in V2 | #48548 (sidebar missing in subagent sessions); #64044 (no model or context usage in the subagent view); #45417 (session cost excludes subagent cost) | V, V, S |
| 24 | Themes: system theme, opacity and transparency, runtime re-apply | #3688 (38/20); #4027 (Ghostty opacity); #11866; #61598 (open, V2 2.2.5: theme stale after palette switch); #10661 | V ×4, S |
| 25 | IME / CJK input | #8652 (shortcuts dead under Korean IME); #54301 (Windows, streaming preedit duplicates text); #39632 (may be desktop/web); #14761; #2013 | V, V, V, S, S |
| 26 | Windows | #22003 (exiting the TUI closes the terminal window); #6912; #66301; #7316; #13800; #631 | V, S, S, S |
| 27 | Notifications and sound: nothing under tmux or SSH; ALSA errors corrupt the screen | #60678 (open, V2 2.2.1); #63239 (disabled when `SSH_*` is set); #41763 (16/4); #29099; #51221 | V, V, V, S, S |
| 28 | Image paste fails silently without a clipboard tool (WSL) | #49895 (open, 9/3, V2); #4077; #13322; #48628 | V, S, S, S |
| 29 | Long-requested TUI features | #4714 find in transcript (closed completed 2026-11-27, 47/85); #1764 vim motions in input (NP, 36/198); #3845 Markdown tables; #40508 Mermaid/LaTeX (open) | V, V, V, S |
| 30 | Slow startup | #14965 (19/21, V1); #7979 (Windows); #22784 | V, S, S |
| 31 | V2 migration and parity gaps | #38528 (open, 13/55: LSP and formatter services not ported); #52184 (no V2 release notes); #63954 (`/sessions` no longer focuses the current session since 2.3.0); #51209 (composer not exposed to plugins); #52766 | V, V, V, S, S |
| 32 | Privacy and sharing defaults | #10416 (NP, 63/85: session titles computed off-network); #17188 (wants sharing disabled by default); #287 | V, V, S |
| 33 | Client polls `http://localhost:8000/health` every 30 s | #45172 (open, 4/9) | V |

External discussion (**Reported**): Hacker News "OpenCode – Open source AI coding agent"
(`news.ycombinator.com/item?id=47460525`, 1274 points, about March 2026, V1 era; first 100k of 314k characters read):
does not respect standard terminal themes or low-colour setups and hijacks copy/paste; keypad Enter does not submit;
1 GB+ RAM for a TUI and out-of-memory on a 512 MB VPS; scrolling glitchy compared with Codex and Claude Code; clears the
screen on exit and keeps history out of scrollback. A New Stack article on the V2 shared service returned 403
(not read); search snippets only say V2 public beta began in July 2026 with confusion about stability and missing
release notes.

Weaknesses from this study's own evidence:

| # | Weakness | Evidence |
|---|---|---|
| a | Multi-client: no presence, no "answered by", volatile live stream, overflow kills the subscriber, the durable log is experimental and unused by the TUI | Source (§2.9.2) |
| b | Pending permissions are only in server memory, so a service restart drops them; "Allow always" has no preview of the exact pattern for `edit` and no reset in the TUI | Source, Observed (§2.8 row 8) |
| c | Revert depends on git and on a shadow object store that grows without a retention story | Source, Reported (#55282) |
| d | LSP diagnostics and formatter feedback are absent in V2; a formatter failure is only logged | Source, Documented (§2.10.5) |
| e | Two server processes can share one database; only the registered one sweeps restart claims | Source, Observed (§2.8 row 25) |
| f | Keybind table has dead ids (`child.next/previous`, which-key, `session.share/unshare`) and heavy key overloading (`ctrl+d`, `<leader>q`, `alt+up/down`) | Source, Documented |
| g | Docs disagree with code: unknown keybind ids are "ignored" (docs) but an error (source); `/compact` and `/init` are in the TUI but not on the TUI doc page | Documented vs Source |
| h | Terminal robustness issues in themes 4–7, 13–15 stem from the OpenTUI renderer, Kitty keyboard protocol and mouse capture; Craft's own renderer choices decide whether it inherits them | Reported |
| i | Memory and CPU grow with session length because the TUI mounts and keeps the whole transcript (#61313, #20695) | Reported |

---

## 5. Mapping hints for Craft

"Client" = can be built in the Craft TUI on the protocol as it is. "Daemon" = needs a protocol or daemon capability.
Craft facts used: the TUI is a protocol client (sessions, turns, items, approvals with scopes, session tree and child
agents, processes, execution mode, capability negotiation, `stream.notify` deltas, fork); it lacks plan mode, manual
compaction, durable model switching, workspace file listing, policy listing and undo/revert of file changes
(`prds/02-wave-plan.md`, "Capability backlog").

| OpenCode feature | Craft needs | Notes |
|---|---|---|
| Leader key, layered modes, rebindable command ids, palette with bindings, slash names from one command table | Client | Single command registry feeding palette, slash popup and keymap |
| Config file watched and applied live; palette toggles that write it | Client | |
| Verbosity levels, activity grouping (`+ 1 edit`), thinking collapse | Client (derived from items) | |
| Sticky scroll, "Jump to latest", mount budget, scroll-anchor restore per session | Client | Avoid #61313-style unbounded transcript memory |
| Paste placeholders, path-to-attachment, external editor, prompt history and stash | Client; attachments need a protocol way to send files or images | |
| `@` file mentions, `@file#20-45` ranges | **Daemon**: workspace file listing/search (backlog item) | |
| Agent picker and `shift+tab` cycle | Client if agents are listed by the protocol | Selection should be a durable session event rendered as a transcript row |
| **Plan mode** | **Daemon**: a named agent/mode = permission preset + instruction injection; the TUI only cycles it | Copy OpenCode's design: `edit` deny except a plan directory; instructions swap recorded as an item |
| Steer versus queue, queued dock, promote/cancel, take-back | **Daemon**: durable per-session inbox with delivery kinds, idempotent ids and events | Fits Craft's turn model; also makes multi-client prompt visibility consistent |
| Interrupt (double `escape`) | Client on existing turn cancellation; take-back needs revert | |
| `/undo`, `/redo`, revert banner with file list | **Daemon**: snapshot store (outside the user's repository), stage / clear / commit operations, busy rejection, events | Largest gap. Decide retention and non-git behaviour up front (OpenCode: conversation-only outside git) |
| `/fork` (full or before a message) | Client; fork exists. "Before message" needs a fork point parameter | |
| `/compact` | **Daemon**: manual compaction (backlog) | Add reason `auto|manual` to the event; background pre-summary is optional |
| Model picker, variants, speed, recents and favourites | Recents/favourites are client state. Durable switch is **Daemon** (backlog) | Record selection as a session event, as OpenCode does |
| Permission prompt (once / always / reject, diff preview, reject with feedback, fullscreen) | Client on approvals with scopes. "Always" needs the daemon to send the pattern it would save; feedback needs a reply message field | Make the saved scope visible; offer a reset UI (policy listing, backlog) |
| Root session answers approvals for descendants | Client if approval events carry the session-tree position; otherwise small **Daemon** addition | Observed to be the key usability win for subagents |
| `--auto` / autoaccept indicator | Execution mode; Client | OpenCode keeps it client-side (stalls background tabs, #44007): prefer a daemon mode |
| Child-session navigation, subagent picker, per-child interrupt, completion row | Client on session tree; per-child interrupt needs cancel-by-session | Child view must keep sidebar and usage (avoid #48548, #64044) |
| Subagents as always-background jobs with a report on idle | Daemon policy (already modelled by child agents) | |
| Shell tab, background shells, `ctrl+b` backgrounding, shell output dialog | Processes exist; "move a blocking tool to the background" is a **Daemon** operation | |
| Embedded terminal pane with replay | **Daemon**: persistent PTY with snapshot, cursor replay and controller hand-over; large | Low priority |
| Diff viewer: branch / committed / uncommitted / last turn | **Daemon**: VCS diff endpoint; "Last turn" needs per-turn file diffs (comes free with revert snapshots) | |
| Sidebar context, tokens, cost | Client if usage is on turn items; the model context limit must be exposed | Include child-session cost |
| MCP status, toasts on failure or needs-auth | **Daemon**: MCP server status events | |
| Session tabs, unread markers | Tabs are client state; unread/attention needs a server-side "viewed" marker (durable event) to be consistent across clients | Prefer server-side attention state over shared client files |
| Multi-client attach | Craft's protocol already supports it; add presence ("also attached: 1 web"), "answered by", and first-answer-wins feedback | Craft's durable replay makes reconnect stronger than OpenCode's volatile feed |
| `serve`, `pair`, QR link, embedded web UI, unauthenticated asset serving | Launcher/daemon lifecycle plus auth; optional | One-time code + long-lived browser session is a good pairing model |
| `--standalone` (private server with stdin lease) versus shared service versus `--server` | Launcher/daemon lifecycle; mostly exists conceptually | Registration file with PID and version check is a simple discovery contract |
| `run` headless with NDJSON events | Client of the same protocol; keep an event-name set stable | OpenCode answers only its own session tree's approvals and auto-rejects otherwise |
| `/cd`, worktrees, location-missing recovery | **Daemon**: session move and worktree operations | |
| `/btw` | **Daemon**: one-shot generate from session context without appending | |
| Form / question tool, MCP elicitation | **Daemon**: form request/reply items (may map onto approvals or a new item kind) | |
| Custom commands as markdown with `$ARGUMENTS`; MCP prompts as `server:prompt` commands | **Daemon** lists commands; Client renders | `!`cmd`` interpolation outside the permission flow is a risk to avoid |
| Share | **Not needed**; provide sanitised export/import | |
| LSP diagnostics, formatter feedback | Out of scope for now | OpenCode V2 itself dropped them |
| Editor context from IDE lock files | Client | |
| Reconnect overlay, resync | Client; Craft's durable replay is stronger | Add backoff (OpenCode retries every second) |
| Policy listing | OpenCode exposes saved approvals (`GET /api/permission/saved`) and managed policies, but the TUI has no screen for them | Craft's backlog item can start from the same two lists |

---

## 6. Open questions and unverified items

1. **Mouse, selection, clipboard, notifications, IME, resize and update flows** were not exercised in the hands-on
   part (tmux `send-keys` only); all statements about them are source-derived or Reported.
2. **Raw API versus TUI model list.** In the isolated `--standalone` environment the TUI showed the configured
   provider and completed turns while `opencode api GET /api/provider|model|command|plugin` returned empty lists.
   Cause not established (§2.8).
3. **Leader timing and `@opentui/keymap` internals** (default `leader.timeout` is 2000 in V1 docs; V2 docs give none).
4. **What a running turn does when the last TUI exits** in the default managed-service mode: mini detaches only and
   the server has no client tie, so the turn should continue (Source), but this was not run to completion.
5. **Idle shutdown of the managed service**: none found; services unload per project after 60 minutes idle.
6. **Plan agent edge cases**: a model that ignores the instructions is still stopped by the permission deny (Source);
   not tested with a model that attempts the write.
7. **Share**: the config keys `share` and `enterprise.url` remain in the schema with no consumer; whether a hosted
   share service still exists outside the repository is unknown.
8. **Revert on non-git directories**: documented as conversation-only; not exercised.
9. **OpenTUI internals**: textarea key handling, OSC 8 links, notification sequences, theme-mode detection,
   clipboard backends.
10. **Docs versus source**: unknown keybind ids (ignored per docs, error in source); `/compact` and `/init` missing from
    the TUI doc page; `https://opencode.ai/theme.json` is 404.
11. **The live `cli.json` schema may be newer than v2.4.3** (251 ids in the schema, 241 in the docs table).
12. Spot-checks done in this pass: "child next/previous unimplemented" **confirmed** (only `first` and `parent` are
    registered); "no which-key implementation" **confirmed** (only definitions in `config/keybind.ts`); "frecency has no
    effect on ranking" **refuted for file and reference entries** (`score * (1 + frecencyScore)` at
    `component/prompt/autocomplete.tsx:578`; slash entries have no path and so no frecency); "`/init` and `/review`
    absent" **refuted** (server commands). Still unchecked: "page up/down moves half the transcript height".
13. Spot-check the delegated tables before quoting exact constants.
