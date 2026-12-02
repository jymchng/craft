# OpenCode v2.4.3 — CLI, mini, headless, attachment, server config

Repo root: `/root/.cache/craft-tui-research/opencode-src` (commit 4e517ca4). All evidence paths relative to it. Read-only; nothing modified, binary not run.

Scope note: subagent spawning hit the concurrency cap, so all four sections were done inline. `packages/tui/src` outside `mini/*` was not read, except one filename grep (state file names) and one grep for `args.auto`.

---

## 1. CLI entry points, attachment, headless

### 1.1 Subcommands and flags

Global flags on every command: `--print-logs` (`packages/cli/src/commands/commands.ts:8-13`). Server flags `--standalone`, `--server <url>` apply where listed (`commands.ts:15-29`). Root name is `opencode` unless build defines `OPENCODE_CLI_NAME` (`commands.ts:72`).

| Command | Flags / args | Behaviour | Evidence |
|---|---|---|---|
| `opencode [directory]` (default TUI) | `--standalone`, `--server`, `--auto` (hidden aliases `--yolo`, `--dangerously-skip-permissions`), `--continue`/`-c`, `--session`/`-s` ("Session ID to continue, or to create if it does not exist"), `--prompt` | chdir to directory; non-directory arg shows help ("No directory or command named"); resolves server with `mismatch: "replace"`; runs `@opencode/tui` `run()` | `commands.ts:48-58,72-92`; `commands/handlers/default.ts:22-37,49-62,110-172` |
| `upgrade` (alias `update`) | `[target]`, `--method`/`-m` one of `curl npm pnpm bun yarn vp brew winget` | upgrade | `commands.ts:94-108`; `services/updater.ts:14` |
| `uninstall` | `--dry-run`, `--force`/`-f` | "keeping session data, configuration, and state"; cleans shell rc PATH lines with `.opencode/bin` | `commands.ts:109-122`; `handlers/uninstall.ts:120-161` |
| `acp` | `--login` | ACP server over stdio (ndjson); always starts a standalone server; sets `OPENCODE_CLIENT=acp` | `commands.ts:123-131`; `handlers/acp.ts:16-35` |
| `api <operation \| method path>` | `--data`/`-d`, `--header`/`-H name:value` (≤100), `--param k=v` | raw HTTP to server; operation ID resolved through `/openapi.json`; exit 1 on non-2xx; `mismatch: "ignore"` | `commands.ts:132-148`; `handlers/api.ts:21-49,67-76` |
| `debug agents` / `debug config` | server flags | print agent list / redacted config entries as JSON | `commands.ts:152-153`; `handlers/debug/agents.ts`, `debug/config.ts` |
| `debug heap-dump` | `--server`, `--directory` | heap snapshot of running server | `commands.ts:154-163` |
| `debug paths [name]` | name ∈ `db home data config cache state tmp bin log repos` | print global paths | `commands.ts:164-185`; `handlers/debug/paths.ts:11-21` |
| `auth list` | `--format default\|json` | integrations and credentials | `commands.ts:192-200` |
| `auth login` (hidden alias `login`) | `[target]`, `--method`, `--answer key=value` (≤100) | connect integration | `commands.ts:60-70,201-204,251-256` |
| `auth logout` / `auth switch` | `[target] [credential]` | account picker when omitted | `commands.ts:205-217,236-248` |
| `auth export [target]` / `auth import [file]` | — | JSON incl. secrets; import reads stdin if no file | `commands.ts:218-235` |
| `mcp list` / `mcp auth [name]` / `mcp logout <name>` | server flags | | `commands.ts:260-263,287-298` |
| `mcp add <name> [-- command…]` | `--url`, `--header k=v`, `--env k=v`, `--global` | writes config | `commands.ts:264-286` |
| `plugin list` | `--builtin` | | `commands.ts:304-313` |
| `plugin add <package>` / `remove <package>` / `check [target]` / `update [target]` | — | global config | `commands.ts:314-346` |
| `models` | server flags | prints `provider/model` lines sorted | `handlers/models.ts:19-23` |
| `stats` | `--days`, `--year`, `--all`, `--project` (ID or `.`), `--models`, `--tools`, `--cost`, `--full`, `--limit` (default 5), `--json` | usage statistics | `commands.ts:352-382` |
| `mini` | `--continue`/`-c`, `--session`/`-s`, `--fork`, `--replay` (`--no-replay`), `--replay-limit` ("default: 200"), `--model`/`-m`, `--agent`, `--prompt`, hidden `--demo` | minimal interactive interface. No `--auto` | `commands.ts:383-418` |
| `run [message…]` | `--continue`/`-c`, `--session`/`-s`, `--fork`, `--worktree[=name]`/`-w`, `--model`/`-m` (`provider/model#variant`), `--agent`, `--format default\|json`, `--file`/`-f` (≤100), `--title`, `--archived`, `--thinking`, `--auto` (+ hidden aliases) | headless one-shot | `commands.ts:419-470` |
| `session list` | `--max-count`/`-n` (default 100), `--format table\|json` | top-level sessions of current project; pages through `less -R -S` on a TTY | `commands.ts:475-489`; `handlers/session/list.ts:19-31,54-82` |
| `session delete <sessionID>` | — | deletes session and children | `commands.ts:490-495` |
| `session export [session]` | `--sanitize` | JSON to stdout; picker when omitted on TTY | `commands.ts:496-508`; `handlers/session/export.ts:16-74` |
| `session import <file\|url>` | `--directory` | POST `/api/experimental/session/import`; 409 → "Session already exists" | `handlers/session/import.ts:39-52` |
| `service start\|restart\|status\|stop` | — | `start`/`restart` print URL; `status` prints URL or `stopped` | `commands.ts:521-527`; `handlers/service/*.ts` |
| `service get [key] [name]` / `set <key> <value> [env-value]` / `unset <key> [name]` | keys: `disabled remote hostname port password cors env` | every `set`/`unset` except `disabled false` stops the service first | `commands.ts:528-560`; `services/service-config.ts:40,261-373` |
| `reload` | server flags | `client.location.reload`; prints "Configuration reloaded" | `handlers/reload.ts:12-18` |
| `machine add <name>` / `list` / `remove <name>` | `--url`, `--replace` | remote machines; one-time join string | `commands.ts:567-592` |
| `pair` | `--url`, `--remote`, `--yes`/`-y` | one-time links `/auth/connect/<code>` + QR for non-loopback URLs | `commands.ts:593-611`; `handlers/pair.ts:28-55` |
| `serve` | `--hostname`, `--port`, `--cors` (repeatable), `--service`, `--stdio` | "Start the v2 API and web server"; `--service` and `--stdio` exclusive | `commands.ts:612-625`; `handlers/serve.ts:9-15` |

Handler map confirms the full set: no `attach`, no `web` (`packages/cli/src/index.ts:51-112`).

### 1.2 (a) How the default TUI finds, starts and connects to the service

| Fact | Detail | Evidence |
|---|---|---|
| Discovery contract | Registration file only: `{id, version, url, pid, password}`. "That file is the complete discovery contract" | `packages/client/src/effect/service.ts:14-20,142-148` |
| Registration path | `<state>/service.json` for channels `latest dev beta next`; otherwise `service-<channel>.json`. Client fallback: `$XDG_STATE_HOME \|\| ~/.local/state` + `/opencode/service.json` | `cli/src/services/service-config.ts:50-53,117-133`; `client/src/service-probe.ts:43-45` |
| File write | temp file then rename, mode `0o600` | `cli/src/services/service-registration.ts:22-46` |
| Port | fixed default `0xc0de` (49374) for `latest/dev/beta/next`; `0xc0df` for `local`; other channels `10_000 + hash % 50_000`; Windows remap to `0x7000` block | `service-config.ts:55-69` |
| Bind host | `127.0.0.1` unless `hostname` in service config | `cli/src/server-process.ts:72` |
| Auth | HTTP Basic, username `opencode`, password from registration. Pairing session tokens accepted wherever password is | `client/src/service-probe.ts:54-57,97-102`; `server/src/auth.ts:20,32-37` |
| Service password | `password` in service config, else `randomBytes(32)` base64url, persisted on first listen | `server-process.ts:91-96,157`; `service-config.ts:195-204` |
| Health check | `GET /api/info`, timeout 2000 ms. 404 → incompatible protocol. PID in reply must equal registered PID; version must equal registered version. 200 → `ready`, 500 → `failed`, other → `waiting` | `client/src/service-probe.ts:53-94`; `client/src/service-timing.ts:16-24` |
| Server side of `/api/info` | answered before routes are up: 503 + `retry-after: 1` while starting/stopping | `server/src/process.ts:223-226,244-258` |
| Auto-start | `Service.ensure` spawns `[self] serve --service` contenders; poll 25 ms; gives up after 120 000 ms ("Timed out waiting for the background service to start") | `client/src/effect/service.ts:49-127`; `service-config.ts:155`; `service-timing.ts:16-24` |
| User message | "Starting background server...\n" or "Restarting background server (version mismatch)...\n" on stderr | `handlers/default.ts:53-60` |
| Version mismatch | TUI and `mini` pass `mismatch: "replace"`: required version = `OPENCODE_VERSION`; mismatch → `stop` with PTY handoff, then spawn new. Other commands default `"ignore"` (any version reused). `"error"` mode exists: "Background server version does not match this client" | `handlers/default.ts:52`; `handlers/mini.ts:13-15`; `services/server-connection.ts:55-56,89-99`; `client/src/service-probe.ts:22-32` |
| Unresponsive service | 3 consecutive probe timeouts → terminate and recruit a new one | `client/src/effect/service.ts:75-88` |
| Single owner | service polls its own registration every 5 s; if replaced it shuts down | `service-registration.ts:47-73` |
| Port conflict | `EADDRINUSE` in service mode: retries up to 15 000 ms looking for an incumbent, then fails "Managed service port … is already in use by …" (names PID via `lsof`/`ps`) | `server-process.ts:171-193`; `services/port-owner.ts:10-30` |
| Service cwd | chdir to home | `server-process.ts:63-66` |
| Service env | `env` map from service config merged into process env, except `XDG_STATE_HOME` | `service-config.ts:138-142`; `server-process.ts:80` |
| Disabled service | `disabled: true` in service config → every command starts a standalone server | `server-connection.ts:51-53` |
| TUI reconnect/restart hooks | `service.reconnect` = `Service.ensure` ignoring version; `service.restart` = stop with handoff + ensure | `server-connection.ts:68-78`; `handlers/default.ts:121-126` |
| Session flag check | `--session <id>`: existing → resume, missing → ID used for the session the first prompt creates | `handlers/default.ts:67-75,129-131` |
| Updater | background check every 10 minutes | `handlers/default.ts:83-100` |

