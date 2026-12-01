# "DeepSeek harness" — TUI feature inventory (desk study)

- Status: **INCOMPLETE — handed off mid-study.** Sections marked `TODO` were not finished. See
  `docs/research/tui/handoff/deepseek-handoff.md` for the handoff summary and next steps.
- Date: 2026-12-01
- Scope: read-only desk study of the terminal UI surface of the "DeepSeek harness". Nothing was
  installed, built or executed; no model API was contacted; no credentials were read.
- Related: `docs/tui/ux-research.md` (Claude Code study, quality bar), `prds/02-wave-plan.md`
  (cross-harness TUI feature research).

Evidence labels used on every row:

| Label | Meaning |
|---|---|
| **Source** | Read in public source code at the pinned commit (path given). |
| **Documented** | Stated by the project's own documentation (in-repo doc path at the pinned commit, or URL). Not verified in code unless a Source reference is also given. |
| **Unverified** | Seen only second-hand (web summary, file name, heading) or not confirmed. |

Nothing is labelled *Observed*: no software was run, so no behaviour was seen on a screen.

Repository prefixes used in evidence cells:

| Prefix | Repository | Pinned commit |
|---|---|---|
| `DT:` | `ccch1mneyyy/dsh-TUI` | `9f4906d72f72cbe9dfe58c2abed55ddfbe83fd3e` (2026-12-01, package version 0.20.2) |
| `DSH:` | `deepseek-ai/deepseek-harness` | `841f76d3c51966375ebed9b25512ebce4ac02079` (2026-11-28, tag `dsh-v0.2.3-alpha.3`) |
| `CW:` | `codewhale-hq/CodeWhale` (was `Hmbown/DeepSeek-TUI`) | `3e383b6b1d4c3b32835c408568104ce5d4fd6107` (2026-12-01, workspace version 0.10.5) |

---

## 1. Identification

### 1.1 Result in one paragraph

"DeepSeek harness" is ambiguous between three real things. (1) **DeepSeek Harness (`dsh`)** is an
official DeepSeek product with exactly that name: an MIT-licensed, plugin-based agent runtime in
developer preview since August 2026. It ships a Web UI, a desktop app, ACP, headless and SDK entry
modes, but **no terminal UI**: its first-party full-screen TUI package was deleted before the first
public tag. (2) **dsh-TUI** is a community terminal UI plugin for that official harness, presented
by its README as the harness lead's first-recommended community plugin. (3) **Codewhale** (formerly
**DeepSeek-TUI**) is an independent Rust terminal coding agent, the most widely used
DeepSeek-rooted TUI, now multi-provider and explicitly not affiliated with DeepSeek.

### 1.2 Candidates