### 1.3 (b) `--standalone` vs `--server <url>` vs service

| Aspect | Background service (default) | `--standalone` | `--server <url>` |
|---|---|---|---|
| Process | detached `serve --service`, shared by all clients | child `serve --stdio --port 0`, private to this command | none started |
| Endpoint | registration file URL | first stdout line `{"url": …}` | given URL |
| Password | from registration | random 32 bytes, passed via `OPENCODE_PASSWORD` env to child | `OPENCODE_PASSWORD` (legacy `OPENCODE_SERVER_PASSWORD`); none → no auth header |
| Lifetime | until `service stop`, replacement, or registration loss | until child stdin EOF ("ownership lease"); SIGTERM, force kill after 3 seconds | external |
| Version check | per `mismatch` mode | same binary | warns "Continuing anyway." on mismatch |
| Health | `/api/info` 2000 ms | readiness line | `server.info` with 5000 ms timeout |
| Restart recovery of sessions | yes (managed lifecycle) | no lifecycle hook passed | n/a |
| TUI `server.local` | true | true | false ("may be on another machine"); session environment not sent |
| Combination | — | `--server and --standalone cannot be combined` | |
| Evidence | `server-connection.ts:55-65`; `server-process.ts:70,152-166,216-220` | `services/standalone.ts:17-33,37,49-53`; `server-process.ts:87-96,214,239-252` | `server-connection.ts:32-50,101-116`; `cli/src/env.ts:10-13`; `handlers/default.ts:119-120,159` |

`serve` plain mode: port starts at 4096 and increments on `EADDRINUSE`; prints `server listening on <url>` and, without an env password, `server password <pw>`; runs forever (`server/src/process.ts:175-182`; `server-process.ts:214-220`).

### 1.4 (c) Several clients on one server / one session

| Fact | Detail | Evidence |
|---|---|---|
| Event stream | every client subscribes to `GET /api/event` (SSE), a server-wide feed across all locations; first frame `server.connected` with stream ID; heartbeat comment every 15 seconds | `protocol/src/groups/event.ts:69-79`; `server/src/handlers/event.ts:19-28` |
| Per-subscriber buffer | dropping queue, capacity 4 096; overflow fails that stream with `EventFeed.SubscriberOverflow` | `server/src/event-feed.ts:8,66-70,101` |
| Contract | "Volatile by contract: a slow consumer overflows and fails the stream, and events during disconnection are missed." | `protocol/src/groups/event.ts:76-77` |
| Permission ask | `permission.asked` published on the bus, so every subscriber sees it; pending requests held in a server-memory map | `core/src/permission.ts:160,257-274` |
| Who answers | first reply wins. Reply deletes the pending entry and publishes `permission.replied`; a second reply finds nothing → `Permission.NotFoundError` → `PermissionNotFoundError` | `core/src/permission.ts:334-343,376-377`; `server/src/handlers/permission.ts:21-29,76-85` |
| Other clients | mini drops the prompt on `permission.replied` | `tui/src/mini/stream-v2.transport.ts:1376-1380` |
| Prompt idempotency | same message `id` returns the original inbox item; reuse elsewhere → 409 | `protocol/src/groups/session.ts:383-388` |
| Presence / locking / client identity | none found: no `presence`, `clientID`, `client_id` in server, protocol, schema, or core session/permission code | grep over `packages/{core,server,protocol,schema}/src` |
| "Viewed" marker | `POST /api/session/:sessionID/view` marks an idle transition viewed; `session.viewed` is a durable event | `protocol/src/groups/session.ts:900-912`; `schema/src/session-event.ts:122` |
| Headless `run` on shared server | replies only to permission/form requests of its own session tree; "other sessions on a shared server must be left alone" | `cli/src/run/noninteractive.ts:84-95,117-120` |

### 1.5 (d) `attach` / `web`

Neither exists. Replacements: `--server <url>` (connect any client command to a running server), `serve` (API + embedded web UI; UI assets served for every non-`/api`, non-`/auth`, non-`/openapi.json` path, before API auth), `pair` (one-time browser/app link, 5-minute code, 30-day session cookie `opencode_session_<port>`). Evidence: `cli/src/index.ts:51-112`; `cli/src/services/web-ui.ts:19-29`; `server/src/pairing.ts:7`; `server/src/auth.ts:16,58-61`; `server/src/handlers/server.ts:32-55`.

### 1.6 (e) Sessions when a client exits

| Case | Behaviour | Evidence |
|---|---|---|
| mini exit | detaches only: "Ordinary turn signals map to session.interrupt; exiting should only detach the TUI." Only an active local shell-mode command is aborted | `tui/src/mini/runtime.queue.ts:71-80` |
| Service mode | server process awaits only its own shutdown latch; nothing ties it to clients | `cli/src/server-process.ts:216-220` |
| Standalone | server ends when the client's stdin pipe closes ("The OS closes it even when the TUI is killed before Effect finalizers run") | `services/standalone.ts:26-28`; `server-process.ts:239-252` |
| `run` | SIGINT/SIGTERM: cancels its inbox item if not promoted, interrupts its session, removes its shell jobs, interrupts child sessions, waits until quiet. Never auto-starts a service (`autostart: false`) | `handlers/run.ts:9-16`; `run/noninteractive.ts:259-289` |
| Server restart | execution claims are durable; managed service resumes unreleased claims at boot with synthetic text "The server restarted while you were working. Continue from where you left off without repeating completed work."; `DEFAULT_MAX_ATTEMPTS = 10` per turn; "unregistered servers sharing the database never sweep" | `core/src/session/execution/restart.ts:31-37,50,53-78`; `server/src/process.ts:128-132,276-283` |
| Interrupt reasons | `session.execution.interrupted.reason` ∈ `user shutdown superseded inactivity` | `schema/src/session-event.ts:261` |

### 1.7 (f) Signals and deadlines

| Fact | Detail | Evidence |
|---|---|---|
| Teardown deadline | `DEADLINE = 10 s` after SIGTERM/SIGINT; then prints pending finalizers, waits `LOG_FLUSH = 1 500 ms`, `process.exit(1)` | `cli/src/shutdown-deadline.ts:5,7,18-30` |
| Second signal | reports and exits 1 at once | `shutdown-deadline.ts:31-37` |
| SIGHUP | re-sent as SIGTERM only when stdin or stdout is a TTY | `shutdown-deadline.ts:39-42` |
| Exit codes | 143 for SIGTERM, 130 for other signal interruption; commands set `process.exitCode` | `cli/src/index.ts:118-121,186-194` |
| Service stop | SIGTERM, poll 50 ms × 100, then SIGKILL; registration removed if still owned | `client/src/effect/service.ts:182-197`; `client/src/service-timing.ts:22-23` |
| Standalone child | `killSignal: "SIGTERM"`, `forceKillAfter: "3 seconds"` | `services/standalone.ts:30-31` |
| mini double press | interrupt and exit both need a second press within 5000 ms; Ctrl-C clears a draft first | `tui/src/mini/footer.ts:24-26,960-1034` |
| mini signals | SIGINT → `footer.requestExit()`; SIGUSR2 → theme refresh | `cli/src/mini-host.ts:32-44`; `tui/src/mini/runtime.lifecycle.ts:272,277-279` |
| Proxy | `NO_PROXY`/`no_proxy` forced to include `127.0.0.1,localhost,::1` | `cli/src/index.ts:22-33` |

### 1.8 (g) Environment variables

| Variable | Purpose | Evidence |
|---|---|---|
| `OPENCODE_PASSWORD` / `OPENCODE_SERVER_PASSWORD` (legacy) | password sent to `--server`; adopted by manual `serve` and standalone child; stripped from session env and from stdio server env | `cli/src/env.ts:10-22`; `server-process.ts:87-90` |
| `OPENCODE_CONFIG_DIR` | replaces global config dir (CLI and server) | `cli/src/index.ts:158`; `server-process.ts:39,123`; `util/src/global.ts:79` |
| `OPENCODE_CONFIG` | extra explicit config file | `server-process.ts:132`; `core/src/config/discovery.ts:153` |
| `OPENCODE_CONFIG_CONTENT` | inline config document (high precedence) | `server-process.ts:133`; `core/src/config.ts:313-326` |
| `OPENCODE_CLI_CONFIG_CONTENT` | inline overlay for `cli.json` | `cli/src/config/config.ts:32-34` |
| `OPENCODE_CONFIG_PROJECT_DISABLE` / `OPENCODE_DISABLE_PROJECT_CONFIG` | skip project config walk | `server-process.ts:124-126` |
| `OPENCODE_DISABLE_CLAUDE_CODE` | disables `.claude` skills and CLAUDE.md fallbacks | `server-process.ts:128-139` |
| `OPENCODE_DISABLE_CLAUDE_CODE_SKILLS` / `OPENCODE_DISABLE_CLAUDE_CODE_PROMPT` | disable only skills / only CLAUDE.md | `server-process.ts:130,138` |
| `OPENCODE_DB` | DB file name or `:memory:` | `cli/src/database-path.ts:6,12` |
| `OPENCODE_DISABLE_CHANNEL_DB` | force `opencode.db` on non-release channels | `database-path.ts:8-10` |
| `OPENCODE_MODELS_URL` / `OPENCODE_MODELS_PATH` / `OPENCODE_DISABLE_MODELS_FETCH` | model catalog source / file / no fetch | `server-process.ts:118-120` |
| `OPENCODE_DISABLE_AUTOUPDATE` | skip update check (`1`/`true`) | `cli/src/services/updater.ts:608` |
| `OPENCODE_FILEWATCHER_DISABLE` / `OPENCODE_DISABLE_FILEWATCHER` | disable file watcher | `server-process.ts:145` |
| `OPENCODE_DISABLE_FFF` | disable `fff` file finder (default on except win32) | `server-process.ts:146-149` |
| `OPENCODE_SIMULATE` | swap service graph for simulation backend | `server-process.ts:113`; `server/src/options.ts:71-72` |
| `OPENCODE_FLAGS` | comma list of experimental flags, `-key` off, `all` wildcard | `core/src/flag/resolve.ts:13-19` |
| `OPENCODE_PRINT_LOGS` | set to `1` by `--print-logs`; stderr logger; standalone child stderr inherit | `cli/src/framework/runtime.ts:98`; `services/standalone.ts:29`; `util/src/observability/logging.ts:159-162` |
| `OPENCODE_LOG_LEVEL` | `DEBUG INFO WARN ERROR`, default INFO | `util/src/observability/logging.ts:164-173` |
| `OPENCODE_CLIENT` | client/app name for telemetry and server app name; `acp` sets it | `cli/src/index.ts:167`; `handlers/default.ts:112`; `handlers/acp.ts:24` |
| `OPENCODE_TUI_CHANNEL` | channel shown to TUI | `handlers/default.ts:114` |
| `OPENCODE_TEST_HOME` | overrides `Global.home` only | `util/src/global.ts:16-18` |
| `OPENCODE_PTY_HANDOFF` | JSON handoff of persistent terminals across service restart (internal) | `server-process.ts:49-50`; `client/src/pty-handoff.ts:78` |
| `OPENCODE_PTY_BIN`, `OPENCODE_NODE_PTY_PATH`, `OPENCODE_PARCEL_WATCHER_PATH`, `OPENCODE_PHOTON_WASM_PATH`, `OPENCODE_LIBC` | native binary overrides | `core/src/persistent-pty/binary.bun.ts:9`; `core/src/pty/pty.node.ts:8`; `core/src/filesystem/watcher-binding.ts:3-11`; `core/src/image/photon-wasm.node.ts:3` |
| `OPENCODE_GIT_BASH_PATH` | Windows bash | `server-process.ts:142`; `updater.ts:241` |
| `OPENCODE_SSH_ASKPASS_PORT` / `OPENCODE_SSH_ASKPASS_TOKEN` | binary re-entered as ssh askpass helper | `cli/src/index.ts:37-40`; `cli/src/ssh-askpass.ts:11,18` |
| `OPENCODE_DIRECT_TRACE` | mini JSONL trace under `<log>/direct/<stamp>-<pid>.jsonl` + `latest.json` | `cli/src/mini-host.ts:50-66` |
| `OPENCODE_SHOW_TTFD` | mini startup timing | `cli/src/mini-host.ts:164` |
| `OPENCODE_CLAUDE_PATH` | path to `claude` binary for the `claude-agent` provider | `core/src/plugin/provider/claude-agent/claude/io.ts:23` |
| `OPENCODE_API_KEY`, `OPENCODE_DISABLE_FREE_MODELS`, `OPENCODE_DISABLE_GZIP`, `OPENCODE_GITLAB_AUTH_CLIENT_ID`, `OPENCODE_REPO_CLONE_GITHUB_BASE_URL`, `OPENCODE_TOOL_GUIDANCE` | provider / repo / prompt knobs | `core/src/plugin/provider/opencode.ts:481,195`; `core/src/model-resolver.ts:316`; `core/src/plugin/provider/gitlab.ts:28`; `core/src/repository.ts:166`; `core/src/session/system-prompt.ts:27` |
| `OPENCODE_SESSION_ID`, `OPENCODE_TERMINAL`, `OPENCODE_WORKTREE_BASE`, `OPENCODE_WORKTREE_PATH` | appear in shell tool / pty / worktree code (direction not verified) | `core/src/tool/plugin/shell.ts:54,496`; `core/src/pty.ts:180`; `core/src/shell.ts:984`; `core/src/worktree.ts:249-250` |
| `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_EXPORTER_OTLP_HEADERS`, `OTEL_RESOURCE_ATTRIBUTES` | telemetry export | `cli/src/index.ts:165-166`; `util/src/observability/otlp.ts:30-36` |
| `XDG_DATA_HOME`, `XDG_CACHE_HOME`, `XDG_CONFIG_HOME`, `XDG_STATE_HOME` | base dirs; empty string = unset | `util/src/global-roots.ts:5-8` |
| tui-only (found by grep, not read): `OPENCODE_DRIVE`, `OPENCODE_ROUTE`, `OPENCODE_STORY`, `OPENCODE_FAST_BOOT`, `OPENCODE_EDITOR_SSE_PORT`, `OPENCODE_ZED_DB`, `OPENCODE_NODE_ASSETS_DIR` | — | `tui/src/app.tsx:279,373,384,387`; `tui/src/context/editor.ts:117`; `tui/src/editor-zed.ts:189` |

Build-time constants (not env): `OPENCODE_VERSION`, `OPENCODE_CHANNEL`, `OPENCODE_ARTIFACT`, `OPENCODE_RELEASE_HIGHLIGHTS`, `OPENCODE_CLI_NAME` (`cli/src/version.ts:3-28`).

### 1.9 (h) Global paths

`Global.Service` lives in `packages/util/src/global.ts` (tag `@opencode/Global`), not in core. App name `opencode`.

| Path | Value | Evidence |
|---|---|---|
| `data` | `$XDG_DATA_HOME \|\| ~/.local/share` + `/opencode` | `util/src/global-roots.ts:5,13` |
| `cache` | `$XDG_CACHE_HOME \|\| ~/.cache` + `/opencode` | `global-roots.ts:6,14` |
| `config` | `$XDG_CONFIG_HOME \|\| ~/.config` + `/opencode`; replaced by `OPENCODE_CONFIG_DIR` | `global-roots.ts:7,15`; `global.ts:79` |
| `state` | `$XDG_STATE_HOME \|\| ~/.local/state` + `/opencode` | `global-roots.ts:8,16` |
| `tmp` | `os.tmpdir()/opencode` (realpath) | `global-roots.ts:17`; `global.ts:73-74` |
| `bin` | `<cache>/bin` | `global.ts:20` |
| `log` | `<data>/log` | `global.ts:21` |
| `repos` | `<data>/repos` | `global.ts:22` |
| `home` | `OPENCODE_TEST_HOME ?? os.homedir()` | `global.ts:16-18` |
| Created at startup | `data config state log bin repos tmp` (mkdir recursive) | `global.ts:66-72` |

Files and directories:

| Location | Name | Purpose | Evidence |
|---|---|---|---|
| data | `opencode.db` (or `opencode-<channel>.db` on non-release channels) | SQLite | `cli/src/database-path.ts:4-12` |
| data/log | `opencode.log` (or `opencode-<channel>.log` for local builds) | log file | `util/src/observability/logging.ts:60-61` |
| data | `snapshot/<project-id>/<hash(worktree)>` | shadow git dir | `core/src/snapshot.ts:107-109` |
| data | `artifacts/`, `worktree/<id6>/`, `memory/<project-id>/`, tool-output dir, shell-output dir, blob dir | misc | `core/src/artifact.ts:213`; `worktree/strategies.ts:51`; `plugin/home-memory.ts:64`; `tool-output.ts:71`; `shell.ts:193`; `blob-store.ts:50` |
| data | `auth.json` | V1 credentials, imported by a DB migration | `core/src/database/migration/20260805200742_import_legacy_credentials.ts:39` |
| config | `opencode.json`, `opencode.jsonc` | server config | `core/src/config/discovery.ts:13` |
| config | `cli.json` (schema `https://opencode.ai/v2/cli.json`) | TUI/CLI client config; written atomically, 0600, under a flock in `<state>/locks` | `cli/src/config/config.ts:31,42-47,57`; `cli/src/config/schema.ts:4` |
| config | `service.json` (or `service-<channel>.json`) | service settings: `disabled remote remoteAccepted hostname port password cors env` | `service-config.ts:15-28,131` |
| config | `AGENTS.md` | global instructions | `core/src/config/plugin/instruction.ts:41` |
| config | `project/<project-id>/` | per-project personal overlay (flag `project_overlay`) | `core/src/config/discovery.ts:61-68` |
| config | `config.json` | read by updater for `update`/`autoupdate` policy (with `opencode.json[c]`) | `cli/src/services/updater.ts:199-205` |
| config | `tui.json` | V1 TUI config; migrated into `cli.json` when `cli.json` is absent | `cli/src/config/migrate.ts:100-116` |
| state | `service.json` | service registration | `service-config.ts:122` |
| state | `model.json` | saved model variant preference | `cli/src/mini-host.ts:19` |
| state | `kv.json` | V1 TUI key-value store; migrated | `cli/src/config/migrate.ts:102` |
| state | `prompt-history.jsonl`, `frecency.jsonl`, `prompt-stash.jsonl` | TUI prompt state (grep only) | `tui/src/prompt/history.tsx:104`; `tui/src/prompt/frecency.tsx:42`; `tui/src/prompt/stash.tsx:40` |
| state | `locks/`, `pty/`, machine identity file | locks, persistent PTY root, machine identity | `cli/src/config/config.ts:57`; `core/src/persistent-pty/index.ts:207`; `core/src/machine/identity.ts:176` |
| cache | `skills/<hash>` | downloaded skills | `core/src/skill/discovery.ts:106` |
| home | `~/.opencode/plan/` | only place the `plan` agent may edit | `core/src/plugin/plan.ts:26,35` |
| home | `~/.opencode/bin/opencode` | curl-install binary location (install-method detection) | `cli/src/services/updater.ts:230-235` |
| home | `~/.claude/`, `~/.agents/` | config compatibility roots (skills); `~/.claude/CLAUDE.md` global fallback | `core/src/config/discovery.ts:80-81`; `config/plugin/instruction.ts:42-43` |
| system | `/etc/opencode` (Linux), `/Library/Application Support/opencode`, `%ProgramData%\opencode`; macOS MDM plist `ai.opencode.managed.plist` | managed config, highest authority | `core/src/config/discovery.ts:28-41` |
| project | walk-up from cwd: `.claude`, `.agents`, `.opencode`, `opencode.jsonc`, `opencode.json` | project config | `core/src/config/discovery.ts:93` |

V1 → V2 client-config migration (`cli/src/config/migrate.ts:160-258`): theme name/mode → `theme.{name,mode}`; `keybinds` renamed through `TuiKeybind.CommandMap`; `plugin`/`plugin_enabled` → `plugins`; `leader_timeout` → `leader.timeout`; `scroll_speed`/`scroll_acceleration` → `scroll`; `diff_style` + kv diff keys → `diffs`; kv `terminal_title_enabled` → `terminal.title`; kv `sidebar`, `scrollbar_visible`, thinking, `exploration_grouping` → `session.*`; kv `animations_enabled` → `animations`; `mouse`, `cursor` copied. In an existing `cli.json`: `terminal.copy_on_select` → `terminal.copy` (`select`/`manual`), legacy keybind names renamed (`migrate.ts:37-98`). Legacy `tabs.enabled` → `tabs.mode` (`cli/src/config/schema.ts:12-18`).