| Candidate | Repository | Maintainer | Language / UI stack | Licence | Activity signal | Real interactive TUI? | Evidence |
|---|---|---|---|---|---|---|---|
| DeepSeek Harness (`dsh`) | <https://github.com/deepseek-ai/deepseek-harness> | Official (DeepSeek, `deepseek-ai` org) | TypeScript, Cordis plugins; Web UI + Electron desktop | MIT | about 289.6k stars, 36.3k forks (GitHub page, 2026-12-01); 45 tags from `dsh-v0.1.0-rc.7` to `dsh-v0.2.3-alpha.3`; head commit 2026-11-28 | **No.** "DeepSeek Harness has no terminal UI package." Web is the shipped interactive surface | Source `DSH:package.json`; Documented `DSH:.agents/notes/archived/simplification/2026-08-04-remove-tui-package.md`, `DSH:apps/cli/README.md` |
| dsh-TUI (`@deepseek-harness-tui/dsh-tui`) | <https://github.com/ccch1mneyyy/dsh-TUI> | Community (individual account; six npm maintainers) | TypeScript, React 19 on a ported Ink core | MIT | about 8.5k stars, 401 forks, 1,858 commits (GitHub page); npm latest 0.20.2; head commit 2026-12-01; "public beta" badge | **Yes.** Inline and fullscreen modes, mouse, side panels | Source `DT:package.json`, `DT:src/commands.ts`; Documented `DT:README.md`, <https://registry.npmjs.org/@deepseek-harness-tui/dsh-tui> |
| Codewhale (ex DeepSeek-TUI) | <https://github.com/codewhale-hq/CodeWhale> (redirect from `Hmbown/CodeWhale`) | Community, independent ("not affiliated with DeepSeek") | Rust, ratatui (vendored `vendor/codewhale-ratatui`), crossterm | MIT | about 41.2k stars, 3.6k forks (GitHub page); version 0.10.5; head commit 2026-12-01; `crates/tui` alone is about 477k lines of Rust | **Yes.** Full-screen and inline, mouse, workbar, pickers | Source `CW:Cargo.toml`; Documented `CW:README.md`, `CW:docs/REBRAND.md` |
| First-party `@deepseek-ai/dsh-tui` (removed) | was `packages/ui/tui` in the harness repo | Official | TypeScript on `pi-tui` | MIT | Deleted by decision dated 2026-08-04; **absent from every public tag** (oldest public tag `dsh-v0.1.0-rc.7`, 2026-08-17, has no TUI path) | Was a full-screen TUI; no public source | Documented `DSH:.agents/notes/archived/simplification/2026-08-04-remove-tui-package.md`; Source: `git ls-tree` of tag `dsh-v0.1.0-rc.7` shows no `tui` path |
| `turtle-ui` (out-of-tree `tui` profile) | `github:deepseek-harness/turtle-ui` | Named in official CLI docs | unknown | unknown | Repository returns 404; the `deepseek-harness` org lists no public repositories | Unknown | Documented `DSH:apps/cli/reference/README.md:102`; Unverified beyond that |
| Deep Code (`@vegamo` npm scope) | TODO | Community (listed in DeepSeek's `awesome-deepseek-agent`) | TODO | TODO | TODO | TODO | Unverified (<https://github.com/deepseek-ai/awesome-deepseek-agent>) |
| Reasonix (`esengine/DeepSeek-Reasonix`) | <https://pkg.go.dev/github.com/esengine/DeepSeek-Reasonix> | Community | Go (inferred from pkg.go.dev listing) | TODO | TODO | TODO | Unverified |
| `kirineko/deepy`, `usewhale/whale`, `guoxiucai/dsh-code`, `guobaren/dsh`, PyPI `deepseek-agent`, `Doriandarko/deepseek-engineer`, `holasoymalva/deepseek-cli` | TODO | Community | TODO | TODO | TODO | TODO | Unverified (search hits only; pages not read) |

DeepSeek's own integration list (`deepseek-ai/awesome-deepseek-agent`) names 23 third-party agent
integrations including "DeepSeek-TUI", "Deep Code" and "Reasonix"; it names no official DeepSeek
terminal CLI. **Documented** (<https://github.com/deepseek-ai/awesome-deepseek-agent>).

### 1.3 Choice, rationale, confidence

- **Leaning (not final): primary subject = the official DeepSeek Harness as used in a terminal,
  i.e. `dsh` plus the dsh-TUI plugin; secondary subject = Codewhale.**
- Rationale for the leaning: the owner's phrase matches an official product name exactly, and the
  other three subjects of the research wave (Codex CLI, OpenCode, Claude Code) are vendor or
  flagship harnesses. The official harness has no first-party TUI, so its terminal experience is
  the dsh-TUI plugin plus the harness-owned interaction services (commands, permission presets,
  approvals, plan, todo, goal, compaction, sub-agents).
- Rationale against: the brief's selection rule says an official harness *with a TUI* wins,
  otherwise the most widely used DeepSeek-focused terminal agent. Read strictly, the official
  harness has no TUI of its own, which makes **Codewhale** the primary (about 41k stars against
  about 8.5k for dsh-TUI; larger and older TUI). Codewhale was also literally named "DeepSeek TUI"
  until version 0.8.41.
- Confidence: about 80% that the owner means the official DeepSeek Harness by name; about 55% that
  dsh-TUI (rather than Codewhale) is the TUI they have in mind. **The owner should confirm.**
- Consequence for this document: both are inventoried. At hand-off the Codewhale inventory (§3C) is
  the most complete; the dsh-TUI inventory (§3A) covers launch, composer, keys and slash commands
  only; the official-harness section (§3B) covers entry modes and the removed first-party TUI.

---

## 2. Method and versions

| Item | Value |
|---|---|
| Method | Web search and page fetches; shallow `git clone --depth 1` of three public repositories into `/root/.cache/craft-tui-research/deepseek-src/{deepseek-harness,codewhale,dsh-tui}`; files read with grep/sed only |
| Not done | No `cargo`, `npm`, `pnpm`, `pip`, `make`, install script or binary was run. No TUI was launched. No credentials or API keys were looked for or used. No model API was contacted |
| Extra fetch | One additional shallow fetch of tag `dsh-v0.1.0-rc.7` in the harness clone, used only for `git ls-tree` (to check whether a TUI package ever shipped publicly) |
| Versions | See the prefix table above |
| Limits of a desk study | Layout, colours, timing, flicker and real key delivery are not verified. Documentation may describe `main` rather than the latest release (Codewhale says so in `CW:README.md`). Star counts come from a summarised GitHub page |
| Sub-agents | Planned parallel readers could not be started (concurrency limit); all reading was done by one agent, which is why coverage is uneven |

---

## 3A. Feature inventory — dsh-TUI (terminal UI for the official DeepSeek Harness)

Coverage at hand-off: `DT:README.md` lines 1–200, `DT:docs/interaction.en.md` lines 1–360 and
804–955, `DT:src/commands.ts` command names. **Not read:** `docs/interaction.en.md` 361–803,
`docs/user-guide.en.md`, `docs/configuration.en.md`, `docs/themes.en.md`, `docs/cli.en.md`,
`docs/getting-started.en.md`, `docs/plugins.en.md`, `docs/architecture.en.md`, the React
components, `src/deepseekPricing.ts`, `src/deepseekBalance.ts`, `src/sessionModes.ts`.

### 3A.1 Launch and onboarding

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Install | Global npm install of the harness CLI and the plugin; ships `dsh-tui` and short alias `dst` | `npm install -g @deepseek-ai/dsh @deepseek-harness-tui/dsh-tui`; then `dsh-tui` or `dst` | Documented `DT:README.md` (Quick Start) |
| Plugin-profile install | Adds the plugin to a harness profile; `dsh-tui` and `dsh --profile dsh-tui` are equivalent afterwards | `dsh plugin --profile dsh-tui add @deepseek-harness-tui/dsh-tui` | Documented `DT:README.md` |
| Windows one-click installer | Per-user, offline, no preinstalled Node or harness | `dsh-tui-setup-win-x64.exe` from Releases | Documented `DT:README.md` |
| Launchpad | Every ordinary launch lands on a landing page with a real input box, quick actions, tips line, clickable model / effort / mode / permission segments and a kernel/version plate | default on; `/settings` `launchpad` off boots straight into chat | Documented `DT:README.md`, `DT:docs/interaction.en.md` §"Launchpad and first-run guide" |
| First-run wizard | Four steps: accounts and models; language and theme; model and workspace; shortcuts | automatic on first run; `/setup` re-runs it | Documented `DT:README.md`; Source `DT:src/commands.ts:88` |
| Continue last session from launchpad | Resumes the most recent session | `Alt+R` (launchpad only, remappable) | Documented `DT:docs/interaction.en.md` |
| Resume flag | Resume a session at launch | `dsh-tui --resume [id]` | Unverified (web summary of README) |
| Maintenance subcommands | Update, environment check, safe mode, session migration | `dsh-tui update`, `dsh-tui doctor`, `dsh-tui safe`, `dsh-tui migrate` | Unverified (web summary of README) |
| Alternative kernels | Runs on the DSH kernel by default; Claude and Codex backends are experimental | `--backend claude|codex`; `/kernel`, `/dsh`, `/codex`, `/claude` | Documented `DT:docs/interaction.en.md` §Slash commands; Source `DT:src/commands.ts:129-132` |
| Account sign-in | pi-ai OAuth for several providers; host-owned DeepSeek browser sign-in on harness 0.2.0-rc.1+ | `/provider`, `/auth login deepseek-account` | Documented `DT:README.md` |
| Compatibility target | Primary target is harness `0.2.2-rc.5`; older hosts keep compatibility paths | n/a | Documented `DT:README.md` |

### 3A.2 Layout

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Inline and fullscreen modes | Inline keeps terminal scrollback; fullscreen owns the screen and enables split panels and mouse selection per pane | setting (key name TODO) | Documented `DT:docs/interaction.en.md` (global shortcuts table) |
| Side panel column | Splits the chat with a panel column in fullscreen at content width ≥ 93 columns; nine built-in panels; divider is draggable | `Ctrl+B` (three-state: open, focus, close); `Alt+Z` zoom; `/panel` | Documented `DT:README.md`, `DT:docs/interaction.en.md` |
| Timeline rail | Every turn is a clickable mark; gutter can be timeline, scrollbar or hidden | setting (key name TODO) | Documented `DT:README.md` |
| Goal / todo footer | Compact goal and todo rows above the input; folds while working, hides while idle | `Ctrl+Q`; click the todo header | Documented `DT:README.md`, `DT:docs/interaction.en.md` |
| Loaded-context panel | Shows the context loaded at startup | `Ctrl+P` | Documented `DT:docs/interaction.en.md` |
| Plugin status views | A plugin may add one text line above the prompt or a rich view of up to three rows | plugin seam `tuiStatus.registerView` | Documented `DT:docs/interaction.en.md` |
| Remaining layout detail | TODO (`docs/user-guide.en.md` §2) | | |

### 3A.3 Input composer

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Send / steer / queue / interrupt | Idle: send. Busy: `Enter` steers into the running turn at its next step boundary; `Tab` queues a post-turn follow-up; `Ctrl+Enter` interrupts and sends now | `Enter`, `Tab`, `Ctrl+Enter` | Documented `DT:docs/interaction.en.md` §"Message delivery semantics" |
| Commands while busy | A known `/` command always runs as a command; the menu sinks gated, interrupting or steering commands to the bottom in grey | type `/` during a turn | Documented same |
| Held queue | `Esc` during a turn interrupts and holds queued messages above the input instead of re-sending; selector to edit or send them | `Esc`; `↑` on empty input opens the selector; `Enter` on empty input sends all held | Documented same |
| Recall undelivered message | Pulls the latest undelivered message back into the editor | `Alt/Option+Up` | Documented same |
| Newline | Inserts a newline | `Shift+Enter`, `Ctrl+J`; `Option+Enter` on macOS Terminal.app | Documented `DT:docs/interaction.en.md` |
| Draft undo | Word-level undo of the draft (text, caret and images) | `Ctrl+Z` | Documented same |
| Editing keys | Word motion `Ctrl/Alt+←/→`; `Home/End`; `Ctrl+E` line end; `Ctrl+U` delete to line start; `Ctrl+K` delete after caret; `Ctrl+W` / `Alt+Backspace` delete word; selection replaced by typing | as listed | Documented `DT:docs/interaction.en.md` §"Editing keys" |
| History | Browse input history; history search | `Up/Down`; `Ctrl+R` | Documented same |
| External editor | Opens the draft in `$VISUAL` then `$EDITOR`; no `vi` fallback | `Ctrl+G` | Documented same |
| Fullscreen draft editor | Whole-screen editor with line numbers, live line/char stats, Send and Collapse buttons, shared state with the inline prompt | `Ctrl+Shift+E` or click `⛶`; setting `expandEditor` | Documented `DT:docs/interaction.en.md` §"Fullscreen draft editor" |
| Vim mode | INSERT / NORMAL badges; motions `h j k l 0 ^ $ w b`; edits `x X dd d$ d0 dw u`; `i I a A o O`; session-scoped, not persisted | `/vim` | Documented `DT:docs/interaction.en.md` §"vim editing mode" |
| Paste | Clipboard text or files; images become durable attachments; big pastes fold into a chip; bracketed paste never read as Enter; CRLF collapsed; tabs expanded | `Ctrl+V`, `Alt+V` | Documented same |
| Image tokens | Pasted or `@`-mentioned images are staged as an atomic `[Image #N]` token; preview card with zoom and pan | paste or `@path`; click the token | Documented `DT:docs/interaction.en.md` §"Pasted files and staged image tokens" |
| `@` file mentions | Completion at any position; fuzzy matching with 2 s cache and 100-file / 100-directory budget; path-shaped queries list one directory; `~/` expansion | type `@` | Documented `DT:docs/interaction.en.md` §"@ file references" |
| Line ranges | `#L12-14` range syntax on references | type it | Documented `DT:README.md` |
| Shell mode | `!` commands | `!` prefix | Documented `DT:README.md` (mentions `!` commands follow the working directory); detail TODO |
| IDE selection channel | A VS Code selection lands in the prompt | VS Code integration | Documented `DT:README.md` |
| Native cursor | Focused inputs use the terminal's own cursor shape, colour and blink | automatic | Documented `DT:README.md` |

### 3A.4 Slash commands

Local commands from `DT:src/commands.ts` (lines 66–270, **Source**) with descriptions as written
there. Registry commands supplied by the harness composition (for example `/plan`, `/feedback`) are
merged into the same menu and are not in this file.

| Group | Commands |
|---|---|
| Sessions | `/new`, `/clear`, `/compact`, `/resume`, `/rename`, `/recap`, `/rewind`, `/tree`, `/fork`, `/export`, `/btw`, `/trace`, `/agentview`, `/bg` (alias `/background`) |
| Status and setup | `/context`, `/status`, `/cost`, `/config`, `/reload`, `/settings`, `/setup`, `/star`, `/doctor`, `/migrate`, `/init`, `/agents`, `/team`, `/jobs`, `/panel` |
| Model and display | `/activity`, `/preset`, `/theme`, `/color`, `/lang`, `/model`, `/effort`, `/thinking`, `/tokens` |
| Account and policy | `/balance`, `/provider`, `/login`, `/logout`, `/add-dir`, `/hooks`, `/mcp`, `/skills`, `/plugin`, `/permission`, `/channel` (Claude backend only) |
| Other | `/update`, `/vim`, `/terminal-setup`, `/connect`, `/workspace`, `/home`, `/help`, `/tips`, `/kernel`, `/dsh`, `/codex`, `/claude`, `/restart`, `/exit` (aliases `/quit`, `/q`), `/goal`, hidden `/deepseek` |

Notes (all **Documented** `DT:docs/interaction.en.md` §"Slash commands"):

- `/new`, `/resume`, `/home`, `/agentview` open the same session-management screen.
- `/connect` and `/hooks` are "compatibility placeholders".
- Unknown commands are sent to the model as ordinary messages.
- `/thinking` toggles extended reasoning display; UI state only, not persisted.
- `/effort` opens a slider (`←/→` live); `/effort <id>`; `/effort status`.
- `/model` is a two-level picker with a pinned "Recently used" group (last 10, stored in
  `~/.dsh-tui/model-recents.json`); switching keeps the session and applies to the next request.
- `/permission` reads the harness `permissionPresets` registry; the pick is remembered in
  `~/.dsh-tui/permission.json`; `DSH_PERMISSION_MODE` overrides for one launch.
- `/compact` is unavailable under the harness `minimal` agent preset.
- `/activity frames <name>` selects one of 35 working-indicator animations (default `moon8`).
- A web summary of the README additionally lists `/review`, `/diff`, `/usage`, `/auth` — these
  were not found in `src/commands.ts` and are **Unverified** (may be registry commands).

### 3A.5 Keybindings (global)

All rows **Documented** `DT:docs/interaction.en.md` §"Input and global shortcuts" unless noted.

| Key | Action |
|---|---|
| `Enter` | Send; run a `/` command; steer while busy; confirm a menu |
| `Tab` | Complete `/` command or `@` file; while busy, queue input as follow-up |
| `Ctrl+Enter` | Interrupt the running turn and process the input now |
| `Shift+Enter` / `Ctrl+J` / `Option+Enter` | Newline |
| `Shift+Tab` | Cycle session modes (default: default → plan → full-access) |
| `Alt/Option+Up` | Recall latest undelivered message |
| `Up/Down` | Menu selection; history; multiline movement |
| `Ctrl+V` / `Alt+V` | Paste text, files or images |
| `Ctrl+G` | External editor |
| `Ctrl+Shift+E` | Fullscreen draft editor |
| `Esc` | Ladder: close help → image preview → command menu → file menu → held-queue selector → clear selection → collapse editor → unfold paste → remove context chips → interrupt turn and hold queue → clear idle input → double-tap on empty idle input rewinds |
| `Ctrl+Z` | Undo last draft edit |
| `←` on empty input | Open the session manager (same as `/bg`) |
| `Ctrl+C` | Interrupt; clear idle input; copy prompt selection; twice on empty input exits |
| `Ctrl+D` | Same ladder as `Ctrl+C` |
| `Ctrl+O` | Toggle transcript/verbose detail including full reasoning and tool arguments/output; also unfolds lines clipped at 1000 chars |
| `Ctrl+P` | Toggle loaded-context panel |
| `Ctrl+B` | Side panel (three states) |
| `Alt+Z` | Zoom active side panel |
| `Ctrl+T` | Trajectory scene (same as `/trace`) |
| `Ctrl+R` | Input-history search |
| `Ctrl+L` | Clear and force a physical redraw |
| `Ctrl+A` | Sub-agent dashboard |
| `Ctrl+E` | Line end; also expand or fold hidden older rows in long transcripts |
| `Ctrl+Q` | Fold todos while working; hide/restore goal/todo footer while idle |
| `?` on empty input | Shortcut and command help |
| `PgUp` / `PgDn` | Page the fullscreen transcript (inline mode leaves paging to the terminal) |
| `Shift+Up` | Message selection mode; `Enter` expands a row, `Esc` exits |
| `/` in the `Ctrl+O` transcript view | Full-session search; `n` / `N` next / previous |

Customisation: paste, history search, external editor, `Ctrl+O/T/P/R/L`, side panel, sub-agent
dashboard, show-all and todo fold are remappable in `/settings` → `dsh-tui` → Shortcuts, or pinned
via `shortcuts.<action>` in `cordis.yml`. On macOS `⌘<key>` mirrors `Ctrl+<key>` in terminals with
an extended keyboard protocol. Plugins may register extra chords through a `tuiShortcuts` seam
(must carry Ctrl or Alt; built-ins win).

### 3A.6 Other areas — partial facts and TODO

| Area | Facts gathered | Evidence | Status |
|---|---|---|---|
| Conversation rendering | Streaming Markdown; tool cards; Mermaid fences drawn as Unicode diagrams; LaTeX `$…$` as Unicode or terminal images (`mathRendering: image`); Kitty/Sixel image thumbnails; split diff cards that go full width for one-sided changes; single lines over 1000 chars folded | Documented `DT:README.md`, `DT:docs/interaction.en.md` | TODO: read `docs/user-guide.en.md` §5 and components |
| Reasoning display | "streaming thinking"; `/thinking` toggles extended reasoning display; `Ctrl+O` shows full reasoning | Documented `DT:README.md`, `DT:docs/interaction.en.md` | TODO: folded form, default visibility |
| Streaming / live state | Activity animation, TPS gauge, context bar, cache hit rate, effort, tokens, session cost estimate (main + sub-agents), Git metadata; animations pause when idle or unfocused | Documented `DT:README.md` | TODO |
| Approvals, questionnaires, plan review | Sections exist: "Tool approval", "`ask_user_question` questionnaires", "Plan review" | `DT:docs/interaction.en.md` lines 737–803 | **TODO (not read)** |
| Permission modes | `Shift+Tab` cycle default → plan → full-access; `/permission` picker driven by harness preset registry; exiting plan restores the pre-plan preset; no sandbox of its own (uses the harness profile's policies); Windows profile reported to default to `danger-full-access` with approval `never` | Documented `DT:docs/interaction.en.md`; last clause Unverified (web summary) | TODO: `src/sessionModes.ts` |
| Sessions | One session manager (`/resume`, `/home`, `/agentview`, `/bg`, prompt `⌸`); background sessions; `/fork`; `/tree` family tree with rewind / fork-here / adopt-branch; double-`Esc` or `/rewind` time rewind; `/btw` side question; `/recap` with optional auto-summary on resume; `/export` Markdown; session migration from Claude Code, Codex, OMP, zcode, Grok Build | Documented `DT:README.md`, `DT:docs/interaction.en.md`; Source `DT:src/commands.ts` | TODO: read lines 361–532 for exact behaviour (whether rewind restores files) |
| Context management | `/compact`; context progress bar whose fill follows backend occupancy and whose colours estimate composition; live compaction checkpoints shown as folded summaries; `/context` | Documented `DT:README.md` | TODO |
| Model / effort | `/model` two-level picker with hot-switch; `/effort` slider; default effort setting follows model's declared tiers; resume preserves recorded effort | Documented `DT:README.md`, `DT:docs/interaction.en.md` | TODO: `/preset` |
| Sub-agents, teams, jobs | `/agents`, `Ctrl+A` dashboard, `/team on|off` (Agent Teams), `/jobs` panel with status / elapsed / exit code and `k` to kill | Documented same; Source `DT:src/commands.ts:93-95` | TODO |
| Notifications | One switch covers task completion, approval waiting, question waiting, plan review; titles "dsh-TUI · Task complete" etc.; settings `taskNotifications` = `unfocused|always|off`, `notificationMethod` = `auto|osc9|bel|windows`; jump back to the VS Code window from a notification (head commit subject) | Documented `DT:README.md`; setting names Unverified (web summary) | TODO |
| Theming | `/theme` (auto, built-in or custom), `/color` per-session accent, `/activity` indicator presets, `/lang` zh/en, pixel-whale header | Documented; Source `DT:src/commands.ts:98-102` | TODO: `docs/themes.en.md` |
| Mouse | Fullscreen selection owned by the starting pane; double-click word, triple-click line; divider drag resizes; clickable tool cards, todo header, launchpad segments | Documented `DT:README.md`, `DT:docs/interaction.en.md` | TODO: lines 649–736 |
| Headless | `dst -p "task"`, `dst run --json`, `dst session list --json` | Unverified (web summary) | TODO: `docs/cli.en.md` |
| Diagnostics | `/doctor`, `/status`, `/cost`, `/tokens`, `/context`, `/config`, `/plugin diagnostics` | Source `DT:src/commands.ts` | TODO |
| Update flow | Background npm version check after startup; `/update` aligns TUI, harness engine and global launcher, restarts and resumes the session; refuses unvalidated engine versions | Documented `DT:README.md` | Done at README level |
| DeepSeek-specific | `/balance` shows the official DeepSeek balance; cost estimate with `src/deepseekPricing.ts` (357 lines, not read); cache hit rate in live state; "The platform bill is authoritative" disclaimer (web summary) | Source: files exist; Documented `DT:README.md` | **TODO: read `src/deepseekPricing.ts`, `src/deepseekBalance.ts`** |

---

## 3B. Feature inventory — official DeepSeek Harness (`dsh`)

Coverage at hand-off: `DSH:apps/cli/README.md`, `DSH:apps/cli/reference/README.md` (plugin
section), two archived agent notes, the package tree. **Not read:** every package README under
`packages/interaction`, `packages/plan`, `packages/todo`, `packages/goal`, `packages/compaction`,
`packages/subagent`, `packages/team`, `packages/session*`, `packages/client/ui-*`,
`docs/user/guide/*`, `docs/deepseek-llm-api-wire-extensions.md`, and about 43 further archived
TUI notes.

### 3B.1 Entry modes

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Web UI | Shipped interactive surface; default `http://127.0.0.1:3080`; opens a browser locally | `npx @deepseek-ai/dsh web` or `dsh web`; `--host`, `--port`, `--no-open`, `--tls-cert/--tls-key`, `--trusted-host`, `--public-url` | Documented `DSH:apps/cli/README.md`, `DSH:apps/cli/reference/README.md` |
| Headless | One fresh persisted session, prints the final answer, exits | `dsh --profile headless "job"` | Documented `DSH:apps/cli/README.md` |
| ACP | Automation clients over ACP stdio | `dsh --profile acp` | Documented same |
| SDK | JSON-RPC stdio for SDK clients; minimal variant | `dsh --profile sdk`, `dsh --profile sdk-minimal` | Documented same |
| Desktop | Electron app; `desktop` profile name is reserved | desktop installer | Documented same |
| Profiles | A profile is an ordered stack of plugin-bundle patches plus the user's `cordis.patch.yml`; app arguments after the launcher flags reach the booted app | `dsh <name>`, `dsh --profile <name>`, `--patch`, `--dump-config`, `--dump-config-schema` | Documented same |
| Plugin management | Forwards to pnpm inside the profile directory | `dsh plugin --profile <name> add|remove|update …` | Documented `DSH:apps/cli/reference/README.md` |
| External sub-agent providers | Optional bundles that delegate to Codex or Claude Code | `dsh plugin --profile <name> add @deepseek-ai/dsh-subagent-codex` (or `-claude-code`) | Documented same |
| Runtime configurations (v0.1) | Standard, Code, Minimal, Creator | n/a | Unverified (<https://infoq.com/news/2026/08/deep-seek-harness>) |

### 3B.2 The removed first-party terminal UI (`@deepseek-ai/dsh-tui`)

All rows **Documented** from
`DSH:.agents/notes/archived/feature/2026-07-17-dedicated-full-screen-tui-front-door.md` unless
noted. These describe a deleted package; they are design history, not a shipped product.

| Feature | What it did | How invoked |
|---|---|---|
| Strict TTY front door | A Cordis plugin owning terminal input and presentation only; requires both stdin and stdout to be TTYs and fails loudly instead of degrading | mounted before the agent in a composition |
| Transcript from the durable log | Rebuilt the transcript from append-origin session events so a resumed history keeps every message; a compacted range stays readable behind one marker | automatic on resume |
| Rendering | Markdown text **and reasoning**; fenced code with hidden markers, dim language label and code-coloured body; token totals; latest `todo/write` plan; tool cards from each tool's `presentCall` / `presentResult` | automatic |
| Card preview | Long card bodies keep a configurable head/tail preview with a hidden-line count | one terminal control expands or collapses every card |
| Send vs steer | Editor input calls `agent.send()` while idle and `agent.steer()` while a turn runs | type and submit |
| Terminal-only controls | Cancellation, reasoning visibility, tool-card expansion, redraw, transcript clearing, exit | keys (not enumerated in the note) |
| Exit | `/exit` and `/quit` cancel an active turn, wait for idle, restore the terminal | `/exit`, `/quit` |
| Idle footer | Context occupancy from `tokenMeter`, selected model, explicit reasoning effort; during a run, elapsed activity and the Escape interrupt hint replace it | automatic |
| `/status` | Session identity and timestamps, model, reasoning effort and visibility, lifecycle counts, deduplicated usage buckets, **KV-cache rate**, context use against advertised capacity | `/status` (works idle or busy) |
| Question panel | Queued questions in a bottom-left keyboard panel with batch progress, numbered options and aligned descriptions | automatic on `userInteraction` |
| `/model` selector | Keyboard selector over the model catalogue with a filter box; `Escape` clears the filter then cancels; changes only this session's target | `/model`; `Shift+Tab` cycles the highlighted model's reasoning efforts |
| Control-character safety | Model output, session data, tool presentation and titles pass through `displayText()`, which renders C0/C1 controls as visible hex escapes | automatic |
| Palette | Standard 16-colour ANSI foregrounds, default backgrounds, reverse video for selection; no theme setting; `color: false` removes styling | config `color` |

Further archived notes exist by title only (**Unverified**, not read): startup slogans, Windows
support, auto pane title, banner gradient / sweep / borderless / no-banner, footer cache hit rate,
`/reload`, `/resume`, skill slash command, steering queue badge, verbose status line, file
reference autocomplete, status prompt tools, configurable prompt theme, multiline question dialog,
shell prompt editor, running-glyph fade, tool card header, hidden-mode assistant fold, `/details`,
versioned first-run welcome, thinking-row disclosure target, stop-reason notices, long-session
render costs, terminal-state snapshot testing. All under `DSH:.agents/notes/archived/`.

The removal note records what the terminal UI had achieved: it "kept session identity visible
during long conversations", attached elapsed timing and phase status to messages, and showed
workspace and branch beside the prompt
(`DSH:.agents/notes/archived/simplification/2026-08-04-remove-tui-package.md`).

### 3B.3 Harness-owned interaction capabilities — TODO

Package directories exist (**Source**, directory listing only): `packages/interaction/{commands,
permission-presets, user-approval, user-questions, action-cards, tool-ask-user}`, `packages/plan`,
`packages/todo`, `packages/goal`, `packages/compaction`, `packages/subagent`, `packages/team`,
`packages/jobs`, `packages/session`, `packages/session-query`, `packages/guard`,
`packages/sandbox`, `packages/skill`, `packages/mcp`, `packages/schedule`, `packages/workflow`,
`packages/terminal`. Their READMEs were **not read**. The Web client is split into about 70
`packages/client/ui-*` packages (for example `ui-approval`, `ui-plan`, `ui-goal`, `ui-jobs`,
`ui-subagent`, `ui-agent-team`, `ui-trajectory`, `ui-permission-presets`, `ui-user-questions`,
`ui-model-selection`, `ui-shortcuts`, `ui-sidebar-terminal`).

---

## 3C. Feature inventory — Codewhale (formerly DeepSeek-TUI)

Coverage at hand-off: `CW:README.md`, `CW:docs/KEYBINDINGS.md` (complete), `CW:docs/MODES.md`
(complete), `CW:docs/GUIDE.md` (complete), `CW:docs/CACHE.md`, `CW:docs/ACCESSIBILITY.md`,
`CW:docs/MOTION_CONTRACT.md`, parts of `CW:docs/CONFIGURATION.md` (settings file section),
`CW:docs/PROVIDERS.md` (DeepSeek parts), `CW:docs/REBRAND.md`, `CW:docs/INTEGRATIONS_DSH.md`,
`CW:docs/DSH_COMPATIBILITY.md` (start), the slash-command registrations in source, the CLI
subcommand enum, and two thinking-render source files. Rows labelled Documented cite in-repo docs
at the pinned commit; they were not individually re-verified in code.

### 3C.1 Launch and onboarding

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Binaries | `codewhale` and short alias `codew`; install script, winget, npm wrapper, cargo | `codewhale` | Documented `CW:README.md` |
| First launch | Opens the composer even with no key or route; provider is asked when the first message is sent; local Ollama models are offered if a server answers; workspace trust is asked only when needed | `codewhale` | Documented `CW:docs/GUIDE.md` §2 |
| Onboarding steps and keys | Welcome → Language → API/trust gates → setup checkpoint; `Enter` advance, `Esc` back, `1`–`9` language, `0`–`9` provider, trust `1` / `2` / `3` | first run | Documented `CW:docs/KEYBINDINGS.md` §Onboarding |
| Startup screen | A fresh interactive launch always opens "Tideline Startup"; resume or an explicit prompt goes straight to the session | n/a | Documented `CW:docs/CONFIGURATION.md` (`launch_screen` legacy note) |
| Setup and repair | Progressive setup guide; typed settings editor; constitution editor | `/setup [fleet|provider|runtime|constitution|status|hotbar|tools|remote|persistence]`, `/settings`, `F2`, `/constitution` | Source `CW:crates/commands/src/model_setup/setup.rs:10`; Documented `CW:docs/GUIDE.md` |
| Provider/model picker | Select provider, paste key, pick model | `/provider`, `F3` | Documented `CW:README.md`, `CW:docs/KEYBINDINGS.md` |
| Session flags | Continue most recent, resume by id / prefix / `latest`, prefill a prompt, start fresh | `-c/--continue`, `-r/--resume`, `--session-id`, `-p/--prompt`, `--fresh` | Source `CW:crates/cli/src/lib.rs` (lines 60–204); Documented `CW:docs/MODES.md` §"Related CLI Flags" |
| Run-scoped overrides | Model, provider, sandbox mode, permission mode, config profile, config file, workspace, conversation mode, per-run `KEY=VALUE` | `--model`, `--provider`, `--sandbox`, `--permission-mode <ask|accept-edits|plan|auto-review|full-access>`, `--full-access`, `--profile`, `--config`, `--workspace`, `--conversation-mode`, `--set` | Source same; Documented same |
| Mouse capture flag | Opt in or out of internal mouse handling | `--mouse-capture` / `--no-mouse-capture` | Documented `CW:docs/MODES.md` |
| Auto-resume | Reattach to the workspace's most recent session at start | setting `session_auto_resume` (default off) | Documented `CW:docs/CONFIGURATION.md` |
| What's new | Shows what changed after an update | `/change [version]` | Source `CW:crates/commands/src/debug/change.rs:30` |

### 3C.2 Layout

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Regions | Header (session, model, mode, status); transcript; composer; workbar; status and footer | n/a | Documented `CW:docs/GUIDE.md` §4 |
| Fullscreen vs inline | Alternate screen, or inline keeping terminal scrollback | `/fullscreen`, `/inline` | Source `CW:crates/tui/src/commands/groups/config/mod.rs:90,96` |
| Workbar | Strip holding goal, to-do list and sub-agents; rows persist after completion and open a detail view | `/workbar [bottom|top|left|right|off|tasks|agents|terminal|context|pinned] [--save]` (aliases `/rail`, `/sidebar`); setting `work_surface_placement`; `Ctrl-Alt-0` toggles | Source `CW:crates/tui/src/commands/groups/config/config.rs:830`; Documented `CW:docs/CONFIGURATION.md` |
| Workbar panels | `tasks`, `agents`, `background`, `files`, `notepad`, `context`, `git`, `price` | setting `rail_panel`; `Alt-!` / `Alt-@` / `Alt-#` / `Alt-$`; `Ctrl-]` or `Ctrl-Tab` cycles the dock | Documented `CW:docs/CONFIGURATION.md`, `CW:docs/KEYBINDINGS.md` |
| Sessions rail | Persistent list of recent sessions in the workbar | setting `sessions_rail` | Documented `CW:docs/CONFIGURATION.md` |
| Live terminal dock | Shows the workspace PTY sessions the model uses; latest 64 KiB; own shells can be started | `/workbar terminal`; `Alt+W` focus; `Alt+Up/Down` switch; `Ctrl+N` new shell | Documented `CW:docs/GUIDE.md` §"Live Terminal dock" |
| File tree | Toggles a file tree in the workbar | `Ctrl-Shift-E` / `Cmd-Shift-E` | Documented `CW:docs/KEYBINDINGS.md` |
| Question sheet | Model questions open a bottom-anchored sheet; the transcript stays visible and scrollable | automatic on `request_user_input` | Documented `CW:docs/KEYBINDINGS.md`, `CW:docs/GUIDE.md` |
| Pinned last prompt | Pins the last user prompt at the top of the viewport after it scrolls off | setting `pin_last_prompt` (default on) | Documented `CW:docs/CONFIGURATION.md` |
| Small-screen behaviour | Status rows are budgeted by height; queued previews collapse to summaries; side workbar falls back to top on narrow terminals | automatic | Documented `CW:docs/MODES.md` §"Small-Screen Status Behavior" |
| Home / overview | Home dashboard without leaving the conversation | `/home`, `/overview` (alias `/stats`) | Source `CW:crates/tui/src/commands/groups/core/home.rs:12,36` |
| Window pin | Pin the window on top | `/pin` (aliases `/mini`, `/window-pin`) | Source `CW:crates/tui/src/commands/groups/core/pin.rs:10` |
| Focus texture | Dims or grains the background outside a focused modal | setting `focus_texture` = `off|scrim|grain` | Documented `CW:docs/CONFIGURATION.md` |

### 3C.3 Input composer

All rows **Documented** `CW:docs/KEYBINDINGS.md` §Composer unless noted.

| Feature | What it does | How invoked |
|---|---|---|
| Send / queue | Send when idle; queue while busy; empty composer sends the next queued follow-up | `Enter` |
| Steer | Sends into the current turn, closing the in-flight model request; text shown is kept, unfinished reasoning and partial tool calls are discarded | `Ctrl-Enter` / `Cmd-Enter`; a second `Enter` within 500 ms of queueing |
| Newline | Inserts a newline | `Shift-Enter`, `Alt-Enter`, `Ctrl-J` |
| Multiline mode | `Enter` inserts a newline and `Alt-Enter` sends | setting `composer_multiline_mode = true` |
| Queue management | List, send, edit, drop, clear queued messages | `/queue [list|send <n>|edit <n>|drop <n>|clear]` (Source `CW:crates/tui/src/commands/groups/core/queue.rs:9`) |
| Clear / restore draft | Clear the whole draft; restore it | `Ctrl-U` or `Ctrl-C` (idle); `Ctrl-Z` on empty composer |
| Stash | Park the draft without sending | `Ctrl-G` / `Ctrl-S`; `/stash [list|pop|clear]` (alias `/park`) |
| Word editing | Delete previous word; word motion; line start/end | `Ctrl-W` / `Ctrl-Backspace` / `Alt-Backspace`; `Ctrl/Alt-←/→`; `Ctrl-A` / `Home`; `Ctrl-E` / `End` |
| Selection | Grapheme, word, line and whole-draft selection; typing replaces a selection | `Shift-←/→`, `Ctrl-Shift-←/→`, `Shift-Home/End`, `Ctrl-Shift-Home/End`, `Ctrl-Shift-A` / `Cmd-A`; mouse drag |
| Kill / yank / cut | Yank from kill buffer; cut the selection (deleted only when a native clipboard confirms the copy) | `Ctrl-Y`; `Ctrl-X` |
| History | Cycle composer history; browse conversation history; search prompt history | `↑` / `↓`; `Shift-↑` / `Shift-↓`; `Alt-R` |
| Paste | Terminal paste (bracketed); direct graphical clipboard paste where rich content becomes Markdown | `Cmd-V` / `Ctrl-Shift-V`; `Ctrl-V`; settings `bracketed_paste`, `paste_burst_detection` |
| Attachments | Attach media by path | `/attach <path>` (aliases `/image`, `/media`); Source `CW:crates/tui/src/commands/groups/utility/attachment.rs:12` |
| `@` mentions | File mention popup re-ranked by frecency; `@git` inlines `git status` (8 KB budget); `@diff` inlines the working-tree diff (32 KB budget) | type `@`; settings `mention_menu_limit` (128), `mention_walk_depth` (10), `mention_menu_behavior` = `fuzzy|browser` |
| `#` memory quick-add | Appends a timestamped bullet to the memory file without sending a turn | `# text` then `Enter`, when `[memory] enabled = true` |
| Shell mode | Runs a shell command through normal approval, sandbox and output surfaces | `! command` |
| External editor | Opens the draft in `$VISUAL` / `$EDITOR` | `Ctrl-Shift-O` / `F4` |
| Vim editing | Normal / Insert modes; `i`, `a`, `Esc`, `0`, `$`, `x` documented | `/config composer_vim_mode vim --save` |
| Slash completion | Completes a slash command, mention or prompt suggestion; never changes the mode | `Tab`; `Ctrl-P` / `Ctrl-N` navigate the menu |
| Command palette | Slash-command finder | `Ctrl-K` |
| Bare `/` starter set | A bare `/` shows a small set: `help`, `setup`, `model`, `settings`, `resume`, `rc`; the full catalogue stays searchable | type `/` (Source `CW:crates/tui/src/commands/traits.rs:69`) |
| Voice input | Dictation, voice auto-send, voice control | `/voice`, `/voicesend`, `/voicecontrol` (Source `CW:crates/tui/src/commands/groups/core/voice.rs`) |
| Composer look | Density, border, per-chat colour | settings `composer_density`, `composer_border`; `/color [red|orange|amber|green|cyan|blue|purple|pink|off]` |

### 3C.4 Slash commands (complete list as registered in source)

Extracted from every `CommandInfo` / `registration!` in `CW:crates/tui/src/commands/**` and
`CW:crates/commands/src/**` (**Source**), with English descriptions from
`CW:crates/localization/locales/en.json` (`Cmd…Description` keys). File paths below are relative to
`crates/tui/src/commands/` unless they start with `crates/`. 107 commands; two more names found in
source (`sample` in `crates/command-contract/src/tests.rs`, `feat015ctx` in `mod.rs:164`) look like
test fixtures and are excluded (**Unverified**).

| Command (aliases) | Usage | Description | Source |
|---|---|---|---|
| `/advisor` (`watchers`, `watch`) | `/advisor [on|off|status]` | Toggle the background advisor for this session | `groups/core/advisor.rs:19` |
| `/agent` | `/agent [N] <task>` | Open a persistent agent session | `groups/core/agent.rs:8` |
| `/anchor` | `/anchor <text> | /anchor list | /anchor remove <n>` | Pin a fact that stays when Codewhale makes room | `groups/core/anchor.rs:17` |
| `/attach` (`image`, `media`) | `/attach <path>` | Attach media | `groups/utility/attachment.rs:12` |
| `/auth` | `/auth xai-device|chatgpt|chatgpt-revoke|orcarouter|orcarouter-revoke` | Manage provider sign-in | `groups/config/mod.rs:52` |
| `/auto` | `/auto` | Work with Auto-Review | `crates/commands/src/workflow.rs:73` |
| `/automation` (`automations`, `scheduled`) | `/automation [list|show|print|pause|resume|adopt|delete|run] <id>` | Manage scheduled automations | `groups/utility/automation.rs:11` |
| `/balance` | `/balance` | Check your provider account balance | `crates/commands/src/debug/balance.rs:15` |
| `/branch` | `/branch <entry_id>` | Point the branch at an entry without rewriting history | `groups/session/branch.rs:20` |
| `/cache` | `/cache [count|calls [count]|inspect|stats|zones|warmup]` | Show cache hit/miss stats for recent turns | `crates/commands/src/debug/cache.rs:26` |
| `/change` | `/change [version]` | Show what's new | `crates/commands/src/debug/change.rs:30` |
| `/clear` | `/clear` | Clear conversation history | `crates/commands/src/core_policy.rs:16` |
| `/color` (`colour`) | `/color [red|…|pink|off]` | Set this chat's composer box color | `groups/session/color.rs:17` |
| `/compact` | `/compact [focus]` | Shrink the context to free space | `groups/session/compact.rs:21` |
| `/config` | `/config [ask-rules|status|<key> [value]]` | Inspect and change settings | `groups/config/mod.rs:22` |
| `/connect` | `/connect [account|<provider>]` | (description not captured) | `groups/config/mod.rs:40` |
| `/constitution` (`law`) | `/constitution [status|preview|base|suggestions|ratify <id>|migrate|rollback|bundled|edit|review|repair|repo|explain|posture|help]` | See and amend your constitution | `crates/commands/src/constitution.rs:8` |
| `/context` (`ctx`) | `/context [report|json|prompt-json|summary]` | Open the context inspector | `crates/commands/src/debug/tokens.rs:42` |
| `/copy` | `/copy` | Copy the last completed assistant response to the clipboard | `groups/core/copy.rs:10` |
| `/cost` | `/cost [details]` | Show session cost breakdown | `crates/commands/src/debug/tokens.rs:30` |
| `/dashboard` (`board`) | `/dashboard` | Open the live agent dashboard | `groups/core/dashboard.rs:6` |
| `/diff` | `/diff` | Show changes since this session started | `crates/commands/src/debug/undo.rs` |
| `/disconnect` | `/disconnect <provider>` | Remove a plugin provider's local sign-in | `groups/config/mod.rs:46` |
| `/edit` | `/edit` | Edit and resend your last message | `crates/commands/src/debug/undo.rs` |
| `/effort` (`thinking`, `reasoning`, `reason`) | `/effort [<none|minimal|low|medium|high|xhigh|ultra|max|auto|off>]` | Set reasoning effort | `crates/commands/src/core_policy.rs:62` |
| `/exit` (`quit`, `q`) | `/exit` | Quit | `groups/core/exit.rs:8` |
| `/export` | `/export [clipboard|file [path]|turn [clipboard|file [path]]] [--format md|html|json] [--no-tools] [--force]` | Copy a safe export, or write it to a file | `groups/session/export.rs:46` |
| `/feedback` | `/feedback [bug [focus]|review <id>|edit <id> <change>|feature|security]` | Draft and review local issue reports | `crates/commands/src/core_policy.rs:120` |
| `/fleet` | `/fleet [members|setup|teams|workers|help]` | Inspect and set up your Fleet and its agents | `crates/commands/src/fleet_lane/fleet.rs:14` |
| `/fork` (`f`) | `/fork [session_id|picker]` | Fork the active conversation into a sibling session | `groups/session/fork.rs:22` |
| `/fullscreen` | `/fullscreen` | Fill the whole terminal (alternate screen) | `groups/config/mod.rs:90` |
| `/goal` | `/goal [objective|status|pause|resume|done|blocked|clear] [budget: N]` | Work toward one objective across turns | `groups/project/goal.rs:268` |
| `/help` (`?`) | `/help [command]` | Commands, skills, and keys | `groups/core/help.rs:13` |
| `/hf` (`huggingface`) | `/hf [mcp <status|setup>|concepts]` | Inspect Hugging Face MCP setup and concepts | `crates/commands/src/model_setup/hf.rs:9` |
| `/home` | `/home` | Open home without leaving the current conversation | `groups/core/home.rs:12` |
| `/hooks` (`hook`) | `/hooks [list|events|edit|review|approve <digest>|revoke]` | Manage lifecycle hooks in Plugins | `crates/commands/src/hooks.rs:10` |
| `/hotbar` (`hotkeys`) | `/hotbar` | Set up the Hotbar | `groups/core/hotbar.rs:10` |
| `/import-claude` | `/import-claude [--apply]` | Plan a reviewable import of Claude Code settings and servers | `groups/config/mod.rs:28` |
| `/init` | `/init [cancel]` | Generate AGENTS.md for this project | `groups/project/init.rs:889` |
| `/inline` | `/inline` | Stay inline, keeping the terminal's scrollback | `groups/config/mod.rs:96` |
| `/jobs` (`job`) | `/jobs [list|show <id>|poll <id>|wait <id>|stdin <id> <input>|cancel <id|all>]` | Manage background shell jobs | `groups/utility/jobs.rs:10` |
| `/lane` (`lanes`) — unlisted | `/lane [list|status|interrupt|restart|resume] <lane-id>` | Watch and control durable Lanes | `crates/commands/src/fleet_lane/lane.rs:7`; unlisted per `traits.rs:62` |
| `/links` (`api`) | `/links` | Show Codewhale, community, and provider links | `groups/core/links.rs:13` |
| `/load` | `/load [path]` | Load a session from file | `groups/session/load.rs:22` |
| `/login` | `/login [status|account|key]` | Sign in to Codewhale | `groups/config/mod.rs:34` |
| `/logout` | `/logout` | Sign out of Codewhale | `groups/config/mod.rs:120` |
| `/lsp` | `/lsp [status|approve <name>|revoke <name>]` | Approve, revoke or check language servers | `groups/project/lsp.rs:15` |
| `/mcp` (`mcps`) | `/mcp [init|review|approve <digest>|revoke|import|recommendations|add recommended <id>|add stdio …]` (usage truncated in this read) | Open or manage MCP servers | `groups/utility/mcp.rs:17` |
| `/memory` | `/memory [status|path|search|get|remember|import|export|reindex|clear|help]` | Inspect or manage persistent structured user memory | `groups/memory/memory.rs:166` |
| `/mode` | `/mode [work|plan [view|save|edit|build]|1|2|<conversation mode>]` | Switch permissions or open the mode picker | `groups/config/mod.rs:84`, `groups/config/config.rs:654` |
| `/model` (`route`) | `/model [name|refresh|router]` | Switch or show the current model | `crates/commands/src/model_setup/model.rs:10` |
| `/modeldb` (`model-reference`, `modelref`) | `/modeldb` | Browse the bundled model database | `crates/commands/src/model_setup/modeldb.rs:14` |
| `/models` | `/models` | List live model IDs from the active API | `crates/commands/src/model_setup/models.rs:8` |
| `/network` | `/network [list|allow <host>|deny <host>|remove <host>|default <allow|deny|prompt>]` | Manage network allow/deny rules | `groups/utility/network.rs:15` |
| `/new` | `/new [<mode>] [--force]` | Start a fresh session | `groups/session/new.rs:18` |
| `/note` | `/note [add|list|show|edit|remove|clear|path]` | Jot, list, edit, or drop workspace notes | `groups/memory/note.rs:306` |
| `/overview` (`stats`) | `/overview` | Show the home dashboard | `groups/core/home.rs:36` |
| `/permissions` (`permission-rules`) | `/permissions [list|remove <rule-number> [--confirm <token>]]` | List and safely remove permission rules | `groups/config/permissions.rs:19` |
| `/pet` — unlisted | (usage not captured) | Show this session as a whale in the main view | Source: tests in `mod.rs:818` state "/pet is unlisted"; Unverified detail |
| `/pin` (`mini`, `window-pin`) | `/pin` | Pin this window on top | `groups/core/pin.rs:10` |
| `/plugin` (`plugins`, `extensions`) | `/plugin [list|status|show|create|suggest|validate|export|install|import|update|uninstall|trust|enable|restage|disable|revoke|reload|doctor|tools|marketplace|dismissals]` | Manage trusted plugin bundles | `groups/plugins/mod.rs:70` |
| `/preview-request` (`dryrun`) | `/preview-request [json] [--prompt <text>]` | Preview the next request (redacted) without sending it | `crates/commands/src/debug/preview_request.rs:54` |
| `/profile` | `/profile <name>` | Switch to a named config profile | `crates/commands/src/model_setup/profile.rs:8` |
| `/provider` | `/provider [setup [name]|name [model]]` | Switch provider or model | `crates/commands/src/model_setup/provider.rs:14` |
| `/purge` | `/purge` | Let the agent prune or offload history to free context | `groups/session/purge.rs:21` |
| `/queue` (`queued`) | `/queue [list|send <n>|edit <n>|drop <n>|clear]` | See or edit queued messages | `groups/core/queue.rs:9` |
| `/rc` (`remote-control`) | `/rc [status|link|open|stop]` | Resume this exact session from your Codewhale web account | `groups/session/remote_control.rs:26` |
| `/receipts` (`receipt`) | `/receipts [json] [<turn>]` | Show what this session did: files, commands, approvals | `crates/commands/src/debug/receipts.rs:14` |
| `/relay` (`batonpass`) | `/relay [focus]` | Create a session relay for a fresh thread | `groups/session/relay.rs:25` |
| `/remote-env` | `/remote-env [open]` | Open new hosted Work from a GitHub or CNB branch tip | `groups/session/remote_env.rs:24` |
| `/rename` | `/rename <new title>` | Rename this session | `groups/session/rename.rs:18` |
| `/restore` | `/restore [N|list [N]]` | Roll the workspace back to a turn snapshot | `groups/skills/restore.rs:28` |
| `/resume` (`r`) | `/resume [session_id|path/to/export.json]` | Resume a session, or import a session JSON file | `groups/session/resume.rs:18` |
| `/retry` | `/retry` | Retry the last request | `crates/commands/src/debug/undo.rs` |
| `/review` | `/review <target>` | Run a structured code review on a file, diff, or PR | `groups/skills/review.rs:24` |
| `/rlm` (`recursive`) | `/rlm [N] <file_or_text>` | Open a persistent RLM context for a file or text | `groups/core/rlm.rs:9` |
| `/router` | `/router [jev|fast|off|custom|save]` | Set up the per-turn router for Auto model routing | `crates/commands/src/router.rs:92` |
| `/save` | `/save [path]` | Save this session to a file | `groups/session/save.rs:18` |
| `/sessions` | `/sessions [show|open <id>|archive <id>|unarchive <id>|prune <days>]` | Open session history; archive and prune manage old ones | `groups/session/sessions.rs:18` |
| `/settings` | `/settings [text]` | Open settings | `groups/config/mod.rs:72` |
| `/setup` | `/setup [fleet|provider|runtime|constitution|status|hotbar|tools|remote|persistence]` | Set up providers and preferences | `crates/commands/src/model_setup/setup.rs:10` |
| `/share` | `/share [confirm]` | Share this session as a web URL | `groups/project/share.rs:224` |
| `/skill` | `/skill <name|install <spec>|update <name>|uninstall <name>|trust <name>>` | Use, install, or trust a skill | `groups/skills/skills.rs:625` |
| `/skills` | `/skills [manage|--remote|sync|inspect|suggest <task>|<prefix>]` | List local skills or browse the curated registry | `groups/skills/skills.rs:244` |
| `/stash` (`park`) | `/stash [list|pop|clear]` | Park or restore a composer draft | `groups/core/stash.rs:14` |
| `/status` | `/status` | Show session status | `groups/config/status.rs:19` |
| `/statusline` | `/statusline` | Choose footer items | `groups/config/mod.rs:78` |
| `/structcopy` | `/structcopy <turn <n>|tool <call-id>|plan|workflow <run-id>> [stdout]` | Copy one session object as redacted JSON | `groups/session/structcopy.rs:52` |
| `/subagents` (`agents`) | `/subagents [list]` | Shortcut for `/fleet workers`: this session's agents | `groups/core/subagents.rs:9` |
| `/system` | `/system` | Show the system prompt | `crates/commands/src/debug/tokens.rs:36` |
| `/task` (`tasks`) | `/task [add <prompt>|list|digest|show <id>|cancel <id>]` | Manage background tasks | `groups/utility/task.rs:10` |
| `/theme` | `/theme [name|underwater|custom:<name>|schema|path]` | Pick a theme | `groups/config/mod.rs:102` |
| `/title` (`tabtitle`, `window-title`) | `/title [new title|off]` | Set the tab and window title shown in the terminal | `groups/session/title.rs:19` |
| `/tokens` | `/tokens` | Show token usage | `crates/commands/src/debug/tokens.rs:24` |
| `/tools` (`tool-studio`) | `/tools [text|json]` | Inspect the latest prepared tool request (read-only) | `crates/commands/src/debug/tool_inspection.rs:12` |
| `/transcript` | `/transcript` | Live view of the conversation that follows new output | `groups/core/transcript.rs:10`; Documented `CW:docs/GUIDE.md` |
| `/translate` (`translation`) | `/translate` | Toggle output translation | `groups/core/translate.rs:8` |
| `/tree` | `/tree [interactive]` | Show session history as a tree (leaf = active branch) | `groups/session/tree.rs:18` |
| `/trust` | `/trust [on|off [--save]|add <path>|remove <path>|list]` | Change file trust for this session | `groups/config/mod.rs:114` |
| `/turn` (`turns`) | `/turn inspect` | Open the whole-turn inspector | `groups/core/turn.rs:10` |
| `/undo` | `/undo [force|select]` | Undo your last request and its file changes | `crates/commands/src/debug/undo.rs:52` |
| `/update` (`upgrade`) | `/update [check|install|cancel]` | Check for and install a new Codewhale release | `groups/utility/update.rs:37` |
| `/verbose` | `/verbose [on|off]` | Toggle live thinking in the transcript | `groups/config/mod.rs:108` |
| `/voice` | `/voice` | Dictate into the composer | `groups/core/voice.rs:10` |
| `/voicecontrol` (`voice-control`) | `/voicecontrol` | Toggle voice control | `groups/core/voice.rs:22` |
| `/voicesend` (`voice-send`) | `/voicesend` | Toggle voice auto-send | `groups/core/voice.rs:16` |
| `/whale` | `/whale [full|still|name <text>|color <name|#rrggbb|default>]` | (description not captured) | `groups/config/mod.rs:66`, `groups/config/config.rs:658` |
| `/workbar` (`rail`, `sidebar`) | `/workbar [bottom|top|left|right|off|tasks|agents|terminal|context|pinned] [--save]` | Place the workbar | `groups/config/mod.rs:58`, `groups/config/config.rs:830` |
| `/workflow` (`wf`) | `/workflow [objective|confirm|run <path>|status [run_id]|cancel [run_id]|settings]` | Run a repeatable, ordered workflow | `crates/commands/src/workflow.rs:23` |
| `/workflows` | `/workflows` | List or cancel workflow runs here | `crates/commands/src/workflow.rs:50` |
| `/workspace` (`cwd`) | `/workspace [path|worktrees]` | Show or switch the workspace; worktrees opens the manager | `groups/core/workspace.rs:13` |

Pinyin and Chinese aliases exist for many commands (for example `/help` also answers to
`bangzhu` and `帮助`); they are omitted above. Discovery tiers (**Source**
`CW:crates/tui/src/commands/traits.rs:20-70`): 27 commands are "advanced" (searchable but not in
the starter menu), `lane` is unlisted, `subagents` is a compatibility entry. User-defined commands
load from Markdown files (`CW:crates/tui/src/commands/user_registry.rs`; behaviour not read —
**Unverified**).

### 3C.5 Keybindings (complete, as documented)

All rows **Documented** `CW:docs/KEYBINDINGS.md`, which calls itself "the source-of-truth catalog
of every keyboard shortcut the TUI recognizes". Global chords are **not user-configurable** (the
doc tracks this as issues #436 and #437); only Hotbar slots are.

**Global**

| Chord | Action |
|---|---|
| `/help`, `F1`, `Ctrl-/` | Help overlay |
| `F2` | Typed settings editor |
| `F3` | Provider/model picker |
| `Ctrl-K` | Command palette |
| `Ctrl-C` | Cancel turn / dismiss modal / clear draft / arm-then-confirm quit |
| `Ctrl-B` | Release the current shell wait; foreground command moves into `/jobs` |
| `Ctrl-D` | Quit when the composer is empty |
| `Tab` | Complete; never changes mode |
| `Shift+Tab` | Step the permission dial: Ask → Accept Edits → Plan → Auto-Review → Full Access → Ask; live even while a turn runs |
| `Ctrl-T` | Cycle reasoning effort for the active model |
| `Ctrl-Shift-T` | Live transcript overlay (sticky-tail auto-scroll) |
| `Ctrl-R` | Resume-session picker |
| `Ctrl-\` | Agent Board |
| `Ctrl-L` | Compact the conversation context |
| `Ctrl-O` | Reasoning detail for the selected or current turn |
| `Ctrl-Alt-O` | Whole-turn Turn Inspector |
| `Alt-V` / `Option-V` | Details pager for the selected tool or sub-agent card (newest visible error if none selected) |
| `Ctrl-Shift-E` / `Cmd-Shift-E` | File tree |
| `Ctrl-]` / `Ctrl-Tab`; `Ctrl-Shift-Tab` | Cycle the work dock forward (TODO → Agents → Jobs → Background); backward |
| `Alt-G` / `Alt-Shift-G` | Transcript top / bottom (composer empty) |
| `Alt-1`–`Alt-8` | Hotbar slots |
| `Alt-!` / `Alt-@` / `Alt-#` / `Alt-$` | Workbar panel: Tasks / Agents / Context / Files |
| `Ctrl-Alt-0` | Toggle the workbar |
| `Alt-L` | Pager for the last message |
| `Alt-P` / `Alt-A` | Jump to Plan / Work |
| `Ctrl-X` (Activity workbar) | Cancel all running background shell jobs |
| `Esc` | Close topmost modal, cancel slash menu, dismiss toast, cancel the running request, clear input (cancel stack; `CW:docs/MODES.md` §"Escape Key Behavior") |
| `Ctrl-Shift-U` | Run `/update install` |

**Composer** — see §3C.3; additional chords: `r` approves a one-use retry of the latest
Auto-Review-blocked call (empty composer, Work + Auto-Review only); `Ctrl-P` opens the file picker
when the slash menu is empty; `Ctrl-Shift-O` / `F4` external editor.

**Transcript**

| Chord | Action |
|---|---|
| `↑` / `↓` | Scroll one line (when the composer is empty) |
| `Alt-↑` / `Alt-↓` | Scroll with a draft present |
| `PgUp` / `PgDn` | Page |
| `Ctrl-Home` / `Ctrl-End` | Top / bottom |
| `Alt-[` / `Alt-]` | Jump between tool output blocks |
| `Esc Esc` | Backtrack to a previous user message (`←` / `→` step, `Enter` rewinds); conversation only, files unchanged |
| `Ctrl-Y` | Copy the focused transcript cell (empty composer) |
| `Alt-V` | Raw detail for the focused tool or message |
| `Ctrl-O` | Reasoning detail for the focused turn |
| `Enter` | Open the focused block fullscreen |
| `Ctrl-C` | Copy an active selection |
| `Space` | Toggle the selected thinking block (`CW:docs/CONFIGURATION.md`, `thinking_default_expanded`) |

Bare printable keys are never transcript shortcuts (a printable character always belongs to the
composer).

**Work bar** (after `Alt-W`): `↑` / `↓`, `Home` / `End`, `PageUp` / `PageDown`, `Enter` opens or
closes the row's detail, `Esc` back, any printable key returns to the composer.

**Session picker** (`Ctrl-R`, `/sessions`): `↑↓jk` move; `1`–`9` open history at slot; `PgUp/PgDn`
page history pane; `Enter` resume; `/` search; `s` cycle sort; `a` toggle workspace scope; `e`
archive / restore; `x` show archived; `d` delete after confirmation; `Esc` / `q` close.

**Agent Board** (`Ctrl-\`, `/dashboard`): `↑↓jk` move; `Enter` open or resume the selected session,
sub-agent, fleet or run; `w` / `Ctrl-W` toggle isolated git worktree for new agents; `n` insert a
new `/agent` launch; `p` pin; `/` filter; `c` copy a Markdown catch-up digest; `Esc` / `q` close.

**Question sheet**: `↑↓kj` move; `1`–`9` quick-pick; `Enter` confirm; `Space` toggle multi-select;
`←` / `h` previous question; `Esc` cancels the whole request; `PageUp/PageDown`, `Home/End`,
`Alt+↑/↓`, `Ctrl+↑/↓`, `Shift+↑/↓` scroll the transcript; every question has an "Other" row for a
typed answer.

**Approval bar**: `Enter` commits the highlighted control (Allow by default; ignored for the first
0.75 s); `y` approve once; `a` approve all; `n` deny and continue; `Esc` refuse and stop the turn;
`d` / `Tab` details; `m` scope menu (`1` once, `2` this conversation, `3` always in this repo);
`e` edit the approved input before running.

**Live terminal dock**: `Alt+W` focus; typing, `Enter`, `Tab`, `Ctrl+C` go to the shell; `Esc`
returns; `Alt+Down/Up` switch sessions; `Ctrl+N` new shell.

**Pointer**: wheel scrolls; click activates rows, chips and tool blocks; drag selects or drags the
scrollbar; right click opens a context menu (copy, paste, open details, open `file:line` in the
editor, focus or stop an agent); hover highlights anything clickable. `Shift`+drag gives
terminal-native selection.

### 3C.6 Conversation rendering and reasoning display

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Markdown | Reasoning and message bodies go through a shared Markdown renderer in `crates/tui-kit` | automatic | Source `CW:crates/tui/src/tui/history/thinking.rs` (calls `markdown_render::render_markdown_tagged_with_palette`) |
| Inline diffs | Successful file mutations show a bounded red/green diff plus statistics; exact change always available in the detail pager | setting `inline_diffs` = `full|summary|off` (default `full`); `Alt-V` | Documented `CW:docs/CONFIGURATION.md` |
| Transcript spacing | Blank lines between entries | setting `transcript_spacing` = `compact|spacious` | Documented same |
| Tool detail density | Calm mode collapses tool-output details by default; details on demand | settings `calm_mode` (default true), `show_tool_details` (default false) | Documented `CW:docs/ACCESSIBILITY.md` |
| Links | OSC 8 links open with Cmd/Ctrl-click (terminal-owned) | click | Documented `CW:docs/KEYBINDINGS.md` |
| Copy as Markdown | Copying an answer or a drag selection yields Markdown source, whole cells joined by blank lines | `Ctrl-Y`, `/copy`, drag; setting `tui.selection_copy_markdown` | Documented same |
| Output translation | Toggles translation of output | `/translate` | Source `CW:crates/tui/src/commands/groups/core/translate.rs:8` |
| **Thinking: live** | Reasoning deltas render as a "Thinking…" entry in the per-turn active cell, with a dashed left rail `╎`, opener `…`, a live cursor `▎`, italic body, and a 12% warm surface tint (dropped on 16-colour terminals) | automatic when `show_thinking` is on | Source `CW:crates/tui/src/tui/streaming_thinking.rs:1-15`, `CW:crates/tui/src/tui/history/thinking.rs:10-25,140-160` |
| **Thinking: settled** | Header becomes "Thought for {duration}" (or "Thought" under 1 s) and the body collapses to a preview | automatic | Source `CW:crates/tui/src/tui/history/thinking.rs:147-156`; `CW:crates/localization/locales/en.json:213` |
| Thinking preview sizes | Streaming preview 3 lines; completed preview 2 lines; explicit summary up to 4 lines | constants; setting `thinking_preview_lines` (default 2; 0 = header only) | Source `CW:crates/tui/src/tui/history/thinking.rs:20-23`; Documented `CW:docs/CONFIGURATION.md` |
| Thinking visibility | Hide reasoning from the presentation entirely; "Canonical session/replay receipts remain unchanged" | setting `show_thinking` (default on); `/verbose [on|off]` toggles live thinking | Documented `CW:docs/ACCESSIBILITY.md`, `CW:docs/CONFIGURATION.md`; Source `groups/config/mod.rs:108` |
| Thinking expansion | Expand or collapse a block; default-expanded option for SSH/tmux where Space is intercepted | `Space` on the selected block; setting `thinking_default_expanded` | Documented `CW:docs/CONFIGURATION.md` |
| Reasoning detail | Opens the full reasoning for a turn in a pager | `Ctrl-O` | Documented `CW:docs/KEYBINDINGS.md` |
| Thinking highlight | Background fill behind reasoning when calm mode is off | setting `thinking_highlight` | Documented `CW:docs/CONFIGURATION.md` |
| Reasoning survives compaction | The reasoning buffer is stashed on `app.last_reasoning` "so the summary survives compaction" | automatic | Source `CW:crates/tui/src/tui/streaming_thinking.rs:13-15` |
| Reasoning translation placeholder | A localized placeholder with spinner while a translation of the thinking is in flight | automatic | Source same, lines 8-11 |
| Reasoning in exports | `/export` omits the system prompt and internal reasoning; `codewhale sessions export` archives keep thinking unredacted | `/export`; `codewhale sessions export` | Documented `CW:docs/GUIDE.md` |
| Reasoning stream dialect | Per-provider override of how streamed reasoning is separated from text | provider key `reasoning_stream_style` = `separate_field|inline_tags` | Documented `CW:docs/CONFIGURATION.md:2457` |
| Per-turn fold | A `TurnFold` projection groups a turn's cells with failed count, files, added / deleted lines and duration | automatic | Source `CW:crates/tui/src/tui/history/turn_fold.rs:9-18`; rendering not read (**Unverified**) |
| LaTeX | A LaTeX render module exists | n/a | Source: file `CW:crates/tui/src/tui/history/latex_render.rs` exists; behaviour **Unverified** |

### 3C.7 Streaming

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Display clock | Provider deltas are input, never animation timing; a steady display clock (about 60 FPS, 16 ms) reveals a bounded slice per beat | automatic | Documented `CW:docs/MOTION_CONTRACT.md` |
| Thinking repaint throttle | Reasoning repaints coalesced to one per 100 ms; frame cap 120 FPS | automatic | Source `CW:crates/tui/src/tui/streaming_thinking.rs:22-36` |
| Single draw loop | The main poll loop is the only `terminal.draw` emitter | n/a | Documented `CW:docs/MOTION_CONTRACT.md` |
| Synchronized output | Presents each redraw as one terminal update; auto-disabled on known-bad terminals | setting `synchronized_output` = `auto|on|off` | Documented `CW:docs/CONFIGURATION.md` |
| Interrupt | `Esc` cancels the active request; `Ctrl-C` cancels the turn | `Esc`, `Ctrl-C` | Documented `CW:docs/MODES.md`, `CW:docs/KEYBINDINGS.md` |
| Type while streaming | `Enter` queues, `Ctrl-Enter` steers, mode dial stays live | see §3C.3 | Documented `CW:docs/KEYBINDINGS.md` |
| Live transcript view | Follows new output; scrolling up pauses following; `End` resumes | `/transcript`, `Ctrl-Shift-T` | Documented `CW:docs/GUIDE.md` |
| Honesty note | "catch-up is staged, not wired": Full and Reduced motion stream at the same clock | n/a | Documented `CW:docs/MOTION_CONTRACT.md` |

### 3C.8 Tool and command execution display

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Inline activity | Every file read, command and edit appears in the transcript as it happens | automatic | Documented `CW:docs/GUIDE.md` §4 |
| Detail pager | Raw detail for a tool or sub-agent card | `Alt-V`; click a card first to keep the pager on it | Documented `CW:docs/KEYBINDINGS.md` |
| Tool block navigation | Jump between tool output blocks | `Alt-[` / `Alt-]` | Documented same |
| Background shell jobs | Release a foreground wait into the background; list, poll, wait, send stdin, cancel | `Ctrl-B`; `/jobs …`; `Ctrl-X` in the Activity workbar | Documented same; Source `groups/utility/jobs.rs:10` |
| Receipts | One line per action: files changed, commands, web and MCP calls, agents, approvals and who gave them, failures; says what it cannot show | `/receipts [json] [<turn>]`; `codewhale receipts --last` | Documented `CW:docs/GUIDE.md` §"What Codewhale records" |
| Turn inspector | Whole-turn view including model-route section (provider/model, tier, route reason) and latency / cost | `Ctrl-Alt-O`, `/turn inspect` | Documented `CW:docs/GUIDE.md` §6 |
| Diff since session start | Shows changes since the session started | `/diff` | Source `crates/commands/src/debug/undo.rs` |

### 3C.9 Approval, permission and sandbox modes

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| One permission dial | Ask → Accept Edits → Plan → Auto-Review → Full Access; Plan is the Plan mode, every other stop is Work with that posture | `Shift+Tab`; `/mode`; `Alt-P` / `Alt-A`; `--permission-mode`; setting `permission_posture`; Hotbar actions | Documented `CW:docs/MODES.md` |
| Ask | Every file edit and every command asks | dial | Documented same |
| Accept Edits (default) | In-repo file edits run without a card; `.git`, `.codewhale`, `.env*`, credential files and folders without git still ask; commands ask | dial | Documented same |
| Plan | Read-only: file mutation and shell execution are refused centrally | dial, `/mode plan` | Documented same |
| Auto-Review | A deterministic floor allows proven-safe calls and blocks publishing / destructive work; the rest goes to a one-shot model reviewer that fails closed; repeated blocks switch an attended session to Ask | dial, `/auto` | Documented `CW:docs/MODES.md`, `CW:docs/AUTO_REVIEW.md` (headings only) |
| Full Access | No approval prompts; OS sandbox disabled; repository-law and managed-policy holds still block | dial, `--full-access` | Documented `CW:docs/MODES.md`, `CW:README.md` |
| Mid-turn mode change | A change applies at the agent's next step (before the next tool batch, at every approval gate, before the next model request); an already-approved call runs only if the new posture is equal or broader | any surface | Documented `CW:docs/MODES.md` §"Mode Persistence" |
| Transcript audit line | Every change writes a `Permissions changed to …` line | automatic | Documented same |
| Approval bar | One line: what will run, then `Details [d]`, `Allow [Enter]`, `[▾ m]`, `Deny [n]` | see §3C.5 | Documented `CW:docs/MODES.md` §"Answering an approval" |
| Approval scopes | Allow once; allow in this conversation; always allow in this repo (where offered) | `m` then `1` / `2` / `3` | Documented same |
| Accidental-Enter guard | An `Enter` that would allow is ignored for the first 0.75 s and straight after typed characters; a notice explains why | automatic; `[approval] default_selection = "deny"` flips the default | Documented same |
| Edit before approve | Edit the approved input before running | `e` | Documented `CW:docs/KEYBINDINGS.md` |
| Child approvals | A sub-agent's held call is raised in the parent's UI as `agent:<id>:approval:<n>`; the worker shows `waiting for user` | automatic | Documented `CW:docs/MODES.md` §"Children" |
| Blocked-call retry | Approve a one-use retry of an Auto-Review-blocked call | `r` on empty composer; `/permissions blocked` | Documented `CW:docs/KEYBINDINGS.md` |
| Rule management | List and remove saved permission rules; network allow/deny rules | `/permissions`, `/network`, `permissions.toml` | Source `groups/config/permissions.rs:19`, `groups/utility/network.rs:15` |
| Trust mode | Lets file tools reach outside the workspace | `/trust [on|off [--save]|add <path>|remove <path>|list]` | Documented `CW:docs/MODES.md` |
| OS sandbox | Seatbelt on macOS, bubblewrap on Linux, none on Windows; credential paths unreadable from sandboxed commands | `--sandbox read-only|workspace-write|danger-full-access|external-sandbox` | Documented `CW:README.md`, `CW:docs/MODES.md` |
| Plan → Work handoff | After a Plan turn the TUI asks: Work (Ask), Work (Accept Edits), Work (Auto-Review), or keep planning | automatic | Documented `CW:docs/MODES.md` §"Plan and Work" |

### 3C.10 Sessions

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Storage | `~/.codewhale/sessions/<id>.json` holds the full conversation; approvals in `sessions/<id>/approval_receipts.jsonl` | automatic | Documented `CW:docs/GUIDE.md` |
| Resume | Picker scoped to the current workspace by default | `Ctrl-R`, `/sessions`, `/resume [id|export.json]`, `-r`, `-c` | Documented `CW:docs/KEYBINDINGS.md`, `CW:docs/GUIDE.md` |
| Fork | Copies a session into a sibling with recorded lineage | `/fork [session_id|picker]`, `codewhale fork <ID>|--last` | Source `groups/session/fork.rs:22`; Documented `CW:docs/MODES.md` |
| Tree and branch | Session history as a tree; point the branch at an entry without rewriting history | `/tree [interactive]`, `/branch <entry_id>` | Source `groups/session/tree.rs:18`, `groups/session/branch.rs:20` |
| Backtrack | Rewinds the live transcript to an earlier user prompt and restores it into the composer; files unchanged | `Esc Esc`, then `←/→`, `Enter` | Documented `CW:docs/KEYBINDINGS.md`, `CW:docs/MODES.md` |
| Undo | Takes back the last request **and its proven file changes**; refuses when records are incomplete; `select` picks the first request to undo | `/undo [force|select]` | Documented `CW:docs/GUIDE.md`; Source `crates/commands/src/debug/undo.rs:52` |
| Restore | Rolls workspace files back to a side-git turn snapshot; does not rewrite conversation history; needs trust or Full Access | `/restore [N|list [N]]` | Documented `CW:docs/MODES.md` §"Branching and Rollback" |
| Edit / retry | Edit and resend the last message; retry the last request | `/edit`, `/retry` | Source `crates/commands/src/debug/undo.rs` |
| Rename / title | Saved session name; terminal tab title | `/rename`, `/title [new title|off]` | Documented `CW:docs/GUIDE.md` |
| Archive, prune, delete | Archive is non-destructive; delete confirms | picker `e`, `x`, `d`; `/sessions archive|unarchive|prune` | Documented `CW:docs/KEYBINDINGS.md` |
| Search | Search sessions in the picker | `/` in the picker | Documented same |
| Export | Redacted transcript to clipboard or Markdown / self-contained HTML / JSON file; latest turn as a handoff note | `/export …` | Documented `CW:docs/GUIDE.md` §"Exporting a conversation" |
| Full archive | `tar.xz` of the unredacted durable record and artifacts | `codewhale sessions export <id> --output …` | Documented same |
| Save / load | Session to and from a file | `/save [path]`, `/load [path]` | Source `groups/session/save.rs:18`, `groups/session/load.rs:22` |
| Relay | Creates a relay (handoff) for a fresh thread | `/relay [focus]` | Source `groups/session/relay.rs:25` |
| Share | Publishes the HTML export as a secret gist after confirmation | `/share [confirm]` | Documented `CW:docs/GUIDE.md` |
| Remote control | Hands the exact running session to a web client; the terminal becomes a readable safety surface while the lease is active | `/rc [status|link|open|stop]`, `codewhale rc` | Documented same |
| Path migration | Updates saved sessions after a project folder moves | `codewhale sessions migrate --old-path … --new-path …` | Documented same |

### 3C.11 Context management

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Manual compaction | Summarises older history; optional focus text; status line shows progress | `/compact [focus]`, `Ctrl-L` | Documented `CW:docs/KEYBINDINGS.md`, `CW:docs/GUIDE.md` |
| Auto-compaction | Fires before the model limit; default threshold 80%; default on for known context windows up to the 1M-token class | settings `auto_compact`, `auto_compact_threshold_percent` (10–100) | Documented `CW:docs/CONFIGURATION.md` |
| Context meter | `ctx NN%` in the metrics line at every fullness, warning colour from 80% | status item `context_percent` | Documented `CW:docs/GUIDE.md` §4 |
| Context inspector | Report of what is in context | `/context [report|json|prompt-json|summary]` | Source `crates/commands/src/debug/tokens.rs:42` |
| Anchors | Pin a fact that survives compaction | `/anchor …` | Source `groups/core/anchor.rs:17` |
| Purge | Lets the agent prune or offload history | `/purge` | Source `groups/session/purge.rs:21` |
| Token and cost views | Token usage; cost breakdown; system prompt | `/tokens`, `/cost [details]`, `/system` | Source `crates/commands/src/debug/tokens.rs` |
| Cache views | Cache hit/miss stats, prefix stability, pin reason, drift count | `/cache [count|calls|inspect|stats|zones|warmup]` | Documented `CW:docs/CACHE.md` |
| Instruction files | Reads `AGENTS.md` automatically; `CLAUDE.md`, `.cursorrules`, Copilot instructions are opt-in | `project_instruction_imports`; `/init` generates `AGENTS.md` | Documented `CW:README.md` |
| Memory | Persistent user memory, off unless enabled; composer `# ` quick-add; workspace notes | `/memory …`, `/note …`, `[memory] enabled` | Documented `CW:docs/KEYBINDINGS.md`; Source `groups/memory/` |
| Context updates | Workspace drift is appended as one `<context_update>` message at the start of a new user turn instead of rewriting the prompt prefix | automatic | Documented `CW:docs/CACHE.md` |

### 3C.12 Model switching, reasoning effort, providers

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Model switch mid-session | Switch or show the current model | `/model [name|refresh|router]`, `F3` | Source `crates/commands/src/model_setup/model.rs:10` |
| Locked during a turn | Model, thinking level and provider are refused while a turn runs | n/a | Documented `CW:docs/MODES.md` |
| Auto routing | Routes each turn to a concrete model and thinking level; classification goes to DeepSeek flash when available, else a local heuristic | `/model auto`, `/router [jev|fast|off|custom|save]`, `--model auto` | Documented `CW:docs/GUIDE.md` §6 |
| Reasoning effort | Ladder `none|minimal|low|medium|high|xhigh|ultra|max|auto|off`, filtered per model | `/effort` (aliases `/thinking`, `/reasoning`), `Ctrl-T`, Hotbar `reasoning.cycle` | Source `crates/commands/src/core_policy.rs:62`; Documented `CW:docs/KEYBINDINGS.md` |
| Provider catalogue | "50+ built-in providers and local models"; live model IDs; bundled model database | `/provider`, `/models`, `/modeldb` | Documented `CW:README.md` |
| Profiles | Named config profiles | `/profile <name>`, `--profile` | Source `crates/commands/src/model_setup/profile.rs:8` |
| Accounts | Codewhale account sign-in; provider OAuth | `/login`, `/logout`, `/connect`, `/disconnect`, `/auth` | Source `groups/config/mod.rs` |
| Persistence of choices | Mode, thinking level and model share one serialized writer to `settings.toml` | automatic | Documented `CW:docs/MODES.md` |

### 3C.13 Planning, goals, tasks

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Plan mode | Design-first read-only mode with handoff to Work | `Shift+Tab`, `/mode plan [view|save|edit|build]`, `Alt-P` | Documented `CW:docs/MODES.md`; Source `groups/config/config.rs:654` |
| To-do list | Four-state to-do list shown in the workbar; `todo_write` tool | automatic; `/task digest` renders it as text | Documented `CW:docs/CONFIGURATION.md`, `CW:docs/MODES.md` |
| Goal | A session objective with optional token budget that continues across turns; the agent may create it itself | `/goal [objective|status|pause|resume|done|blocked|clear] [budget: N]` | Documented `CW:docs/MODES.md` |
| Background tasks | Durable tasks | `/task [add|list|digest|show|cancel]` | Source `groups/utility/task.rs:10` |
| Workflows | Named ordered or fan-out steps with a progress overlay and run dashboard | `/workflow …`, `/workflows` | Documented `CW:docs/GUIDE.md`, `CW:docs/MODES.md` |
| Automations | Scheduled automations | `/automation …` | Source `groups/utility/automation.rs:11` |

### 3C.14 Sub-agents, parallel agents, background work

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Sub-agents | Background child agents with roles `general`, `explore`, `plan`, `review`, `implementer`, `verifier` | ask in prose; `agent` tool; `/agent [N] <task>` | Documented `CW:docs/GUIDE.md` §8 |
| Agent Board | Live dashboard of sessions, sub-agents, fleets and runs; pin entries; copy a catch-up digest | `Ctrl-\`, `/dashboard` | Documented `CW:docs/KEYBINDINGS.md` |
| Workbar agents panel | Sub-agent rows with details on `Enter` | workbar | Documented `CW:docs/CONFIGURATION.md` |
| Fleet | Durable roster of roles and model assignments | `/fleet [members|setup|teams|workers|help]`, `codewhale fleet …` | Documented `CW:docs/GUIDE.md` |
| Concurrency cap | Sub-agent cap clamps to 1..=128 | `--max-subagents <N>` | Documented `CW:docs/MODES.md` |
| Worktree isolation | New agents can launch in an isolated git worktree | Agent Board `w`; `/workspace worktrees` | Documented `CW:docs/KEYBINDINGS.md` |
| Background advisor | A background advisor for the session | `/advisor [on|off|status]` | Source `groups/core/advisor.rs:19` |
| Detail | TODO: `CW:docs/SUBAGENTS.md` (1183 lines), `CW:docs/FLEET.md` (961 lines) not read | | |

### 3C.15 MCP, skills, plugins, hooks

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| MCP manager | Add, review, approve, import MCP servers; tools exposed as `mcp_<server>_<tool>` | `/mcp …`, `codewhale mcp` | Source `groups/utility/mcp.rs:17`; Documented `CW:docs/MODES.md` §"MCP Behavior" |
| Skills | `SKILL.md` instruction packs; manager and registry | `/skill <name>`, `/skills [manage|--remote|sync|inspect|suggest]` | Documented `CW:docs/GUIDE.md` §9 |
| Plugins | Disabled-by-default bundles with review, trust, enable lifecycle; marketplace | `/plugin …` (21 subcommands) | Source `groups/plugins/mod.rs:70` |
| Claude Code compatibility | Import Claude Code settings and MCP servers; install Claude Code plugins | `/import-claude [--apply]`, `/plugin install` | Documented `CW:README.md` |
| DeepSeek Harness plugins | Static import of DSH bundle packages; experimental TypeScript extension host | `/plugin import dsh`, feature `extension_host` | Documented `CW:docs/INTEGRATIONS_DSH.md`, `CW:docs/DSH_COMPATIBILITY.md` |
| Hooks | 16 lifecycle events; steering events `message_submit`, `tool_call_before`, `shell_env` | `/hooks [list|events|edit|review|approve <digest>|revoke]` | Source `crates/commands/src/hooks.rs:10`; Documented `CW:docs/HOOKS.md` (headings only) |
| LSP | Approve, revoke or check language servers | `/lsp …` | Source `groups/project/lsp.rs:15` |
| Detail | TODO: in-TUI manager screens (`CW:crates/tui/src/tui/views/extensions.rs`) not read | | |

### 3C.16 Theming, status line, customisation

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Themes | 17 named themes (`system`, `terminal`, `underwater` default, `underwater-retro`, `shoreline`, `shoreline-light`, `dark`, `light`, `grayscale`, `catppuccin-mocha`, `tokyo-night`, `dracula`, `gruvbox-dark`, `claude`, `matrix`, `solarized-light`, `uwu`) with live preview | `/theme`, setting `theme` | Documented `CW:docs/CONFIGURATION.md` |
| Custom theme overlays | JSON overlay naming one base theme and overriding semantic colours; validated, 64 KiB cap, no symlinks | `~/.codewhale/themes/<name>.json`; `/theme custom:<name>`, `/theme schema`, `/theme path` | Documented same |
| Status line composer | Choose footer items with live preview (`Space` previews, `Enter` saves, `Esc` restores) | `/statusline`; `[tui].status_items` | Documented `CW:docs/GUIDE.md` §4 |
| Status items | `mode`, `model`, `context_percent`, `cost`, `balance`, `cache`, `tokens`, `ttft`, `output_rate`, `workspace`, `git_branch` | same | Documented same |
| Row presets | Posture bar and metrics line each `full|compact|hidden` | `[tui].posture_bar`, `[tui].metrics_line`, `/config posture_bar compact` | Documented same |
| Hotbar | Up to eight configurable action slots on `Alt-1`..`Alt-8`; no bar unless configured | `[[hotbar]]`, `/hotbar` | Documented `CW:docs/KEYBINDINGS.md` |
| Locale | UI chrome in `en`, `ja`, `zh-Hans`, `zh-Hant`, `pt-BR`, `es-419`, `vi`, `ko` (more locale files exist) | setting `locale` | Documented `CW:docs/CONFIGURATION.md` |
| Currency | Cost display in USD or CNY | setting `cost_currency` | Documented same |
| Background colour | Main background colour override | setting `background_color` | Documented same |
| Whale mascot | Mascot display, name and colour | `/whale [full|still|name <text>|color …]` | Source `groups/config/config.rs:658` |

### 3C.17 Motion, accessibility, mouse

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Motion modes | `Full`, `Reduced`, `Still`; decorative ambient only in Full | settings `low_motion`, `fancy_animations`; env `NO_ANIMATIONS=1` | Documented `CW:docs/MOTION_CONTRACT.md`, `CW:docs/ACCESSIBILITY.md` |
| Ambient "ocean" | State-reactive water column background and fish; phase-keyed one-shot transitions (70 ms receipt stagger, 800 ms fish arc) | setting `ocean_treatment` = `ombre|flat` | Documented same |
| Header indicator | Static mark, legacy dots animation, or off | setting `status_indicator` = `cw|dots|off` | Documented `CW:docs/ACCESSIBILITY.md` |
| ASCII tier | Replaces decorative Unicode with ASCII | env `CODEWHALE_ASCII_SAFE=1` | Documented same |
| `NO_COLOR` | Suppresses colours, keeps modifiers | env `NO_COLOR` | Documented same |
| Contrast floors | Draw-time 4.5:1 text contrast clamp; per-theme audit | automatic | Documented same |
| Screen-reader notes | `low_motion` slows idle redraw to about 120 ms; `calm_mode` reduces redraw noise | settings | Documented same |
| Auto low-motion | Tilix and Terminator start in low-motion mode because of reported flicker | automatic | Documented same |
| Mouse | First-class: wheel, click, drag select, scrollbar drag, right-click context menu, hover highlight | default on (off on legacy Windows consoles); `--no-mouse-capture` | Documented `CW:docs/KEYBINDINGS.md`, `CW:docs/MODES.md` |
| Clipboard over SSH / tmux | Copy goes through OSC 52, or tmux `load-buffer -w` inside tmux | automatic | Documented `CW:docs/KEYBINDINGS.md` |

### 3C.18 Notifications — TODO

`CW:docs/CONFIGURATION.md` has a "Notifications" section (line 3360 onward: sound settings, "What
a notification can contain", macOS banner note) and `CW:crates/tui/src/tui/notifications.rs` is
2,578 lines; neither was read.

### 3C.19 Non-interactive modes and other front-ends

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Headless exec | Tool-backed non-interactive run; one JSON object per line | `codewhale exec [--auto] [--output-format stream-json] [--resume|--continue] [--prompt-file]` | Documented `CW:docs/MODES.md`, `CW:README.md` |
| One-shot prompt | Prefill or one-shot prompt | `-p/--prompt` | Source `CW:crates/cli/src/lib.rs` |
| Runtime API | Local HTTP API for threads, events, approvals, per-turn diffs | `codewhale app-server --http` | Documented `CW:README.md` |
| ACP | Agent Client Protocol over stdio | `codewhale serve --acp` | Documented same |
| Web client | Local browser client on `127.0.0.1` | `codewhale web` | Documented same |
| MCP server mode | Runs Codewhale as an MCP server over stdio | `codewhale mcp-server` | Source `CW:crates/cli/src/lib.rs:405` |
| PR review | Advisory GitHub PR review | `codewhale review --pr N` | Documented `CW:README.md` |
| Other subcommands | `doctor`, `session-diagnostics`, `scorecard`, `models`, `sessions`, `receipts`, `resume`, `rc`, `fork`, `init`, `plugins`, `setup`, `remote-setup`, `fleet`, `workflow`, `lane`, `apply`, `eval`, `mcp`, `features`, `integrations`, `login`, `logout`, `auth`, `account`, `dispatch`, `config`, `model`, `thread`, `sandbox`, `completion`, `metrics`, `update`, `uninstall`, `providers`, `docs-manifest`, `speech` | `codewhale <subcommand>` | Source `CW:crates/cli/src/lib.rs:205-512` |

### 3C.20 Diagnostics and update flow

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Doctor | Short verdict; full list; JSON; offline by default; opt-in live probes | `codewhale doctor [--full|--json|--check-updates|--probe-api|--probe-local|--probe-mcp]` | Documented `CW:docs/GUIDE.md` §2, §10 |
| In-session status | Session status, cost, tokens, context, cache, balance | `/status`, `/cost`, `/tokens`, `/context`, `/cache`, `/balance` | Source (see §3C.4) |
| Request preview | Shows the next outgoing request, redacted, without sending | `/preview-request [json] [--prompt <text>]` | Source `crates/commands/src/debug/preview_request.rs:54` |
| Tool request inspection | Latest prepared tool request, read-only | `/tools [text|json]` | Source `crates/commands/src/debug/tool_inspection.rs:12` |
| Performance readings | `ttft 1.5s` mean time to first token; `120 avg tok/s` effective output rate | status items `ttft`, `output_rate` | Documented `CW:docs/GUIDE.md` §4 |
| Feedback drafting | Drafts local issue reports | `/feedback …` | Source `crates/commands/src/core_policy.rs:120` |
| Update | In-place update of the release binary; package-managed installs get instructions | `codewhale update [--check]`; `/update [check|install|cancel]`; `Ctrl-Shift-U` | Documented `CW:README.md`, `CW:docs/KEYBINDINGS.md` |
| Startup update check | Checks GitHub for a new release at startup | automatic; `CODEWHALE_NO_UPDATE_CHECK=1` to skip | Documented `CW:README.md` |
| Telemetry | Aggregate telemetry on by default | `codewhale config set telemetry false` | Documented same |

### 3C.21 DeepSeek-specific behaviour

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Default route | DeepSeek is the default provider; default model id `deepseek-flash` (V4.1 Flash); larger model `deepseek-v4-pro` | default; `DEEPSEEK_API_KEY` | Documented `CW:README.md`, `CW:docs/PROVIDERS.md:271-293` |
| Prefix-cache invariant | "After session start, the system prompt and tool catalog are frozen bytes. History only grows." Every header change is logged with a reason (`change:model`, `change:mode`, `change:goal`, `change:tool_surface`, `resume`, `initial`); undeclared change is `drift:<component>` | automatic; inspect with `/cache stats` | Documented `CW:docs/CACHE.md` |
| Cache-hit accounting | Provider cache telemetry (`prompt_cache_hit_tokens`) drives cache-hit display and cost estimation only, never compaction | status item `cache`; `/cache inspect` | Documented `CW:docs/CONFIGURATION.md` §"Token Quantities and Drivers", `CW:docs/CACHE.md` |
| Compaction keeps the cache | A compaction summary request reuses the turn's model, system prompt, tools and `tool_choice` so the cached prefix is not moved | automatic | Documented `CW:docs/CACHE.md` §"Compaction summary requests" |
| Cost estimate | "Approximate spend from provider usage and configured DeepSeek rates"; unknown price shown as unknown, never as free | status item `cost`; `/cost` | Documented `CW:docs/CONFIGURATION.md`, `CW:README.md` |
| Balance | Account balance chip for prepaid providers only (DeepSeek, DeepSeekCN, OpenRouter, SiliconFlow) | status item `balance`; `/balance` | Documented `CW:docs/GUIDE.md` §4 |
| CNY display | Cost in CNY | setting `cost_currency = "cny"` | Documented `CW:docs/CONFIGURATION.md` |
| Long context | 1M-token V4 class is covered by default auto-compaction at 80% | automatic | Documented same |
| `reasoning_content` replay | For `deepseek-v4*` reasoning is replayed to the provider on later turns on every provider ("the DeepSeek thinking-mode contract requires it") | automatic | Documented `CW:docs/PROVIDERS.md:658-663` |
| Reasoning language | The resolved locale is given to the model as the fallback language for reasoning and replies | setting `locale` | Documented `CW:docs/CONFIGURATION.md` |
| Fast path "Fin" | The `deepseek-v4-flash` thinking-off path is used for routing, summaries and cheap child calls | automatic | Documented `CW:docs/MODES.md` |
| Legacy compatibility | `~/.deepseek/` config and sessions remain a read fallback; `DEEPSEEK_*` environment variables still work | automatic | Documented `CW:docs/REBRAND.md` |
| Official-harness bridge | Connects an existing `dsh` install through an overlay patch; mirrors permission posture via `DSH_PERMISSION_MODE` | `codewhale integrations dsh status|plan|connect|update|launch|disable|enable|remove|install-bundle|remove-bundle` | Documented `CW:docs/INTEGRATIONS_DSH.md` |

---

## 4. Distinctive features worth considering for Craft

| # | Feature | Seen in | Why it matters |
|---|---|---|---|
| 1 | Three explicit delivery paths while a turn runs: steer into the turn, queue for after, interrupt and send | dsh-TUI (`Enter` / `Tab` / `Ctrl+Enter`); Codewhale (`Ctrl-Enter` steer, `Enter` queue, `/queue`) | Removes the "what happens to my text" ambiguity that every agent TUI has |
| 2 | Held queue after interrupt, never auto-resent, editable, "exactly once" delivery rules | dsh-TUI | Makes interruption safe; maps well onto a daemon that already persists turns |
| 3 | One permission dial that includes Plan, live even mid-turn, applied at the next step with a transcript line per change | Codewhale | One mental model for plan mode plus approval posture; the mid-turn semantics are specified, not accidental |
| 4 | Accidental-`Enter` guard on approvals (ignored for 0.75 s and right after typing) with a visible notice | Codewhale | Cheap, client-only safety for a real failure mode |
| 5 | Approval scope menu (once / this conversation / always in this repo) and "edit before approve" | Codewhale | Matches Craft's approvals-with-scopes model directly |
| 6 | Child-agent approvals raised in the parent UI with the agent id; worker shows "waiting for user" | Codewhale | Craft already has a session tree; this is the missing presentation rule |
| 7 | Reasoning shown live, then folded under "Thought for N s" with a configurable preview and a separate detail pager; hidden entirely by one setting | Codewhale | A well-specified fold model; Craft would apply it to safe reasoning summaries only |
| 8 | Prefix-cache stability as a product feature: every cache miss attributable, `/cache stats`, drift counter | Codewhale (crediting the official harness design) | Directly lowers cost on DeepSeek-style prefix caches; needs daemon-side instrumentation |
| 9 | Status line composer with live preview and per-row size presets (`full` / `compact` / `hidden`) | Codewhale | Lets a small tmux pane shed chrome without losing configuration |
| 10 | Honest metrics: TTFT and effective output rate with stated definitions; "unknown price is shown as unknown, never as free" | Codewhale | Sets a truthfulness bar for meters |
| 11 | Receipts: per-session, per-turn list of what was done, who approved it, and what the receipt cannot show | Codewhale | Durable-event platforms can produce this cheaply; high trust value |
| 12 | Separate recovery primitives with stated limits: conversation backtrack, proven undo, workspace restore, fork, tree | Codewhale; dsh-TUI (`/rewind`, `/tree`, `/fork`) | Clear vocabulary for a feature Craft lacks (undo/rollback) |
| 13 | Work dock that persists finished items (goal, to-dos, agents, jobs, files) with details on `Enter` or click | Codewhale; dsh-TUI side panels | Keeps long-task state visible without scrolling the transcript |
| 14 | Session manager as one screen for resume, home, agent view and background sessions | dsh-TUI | Fits a multi-session daemon better than a resume list |
| 15 | Draft safety: recoverable clear (`Ctrl-U` then `Ctrl-Z`), stash, fullscreen draft editor, external editor | Both | Low-cost, high-satisfaction composer features |
| 16 | Motion contract: provider deltas are never the animation clock; one draw loop; reduced / still modes | Codewhale | A written rule set Craft's animation work can adopt |
| 17 | Control-character sanitisation of all model and tool text before it reaches the terminal | Removed official TUI (`displayText()`) | Security baseline for any TUI rendering untrusted output |
| 18 | Kernel switch: one TUI over several agent back-ends (DSH, Claude, Codex) | dsh-TUI | Evidence that a client decoupled from its runtime is valued by users |

---

## 5. Weaknesses and complaints

**TODO: issue trackers and discussions were not read.** The rows below are limitations the
projects state about themselves (**Documented**), not user complaints.

| Subject | Limitation | Evidence |
|---|---|---|
| Official harness | No terminal UI package; a terminal front end would need "a named product or deployment" to return | `DSH:.agents/notes/archived/simplification/2026-08-04-remove-tui-package.md` |
| Official harness | Developer preview with compatibility-breaking changes; external pull requests not accepted (web summary) | `DSH:README.md` via web summary — Unverified wording |
| Official harness | The documented out-of-tree TUI `turtle-ui` is not publicly reachable | `DSH:apps/cli/reference/README.md:102`; 404 on fetch |
| Codewhale | Global key chords are not user-configurable (issues #436, #437 deferred) | `CW:docs/KEYBINDINGS.md` |
| Codewhale | `F1` is "eaten by tmux and some emulators"; several chords need the kitty keyboard protocol | same |
| Codewhale | No OS sandbox on Windows | `CW:README.md` |
| Codewhale | Streaming catch-up "is staged, not wired" | `CW:docs/MOTION_CONTRACT.md` |
| Codewhale | Redraw flicker on Tilix / Terminator (auto low-motion) and on terminals with synchronized-output problems such as Ptyxis | `CW:docs/ACCESSIBILITY.md`, `CW:docs/CONFIGURATION.md` |
| Codewhale | Vim mode documents only a minimal key set | `CW:docs/KEYBINDINGS.md` |
| Codewhale | Terminal dock shows only the latest 64 KiB, no cursor-addressed programs; PTYs on macOS and Linux only | `CW:docs/GUIDE.md` |
| Codewhale | Docs follow `main` and "may describe changes not yet in the latest release" | `CW:README.md` |
| Codewhale | Very large surface (about 107 slash commands, 477k lines in the TUI crate) — a maintainability and discoverability risk; the project itself hides 27 commands as "advanced" | Source counts; `CW:crates/tui/src/commands/traits.rs` |
| dsh-TUI | `/connect` and `/hooks` are "compatibility placeholders" | `DT:docs/interaction.en.md` |
| dsh-TUI | `/compact` unavailable under the `minimal` preset | same |
| dsh-TUI | No sandbox of its own; Windows profile default reported as full access with no approvals; background sessions stop when the TUI exits; cost figures are estimates | Unverified (web summary of README) |

---

## 6. Mapping hints for Craft

| Feature | What Craft would need |
|---|---|
| Steer / queue / interrupt delivery paths | Protocol: a "steer current turn" request and a server-side follow-up queue (or client-held queue). Client: key routing and the queued-message strip |
| Held queue with exactly-once resend | Client-only if the queue is client-held; daemon capability if queued messages must survive a client disconnect |
| Permission dial including Plan | **Daemon capability**: Craft lacks plan mode. Execution mode exists; a read-only plan posture and mid-turn posture change semantics must be defined in the daemon. Client: dial, footer chip, transcript line |
| Approval scope menu, edit-before-approve | Scopes exist in the protocol; "edit the approved input" needs an approval response that carries amended arguments. Client: bar, scope menu |
| Accidental-`Enter` guard | Client-only |
| Child approvals in the parent view | Mostly client: Craft has a session tree and approvals; needs approval events addressable by child session and a "waiting for user" child state |
| Reasoning fold ("Thought for N s", preview lines, detail pager) | Client-only for presentation, applied to **safe reasoning summaries only**; raw reasoning display stays out by design |
| Manual compaction with focus text and progress | **Daemon capability** (Craft lacks manual compaction) plus a progress event |
| Context meter, cost, cache-hit, TTFT, output rate | Daemon must expose usage, cache counters and timing per request through the protocol; client composes the status line |
| Cache-stability report (`/cache stats`) | Daemon capability: prefix hashing and change-reason logging |
| Model and effort switching mid-session | **Daemon capability**: Craft lacks durable model switching; needs capability negotiation for per-model effort ladders |
| Status line composer and row presets | Client-only |
| Receipts | Client-only projection over Craft's durable events and items, if approvals record who decided |
| Backtrack (conversation only) | Fork exists; a "rewind to item" operation or fork-at-item covers it |
| Undo / restore of file changes | **Daemon capability** Craft lacks: workspace snapshots per turn and a restore operation with refusal rules |
| Session tree browser | Client: Craft has a session tree; needs a tree view and fork-at-point |
| Work dock (to-dos, agents, jobs, files) | To-dos / plan items need a protocol representation; agents and processes already exist; touched files need workspace file listing, which Craft lacks |
| `@` file mentions with fuzzy search | **Daemon capability**: workspace file listing is missing; ranking can be client-side |
| `@git` / `@diff` curated mentions | Daemon-side resolution with byte budgets |
| Shell mode `!` | Protocol: a user-initiated process request through the same approval and sandbox path |
| Background jobs panel | Client: Craft has processes; needs list, tail, stdin, cancel operations exposed |
| Notifications (approval waiting, question waiting, turn complete) | Client-only (OSC 9 / bell), driven by existing events |
| Motion contract, reduced motion, ASCII tier, `NO_COLOR` | Client-only |
| Control-character sanitisation | Client-only, mandatory |
| Policy / rule listing (`/permissions`, `/network`) | **Daemon capability**: Craft lacks policy listing |
| Remote control hand-off (`/rc`) | Craft's multi-client attach model already covers this; needs an input-ownership lease so two clients do not race |
| Export (Markdown / HTML / JSON, redacted) | Client-side over replayed events; redaction rules shared |

---

## 7. Open questions and unverified items

1. **Which subject does the owner mean?** Official DeepSeek Harness (name match), dsh-TUI (its
   terminal UI), or Codewhale (ex DeepSeek-TUI)? See §1.3.
2. dsh-TUI: approval prompt anatomy, questionnaire and plan-review flows, rewind semantics (does it
   restore files?), `/btw`, trajectory scene, settings keys, themes, mouse details, headless CLI,
   DeepSeek pricing and balance code — all unread.
3. dsh-TUI's claim of being the harness lead's first-recommended plugin comes from its own README;
   not corroborated from an official DeepSeek source.
4. Official harness: built-in command list, permission preset names and semantics, approval scopes,
   compaction behaviour, sub-agent and team presentation, KV-cache accounting, reasoning pass-back
   rules — package READMEs unread.
5. What `turtle-ui` is, and whether it is related to dsh-TUI.
6. Codewhale: notifications, sub-agent and Fleet detail, MCP / skills / plugin manager screens,
   sandbox detail, Auto-Review detail, user-defined commands, pet mode, voice input, DeepSeek price
   table values — unread.
7. Codewhale: rows labelled Documented were not individually confirmed in code; the keybinding doc
   claims a test keeps it honest, which was not checked.
8. Star, fork and commit counts come from summarised GitHub pages on 2026-12-01.
9. Candidate table rows marked TODO (Deep Code, Reasonix, Deepy, Whale, dsh-code, others).
10. No issue tracker was read for any subject; §5 has no user-reported complaints yet.