`claude-folder-worker.ts`: compile entrypoint that re-exports `core/src/plugin/provider/claude-agent/claude/claude-folder-worker` (`cli/src/claude-folder-worker.ts:1-3`). The worker runs one Claude Agent SDK session helper (`fork` or `remove`) in a worker thread whose env has `CLAUDE_CONFIG_DIR=<configDir>`, because the SDK helpers read that variable from `process.env` (`core/src/plugin/provider/claude-agent/claude/claude-folder-worker.ts:1-10`; `claude/io.ts:39-76`). It touches Claude Code transcripts (`<configDir>/projects/<folder>/<sessionID>.jsonl`, `io.ts:25-35`) and is used only by the `claude-agent` provider.

#### Isolation recipe (sandbox run)

Set all of these:

| Variable | Why |
|---|---|
| `HOME=<sandbox>` | `os.homedir()` feeds `~/.claude`, `~/.agents`, `~/.opencode/plan`, `~/.opencode/bin`, `{file:~/…}`, `~/.aws`, `~/.config/gcloud` (`util/src/global.ts:17`; `core/src/config/variable.ts:63`; `core/src/plugin/provider/amazon-bedrock.ts:28-29`; `google-vertex.ts:65-72`). `OPENCODE_TEST_HOME` alone is not enough: it only changes `Global.home` |
| `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME`, `XDG_CACHE_HOME` → sandbox dirs | all four roots (`util/src/global-roots.ts:5-8`). Must be non-empty |
| `TMPDIR=<sandbox>/tmp` | `tmp` is `os.tmpdir()/opencode`, shared otherwise (`global-roots.ts:17`) |
| unset `OPENCODE_CONFIG_DIR`, `OPENCODE_CONFIG`, `OPENCODE_CONFIG_CONTENT`, `OPENCODE_CLI_CONFIG_CONTENT`, `OPENCODE_DB`, `OPENCODE_PASSWORD`, `OPENCODE_SERVER_PASSWORD` (or set deliberately) | each redirects config/DB/auth |
| `OPENCODE_DISABLE_AUTOUPDATE=1` | no update check or self-install (`updater.ts:608`) |
| `OPENCODE_DISABLE_MODELS_FETCH=1` (optionally `OPENCODE_MODELS_PATH`) | no catalog fetch (`server-process.ts:119-120`) |
| `OPENCODE_DISABLE_CLAUDE_CODE=1` | belt and braces for `.claude` reads (`server-process.ts:128-139`) |
| unset `OTEL_EXPORTER_OTLP_*` | no telemetry export |

Residual reads that env cannot remove: `/etc/opencode` is always discovered on Linux (the CLI passes no `system` option: `server/src/options.ts:30-38`; `core/src/config/discovery.ts:74-78`); project walk-up from cwd reads `.opencode`, `.claude`, `.agents`, `opencode.json[c]` in every ancestor (disable with `OPENCODE_DISABLE_PROJECT_CONFIG=1`, or run from a directory with no such ancestors).

Can an isolated instance reach the real user's service? Not through discovery: the service is located only by the registration file under the state dir, and the password lives there. But the service port is fixed (49374 on release channels), so an isolated instance that auto-starts its own service collides with a real one and fails after 15 s with "Managed service port 49374 on 127.0.0.1 is already in use by PID …" (`server-process.ts:73-78,171-193`; `client/src/effect/service.ts:34-43`). Options: pass `--standalone` on every command (ephemeral port 0, private password); or pre-write `<XDG_CONFIG_HOME>/opencode/service.json` with `{"disabled": true}` so all commands go standalone (`server-connection.ts:51-53`); or `{"port": N}` to run an isolated service on another port (`service-config.ts:24`). `run` never auto-starts a service anyway (`handlers/run.ts:9-10`).

### 1.10 (i) Custom Anthropic-compatible provider (V2 config)

Facts: file names `opencode.json` / `opencode.jsonc` (`core/src/config/discovery.ts:13`). V2 keys: `providers.<id>` with `canonical name env package compatibility settings headers body models` (`schema/src/config/provider.ts:113-122`); model fields `modelID type family name releaseDate compatibility package settings headers body capabilities variants cost disabled limit` (`provider.ts:75-111`); `model` is `"provider/model[#variant]"` or `{providerID, model, variant}` (`schema/src/config/model.ts:12-21`; `schema/src/model.ts:28-42`). V1 `provider` / `npm` / `options` are still accepted and migrated (`core/src/config/normalize.ts:180-187`), and `@ai-sdk/anthropic` is mapped to the native package `@opencode/ai/providers/anthropic` (`core/src/aisdk-native.ts:116`). Native Anthropic default base URL is `https://api.anthropic.com/v1` and the request path is `/messages`, so a custom `baseURL` must include `/v1` when the gateway serves `/v1/messages` (`ai/src/protocols/anthropic-messages.ts:39-40`; `ai/src/route/endpoint.ts:58`). `settings.apiKey` is sent as header `x-api-key` (`ai/src/providers/anthropic-compatible.ts:33`); `anthropic-version: 2023-06-01` is added (`anthropic-messages.ts:1661`). A configured provider gets `activation = "enabled"`, so it is available without a stored credential (`core/src/config/plugin/provider.ts:195`; `core/src/provider.ts:483`). Unknown models default to tools on, input `text,image`, limit `context 200_000 / output 32_000` (`schema/src/model.ts:168-177`).

```json
{
  "model": "luna/gpt-6-luna",
  "providers": {
    "luna": {
      "name": "Luna gateway",
      "package": "@opencode/ai/providers/anthropic-compatible",
      "settings": {
        "baseURL": "http://127.0.0.1:18765/v1",
        "apiKey": "unused"
      },
      "models": {
        "gpt-6-luna": {
          "name": "GPT-6 Luna",
          "limit": { "context": 200000, "output": 32000 }
        }
      }
    }
  }
}
```

Alternative to `apiKey`: omit it and set `"headers": { "x-api-key": "unused" }` on the provider; with no credential and no configured key the route uses `Auth.none` and the header overlay is still applied (`core/src/model-resolver.ts:538-544,611-618`). Not run, so not verified end to end. If the gateway serves `/messages` at the root, drop `/v1`.

### 1.11 Headless `run`

| Fact | Detail | Evidence |
|---|---|---|
| Input | message args joined by space; piped stdin read fully when no args, else waited 1000 ms and appended after a newline; empty → "You must provide a message" | `cli/src/run/run.ts:52,63-73,146-150` |
| `--file` | ≤ 10 MiB regular file; text inlined as `<file name="…">…</file>`; images and PDF sent as `data:` attachments | `run.ts:51,161-193` |
| Flag rules | `--fork` needs `--continue` or `--session`; `--worktree` excludes both | `run.ts:60-62` |
| Session target | `--session` existing → resume; missing → create with that ID; `--continue` → newest non-archived top-level session whose directory equals cwd | `cli/src/session-target.ts:98-133,168-189` |
| Title | `--title ""` → first 50 chars of message + `...` | `run.ts:118-121` |
| Delivery | prompt sent with `delivery: "steer"` and a client-made message ID | `run/noninteractive.ts:71,217-223` |
| Completion | loops on `experimental.session.wait`; then waits for background jobs this prompt started (`experimental.job.list`, inboxes, `session.active`) | `noninteractive.ts:183-208,238-254` |
| Permissions | without `--auto`: stderr `! permission requested: <action> (<resources>); auto-rejecting`, reply `reject` with a fixed feedback message. With `--auto`: reply `once` | `noninteractive.ts:57-58,97-112` |
| Questions / forms | question forms cancelled with feedback so the model continues; any other form is cancelled and fails the run | `noninteractive.ts:54-55,122-140` |
| `--format default` | assistant text to stdout when stdout is not a TTY, else a dim block on stderr; step header `> <agent> · <model>`; tool lines `icon title description` on stderr; errors `Error: …` | `noninteractive.ts:408-412,500-504`; `run.ts:201-220`; `run/ui.ts:10-25` |
| `--format json` | NDJSON on stdout: `{type, timestamp, sessionID, …}` with types `step_start`, `step_finish`, `text`, `reasoning` (only with `--thinking`), `tool_use`, `retry`, `background_wait`, `error` | `noninteractive.ts:368-372,392,407,446,465,475,492`; `run.ts:222-233` |
| Exit code | 1 when the first idle marker after the prompt is not `succeeded`, or on any failure | `noninteractive.ts:304-307,314-331` |

### 1.12 `packages/cli-rs`

Not a launcher. A Rust port of the CLI and TUI on OpenTUI's Rust crates (`opentui = "=0.9.9"`), binary `opencode-native`, "does not ship yet". It is a client of the TypeScript server over HTTP: runs the server from `OPENCODE_TS_BIN`, else `opencode` beside itself, else on `PATH`; shares sessions, the background service and `cli.json` with the TS client; runs TS TUI plugins on its own Bun process plus Luau plugins. Crates: `cli tui mini ui service api api-types store local acp plugin plugin-abi drive parity latex mermaid util`. Evidence: `packages/cli-rs/README.md:1-36`; `packages/cli-rs/Cargo.toml:1-2,47`; `packages/cli-rs/crates/cli/Cargo.toml:1-11`.

---

## 2. mini (`packages/tui/src/mini/*`)

### 2.1 What it is

| Fact | Detail | Evidence |
|---|---|---|
| Model | two lanes: immutable append-only terminal scrollback for the transcript + a mutable footer for prompt, status, permission and form UI. No alternate screen | `tui/src/mini/types.ts:1-13`; `footer.ts:1-14` |
| Renderer | OpenTUI `createCliRenderer` with `screenMode: "split-footer"`, `footerHeight: 4`, `externalOutputMode: "capture-stdout"`, `useMouse: false`, `targetFps: 30`, `maxFps: 60`, `exitOnCtrlC: false`, `consoleMode: "disabled"`, `clearOnShutdown: false` | `runtime.lifecycle.ts:42,160-176` |
| Commits | `StreamCommit {kind, text, phase start/progress/final, source, tool, part, …}`; kinds `system user assistant reasoning tool error`; flushed commits "cannot be rewritten" | `types.ts:169-170,433-464` |
| Requirements | TTY stdout ("opencode mini requires a TTY stdout"); when stdin is piped, input comes from `/dev/tty` (`CONIN$` on Windows) and the pipe becomes initial input, merged before `--prompt` | `cli/src/mini.ts:38,185-194`; `cli/src/mini-host.ts:92-113` |
| Shutdown | footer.close → destroy → restore passthrough output → leave split-footer → destroy renderer | `runtime.lifecycle.ts:94-116,302-345` |
| Terminal title | Linux only: `OC | <title>` (truncated at 40), `OpenCode` for fallback titles | `runtime.lifecycle.ts:178-183` |
| Demo | hidden `--demo`: drives the same commits without a model; `/permission [kind]`, `/form [kind]`, `/fmt <kind>` | `demo.ts:1-16` |

### 2.2 Features

| Feature | Detail | Evidence |
|---|---|---|
| Footer views | exactly one of `prompt`, `permission`, `form`; permission wins over form | `types.ts:300-303`; `session-data.ts:3-7` |
| Prompt routes | `composer`, `queued-menu`, `subagent-menu`, `subagent`, `command`, `agent`, `model`, `variant`, `settings` | `types.ts:305-314` |
| Prompt input | textarea up to `TEXTAREA_MAX_ROWS = 6`; history ring (up at offset 0 saves the draft); paste command; external editor | `footer.prompt.tsx:74`; `prompt.shared.ts:1-9`; `footer.prompt.tsx:1171,1209,1224,1233` |
| `@` mentions | agents, files, references | `footer.prompt.tsx:507` |
| Slash list | built-ins `/editor`, `/settings`, `/new`, `/compact`, `/exit`, `/quit`, `/q`; then server commands not shadowed by a built-in. `:q` also exits | `footer.prompt.tsx:508-545`; `prompt.shared.ts:71-84` |
| Shell mode | key `!` enters; prompt carries `mode: "shell"`; no image attachments there | `footer.prompt.tsx:168,879,1248,1266-1272` |
| Images | preview strip of up to 3 with `+N more` | `footer.prompt.tsx:82-92,277-306` |
| Command palette | Session: Open editor, Show status, View subagents (when any), Compact session, New session. Agent: Switch agent, Switch model, View pending prompts (when any), Variant cycle, Switch model variant (when variants). System: Clear screen, Settings, Exit | `footer.command.tsx:417-524` |
| Pickers | "Select agent", "Select model", "Select variant", "Select subagent", "Pending prompts", "Settings" | `footer.command.tsx:664,829,914,1003,1079,1170` |
| Settings | Verbosity, Thinking, Tools, Shell, Turn summary, Footer details, Splash, Monochrome UI, Work spinner | `footer.command.tsx:707-787` |
| Setting defaults | thinking `show`, tools `hide`, shell_output `hide`, turn_summary `show`, footer `show`, splash `show`, work_spinner `block-soft-slide`, mono `false`; read from `cli.json` key `mini` | `runtime.boot.ts:87-98`; `types.ts:414-423` |
| Verbosity presets | `quiet`: all five knobs hidden. `default`: thinking, turn summary, footer shown; tools and shell output hidden. `everything`: all shown. Anything else is `Custom` | `verbosity.ts:3-38` |
| Permission footer | stage 1 options `once`, `always`, `reject`; `always` needs a second stage `confirm`/`cancel`; `reject` opens a text stage whose message is sent as feedback; escape moves to the reject stage (or back from the always stage) | `permission.shared.ts:6-7,36-46,117-199` |
| Permission body | built from request action/resources/metadata plus the tool's input; diff or patch preview; mono mode inlines the diff as text | `permission.shared.ts:48-71` |
| Form footer | field types `string number integer boolean multiselect external`; custom free-text answers; confirm step | `form.shared.ts:59,76-80,117-123` |
| Subagent view | one tab per child session with status `running completed cancelled error`; child sessions found from tool metadata, session list by `parentID`, active map, and live events; detail transcript rebuilt from projected messages; per-child interrupt | `types.ts:316-333`; `stream-v2.subagent.ts:1-15` |
| Pending prompts | actions `steer`, `queue`, `cancel` through `session.inbox.update` / cancel; commands `queued_prompt.undo`, `queued_prompt.delete` | `types.ts:100`; `runtime.ts:393`; `footer.command.tsx:979,989` |
| Submit while busy | plain Enter submits with `delivery: "steer"`; the `prompt.queue` command submits as `queue`; a prompt with no explicit delivery arriving mid-turn is admitted as `queue`; all are sent to the server's durable inbox at once | `footer.prompt.tsx:1193,1343,1431`; `runtime.queue.ts:256-276` |
| Local commands | `/exit` closes the footer; `/new` and `/compact` are queued local operations | `runtime.queue.ts:95,251-254,279-282` |
| Splash | entry header (version + directory, `~`-shortened); exit banner with session title and `Continue opencode mini -s <session_id>`; animated startup variant when splash on, not mono, animations on | `splash.ts:1-4,183-184`; `runtime.lifecycle.ts:123-128,190-206,320-332` |
| Turn summary | system row `<agent> · <model> · <duration>` | `turn-summary.ts:11` |
| Status line | phase `idle`/`running`, status, notice, model, usage `{tokens, percent, cost}`; "Press <key> again to exit / interrupt" | `types.ts:177-186`; `footer.view.tsx:400-404` |
| Spinner | one-cell spinner from `WORK_SPINNERS[work_spinner]`; mono uses `SEED_MONO`; static fallback glyph `▪` or `*` | `footer.view.tsx:14-15,495,961-963` |
| Mono/ASCII | setting `mono`: Kitty keyboard protocol off, every non-ASCII cell rewritten (`→` to `->`, `←` to `<-`, `✱ ⚙ ◈` to `*`, `✖ ✗` to `!`, `…` to `...`, borders to `+ - \|`, unknown to `?`), shortcut arrows spelled out, truncation with `...`, no startup animation | `mono.ts:17-60,212-277`; `runtime.lifecycle.ts:168-170,177,236-242` |
| Theme | resolved from the terminal palette and `cli.json` `theme`; `system` theme generated from terminal colours; SIGUSR2 refreshes it | `runtime.lifecycle.ts:3-4,184,272`; `theme.ts:290-321` |
| Replay | on resume, history is rendered from `message.list` pages, newest first, limit `--replay-limit` or 200; `--no-replay` skips it at first connect; on resize the split footer is reset and history replayed after re-writing the entry splash; local rows kept for replay: last 100 | `stream-v2.transport.ts:906-914,1535`; `runtime.lifecycle.ts:368-390`; `runtime.ts:164,564`; `cli/src/commands/handlers/mini.ts:34-35` |
| Variant | priority: CLI flag, then session history, then saved preference in `<state>/model.json`; cycling updates both | `variant.shared.ts:1-8,47-58`; `cli/src/mini-host.ts:19` |
| Clear screen | erases the visible display, keeps terminal scrollback, repaints footer | `footer.view.tsx:536-540` |
| Reconnect | on stream loss: status `reconnecting`, ask the service for a (possibly new) endpoint, wait 250 ms, resubscribe, re-hydrate from projected messages | `stream-v2.transport.ts:1509-1575`; `cli/src/mini.ts:160-183` |

### 2.3 Keys

Keys for prompt-level actions are not hard-coded in mini: they are keymap command IDs resolved from the shared TUI keybind config (`RunTuiConfig` picks `keybinds`, `leader`, …, `types.ts:409-412`; `footer.ts:31,328`). Default key values live in `packages/tui/src/config` (not read).

| Command ID | Title / context | Evidence |
|---|---|---|
| `prompt.clear` | "Clear prompt or exit" | `footer.prompt.tsx:1156-1157` |
| `prompt.paste` | Paste | `footer.prompt.tsx:1171` |
| `session.interrupt` | Interrupt session (two presses) | `footer.prompt.tsx:1177-1178` |
| `prompt.queue` | Queue prompt | `footer.prompt.tsx:1193-1194` |
| `prompt.editor` | Open editor | `footer.prompt.tsx:1209-1210` |
| `prompt.history.previous` / `.next` | history | `footer.prompt.tsx:1224,1233` |
| shell mode | bound to literal `!`; two "Exit shell mode" commands | `footer.prompt.tsx:1248-1249,1266-1272` |
| `prompt.autocomplete.prev/next/hide/select/complete` | autocomplete menu | `footer.prompt.tsx:1287-1318` |
| `app.clear` | Clear screen | `footer.view.tsx:545` |
| `command.palette.show` | Open command palette | `footer.view.tsx:557` |
| `variant.cycle` | Cycle model variant | `footer.view.tsx:563` |
| `session.child.first` | View subagents | `footer.view.tsx:575` |
| `session.queued_prompts` | View pending prompts | `footer.view.tsx:587` |
| `composer.subagent.interrupt` | Interrupt subagent (subagent route, running) | `footer.view.tsx:595-617` |

Hard-coded keys:

| Context | Keys | Evidence |
|---|---|---|
| Menus / pickers | `escape` or `ctrl+c` close; `up`/`ctrl+p`, `down`/`ctrl+n`; `pageup`, `pagedown`, `home`, `end`; `return` select; `ctrl+u` clears the filter; `left`/`right` change a setting value | `footer.command.tsx:196-254,822` |
| Permission | `pageup`/`pagedown` scroll; `tab`, `left`/`h`, `right`/`l` move; `return` run; `escape` | `footer.permission.tsx:130,257-288` |
| Form | `escape`; `pageup`/`pagedown`; `tab`/`shift+tab`, `left`/`h`, `right`/`l` between fields; `up`/`k`, `down`/`j` options; `return` | `footer.form.tsx:247-298,574` |
| Subagent view | `escape` back; `tab` next; `up`/`k`, `down`/`j`; `pageup`/`pagedown` | `footer.subagent.tsx:121-147` |

### 2.4 Tool rendering (`tool.ts`)

Each rule has `view {output, final, snap}`, `run` (one-line summary used by `opencode run`), `scroll.start/progress/final` (scrollback text) and `snap` (structured body) (`tool.ts:1-13`; registry `tool.ts:914-1103`).

| Tool | `run` line (icon + title) | Scrollback start | Final / body | Evidence |
|---|---|---|---|---|
| `shell` | `$ <command>`; block with trimmed output | `$ cmd` or `<dir>$ cmd` | progress = ANSI-stripped output minus echoed command; final `shell completed (exit N) · <duration>`; progress hidden when shell_output is hidden | `tool.ts:651-716,925-936,1166-1173,1338` |
| `read` | `→ Read <path>` + other primitive inputs | `→ Read <path> <extras>` | none | `tool.ts:383-391,718-723,1022-1031` |
| `write` | `← Write <path>`; block with output | empty | code snapshot | `tool.ts:393-400,937-948` |
| `edit` | `← Edit <path>`; block with patch/diff | empty | diff snapshot | `tool.ts:410-418,949-960` |
| `patch` | `% Patch N file(s)` | empty | `+ Created`, `- Deleted`, `→ Moved a → b`, `~ Patched`; max 6 rows then `… and N more`; diff snapshot | `tool.ts:447-460,737-779,961-973` |
| `glob` | `✱ Glob "<pattern>"` + `in <dir> · N matches` | `✱ Glob "<pattern>" in <dir>` | error text only | `tool.ts:349-360,860-873,1032-1042` |
| `grep` | `✱ Grep "<pattern>"` + `in <dir> · N matches` | `✱ Grep "<pattern>" in <dir>` | none | `tool.ts:362-373,875-884,1043-1052` |
| `list` | `→ List <dir>` | same | none | `tool.ts:375-381,886-893` |
| `webfetch` | `% WebFetch <url>` | same | none | `tool.ts:402-408,895-902` |
| `websearch` | `◈ <provider label> "<query>"` | same | none | `tool.ts:420-426,904-911` |
| `subagent` | icon `✗`/`•`/`✓`; title = description or `<Agent> Subagent`; description `<Agent> Agent` | empty | `# <Agent> Subagent` + description; structured task snapshot | `tool.ts:428-437,781-815,984-996` |
| `todowrite` | `# Todos`; block of `<marker> <content>` lines | empty | structured todo snapshot | `tool.ts:462-471,997-1008` |
| `question` | `→ Asked N question(s)` | empty | `? <question>` / answer rows, max 4 then `… and N more` | `tool.ts:473-479,825-850,1009-1021` |
| `skill` | `→ Skill "<name>"` | same | none | `tool.ts:439-445,856-858,1093-1103` |
| `lsp` | `→ LSP <operation> <path>:<line>:<char>` | same | none | `tool.ts:500-526,852-854,1063-1072` |
| `batch` | `# Batch N tool(s)`; block | empty | output | `tool.ts:490-498,974-983` |
| `invalid` | `✗ Invalid Tool`; block | empty | output | `tool.ts:481-488,915-924` |
| unknown / MCP | `⚙ <name> <JSON input>` (or `Unknown`) | `⚙ <name> <primitive inputs>` | `<name> completed · <duration>`; error `✖ <name> failed: <error>`; default view `{output: true, final: true}` | `tool.ts:276-322,336-343,1175-1182` |

Session shell commands (user `!` mode) render `$ <command>` then output (`tool.ts:1318-1336`).

### 2.5 Transport and relation to `run`

| Fact | Detail | Evidence |
|---|---|---|
| Subscription | `client.event.subscribe()` (the volatile `/api/event` feed); first event must be `server.connected`; events buffered until hydration finishes | `stream-v2.transport.ts:1517-1549` |
| Events consumed | `session.execution.started/succeeded/failed/interrupted`, `session.step.started/ended/failed`, `session.text.*`, `session.reasoning.*`, `session.tool.input.started/ended`, `session.tool.called/progress/success/failed`, `session.shell.started/ended`, `session.compaction.started/delta/ended/failed`, `session.inbox.enqueued/delivered/cancelled/delivery.changed`, `session.skill.activated`, `session.renamed`, `permission.asked/replied`, `form.created/replied/cancelled` | `stream-v2.transport.ts:1050-1441`; `stream-v2.subagent.ts:985` |
| Durable log | mini does not use `/api/experimental/session/:id/log`; it re-reads projected messages on reconnect | `stream-v2.transport.ts:906-914,984-1034` |
| Shared with `run` | `run` imports `toolInlineInfo` and `toolOutputText` from `@opencode/tui/mini/tool`; `MiniToolPart` is "Retained only for the noninteractive run JSON/V1 compatibility boundary" | `cli/src/run/run.ts:11`; `cli/src/run/noninteractive.ts:17`; `types.ts:267-277`; `tool.public.ts:1-3` |
| Not shared | `run` has its own event loop and renderer; no footer, no scrollback writer | `cli/src/run/noninteractive.ts:66-312` |

---

## 3. Core (`packages/core/src`, schemas in `packages/schema/src`)

### 3.1 Permissions

| Fact | Detail | Evidence |
|---|---|---|
| Rule | `{action, resource, effect}`, effect ∈ `allow deny ask`; a ruleset is an ordered array | `schema/src/permission.ts:56-66` |
| Matching | wildcard on both action and resource; last matching rule wins; no match → `ask` | `core/src/permission/policy.ts:78-83,107-109` |
| Several resources | combined as `deny > ask > allow` | `policy.ts:111-117` |
| Layers | agent permissions then session permissions (last-match-wins); if that yields `deny` it is final; saved approvals are a fallback that can only settle `ask` | `core/src/permission.ts:191-196,210-215`; `policy.ts:31-36,70-76` |
| Config merge | top-level `permissions` are appended to every agent's rules, then the agent's own `permissions` | `core/src/config/plugin/agent.ts:63-72,100-103` |
| Unknown agent | `{action "*", resource "*", effect "deny"}` | `core/src/permission.ts:22,195` |
| Path case | actions `external_directory`, `read`, `edit` ignore case on macOS and for Windows machine paths | `policy.ts:7-14` |
| Actions seen in tool code | `read`, `edit`, `external_directory`, `shell`, `grep`, `glob`, `webfetch`, `websearch`, `subagent`, `skill`, `question`, `machine_forward`, MCP resource/event actions (`opencode_read_mcp_resource`, …) | grep `action: "…"` in `core/src/{tool,plugin,file-write.ts}`; `core/src/plugin/agent.ts:60-92` |
| Request to clients | `{id ("per…"), sessionID, action, resources[], save[]?, metadata?, source {type "tool", messageID, id}?, message?}` | `schema/src/permission.ts:10-39` |
| Reply | `once`, `always`, `reject`, plus optional `message` | `schema/src/permission.ts:42`; `core/src/permission.ts:48-52` |
| `reject` without message | `DeclinedError`, tunnelled as a defect so the turn stops rather than feeding the model | `core/src/permission.ts:300-306,345-349` |
| `reject` with message | `CorrectedError`: becomes tool failure text and the model continues; all other pending requests of the same session and assistant message are rejected with the same outcome | `core/src/permission.ts:71-77,351-366` |
| `always` | inserts `request.save` patterns into a DB table keyed by project (`PermissionTable`: project_id, action, resource), then auto-approves other pending requests that now evaluate to `allow` | `core/src/permission.ts:369-392`; `core/src/permission/saved.ts:69-84` |
| Web URL "always" | saves the site origin and `origin/*`, not the single URL | `core/src/permission.ts:98-109` |
| Saved approvals API | `GET /api/permission/saved`, `PATCH`/`DELETE /api/permission/saved/:id` | `protocol/src/groups/permission.ts:44-80` |
| Shutdown | closing a location rejects every pending request | `core/src/permission.ts:164-177` |
| Timeout | none in the service; requests wait on a deferred | `core/src/permission.ts:257-316` |
| Unattended work | `Unattended` ruleset: an `ask` not explicitly allowed becomes deny "…needs approval, and nobody is present to give it" | `core/src/permission.ts:61-67,225-241` |
| Plugin hook | `permission` / `evaluate` hook can change the effect | `core/src/permission.ts:216-224` |
| `--auto` | no server-side mode. `run --auto` answers every ask with `once`; denies never reach an ask. The TUI maps `--auto` to a client-side `autoaccept` mode | `cli/src/run/noninteractive.ts:104-109`; `core/src/permission.ts:290-297`; `tui/src/context/permission.tsx:14` |
| Managed policies | separate `policies` list (`action`, `resource`, `effect`) from system config / integrations; earliest-loaded wins; message "Blocked by configuration policy" or "Blocked by <org>'s policy" | `core/src/managed-policy.ts:10-39` |

### 3.2 Agents

Default for a new agent: mode `primary`, not hidden, rules `* allow`, `skill *@sha256:* ask`, `read *.env ask`, `read *.env.* ask`, `read *.env.example allow` (`schema/src/agent.ts:47-63`).

| Agent | Mode | Hidden | Extra rules / properties | Evidence |
|---|---|---|---|---|
| `build` (name "Build", default ID) | primary | no | `question allow` | `core/src/agent.ts:13`; `core/src/plugin/agent.ts:56-61` |
| `plan` ("Plan") | primary | no | `question allow`, `edit * deny`, `edit ~/.opencode/plan/* allow`; `instructions {selected, unselected}`; blocked edit/write/patch errors rewritten to "Cannot use <tool> to modify files outside the Plan directory" | `core/src/plugin/plan.ts:13-47` |
| `general` ("General") | subagent | no | `question deny`, `subagent deny` | `plugin/agent.ts:63-72` |
| `explore` ("Explore") | subagent | no | own system prompt; `* deny`, then allow `shell grep glob webfetch websearch read external_directory`; `.env` asks; `subagent deny` | `plugin/agent.ts:7-17,74-94` |
| `compaction` | primary | yes | — | `plugin/agent.ts:96-100` |
| `title` | primary | yes | `* deny`; title prompt | `plugin/agent.ts:19-38,102-108` |
| `summary` | primary | yes | `* deny`; summary prompt | `plugin/agent.ts:40-50,110-116` |

Agent fields: `id name model request system instructions description mode hidden color steps permissions` (`schema/src/agent.ts:23-44`). No built-in colours set. Default agent: `default_agent` config if selectable, else `build`, else first non-subagent non-hidden (`core/src/agent.ts:53-64`). Config agents: `agents.<id>` with `model request system description mode hidden color (#RRGGBB) steps disabled permissions` (`schema/src/config/agent.ts:9-26`); markdown files `{agent,agents}/**/*.md` and `{mode,modes}/*.md` (latter primary) in config dirs (`core/src/config/plugin/agent.ts:23-27`).

### 3.3 Commands

| Fact | Detail | Evidence |
|---|---|---|
| Built-ins | `init` ("guided AGENTS.md setup") and `review` ("review changes [commit\|branch\|pr], defaults to uncommitted"); each sends a prompt template with `${path}` = project dir and `$ARGUMENTS` (or user text appended) | `core/src/plugin/command.ts:29-54,107-111` |
| MCP prompts | become commands named `<server>:<prompt>` (non `[A-Za-z0-9_-]` → `_`); positional args; missing required args → usage error | `plugin/command.ts:55-102,124-130` |
| Config commands | `commands.<name>` with `template description agent model subagent` (`subtask` deprecated alias); markdown `{command,commands}/**/*.md` | `schema/src/config/command.ts:7-14`; `core/src/config/plugin/command.ts:119-124` |
| Template | `$ARGUMENTS`, `$1…$N` (last placeholder swallows the rest), `` !`shell` `` interpolation run in the location directory (concurrency 2); no placeholder → user text appended | `config/plugin/command.ts:167-230` |
| Subagent command | when `subagent` is set or the command agent is a subagent: child session created, prompt prefixed "You are a subagent spawned by another session.", started as a subagent job | `config/plugin/command.ts:74-97` |
| Execution | `POST /api/session/:sessionID/command` with `delivery` | `core/src/session.ts:234-245`; `protocol/src/groups/session.ts:415` |

### 3.4 Config

Precedence, lowest to highest (`core/src/config.ts:388-411`): managed policies; integration documents; well-known remote config; global config dir (`opencode.json` then `opencode.jsonc`); `OPENCODE_CONFIG` file; project files found walking up from cwd; project `.opencode` dirs; `<config>/project/<id>` overlay (flag `project_overlay`); `OPENCODE_CONFIG_CONTENT`; managed settings (system dir, MDM). Substitution: `{env:VAR}` (missing → empty) and `{file:path}` (relative to the config file, `~/` expanded, missing → empty with a warning) (`core/src/config/variable.ts:28-84`). Unknown keys are ignored (`onExcessProperty: "ignore"`, `config.ts:148`).

Top-level keys (`schema/src/config.ts:26-121`):

| Key | Purpose | Client-visible effect |
|---|---|---|
| `$schema` | schema reference | — |
| `shell` | default shell for terminal and shell tool | terminal |
| `model` | default model (`provider/model#variant`) | model shown/selected |
| `default_agent` | default primary agent | agent picker default |
| `update` | `disable notify auto` | update prompts |
| `share` | `manual auto disabled` | schema only; no consumer found |
| `enterprise.url` | "Enterprise sharing service configuration" | schema only |
| `username` | displayed name, telemetry identity | transcript label |
| `timezone` | zone for schedules | automations |
| `automations` | enable timers/cron/push triggers (default true) | automations |
| `permissions` | ordered rules | permission prompts |
| `policies` | provider/tool/integration access policies | blocked messages |
| `agents` | overrides and custom agents | agent list |
| `snapshots` | enable undo snapshots | undo/revert |
| `watcher` | `ignore` list | file events |
| `formatter` | `true/false` or per-formatter entries | none (silent) |
| `lsp` | `true/false` or server entries | schema only; no runtime |
| `media` | media processing | attachments |
| `tool_output` | truncation thresholds | tool output |
| `mcp` | `timeout`, `servers` | MCP status, commands |
| `compaction` | `auto background keep.tokens buffer` | compaction events |
| `skills` | extra skill paths/URLs | skill list |
| `commands` | slash commands | slash list |
| `instructions` | extra instruction paths/URLs | — |
| `references` | named dirs / git repos as context | `@` references |
| `websearch` | provider selection | tool label |
| `plugins` | plugin directives | plugins |
| `worktree` | worktree directory defaults | worktrees |
| `warming` | cache keep-alive requests | — |
| `providers` | provider/model definitions | model list |
| `experimental` | flags + `subagent_depth`, `location_idle_timeout`, `image_generate`, `video_generate`, `part_rows` | varies |

V1 keys still accepted and migrated: `snapshot`→`snapshots`, `autoupdate`→`update`, `autoshare`→`share: "auto"`, `attachment`→`media`, `reference`, `command`, `agent`, `mode`, `provider`, `permission`, `tools`, `plugin`, `small_model`, `compaction.reserved`→`buffer`, `compaction.preserve_recent_tokens`→`keep.tokens` (`core/src/config/normalize.ts:70-207,408-438`). Rejected as unsupported: top-level `logLevel`, `server`, `subagent_depth`, `layout`; `compaction.tail_turns`, `compaction.prune`; provider `id whitelist blacklist`; model `release_date attachment reasoning temperature experimental` (`normalize.ts:46-56,395-396`). `theme`, `keybinds`, `tui` are not server config keys: client settings live in `cli.json` (`cli/src/config/schema.ts:6-9`).

Experimental flag registry: `todo` (opt-in only), `media_blob`, `artifacts`, `console_watches`, `recommended_api`, `model_speeds`, `full_codemode`, `codemode_agents`, `machines`, `home_memory`, `project_overlay`, `opencode_api` (local/dev only), `mcp_skills`, `compaction_jobs`, `sqlite_fts`, `browser_stream_tunnel`; on by default only in `local`/`dev` builds (`schema/src/config/flag.ts:10-46`; `core/src/flag/resolve.ts:21-22`).

### 3.5 Other subsystems

| Topic | Finding | Evidence |
|---|---|---|
| Snapshot store | shadow git repository at `<data>/snapshot/<project-id>/<hash(realpath worktree)>`, seeded from the project's repo; captures content-addressed trees scoped to the location dir; untracked files over 2 MiB skipped; objects packed at most every 10 minutes | `core/src/snapshot.ts:102-117,133-160` |
| Snapshot limits | only for git projects (`location.vcs.type === "git"`) with `snapshots` not false; non-git: capture returns undefined, restore fails "Snapshots are disabled"/"Project is not a Git repository"; non-local environments use a no-op | `snapshot.ts:86,105,131,223-224`; `core/src/config/plugin/snapshot.ts:15-19` |
| Revert stage | picks, for each file touched by assistant messages after the boundary message, the snapshot at that message's start; restores those files; records `{messageID, snapshot (pre-revert state), files (diffs)}`; publishes `session.revert.staged`. `files: false` moves the boundary without touching files | `core/src/session/revert.ts:22-56,83-112` |
| Revert clear | restores reverted files from the saved pre-revert snapshot; `session.revert.cleared` (this is redo) | `revert.ts:58-73` |
| Revert commit | publishes `session.revert.committed {to}`; history after the boundary is dropped by projection | `revert.ts:75-81` |
| Revert API | `POST …/revert/stage`, `DELETE …/revert`, `POST …/revert/commit`; `BusyError` possible | `protocol/src/groups/session.ts:545-570`; `core/src/session.ts:263-276` |
| Share | removed from runtime: only the `share` and `enterprise` config keys and a V1 session schema field remain; no endpoint, event or handler | `schema/src/config.ts:42-51`; `schema/src/v1/session.ts:545`; grep over core/server/protocol |
| Formatter | runs after file writes (`FileWrite.commit`) and patch application; first matching formatter that exits 0 wins; `$FILE` substituted; output ignored; failures only logged; no event to clients. Only registered when `formatter` is configured (`true` or object) | `core/src/file-write.ts:82-89`; `core/src/tool/plugin/patch.ts:271`; `core/src/formatter.ts:57-98`; `core/src/config/plugin/formatter.ts:29-41` |
| Built-in formatters | `gofmt mix oxfmt prettier biome zig clang-format ktlint ruff air uv rubocop standardrb htmlbeautifier dart ocamlformat terraform latexindent gleam shfmt nixfmt rustfmt pint ormolu cljfmt dfmt` | `core/src/formatter/builtins.ts:240-268` |
| LSP | no runtime in V2. Config schema and an `lsp.updated` event definition exist; write/edit tools carry "TODO: Add LSP notification and diagnostics after LSP runtime exists." mini keeps an `lsp` tool rule | `schema/src/config/lsp.ts`; `schema/src/lsp-event.ts`; `core/src/tool/plugin/write.ts:31`; `edit.ts:254`; `core/src/file-mutation.ts:191` |
| Skills | directories named `skills` under config roots, each skill a folder with `SKILL.md`; remote indexes downloaded to `<cache>/skills/<hash>`; `skills` config adds paths/URLs; `GET /api/skill`; prompt parts of type `skill`; `session.skill.activated` event; `skill` permission action; versioned skills ask per version | `core/src/config/plugin/skill.ts:92,99`; `config/plugin/skill-scan.ts:29`; `core/src/skill/discovery.ts:106-112`; `protocol/src/groups/skill.ts:10`; `schema/src/agent.ts:57-58` |
| Automations | stored prompts, shell commands or Code Mode actions fired by triggers `at`, `every`, `cron`, or MCP push `event`; statuses `active paused done`; outcomes `fired late skipped disabled failed expired`; run from any server process; REST under `/api/experimental/automation` (create, list, get, pause, resume, delete) | `schema/src/automation.ts:26-129`; `schema/src/config.ts:58-61`; `server/src/process.ts:133-134`; `protocol/src/groups/automation.ts:33-70` |
| Jobs | background work units of kind `shell subagent image video codemode`, status `running completed error cancelled`; event `experimental.job.updated`; `GET /api/experimental/job`, `POST /api/experimental/job/:id/cancel`; results return to the model as `<background-result kind="…">` messages | `schema/src/job.ts:8-79`; `protocol/src/groups/job.ts:32-45`; `core/src/tool/plugin/subagent.ts:19-23` |
| Subagent depth | limit `experimental.subagent_depth ?? 1`; error "Subagent depth limit reached (N). Increase "experimental.subagent_depth" to allow nested subagents." | `core/src/session/subagent-depth.ts:9-21`; `core/src/tool/plugin/subagent.ts:89-96` |
| Subagents | always background: the tool returns at once with a child `sessionID`; parent gets a background-result message each time the child goes idle; follow-ups can target an existing child; child sessions carry `parentID` and inherit location, metadata, permissions, cwd | `core/src/tool/plugin/subagent.ts:42,53`; `core/src/session.ts:308-355` |
| Compaction defaults | `auto: true`, `keep: 15_000` tokens, `background: true` | `core/src/session/compaction.ts:275` |
| Compaction threshold | ceiling = window − buffer if `buffer` set (percent of window or tokens, must be below window); else window − max(15% of window, 16 000 when window ≥ 32 000). Window = min(input, context). Unknown window never auto-compacts; 200 000 assumed for sizing the summary | `compaction.ts:131,137,139,1209-1235,300-303` |
| Background summary | starts 60 000 tokens before the ceiling while ≥ 30 s of prompt-cache lifetime (5 min default) remains; stops after 2 failures | `compaction.ts:160-173` |
| Compaction API/events | `POST …/compact`; `session.compaction.started {reason auto\|manual}`, `.delta` (ephemeral), `.ended`, `.failed`; a compaction is also an inbox item type | `protocol/src/groups/session.ts:513`; `schema/src/session-event.ts:599-641`; `schema/src/session-inbox.ts:50-54` |
| `session.background` | moves active blocking tools of the session to background jobs and injects a synthetic message listing them; no-op when idle | `core/src/session.ts:551-568`; `protocol/src/groups/session.ts:777-788` |
| `session.environment` | `PUT …/environment`: replaces the process environment used by local shell commands for the session; clients send their env minus the password vars when the server is local | `core/src/session.ts:414-418`; `cli/src/env.ts:15-22`; `cli/src/session-target.ts:77-82` |
| `session.fork` | new session with `parentID`; boundary `before <messageID>` or `through` the last message; empty session → `ForkEmptyError`; adopts the parent's newest instruction state; plugin hook `session.fork` | `core/src/session.ts:359-412` |
| `session.move` | `POST …/move` with a location and `delivery`: "Move a session to another project directory at the requested delivery boundary"; implemented as an inbox item of type `move` | `protocol/src/groups/session.ts:368-379`; `schema/src/session-inbox.ts:41-46,55` |
| Other session ops | create (idempotent on ID), get, list (cursor carries filters, default limit 50), remove (interrupts, cancels jobs, deletes children), rename, archive/unarchive, setMetadata, setPermissions, switchAgent, switchModel, cwd/setCwd (experimental), messages, context, diff, generate, shell, skill, synthetic, wait, active, resume, interrupt, view | `core/src/session.ts:132-277,420-434` |
| Inbox | durable list of admitted work not yet in history: item types `user synthetic compaction move`, each with `delivery`; `GET …/inbox`, `DELETE …/inbox/:inboxID`, `PATCH …/inbox/:inboxID` (change delivery) | `schema/src/session-inbox.ts:48-60`; `core/src/session.ts:181-191`; `protocol/src/groups/session.ts:615-642` |
| Steer vs queue | `steer`: "delivers before the agent's next model call, even mid-work"; `queue`: "waits until the agent finishes its current work, then delivers one queued item at a time. Sending defaults to steer." At a step boundary only steers are promoted; with no steers, one queued item is taken only at an input boundary | `schema/src/session-inbox.ts:11-15`; `core/src/session/inbox.ts:53-62,527-544` |
| Prompt call | returns once queued, not when finished; `resume: false` adds without starting the agent; archived session is unarchived | `protocol/src/groups/session.ts:382-412` |
| Interrupt | `POST …/interrupt[?resume=true]` → `{interrupted}`; with resume it continues with pending steers, compaction and moves while queued prompts keep waiting | `protocol/src/groups/session.ts:753-775` |
| Title | agent `title`; input = first user message (≤ 2 000 chars), or original request + recent conversation (≤ 8 000) when retitling; first non-empty output line; `MAX_LENGTH = 100`; published as `session.renamed` only if the title did not change meanwhile; falls back to the primary model once | `core/src/session/title.ts:21-23,121-175` |
| Status model | `session.status` (ephemeral) with `idle`, `busy`, or `retry {attempt, message, next, action?}`; `session.idle` deprecated; durable lifecycle is `session.execution.*` and `session.retry.scheduled` | `schema/src/session-status-event.ts:9-53` |
| Idle unload | a location's services unload after `experimental.location_idle_timeout` (default "60 minutes"); running sessions and jobs keep it loaded | `schema/src/config/experimental.ts:63-68` |

---

## 4. Events and the durable log

Session family (`packages/schema/src/session-event.ts`; durable aggregate = `sessionID`, version 1, lines 33-38):

| Group | Type names | Evidence |
|---|---|---|
| Lifecycle | `session.created`, `session.deleted`, `session.forked`, `session.moved`, `session.renamed`, `session.archived`, `session.unarchived`, `session.viewed` | `:40,183,193,83,93,134,141,123` |
| Selection / metadata | `session.agent.selected`, `session.model.selected`, `session.metadata.updated`, `session.permissions`, `session.instructions.updated` | `:61,72,103,113,267` |
| Usage | `session.usage.recorded` (durable, internal), `session.usage.updated` (ephemeral), `session.message.content.updated` (durable, internal) | `:149,161,173,722-726` |
| Inbox | `session.inbox.enqueued`, `session.inbox.delivered`, `session.inbox.cancelled`, `session.inbox.delivery.changed` | `:214-238` |
| Execution | `session.execution.started`, `.succeeded`, `.failed`, `.interrupted` | `:245-259` |
| Step | `session.step.started`, `.first-token`, `.streamed`, `.ended`, `.failed`; `session.retry.scheduled` | `:335-389,586` |
| Text | `session.text.started`, `.delta` (ephemeral), `.ended` | `:409-432` |
| Reasoning | `session.reasoning.started`, `.delta` (ephemeral), `.ended` | `:447-471` |
| Tool | `session.tool.input.started`, `.input.delta` (ephemeral), `.input.ended`, `session.tool.called`, `.progress` (ephemeral), `.success`, `.failed` | `:493-568` |
| Shell / skill / synthetic | `session.shell.started`, `session.shell.ended`, `session.skill.activated`, `session.synthetic` | `:312,322,298,285` |
| Compaction | `session.compaction.started`, `.delta` (ephemeral), `.ended`, `.failed` | `:600-637` |
| Revert | `session.revert.staged`, `.cleared`, `.committed` | `:653-659` |
| Status (separate file) | `session.status`, `session.idle` (deprecated) | `schema/src/session-status-event.ts:35-51` |

Other families on the public stream: `permission.asked`, `permission.replied`; `form.created`, `form.replied`, `form.cancelled`; `experimental.job.updated`; `shell.created/deleted/exited`; `pty.created/updated/exited/deleted`; `persistent-pty.added/updated/removed`; `agent.updated`, `command.updated`, `config.updated`, `skill.updated`, `model.updated`, `provider.updated`, `plugin.updated`, `project.updated`, `reference.updated`, `integration.updated`, `credential.updated/switched`, `websearch.updated`, `artifact.updated`, `models-dev.refreshed`; `mcp.status.changed`, `mcp.resources.changed`, `mcp.tools.changed`, `experimental.mcp.event`, `experimental.mcp.subscription.changed`; `filesystem.changed`; `vcs.branch.updated`; `worktree.resolved/updated/ready/failed`; `workspace.ready/failed/status`; `installation.update-available`, `installation.updated`; `tui.command.execute`, `tui.prompt.append`, `tui.session.select`, `tui.toast.show`; `location.shutdown`, `global.disposed`, `server.connected`; `experimental.push.updated`; `experimental.space.updated/deleted/resync`; `lsp.updated` (defined, not in the server manifest); plugin events `rpc.*`. Evidence: per-file literals in `packages/schema/src/*.ts`; manifest `schema/src/event-manifest.ts:76-104`; `protocol/src/groups/event.ts:15-44`.

Subscription endpoints:

| Endpoint | Semantics | Evidence |
|---|---|---|
| `GET /api/event?types=…` | SSE, all locations, optional type filter; group description "Experimental event stream routes."; volatile, no cursor, no replay | `protocol/src/groups/event.ts:46-81` |
| `GET /api/experimental/session/:sessionID/log?after=<seq>&follow=true` | SSE of durable session events + one `log.synced {aggregateID, seq?}` marker at the captured watermark, then live when `follow`. Still experimental: path under `/api/experimental`, identifier `experimental.session.log`, description "Experimental durable session event log." | `protocol/src/groups/session.ts:729-750`; `schema/src/event-log.ts:7-21` |
| Cursor | `after` is an exclusive aggregate sequence number; default −1 (from start); subscription is taken before the historical read so nothing is lost between replay and live; marker `seq` may exceed the last emitted event | `core/src/bus.ts:852-895`; `core/src/session.ts:192-203` |
| Not in the log | the six ephemeral session types (deltas, tool progress, usage.updated) | `schema/src/session-event.ts:172,420,459,503,536,610,721-729` |
| Wait | `POST /api/experimental/session/:sessionID/wait` blocks until the session is idle | `protocol/src/groups/session.ts:531`; `cli/src/run/noninteractive.ts:243` |

---

## Not found / uncertain

- Default key bindings, the `cli.json` key list, the spinner catalogue (`WORK_SPINNERS`, `SEED_LAUNCH`, `SEED_MONO` in `tui/src/ui/one-cell-motion`) and spinner timings: outside `mini/*`, not read. mini only references them (`footer.view.tsx:14-15`).
- What the full TUI does to a running session on exit, and the exact semantics of its `autoaccept` mode: in `tui/src`, not read. Only the mini detach comment and `tui/src/context/permission.tsx:14` were seen.
- No idle self-shutdown of the background service was found in `cli/src/server-process.ts` or `server/src/process.ts`; other files were not searched exhaustively for one.
- Invalid or expired log cursor: no special handling in `Bus.log` (`core/src/bus.ts:852-895`); an `after` beyond the head simply yields the marker. Retention/expiry of events was not found.
- The JSON provider example was derived from schemas and resolver code, not executed. Whether the gateway wants `/v1` in `baseURL` depends on the gateway.
- Whether provider plugins read API keys from the inherited environment (e.g. `ANTHROPIC_API_KEY`) at startup in a way that matters for a sandbox was not traced beyond `AuthOptions.apiKey(options, "ANTHROPIC_API_KEY", …)` (`ai/src/providers/anthropic.ts:31-32`). Unset provider keys in the sandbox to be safe.
- Whether the `claude-agent` provider probes for a `claude` binary or `~/.claude` without being connected was not traced.
- `OPENCODE_SESSION_ID`, `OPENCODE_TERMINAL`, `OPENCODE_WORKTREE_BASE`, `OPENCODE_WORKTREE_PATH`: seen in code, direction (read vs set for children) not verified.
- `core/src/git.ts:260-272` references `HOME` and `XDG_CONFIG_HOME`; purpose not read.
- Exact directory names for tool output, shell output and blobs under the data dir (`DIRECTORY` constants) not read.
- Retry/backoff constants (`core/src/model-retry.ts`, `session/runner/retry.ts`) not read.
- `stats`, `auth`, `mcp`, `plugin`, `machine`, `upgrade` handler internals and `update-preflight.tsx` were only skimmed through their flag specs.
- `session pin`: no such operation found in `core/src/session.ts`.
- Remote tunnel (`pair --remote`) stores its identity through `OpenTunnelStorage.xdg()` (`cli/src/services/remote-tunnel.ts:71`); the exact path was not read.
