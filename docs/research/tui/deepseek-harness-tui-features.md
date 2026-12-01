# "DeepSeek harness" — TUI feature inventory (desk study)

- Status: complete desk study (identification settled with a stated confidence, see §1.3). Companion
  handoff: `docs/research/tui/handoff/deepseek-handoff.md`.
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
| Reasonix (`esengine/DeepSeek-Reasonix`) | <https://github.com/esengine/DeepSeek-Reasonix> | Community | TypeScript topic; Go 1.25+ CLI and Node 24+ Studio per build notes | MIT | about 36.1k stars, 2.6k forks | **Archived: "no longer maintained as of 2026-11-12"**, final release v2.61.0 | Yes, full-screen text UI (topics `tui`, `ink`) | Documented (GitHub page, summarised); disqualified as "actively maintained"; listed in the official awesome list |
| Deep Code (`@vegamo/deepcode-cli`) | <https://github.com/lessweb/deepcode-cli> | Community; also sells a paid "DeepCode Plus" plan | Node / TypeScript (inferred) | MIT | about 2.2k stars, 228 forks, 841 commits | date not shown | Terminal app with Normal / Lite / Raw modes; full-screen not stated | Documented (GitHub page; <https://api-docs.deepseek.com/quick_start/agent_integrations/deepcode/> redirects to the awesome list) |
| `Doriandarko/deepseek-engineer` | <https://github.com/Doriandarko/deepseek-engineer> | Community | Python | MIT | about 2.2k stars | 26 commits, no releases | Coloured terminal chat, not full-screen | Documented; stale experiment |
| `usewhale/whale` | <https://github.com/usewhale/whale> | Community ("not affiliated with DeepSeek Inc.") | Go (inferred, Bubble Tea) | MIT | about 933 stars | README: "no longer maintained", points users to the DeepSeek Harness | Interactive TUI | Documented; self-reported 98% prompt-cache hit |
| `holasoymalva/deepseek-cli` | <https://github.com/holasoymalva/deepseek-cli> | Community | TypeScript | MIT | about 333 stars | 14 commits | REPL only, not a TUI | Documented |
| `guoxiucai/dsh-code` (`@tsingwill/dsh-code`) | <https://github.com/guoxiucai/dsh-code> | Community ("not affiliated with or endorsed by DeepSeek AI") | TypeScript (inferred) | MIT | 8 stars | 79 commits | Yes, alternate-screen mode, session picker; built on the harness runtime | Documented; negligible adoption |
| `kirineko/deepy` (`deepy-cli`) | <https://github.com/kirineko/deepy> | Community | Python (Textual "Modern UI" plus Rich "Classic UI") | not shown | 16 stars | 226 commits, v0.2.34 | Yes (Textual) | Documented; negligible adoption |
| PyPI `deepseek-agent` | <https://pypi.org/project/deepseek-agent/> | Community | Python | not verified | not verified | v0.6.6 (search snippet) | Rich-based interactive shell, not full-screen | **Unverified** (page failed to load) |
| `guobaren/dsh` | <https://github.com/guobaren/dsh> | Fork of the official repository | TS / Python | MIT | 0 | inherited | No (Web UI only) | Documented; mirror, not a candidate |
| Other `dsh` terminal front ends (`gxinxing/deepseek-harness-tui`, `openma-ai/martty`, `boxeryao/dsh-mini-tui`, `tomowang/dsh-tui`, `huiliyi37/dsh-tianshu-tui`) | names only | Community | mixed (Ink, ratatui) | n/a | not fetched | n/a | n/a | **Unverified** (search hits only) |

DeepSeek's own integration list (`deepseek-ai/awesome-deepseek-agent`) names 23 third-party agent
integrations including "DeepSeek-TUI", "Deep Code" and "Reasonix"; it names no official DeepSeek
terminal CLI. **Documented** (<https://github.com/deepseek-ai/awesome-deepseek-agent>).

### 1.3 Choice, rationale, confidence

Selection rule from the brief: an **official** DeepSeek harness **with a TUI** wins; otherwise the
most widely used, actively maintained, DeepSeek-focused terminal agent with a full TUI.

1. The official DeepSeek Harness (`dsh`) has **no TUI** (first-party TUI deleted 2026-08-04, absent
   from every public tag; README documents the Web UI only). The first branch of the rule yields no
   winner.
2. Fallback branch, ranked by stars among active, DeepSeek-focused, full-TUI projects:
   Codewhale (about 41.2k, Rust, active, ex "DeepSeek-TUI", the only terminal agent DeepSeek's own
   `awesome-deepseek-agent` list names from this family) > dsh-TUI (about 8.5k, active) > Deep Code
   (about 2.2k). Reasonix (about 36.1k) is **archived since 2026-11-12** and is excluded.
3. **Primary subject chosen: Codewhale (`codewhale-hq/CodeWhale`).** Inventory section 3C is the
   primary deliverable.
4. **Plausible second subject: `dsh` + dsh-TUI.** In the wild "DeepSeek Harness" overwhelmingly
   means the official `dsh` product (launched about 2026-08-13; coverage by InfoQ, SCMP, The New
   Stack, Better Stack, 36Kr — **Documented**, via search results); the only terminal front end that
   targets it directly and is widely used is dsh-TUI. If the owner means that product, the answer
   is dsh-TUI (section 3A) plus the harness-owned interaction services (section 3B). It is
   inventoried in full for this reason.

Confidence: **about 50%** that Codewhale is the intended subject; **about 40%** that the owner
means `dsh` and its terminal front end dsh-TUI; about 10% something else (for example a
smaller project). The rule decides for Codewhale, the phrase itself points at `dsh`. **The owner
should confirm.** Counter-evidence worth stating plainly:

- dsh-TUI's README says it is the harness lead's top-recommended community plugin and was featured by
  the harness's official WeChat account. This is **self-claimed and uncorroborated**: the DeepSeek
  integration list does not name dsh-TUI or the harness, and a web search found no DeepSeek
  statement endorsing it. The same README states that the listing organisation "does not endorse
  community plugins" (**Unverified**, summarised page).
- Codewhale disclaims affiliation with DeepSeek and now supports 50+ providers; DeepSeek is only the
  default.

Because the identification is uncertain, all three subjects are inventoried at similar depth;
sections 4 to 6 note which subject each finding comes from.

---


## 2. Method and versions

| Item | Value |
|---|---|
| Method | Web search and page fetches; shallow `git clone --depth 1` of three public repositories into `/root/.cache/craft-tui-research/deepseek-src/{deepseek-harness,codewhale,dsh-tui}`; files read with grep/sed only |
| Not done | No `cargo`, `npm`, `pnpm`, `pip`, `make`, install script or binary was run. No TUI was launched. No credentials or API keys were looked for or used. No model API was contacted |
| Extra fetch | One additional shallow fetch of tag `dsh-v0.1.0-rc.7` in the harness clone, used only for `git ls-tree` (to check whether a TUI package ever shipped publicly) |
| Versions | See the prefix table above |
| Limits of a desk study | Layout, colours, timing, flicker and real key delivery are not verified. Documentation may describe `main` rather than the latest release (Codewhale says so in `CW:README.md`). Star counts come from a summarised GitHub page |
| Sub-agents | Four read-only delegated readers (dsh-TUI docs and source; official harness packages; Codewhale gaps; candidate identification) returned reports that the lead integrated; a few Codewhale claims were spot-checked in source (§3C.27). Line citations in 3A, 3B and §3C.22–3C.28 come from those reports |

### 2.1 Inventory index (rows per area, approximate)

Counts are table rows (a row can group several keys or commands). Codewhale is the primary
subject (§3C), dsh-TUI and the official harness the second (§3A, §3B).

| Area | Codewhale (§3C) | dsh-TUI (§3A) | Official harness (§3B) |
|---|---|---|---|
| Launch and onboarding | 11 (3C.1) | 11 (3A.1) | 9 entry modes (3B.1) |
| Layout | 13 (3C.2) | 18 (3A.2, 3A.7) | n/a (Web only) |
| Input composer | 23 (3C.3) | 18 (3A.3) | removed-TUI notes (3B.2, 3B.9) |
| Slash commands (complete) | 107 commands (3C.4) | about 65 local commands listed by name (3A.4) | 6 host + 4 Web + skills (3B.3) |
| Keybindings (complete) | 41 rows (3C.5) | 29 global rows (3A.5) plus panel keys in 3A.6–3A.11 | Web shortcuts (3B.7) |
| Rendering, reasoning display | 32 (3C.6, 3C.26) | 18 (3A.8) | 3 (3B.7) |
| Streaming | 8 (3C.7) | in 3A.8 | n/a |
| Tool and command display | 7 (3C.8) | 6 (3A.9) | removed-TUI notes |
| Approval, permission, sandbox | 29 (3C.9, 3C.24) | 13 (3A.10) | 17 (3B.4) |
| Sessions, resume, fork, rollback | 18 (3C.10) | 15 (3A.6) | 8 (3B.6) |
| Context, compaction, cost, cache | 11 (3C.11) | 18 (3A.12) | 10 (3B.5, 3B.8) |
| Model, effort, provider | 8 (3C.12) | 10 (3A.13) | 3 (3B.8) |
| Planning, todo, goal | 6 (3C.13) | 3 (3A.11) | 4 (3B.5) |
| Sub-agents, background | 24 (3C.14, 3C.23) | 8 (3A.11) | 4 (3B.5) |
| MCP, skills, plugins, hooks | 15 (3C.15, 3C.25) | 7 (3A.14) | 4 (3B.5) |
| Theming, status line | 10 (3C.16) | 10 (3A.15) | removed-TUI palette |
| Notifications | 9 (3C.22) | 7 (3A.15) | n/a |
| Mouse, scroll, vim | in 3C.5 / 3C.17 | 16 (3A.16) | n/a |
| Animations, accessibility | 10 (3C.17) | in 3A.16 | removed-TUI notes |
| Headless, non-interactive | 8 (3C.19) | 7 (3A.17) | in 3B.1 |
| Diagnostics, update | 9 (3C.20) | 10 (3A.17) | n/a |
| DeepSeek-specific | 23 (3C.21, 3C.28) | 9 (3A.12) | 10 (3B.8) |

---

## 3A. Feature inventory — dsh-TUI (terminal UI for the official DeepSeek Harness)

Coverage: `DT:README.md` 1–200; `DT:docs/interaction.en.md` complete; `DT:docs/user-guide.en.md`,
`docs/configuration.en.md`, `docs/themes.en.md`, `docs/cli.en.md`, `docs/getting-started.en.md`,
`docs/plugins.en.md` (read through a delegated reader, rows cite line ranges);
`src/commands.ts`, `src/sessionModes.ts`, `src/permissionPrefs.ts`, `src/deepseekPricing.ts`,
`src/deepseekBalance.ts`, `src/screens/StatusLine.tsx` (cache / cost lines) and a few component
files. **Not read:** `docs/architecture.en.md` beyond quoted lines, most React components.

### 3A.1 Launch and onboarding

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Install | Global npm install of the harness CLI and the plugin; ships `dsh-tui` and short alias `dst` | `npm install -g @deepseek-ai/dsh @deepseek-harness-tui/dsh-tui`; then `dsh-tui` or `dst` | Documented `DT:README.md` (Quick Start) |
| Plugin-profile install | Adds the plugin to a harness profile; `dsh-tui` and `dsh --profile dsh-tui` are equivalent afterwards | `dsh plugin --profile dsh-tui add @deepseek-harness-tui/dsh-tui` | Documented `DT:README.md` |
| Windows one-click installer | Per-user, offline, no preinstalled Node or harness | `dsh-tui-setup-win-x64.exe` from Releases | Documented `DT:README.md` |
| Launchpad | Every ordinary launch lands on a landing page with a real input box, quick actions, tips line, clickable model / effort / mode / permission segments and a kernel/version plate | default on; `/settings` `launchpad` off boots straight into chat | Documented `DT:README.md`, `DT:docs/interaction.en.md` §"Launchpad and first-run guide" |
| First-run wizard | Four steps: accounts and models; language and theme; model and workspace; shortcuts | automatic on first run; `/setup` re-runs it | Documented `DT:README.md`; Source `DT:src/commands.ts:88` |
| Continue last session from launchpad | Resumes the most recent session | `Alt+R` (launchpad only, remappable) | Documented `DT:docs/interaction.en.md` |
| Resume flag | Resume a session at launch | `dsh-tui --resume [id]` | Documented `DT:docs/user-guide.en.md:465-470` |
| Maintenance subcommands | Update, environment check, safe mode, session migration | `dsh-tui update`, `dsh-tui doctor`, `dsh-tui safe`, `dsh-tui migrate` | Documented `DT:docs/getting-started.en.md:146-235`; see §3A.17 |
| Alternative kernels | Runs on the DSH kernel by default; Claude and Codex backends are experimental | `--backend claude|codex`; `/kernel`, `/dsh`, `/codex`, `/claude` | Documented `DT:docs/interaction.en.md` §Slash commands; Source `DT:src/commands.ts:129-132` |
| Account sign-in | pi-ai OAuth for several providers; host-owned DeepSeek browser sign-in on harness 0.2.0-rc.1+ | `/provider`, `/auth login deepseek-account` | Documented `DT:README.md` |
| Compatibility target | Primary target is harness `0.2.2-rc.5`; older hosts keep compatibility paths | n/a | Documented `DT:README.md` |

### 3A.2 Layout

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Inline and fullscreen modes | Inline keeps terminal scrollback; fullscreen owns the screen and enables split panels and mouse selection per pane | setting `fullscreen` (needs `/restart`) | Documented `DT:docs/interaction.en.md:649-652` |
| Side panel column | Splits the chat with a panel column in fullscreen at content width ≥ 93 columns; nine built-in panels; divider is draggable | `Ctrl+B` (three-state: open, focus, close); `Alt+Z` zoom; `/panel` | Documented `DT:README.md`, `DT:docs/interaction.en.md` |
| Timeline rail | Every turn is a clickable mark; gutter can be timeline, scrollbar or hidden | setting `scrollGutter` | Documented `DT:docs/user-guide.en.md:674` |
| Goal / todo footer | Compact goal and todo rows above the input; folds while working, hides while idle | `Ctrl+Q`; click the todo header | Documented `DT:README.md`, `DT:docs/interaction.en.md` |
| Loaded-context panel | Shows the context loaded at startup | `Ctrl+P` | Documented `DT:docs/interaction.en.md` |
| Plugin status views | A plugin may add one text line above the prompt or a rich view of up to three rows | plugin seam `tuiStatus.registerView` | Documented `DT:docs/interaction.en.md` |
| Remaining layout detail | See §3A.7 | | |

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
| Shell mode | `!` commands | `!` prefix | Documented `DT:README.md` (mentions `!` commands follow the working directory); detail not found in the docs read (**Unverified**) |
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

### 3A.6 Sessions, rewind, fork, background

Evidence paths in this and the following 3A subsections are relative to the repository root at the
`DT:` pin; `UG` = `docs/user-guide.en.md`, `IX` = `docs/interaction.en.md`, `CF` =
`docs/configuration.en.md`. All rows are **Documented** unless the cell says **Source**.

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Unified session manager | One screen (workspace rail + session list) replaces the old browser, agent view and home. Rows show working / needs input / idle / completed / failed / stopped / current; typing filters live (title, directory, branch, model) | `/resume`, `/home`, `/agentview`, `/bg`, `⌸` at the start of the prompt | `IX` §Session management (361–437) |
| Park, not stop | Switching away parks a session; an in-flight turn keeps running; the unsent draft is kept per session | `Enter` on a row; `←` on an empty prompt | `IX:373-384,460-468` |
| Session-manager keys | `←/→` column; `↑/↓/PgUp/PgDn`/wheel; `Enter`; `Ctrl+Enter` or `Ctrl+N` new in workspace; `Ctrl+X` stop a background session; `Ctrl+L` reload; `Tab`/`Shift+Tab` source tabs; `Esc` closes notice, then filter, then screen | keys | `IX:386-397` |
| Cross-agent import tabs | Tabs for Claude Code, Codex, Grok Build, zcode; `Enter` imports one conversation with deterministic ids | `Tab`; `/migrate [agent] [--dry-run]` | `IX:403-412`; `UG:388` |
| Pins | Star click persists to `~/.dsh-tui/session-pins.json` | click | `IX:428` |
| Lock against double-driving | A session held by another TUI process shows red "held by pid N" and cannot be entered; re-read every 2 s | automatic | `IX:430-436` |
| Rail menu | Edit / new session / rename / remove from list (registration only) | `Enter` on the rail | `IX:414-421` |
| Rewind (time travel) | Lists your messages; forks a branch session before the chosen turn, replays history, puts the message back in the input; cancels a running turn first (up to 30 s); cannot rewind past the first message | double `Esc` on empty input; `/rewind` | `IX:470-481`; `UG:472-480` |
| Rewind and files | Built-in rewind is "conversation only". Plugins add modes through `tui/rewind-prompt` (for example restore changed files). On the Claude back-end, files are restored from Claude's own file checkpoints with a preview | plugin event; Claude back-end | `IX:483-490`; `docs/claude-backend.en.md:193-196` |
| `/fork`, `/tree` | `/fork` clones the session; `/tree` is a fork tree with hover preview and click to rewind / fork / switch | commands | `UG:362-363` |
| `/restart` | Restarts the process and resumes the session even mid-turn; queued input returns as held messages (via `DSH_TUI_HELD_INPUTS`, stale files removed after 7 days); falls back to exit after about 5 s and prints the resume command | command | `UG:364`; `CF:430` |
| `/recap` | One-line summary plus suggested title (`a` applies); setting `recapOnOpen` (default on) shows a recap line on open or resume | command; setting | `UG:368` |
| Resume from the CLI | `--resume [id]`, `-c`, `--continue`; refuses if the back-end has no last session (exit 1, no silent cold start); Windows reads `~/.dsh-tui/resume.txt` | flags | `UG:465-470`; `IX:458` |
| `/export` | Markdown export with thinking and tool sections to `dsh-tui-export-<ts>.md` in the opening project's cwd | command | `UG:460` |
| `/compact`, `/clear` | `/compact` is rejected mid-turn and unavailable under the `minimal` preset; `/clear` clears the view only | commands | `UG:459-461` |

### 3A.7 Layout and side panels

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Launchpad | First screen of an ordinary launch: header, real input box, clickable parameter row (model, effort, mode, permission), quick actions (Continue `Alt+R`, Sessions and workspaces, Settings, one conditional slot such as "Background jobs") | setting `launchpad`; `DSH_TUI_NO_LAUNCHPAD=1` | `UG:60-86` |
| First-run wizard | Four steps: accounts and models, language and theme, model and workspace, shortcuts; skipping is not recorded | `/setup` | `UG:39-59` |
| Footer, three rows | Row 1 context bar; row 2 status fields; row 3 hints / activity / trace bar | `/settings` `statusBar.*` | `UG:591-639` |
| Side-panel column | Chat (about 68%) plus panel column; states split / collapsed / zoom; needs fullscreen and content width of at least 93 columns (chat at least 64, panel at least 28); drag the seam to resize | `Ctrl+B`, `/panel`; `Alt+Z`; `+` / `-` | `UG:275-348` |
| Nine panels | `todo` (goals and todos), `jobs`, `agents`, `plugins`, `companion` (pet), `info` (model, effort, mode, permissions, context, cache, tokens, TPS, spend, cwd, session id), `trajectory` (wake band, ledger, inspector), `workspace`, `btw` (side-question threads) | `/panel <id>`; `1`–`9` | `UG:301-311,336` |
| Panel settings | `sidePanel.splitEnabled` (true), `.open` (false), `.ratio` (0.68), `.panels` | `/settings` | `CF:172-175` |
| tmux conflict | `Ctrl+B` is swallowed by tmux; remap the `sidePanel` shortcut | `/settings` → Shortcuts | `UG:347-348` |
| Narrow fallbacks | Splash ladder: 97+ columns whale and text, 55–96 text, 40–54 whale, below 40 one line | automatic | `UG:577-580` |
| Pet / companion | Moods follow session state; skins `deepy` (default), `whaleGirl`, `whale` | `companion.skin` | `UG:312-328` |
| Minimal UI | Trims header splash, emoji and decorative colours (unrelated to the kernel `minimal` preset) | setting `minimal` | `CF:171` |
| Page margin | `none` / `slim` / `normal` / `roomy` / `NxM` | `pageMargin` | `UG:686` |

### 3A.8 Rendering, reasoning display, streaming

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| **Thinking: default** | `thinkingFold: preview`. While streaming, a fixed three-row live ticker (constant height, braille spinner). Once settled it folds to a one-line "Thinking · 12 s" row; click or `Ctrl+O` expands | `/settings` `thinkingFold`; `/thinking`; `Ctrl+O` | **Source** `DT:src/dsh-adapter/channel/state.ts:218`, `DT:src/dsh-adapter/plugin.ts:2058`, `DT:src/components/messages/AssistantThinkingMessage.tsx:18-24,57-66` |
| Thinking `full` | Stays expanded until the turn ends; click toggles a streaming block | `thinkingFold=full` | **Source** `DT:src/settings/definitions.ts:521-532` |
| Count-only reasoning | If a back-end reports reasoning only as a count: "Thinking · ~N tokens", then "Thought · ~N tokens" | automatic | **Source** `AssistantThinkingMessage.tsx:47-50` |
| Smooth streaming | Reply, thinking and tool-card text reveal at about 30 fps; replay is direct | `smoothStreaming` (default on) | `UG:666` |
| Code frames | `codeFrameStyle` `light` (left rail, default) or `full`; narrow terminals fall back to a plain fence | setting | `UG:655` |
| Diff layout | Split (two columns) at 110+ columns, otherwise unified; collapsed card keeps one line per change; one-sided changes go full width | `diffLayout` `auto|split|unified` | `UG:660` |
| Math | LaTeX as Unicode, or images over Kitty/Sixel; click a formula to preview and zoom 100–800% | `mathRendering` `auto|image|unicode|source` | `UG:672-673` |
| Mermaid | Mermaid fences render as character diagrams, forming while streaming | `mermaidDiagrams` (default on) | `UG:670` |
| Images | Kitty/Sixel previews; clipboard-image paste becomes `[Image #N]`; zoomable preview | `terminalImages`; `DSH_TUI_IMAGE_PROTOCOL` | `UG:228-233,705-712` |
| Long-line fold | A single line over 1000 chars folds to a marker (thinking is exempt); `Ctrl+O` or click expands | default on | `UG:584-589` |
| Transcript gutter | `timeline` (default) / `scrollbar` / `hidden` | `scrollGutter` | `UG:674` |
| Turn usage row | Per-turn tokens, cache, duration, retries | `turnUsageRow` (default off) | `UG:669` |
| Transcript search | `/` inside the `Ctrl+O` transcript, `n` / `N` | keys | `UG:141` |
| Working row | Idle shows "? for shortcuts", running shows "esc to interrupt" with an animated glyph | `statusBar.activity`; `/activity` | `UG:632-636` |
| TPS gauge | Live gauge and `N tps` while streaming, sparkline after; green at 50+, yellow at 20+, red below; default off | `statusBar.tps` | `UG:638-639` |
| Trace bar | Session as density glyphs, failures red; default off | `statusBar.trajectory` | `UG:635-636` |
| Terminal program status | Reports idle / working / blocked / done / error over OSC 7501 (for supervisors such as Herdr) | `DSH_TUI_PROGRAM_STATUS=0` disables | `docs/getting-started.en.md:204-214`; `CF:422` |
| Delivery while working | `Enter` steers; `Tab` queues; `Ctrl+Enter` interrupts and sends; `Alt+Up` recalls; `Esc` interrupts and holds; `/btw` never interrupts | keys | `UG:110-122` |

### 3A.9 Tool display

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Tool cards | Click or `Ctrl+O` expands arguments and output; background fill none / subtle / strong | `toolBackground` | `IX:674`; `UG:667` |
| Terminal-command fold | Multi-line Bash / PowerShell commands fold to the first line plus a count | `foldTerminalCommand` (default off) | `UG:676` |
| Job-group fold | Runs of two or more background-job cards fold into one summary line | `jobGroupFold` `auto|always|never` | `UG:664` |
| Hover popover | Hovering about 600 ms over truncated content shows it in full | mouse | `UG:189` |
| Tool-name colour keys | `toolNameMutate`, `toolNameExec`, `toolDot*` theme keys | theme file | `docs/themes.en.md:114` |
| IDE selection | `dsh-tui-vscode` extension (0.7.0+) attaches the selected lines | VS Code | `UG:235-240` |

### 3A.10 Approval, permission, sandbox, plan, questions

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Tool approval panel | Shows tool name, command preview and reason; the panel owns the keyboard; approval outranks a questionnaire | automatic | `IX:783-796` |
| Approval keys | `↑/↓`; `1` allow once; `2` deny; `Enter` submit; `Esc` / `Ctrl+C` deny (fail closed); `Alt+↑/↓` page the preview | keys | `IX:790-796` |
| No "always allow" on the DSH kernel | The protocol offers allow-once and deny only; the Claude back-end adds allow-always when the CLI suggests a rule, plus a typed reject reason | n/a | `IX:798-802` |
| Background approval tag | An approval from a background session is labelled with the first 8 characters of its session id | automatic | `UG:527` |
| Mode cycle | `Shift+Tab` cycles default (sandbox `workspace-write` + approval `ask`), plan (`read-only` + `ask`), full (`danger-full-access` + approval `never`) | `Shift+Tab` | **Source** `DT:src/sessionModes.ts:17-21` |
| Mode atoms | Each mode may set plan, sandbox, approval or a durable `permission` preset; `permission` cannot be combined with sandbox / approval | `modes` config | **Source** `DT:src/sessionModes.ts:1-11,121-148` |
| Third-party presets | Appended after the default modes; canonical presets and the reserved `custom` / `status` are excluded | permission roster | **Source** `DT:src/sessionModes.ts:105-119` |
| Canonical presets | `read-only`, `workspace-write`, `danger-full-access` | `/permission [preset|status]` | **Source** `DT:src/sessionModes.ts:27-42` |
| Remembered permission | Last preset persists to `~/.dsh-tui/permission.json` (identity only); `DSH_PERMISSION_MODE` outranks it | automatic | **Source** `DT:src/permissionPrefs.ts:1-18` |
| Plan review | `exit_plan_mode` shows the full plan as Markdown with Approve / Keep planning and a feedback line; `1` / `2` pick; `Esc` interrupts; approval must carry no feedback; approving or `/plan off` restores the pre-plan sandbox and approval (also recovered from event history on resume) | automatic; `/plan [off|msg]` | `IX:762-781` |
| Questionnaire | `ask_user_question`: `↑/↓`, `Space` multi-select, `Tab` custom answer, `Enter` submit, `←/→` switch question, `Esc` back / cancel, `Ctrl+K` fold, `Alt+↑/↓` page; FIFO queue; last row is free text | automatic | `IX:737-760` |
| Headless permissions | `--permission-mode read-only|workspace-write|danger-full-access`; without an answerer approval fails closed; `approval: never` rejects rather than auto-approves | CLI | `docs/cli.en.md:27` |
| Sandbox | Owned by the DSH composition, not by the TUI. Windows runs a bundled `winbash` plugin because `dsh-bash-local` is POSIX-only | n/a | `CF:320-325` |

### 3A.11 Planning, todo, goal, sub-agents, background

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Goals / todos strip | Auto-appears above the input (goal, phase badge, tree todos); moves to the `todo` panel when split; `/goal` prints full status | `/plan`, `/goal`; `Ctrl+Q` folds | `UG:536-540` |
| Registry commands | `/plan [off|msg]`, `/goal`, `/feedback`, `/permission` come from the harness registry, not from the TUI | commands | `UG:439-446` |
| Sub-agent panel | Live card rows; `↑/↓`, `Enter` details, `X` interrupts, `Esc` closes; rebuilt from the session log on resume | `Ctrl+A`, `/agents` | `UG:269-270` |
| Sub-agent card click | Opens that sub-agent's detail scene | mouse | `IX:676-677` |
| `/jobs` | Background-task panel with status, runtime, exit code; `k` stops | `/jobs` | `UG:392` |
| Background shell | `run_in_background:true` returns a job id; `job_output`, `job_kill`; a timed-out foreground call is promoted to a background job (Windows `winbash`) | tool | `CF:327-336` |
| `/team` | Agent Teams `status|on|off [force]`, saved per root session and subtree; needs host 0.2.2-rc.2+ | `/team` | `UG:391`; `DT:README.md:378-382` |
| `/bg` | Moves the session to the background and opens the manager; footer shows "← N agents" when background sessions wait | `/bg` | `IX:460-468` |
| Trajectory scene | Full-screen timeline plus hotspot view; `[` `]` failure jump, `{` `}` turn jump, `/` query (`tool:`, `kind:`, `turn:`, `err:`, `run:`, `>10s`, `tok>1k`), `m` projection, `t` sort | `/trace`, `Ctrl+T` | `IX:516-531` |
| `/btw` | Tool-less one-turn side question; not written to history or token counts; never interrupts; panel thread selection, `s` sends the answer to the composer, `c` copies, `n` new topic; overlay fallback when no split | `/btw <q>` | `IX:492-514` |

### 3A.12 Context, compaction, cost, cache, DeepSeek-specific

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Context bar | Five segments (system / prompt / assistant / thinking / tools) and a reading such as `13k/64k 19.5%`; amber from 80%, red from 95%; hover legend | `statusBar.contextBar` | `UG:593-612` |
| Context source | Occupancy comes from the harness `contextPressure` projection; the five-way split is a local estimate (ASCII about 4 chars/token, CJK about 1.4) | n/a | `UG:596-607,617-620` |
| Cache hit rate | Footer `cache N%` = `cacheRead / (input + cacheRead + cacheWrite)` for the **last request only**; hover adds read / write tokens | `statusBar.cache` (default on) | **Source** `DT:src/screens/StatusLine.tsx:429-440,1145-1150` |
| `/tokens` | Three separate figures: this request's upload, session totals (uncached input / output / cache read / cache write), context occupancy | command | `UG:405` |
| `/status` | Model and effort, working state, session id, directory and branch, tokens, cache, context %, title | command | `UG:383` |
| `/cost` | Token usage, cache rate and a session estimate split main / sub-agent; unlisted models show tokens only, marked unpriced | command; `statusBar.cost` | `UG:384,620-624` |
| Cost in the footer | `≈¥0.05` plus a peak / idle tag; hover splits main, sub-agent and unpriced tokens | footer | **Source** `DT:src/screens/StatusLine.tsx:570,1048` |
| Pricing table | Per model `{inputMiss, inputHit, output}`, each an `[idle, peak]` pair in CNY per million tokens; longest-prefix model match; peak = Beijing time Mon–Fri 09–12 and 14–18; idle is half of peak | n/a | **Source** `DT:src/deepseekPricing.ts:17-55,78-84` |
| Price values in source | `deepseek-flash`, `deepseek-v4-flash`, `deepseek-v4-flash-vision-exp`: cache-miss input 1.0 / 2.0, cache-hit input 0.02 / 0.04, output 4.0 / 8.0 (idle / peak, CNY per 1M). Source comment dates the table "2026-09 snapshot" | n/a | **Source** `DT:src/deepseekPricing.ts:37-55` |
| Cost formula | Per time bucket: `input*miss + cacheRead*hit + cacheWrite*miss + output*out` (the four counts are mutually exclusive) | n/a | **Source** `DT:src/deepseekPricing.ts:149-177` |
| Estimate disclaimer | Source header calls it an estimate; UI says the platform bill is authoritative; only official providers (`deepseek`, `deepseek-official`, `deepseek-vision`) are priced | n/a | **Source** `DT:src/deepseekPricing.ts:1-15,63-67`; `UG:624` |
| `/balance` | Read-only HTTPS GET to DeepSeek's official balance endpoint with a bearer key, 8 s timeout; parses currency, total, granted, topped-up; distinguishes no-key / unauthorised / HTTP / network / invalid; click to refresh | command | **Source** `DT:src/deepseekBalance.ts:15-86`; `UG:385` |
| Context-low warning | Amber / red working-line prefix; mid-turn `/compact` is rejected | automatic | `UG:634,781` |
| `reasoning_content` / long context | **No explicit `reasoning_content` or long-context handling in `src/`** (grep); delegated to the harness, which hands reasoning to the TUI as thinking rows | n/a | grep result; harness side in section 3B |
| Request telemetry to DeepSeek | On `deepseek-official` requests, active plugin package names and versions go out as `dsh_plugin_packages` and canonical session events as `dsh_session_log` (may include cwd, prompts, tool args and results); both on by default, disable in the profile patch | profile patch `enabled:false` | `CF:85-115` |
| `deepseek-account` route | Browser authorisation as a separate route from `deepseek-official` | `/auth login deepseek-account` | `CF:529-543` |
| Search / fetch | Default base `https://api.deepseek.com/v1/tools`; search sends the first 128 characters of the prompt (can be disabled) | `/settings` Web search | `CF:29-76` |
| `Liangshen` preset | Minimal tool surface first, full catalogue after the first tool call | `/preset` | `CF:271` |

### 3A.13 Model, effort, preset, providers

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| `/model` | Picker with provider tabs (Recently used first) and an effort strip; switches within the same session; refused mid-turn; persists to `~/.dsh-tui/model.json` | `/model` | `IX:541-551`; `UG:402` |
| `/effort` | Slider (`←/→`), `status`, or `<id>`; persists to `effort.json`; setting `effortDefault`; bundle default `max` | `/effort` | `UG:403`; `CF:166-167` |
| `/preset` | `standard`, `ptc`, `minimal`, `cordis`, `liangshen`; switches in place only for a blank session; `minimal` has no compaction and no plan mode | `/preset` | `CF:259-302` |
| Default model | Harness default `deepseek-flash`; a persisted `/model` outranks config | n/a | `UG:735` |
| Follow-default gap | A `/model` choice permanently overrides the harness default; no way back to "follow default" in the TUI (user issue, closed) | n/a | issue #2104 (Unverified: read through a summarised page) |
| Providers and auth | Add a provider (catalogue or custom endpoint); OAuth for ChatGPT / Codex, Claude, Grok | `/provider`, `/auth`, `/login` | `UG:418-421,552-557` |
| Credential storage | API keys in a 0600 YAML file under `~/.dsh/`, shown masked; OAuth tokens in a separate JSON file | n/a | `CF:464-470,517-524` |
| Kernels | `/kernel`, `/dsh`, `/codex`, `/claude` switch back-end and restart; Claude and Codex are experimental | commands | `UG:365-366` |
| `/channel` (Claude back-end only) | Relay-channel profiles with model mappings | `/channel` | `IX:557-628` |
| Retry policy | `upstreamRetry` (default true): 5 attempts including `STREAM_CLOSED` | setting | `CF:183` |

### 3A.14 MCP, skills, plugins, hooks

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| MCP | Harness-owned MCP client (stdio and streamable HTTP); tools named `mcp__<server>__<tool>`; configured in the profile patch; `/mcp` lists servers | config; `/mcp` | `CF:377-407` |
| Skills | `/skills` picker; a direct-call skill appears as `/name`; the TUI ships no generic skills | `/skills` | `UG:431-433` |
| Hooks | `/hooks` is a placeholder; plugins intervene through decision events | n/a | `IX:953`; `docs/architecture.en.md:334` |
| `/plugin` | list, diagnostics, install, remove, enable, disable, check, info, registries; trust confirmation; a grants matrix in `~/.dsh-tui/extension-grants.json` | `/plugin` | `UG:427`; `docs/plugins.en.md:128-191` |
| Plugin seams | Stable candidates: settings sections, full-screen scenes, managed dialogs, status line and footer fields, keyboard shortcuts, entry renderers. Experimental: decision events, toasts, side panels, `@`-mention providers | plugin API | `docs/plugins.en.md:37-41` |
| Plugin limits | At most 4 panels per plugin and 32 globally; 3 crashes disable a panel; mentions get a 300 ms budget and at most 50 rows | plugin API | `docs/plugins.en.md:62-103` |
| Back-end contribution | Third-party back-ends through a manifest | plugin API | `docs/plugins.en.md:107-127` |

### 3A.15 Theming, status line, notifications

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Built-in themes | `auto`, `light`, `dark`, `dark-ansi` ("Mist Blue"); `pink-day`, `pink-night`, `pink-ansi` ("Sakura Pink") | `/theme` | `docs/themes.en.md:9-17` |
| Theme picker | Live preview of code block, tool card and diff at 76+ columns | `/theme` | `docs/themes.en.md:56-62` |
| Theme precedence | `DSH_TUI_THEME` > `~/.dsh-tui/theme.json` > OSC 11 detection > dark | env / file | `docs/themes.en.md:45-52` |
| Custom theme | `~/.dsh-tui/themes/<name>.json` with a base (`light|dark|dark-ansi`) and about 70 colour keys; colour formats `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb()`, `ansi256(n)`, `ansi:name`; bad keys skipped with a warning; path containment checked | file | `docs/themes.en.md:70-207` |
| Plugin themes | Registered by plugins through a theme registry | plugin | `docs/themes.en.md:152-177` |
| Session accent | `/color` red / orange / yellow / green / blue / purple / pink / cyan, per session | `/color` | `UG:409` |
| Status fields | On by default: compact, model, thinking, cwd, contextUsage, cache, cost, goal, contextBar, pluginFields. Off by default: tokens, tps, gitBranch, sessionTitle, sessionId, mode, activity, trajectory | `statusBar.*` | `UG:629-630` |
| Plugin footer fields | Ordered through `statusBar.pluginFieldsOrder` (`a,b;c;d`) | plugin | `UG:627-628`; `docs/plugins.en.md:43-51` |
| Language | `/lang en|zh` | `/lang` | `UG:410` |
| Shortcut remapping | `/settings` → Shortcuts; remappable: `sidePanel`, `Alt+R`, `Alt+S`, `Ctrl+Z`, `Alt+↑/↓` and others (full list not read, **Unverified**) | `/settings` | `UG:152,176-177,277` |
| System notifications | Task complete, approval needed, waiting question, plan review, titled "dsh-TUI · …" | setting `taskNotifications` = `off|unfocused` (default) `|always` | **Source** `DT:src/dsh-adapter/index.ts:382`; `UG:668` |
| Delivery method | `notificationMethod` = `auto|osc9|bel|windows`; auto uses a native toast on local Windows, OSC 777 on Ghostty / WezTerm, OSC 99 on Kitty, OSC 9 on iTerm2 / Warp, bell otherwise; a failed toast falls back to the bell | setting | **Source** `DT:src/dsh-adapter/index.ts:383`, `DT:src/settings/definitions.ts:234-247` |
| Privacy of toast text | Approval body: session name, tool name, host reason (tool args never read); question body: first question only; plan review never includes the plan | n/a | `UG:668` |
| Notification scope | Only the current session's approvals notify; background sessions and sub-agents stay quiet; replay, cancel and failure do not notify; yields to an active external DSH notifier plugin (plan review never yields) | n/a | `UG:668,688` |
| Jump back | Clicking a toast returns to the exact Windows Terminal pane; per-user registry protocol key; default off | `jumpBack` | `UG:679,690` |
| tmux requirements | `allow-passthrough on` and `focus-events on` | tmux config | `UG:713` |

### 3A.16 Mouse, vim, editing, animations, accessibility

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Fullscreen default | Alternate screen with in-app mouse; `fullscreen:false` restores inline mode (terminal owns scrollback); needs `/restart` | setting `fullscreen` | `IX:649-652` |
| Select and copy | Drag, double-click word, triple-click line; copy on release via OSC 52, then `wl-copy` / `xclip` / `xsel`, or tmux `load-buffer -w`; `Esc` cancels | mouse | `IX:660-735` |
| Wheel | Position-routed, 3 lines per notch | mouse | `IX:654-663` |
| Disable mouse | `DSH_TUI_DISABLE_MOUSE=1` | env | `IX:735` |
| Click targets | Tool cards, thinking, sub-agent cards, pickers, approval rows, sticky header, hyperlinks, timeline ticks | mouse | `IX:673-727` |
| Vim input | `/vim` toggles per session (not persisted); NORMAL keys `h l j k 0 ^ $ w b x X dd d$ d0 d^ dw u`, `Enter` sends; no visual mode | `/vim` | `UG:159-167` |
| Input editing | `Ctrl+U/K/W`, `Ctrl+Z` draft undo, `Ctrl+G` external editor (no `vi` fallback), `Ctrl+Shift+E` full-screen editor, long paste folds (6+ lines or 600+ chars) | keys | `UG:143-163` |
| History | `↑/↓` per project (last 200), `Ctrl+R` search | keys | `UG:140,154` |
| `@` completion | Fuzzy subsequence, path queries, `@src/a.ts#L12-14` line ranges | `@` | `UG:262-267,775` |
| macOS ⌘ keys | Need the extended keyboard protocol; `DSH_TUI_FORCE_EXTENDED_KEYS` / `DSH_TUI_DISABLE_EXTENDED_KEYS` override | env | `UG:700`; `CF:424-425` |
| Activity frames | Selectable working-indicator presets, default `moon8`, `random` available, persisted; the "35 presets" figure is **Unverified** | `/activity frames <name>` | `UG:406`; `CF:185` |
| Splash and idle whale | Intro animation about 3.4 s; idle whale sleeps after 10 s and wakes on click; freezes after the first agent task | `whale`, `whaleIdle` | `UG:564-567` |
| Reduced motion | Spinner becomes a static pulsing dot; gated by `DSH_TUI_ACCESSIBILITY=1` | env | **Source** `DT:src/components/Spinner/SpinnerGlyph.tsx:10-41`, `DT:src/ink/ink.tsx:1205,1980` |
| Accessibility mode | Text-only images and visible focus anchors | `DSH_TUI_ACCESSIBILITY=1` | `UG:708,754`; `docs/architecture.en.md:176-185` |
| `NO_COLOR` | No dedicated policy: colour handling "keeps chalk's existing detection semantics" | env | **Source** `DT:src/ink/colorize.ts:17-18` |
| Native cursor | Native terminal cursor follows the last-used region and hides after 0.5 s at rest | automatic | `IX:401,546` |

### 3A.17 Headless, install, diagnostics, update

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| One-shot prompt | `dst -p "…"` or `dst run "…"`; stdin joins the prompt; input cap 8 MiB | CLI | `docs/cli.en.md:10-14,23-24` |
| Formats | `text` (default), `json` (`--json`, `schemaVersion:1`), `stream-json`; `ok:true` only after validated completion | `--output-format` | `docs/cli.en.md:30-36` |
| Session resume | `--session-id <id>` or `--continue`; existing, cwd-matching root sessions only; no silent fresh session | CLI | `docs/cli.en.md:14-15,58` |
| Run flags | `--cwd`, `--profile` (default `headless`), `--patch`, `--provider`, `--model`, `--permission-mode`, `--timeout MS`, `--dsh-bin` | CLI | `docs/cli.en.md:12,25-28` |
| Management | `session list [--all] [--limit N] --json`, `session show`, `session export`, `models list`, `skills list`, `mcp status`, `auth status`, `capabilities`, `dst dsh <args>` | CLI | `docs/cli.en.md:43-53` |
| Exit codes | 0 success, 1 failure, 2 usage, 3 unavailable, 4 protocol or output bound, 124 deadline, 130 interrupted, 143 terminated | CLI | `docs/cli.en.md:38` |
| Constraints | Validates only specific DSH versions; does not load React / Ink; no arbitrary preset resume, no non-interactive OAuth | CLI | `docs/cli.en.md:19,79` |
| Install | `npm i -g @deepseek-ai/dsh`, then `dsh plugin --profile dsh-tui add @deepseek-harness-tui/dsh-tui`; needs Node `^22.19 || >=24` and pnpm 10+ | CLI | `docs/getting-started.en.md:5-50` |
| Profile lifecycle | `$DSH_HOME/profiles/dsh-tui/` (default `~/.dsh`), base bundle `dsh-base`, user patch `cordis.patch.yml` applied last | install | `docs/getting-started.en.md:86-110`; `CF:5-27` |
| Update | `dsh-tui update` or `/update` aligns three layers (profile TUI, global engine, global launcher), verifies, restarts and resumes | CLI or `/update` | `docs/getting-started.en.md:216-235`; `UG:428` |
| Doctor | CLI: dsh / pnpm, profile, version alignment, key present (state only), config files; in-TUI `/doctor`: Node and platform, key, routing, cwd, context window, storage, plugin host | `/doctor` | `docs/getting-started.en.md:146`; `UG:549` |
| Safe mode | `dsh-tui safe`: read-only diagnostics; `--rescue` creates or reuses a clean `dsh-tui-safe` profile; refuses when third-party plugins are present; offered after a non-zero exit | `dsh-tui safe` | `docs/getting-started.en.md:155-196` |
| Version drift warning | A warning on the logo page when the engine is outside the verified range | automatic | `UG:34,86` |
| Migrate | Import from Claude Code, Codex, OMP, zcode, Grok Build | `/migrate`, `dsh-tui migrate` | `UG:388` |
| Debug env | `DSH_TUI_DEBUG`, `DSH_TUI_RENDER_LOG` (may contain prompts), `DSH_TUI_DEBUG_REPAINTS`, `DSH_TUI_COMMIT_LOG` | env | `CF:223-242,441-458` |
| In-product manual | `/dsh-tui-guide <q>` answers from the shipped manual | command | `UG:789-793` |

Not read for 3A: `docs/architecture.en.md` outside quoted lines, the full shortcut-remap list,
`src/deepseekPricing.ts` lines 200–357 (skimmed by signatures only).

---

## 3B. Feature inventory — official DeepSeek Harness (`dsh`)

Coverage: `DSH:apps/cli/README.md`, `DSH:apps/cli/reference/README.md`, `DSH:SAFETY.md`, the
package READMEs under `packages/{interaction,plan,todo,goal,compaction,subagent,team,jobs,session*,
guard,sandbox,skill,mcp,schedule,workflow,llm,client/ui-*}` (read through a delegated reader), 20+
archived TUI notes and `docs/deepseek-llm-api-wire-extensions.md`. **Not read:** most of
`docs/subsystems/*.md` beyond cited lines, the remaining ~20 archived TUI notes, source beyond cited
lines. The official harness has no terminal UI; rows describe the host, the Web client and the
removed TUI's decisions.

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

### 3B.3 Built-in commands (complete first-party registry)

Paths relative to the `DSH:` pin. The registry (`packages/interaction/commands/README.md` §Command
syntax) accepts `/` at byte 0, then a lowercase name `[a-z0-9_-]`; unknown or invalid commands are
rejected and never become a model prompt; commands run without creating a model message
(`command/run` and `command/done` are logged); a handler may be agent-scoped and shadow a global
one; attachments only if `input.attachments` is declared. All rows **Documented** (package README)
with **Source** where a line is cited.

| Command | Args | What it does | Where | Evidence |
|---|---|---|---|---|
| `/goal` | `[<objective>|clear|edit <objective>|pause|resume]` | Bare shows the goal (status, objective, rounds n/max, activation); text creates one; a new goal is refused while one is incomplete | host | **Source** `DSH:packages/goal/command-goal/src/index.ts:14,193` |
| `/plan` | `[off|message]`, attachments allowed | Enter plan mode; a message becomes the steer under plan guidance; `off` leaves plan mode or cancels a pending entry | host | **Source** `DSH:packages/plan/plan-mode/src/index.ts:265` |
| `/compact` | none | Manual compaction even below threshold; reports "Compacted N history items (~T tokens)" or "No compactable history yet"; errors: busy, cancelled, changed, summary, commit, persistence | host | **Source** `DSH:packages/compaction/command-compact/src/index.ts:15,102` |
| `/permission` | `<preset>` | Bare shows the current preset and the available ones; a name switches | host | **Source** `DSH:packages/interaction/permission-presets/src/index.ts:263` |
| `/feedback` | `<text>` | Record feedback about the session (logged, not sent to the model) | host | **Source** `DSH:packages/feedback/command-feedback/src/index.ts:120` |
| `/export` | none | Download the session log as a ZIP (Web only); a path argument is rejected | host | **Source** `DSH:packages/session-query/session-log-export/src/index.ts:81` |
| `/model` | popup picker | Switch model and reasoning effort for the next request; a running step keeps its model | Web client | **Source** `DSH:packages/client/ui-model-selection/src/client/index.ts:132` |
| `/file` | action | Opens the file picker | Web client | **Source** `DSH:packages/client/ui-conversation/src/client/apply.ts:307` |
| `/side` | action (experimental) | Fork a side conversation from a completed turn | Web client | **Source** `DSH:packages/experimental/client-ui-sidechat/src/client/index.ts:35` |
| `/timeline` | `@checkpoint.timeline.json [--continue] [--copy]` (experimental) | Open Timeline or import a task-tree checkpoint; needs an idle agent | host | **Source** `DSH:packages/experimental/timeline/src/command.ts:19` |
| `/<skill-name>` | optional text | Direct invocation of user-invocable skills | host | Documented `DSH:packages/skill/tool-skill/README.md` |

Other facts: Chinese aliases exist for the six host built-ins (**Source** `DSH:packages/interaction/commands/src/builtin.ts:17-20,43-49`); Web typed commands resolve to one of four
dispositions `popupSelect`, `action`, `leadingInput`, `execute` (`DSH:packages/client/ui-commands/README.md`); an experimental IM front end offers `/stop /clear /new /status /help`
(`DSH:packages/experimental/im-session-commands/README.md`). There is **no** first-party `/help`, `/clear`, `/status` or `/init` in the Web host registry; those existed only in the removed TUI.

### 3B.4 Permission presets, approvals, sandbox

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Two orthogonal knobs | Sandbox mode (`read-only`, `workspace-write`, `danger-full-access`) and approval policy (`ask`, `never`); presets bundle them | `/permission`, Web selector | Documented `DSH:packages/interaction/permission-presets/README.md` |
| Preset `workspace-write` (default) | `workspace-write` + `ask`: writes only in the session workspace (plus configured extra roots); sensitive actions ask | preset | Documented `DSH:docs/subsystems/permission-presets.md:11` |
| Preset `danger-full-access` (default) | Unconfined; `never` rejects every approval request deterministically | preset | same |
| `Read Only` (Web label) | Sandbox `read-only`; the preset-table key and approval value are **Unverified** | Web | Documented `DSH:packages/client/ui-permission-presets/README.md` |
| Preset `auto` (experimental) | "Auto review": the current model assesses each native or PTC inner tool call; allowed calls run with full access, denied calls ask the user; ships off, cannot be a default; costs extra tokens | Web, current session only | Documented `DSH:docs/subsystems/permission-presets.md:49`, `DSH:packages/experimental/auto-review/README.md` |
| `custom` | Derived display state for any unmatched combination; never selectable | n/a | Documented permission-presets README |
| Preset facts | Switching writes `permission/preset`, `sandbox/mode`, `approval/policy` events; the model gets a switch notice on its next step and the policy is restated in the append-only runtime-context snapshot (cache-friendly); presets are pinned into fresh sessions, a resumed session keeps its effective permission; presets require a confining bash executor | n/a | same; `DSH:docs/subsystems/permission-presets.md:45` |
| Approval outcomes | `allowed-once`, `rejected`, `cancelled`, `unavailable`; **no allow-always grant store**; pending approvals are process-local and not re-asked after restart; the request carries no tool arguments | `ctx.approval.request(...)` | **Source** `DSH:packages/interaction/user-approval/src/types.ts:32`; README §Known Limitations |
| Approval policy | `ask` delegates to the answerer; `never` rejects before dispatch (headless / CI); no answerer means `unavailable` and fail closed | preset | `DSH:packages/interaction/user-approval/README.md` |
| Web approval UI | `Enter` approves, `Escape` rejects (detail region focused); "Always allow" is an optional primary action whose scope is caller-owned; replaces the composer | browser | `DSH:packages/client/ui-approval/README.md` |
| Sandbox escalation | A denied call gets the marker "[sandbox: file access denied under <mode> mode]"; the model retries once with `sandbox_permissions` plus `justification`, which prompts the user; ladder read-only to workspace-write or full, workspace-write to full | model-driven | `DSH:packages/sandbox/sandbox/README.md`, `src/escalation.ts` |
| Sandbox backends | Linux bubblewrap then Landlock, macOS Seatbelt, Windows restricted token plus ACL; fail closed (`SANDBOX_UNAVAILABLE`); enforcement reported `full` or `partial`; policy covers **file effects only** (no network, syscall or credential restriction); default mode `read-only` | automatic | `DSH:packages/sandbox/sandbox/README.md` §Limitations (166), `sandbox-policy/README.md` |
| Safety statement | "Experimental developer-preview. Not security-audited."; advises a disposable VM or container | n/a | `DSH:SAFETY.md` |
| `ask_user_question` | Questions with ids, options, a recommended option first, multi-select and custom text; blocking by default; timed mode returns `{pending:true}` at the deadline and a late answer arrives as a user message; sub-agents cannot ask | model tool | `DSH:packages/interaction/tool-ask-user/README.md` |
| Question durability | Derived from the logged tool call and survives restart across clients; a reconnecting browser gets the open question again; draft text is not persisted | automatic | `DSH:packages/interaction/user-questions/README.md` |
| Action cards | The model ends its answer with one fenced `action-card` JSON block that the UI renders as a card; shipped kinds: personalised pages, plugin recommendations; a sub-agent session admits none | model-written | `DSH:packages/interaction/action-cards/README.md` |

### 3B.5 Plan, todo, goal, compaction, sub-agents, jobs, skills, MCP, hooks, schedule

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Plan mode | Agent explores, then calls `exit_plan_mode` with a Markdown plan; user picks Approve or Keep planning (optional feedback). **Not enforced**: every tool stays callable, so use sandbox plus approvals; state survives resume and fork; plans open in the right sidebar | `/plan`, composer chip | Documented `DSH:packages/plan/plan-mode/README.md`, `DSH:packages/client/ui-plan/README.md` |
| Todo | `todo_write` replaces the whole list each call (pending, in_progress, completed); opt-in reminder every 64 assistant messages; only the owning agent writes | model tool | `DSH:packages/todo/tool-todo/README.md` |
| Goal | One durable objective per session; phases active, paused, blocked, complete; compare-and-set revisions; default 256 rounds; autonomous block needs 3 consecutive same-condition rounds; a round driver continues while idle; after resume the goal is disarmed and needs `/goal resume` | `/goal`, model tool | `DSH:packages/goal/goal/README.md`, `tool-goal`, `goal-round-driver` |
| Auto compaction | Trigger `floor(min(W*0.8, W-O-65536))` for window W and output reserve O; keeps the newest 16% of `W-O` verbatim; default on; one retry; one overflow-retry (a confirmed context-overflow error compacts and retries); per-model policies | automatic at `agent/pre-step` | `DSH:packages/compaction/compaction-basic/README.md:64-78` |
| What is summarised | The oldest balanced span becomes one summary message; the summariser is the model that wrote the latest assistant message; fixed Markdown sections (Primary Request and Intent, Key Technical Concepts, Files and Code, Errors and Fixes, Pending Jobs, Current Work, Next Step, Critical Context); a prior summary is merged; the summariser replays system prompt, tools and shadowed messages byte-for-byte to reuse the provider's warm prefix; shadowed events stay in the log so replay is deterministic | automatic | same, §Summarization mechanics |
| Compaction on model switch | A switch to a smaller model compacts first; failure gives `MODEL_SWITCH_COMPACTION_FAILED` | automatic | same, line 88 |
| Tool-result pruner | After a compaction trigger qualifies, results above 8192 code points are cut to head 4096 and tail 1024 with a marker; no model call; may avoid summarisation; the original stays in the log | automatic | `DSH:packages/compaction/compaction-tool-result-pruner/README.md:48-54` |
| Image offload | Older images over the route budget become text placeholders with a read-only path | automatic | `DSH:packages/compaction/compaction-image-offload/README.md` |
| Sub-agents | Backends `spawn` (fresh), `fork` (seeded with the parent's completed turns), ACP, Codex, Claude Code, dsh-sdk; control tools discover, message, interrupt, wait-for-inbox; children stay visible to the parent | model tools | `DSH:packages/subagent/README.md` |
| Team | A durable shared task board on the sub-agent tree with compare-and-set ownership; members share one checkout; new sessions default to Team off | model tools | `DSH:packages/team/README.md` |
| Jobs | Background commands and PTY work; `job_output` (wait with timeout, yields to a user steer), `job_list`, `job_kill`; completion notices wake an idle agent | model tools; "Background jobs" panel | `DSH:packages/jobs/tool-jobs/README.md`, `DSH:packages/client/ui-jobs/README.md` |
| Guards | Advisory reminder at 3, 5 and 8 identical tool repeats; per-tool cooperative time limits | automatic | `DSH:packages/guard/guard/README.md` |
| Skills | Catalogue from filesystem, embedded or remote providers; a `skill` tool loads the full text; model-invocable and user-invocable flags | tool, `/name` | `DSH:packages/skill/README.md` |
| MCP | Tools named `mcp__<server>__<tool>`; no server enabled by default; on-demand tool loading; credential templates; MCP prompt templates unsupported; a manager edits the fleet from Settings | config / Settings | `DSH:packages/mcp/mcp-client/README.md`, `mcp-manager/README.md` |
| Hooks (experimental) | Bridges reuse an existing Claude Code or Codex `hooks.json`; command hooks only; a hook can block a prompt or tool call with a model-visible reason, add context or force another turn | config | `DSH:packages/experimental/hook-protocol/README.md` |
| Schedule | RFC 5545 recurring tasks delivering follow-ups to a session; survive restart; after downtime only the latest missed occurrence runs; "Automation tasks" page | model tools, UI | `DSH:packages/schedule/schedule/README.md` |
| Workflow | A `workflow` tool runs a plain-JS orchestration script (`agent() parallel() pipeline() phase() log()`); only on explicit user request | model tool | `DSH:packages/workflow/tool-workflow/README.md` |

### 3B.6 Sessions, checkpoints, fork (official harness)

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Durable log | Append-only events with contiguous sequence; a completed flush is the durability barrier; JSONL storage with an SQLite backend | automatic | `DSH:packages/session/session-persistence/README.md`, `DSH:docs/subsystems/session.md` |
| Checkpoint policy | Fail-closed durable writes before a model request, before a top-level tool with external effects, and before the next step; an interrupted tool call recovers as an unknown outcome and is **not** auto-retried | automatic | `DSH:packages/session/session-checkpoint-policy/README.md` |
| Resume | A crash-orphaned turn is closed after the fact; goal disarmed; permission preserved | session list / `ctx.agents.resume()` | `DSH:packages/core/agent-loop/README.md:52-57`; `DSH:docs/subsystems/session.md:756` |
| Fork | `session.fork` copies the exact inclusive event prefix (`atSeq`; default last completed turn), may cut inside an open turn with synthetic closers, writes a `session/end-seed` marker; the child is independent (only `side` children record a parent) | RPC, `/side` | `DSH:packages/api/session-controller/README.md:30,71`; `DSH:docs/subsystems/session.md:717-723,782` |
| Rewind / rollback / undo | **Not found** in READMEs: no file checkpoint and no message-edit rollback; fork-from-a-point is the nearest feature (**Unverified** in code) | n/a | grep of package READMEs |
| Cross-session message | `session_send_message` (Web profiles only, off by default); no rate or hop limit; text only | model tool | `DSH:docs/user/session-control.md` |
| Steer vs follow-up | `steer()` is next-step input and wakes the loop; `followup()` queues a next-turn prompt; `inject()` adds context without waking; `cancel()` clears the inbox unless told to keep it | API | `DSH:packages/core/agent/README.md:60,210`; `DSH:packages/core/agent-loop/README.md:138` |
| Session query and stats | List, filter, read, trace, full-text search (SQLite); title from the first prompt plus optional model generation; turn outline; stats (turn and step counts, LLM, tool and first-token times) derived from the log | automatic | `DSH:packages/session-query/session-query/README.md`, `packages/session/session-stats/README.md` |

### 3B.7 Web UI interaction model (no terminal UI)

`DSH:docs/user/guide/index.md` is a four-step quickstart (add a key, choose a workspace, run a task,
approve when asked). Detail lives in package READMEs.

| Feature | What it does | Evidence |
|---|---|---|
| Stop | Two `Escape` presses in the focused chat or composer stop the running turn and **preserve queued messages** (interval `stopSequenceMs`, default 500 ms) | `DSH:packages/client/ui-conversation/README.md:103,163`; `ui-shortcuts/README.md:81` |
| Steer and queue | Local echoes appear immediately and are replaced atomically by durable records; steering stays in the chat surface; queued submissions stay outside chat in the inbox; pending steering follows inbox order across clients | `DSH:packages/client/ui-chat/README.md:119` |
| Work details modes | Compact, Standard, Detailed fold completed turns but keep assistant replies visible; "Final answer only" is stricter; Verbose shows every process row | `ui-chat/README.md:123-125` |
| Reasoning display | Reasoning previews follow the work-details mode; a slot receives raw and display text | `ui-chat/README.md:152` |
| Usage dock | Under the composer: activity (turns and steps, output speed, LLM time, tool time, time to first token) and usage (token total and cache-hit %); setting `performanceUsage` = `detailed` (default) or `compact` | `ui-chat/README.md:95-97` |
| Stats tab (experimental) | Per-turn and per-step context size, token-weighted cache hit, first-token latency, model vs tool time, output speed; compaction shown as a synthetic row | `DSH:packages/experimental/client-ui-stats/README.md:12,69-71` |
| Shortcuts | `Mod+/` opens a searchable reference; bindings are recordable; fixed rows: approval `Enter` / `Esc`, double-`Esc` stop | `DSH:packages/client/ui-shortcuts/README.md:12,32` |
| Session status | Per-session running state, highest-precedence pending interaction, read / unread reminders kept in host memory | `DSH:packages/client/ui-session-status/README.md` |

### 3B.8 DeepSeek-specific behaviour (official harness)

| Feature | What it does | Evidence |
|---|---|---|
| Wire protocol | The DeepSeek adapter speaks the Anthropic-style Messages wire (content blocks for text, thinking, tools), through `deepseek-official` (API key) or `deepseek-account` (signed-in grant) | `DSH:packages/llm/llm-deepseek/README.md:88,127` |
| Models and context | Default catalogue `deepseek-flash` (text and image) and `deepseek-v4-pro` (text only); context window 1,048,576; default context 1,000,000; max tokens 256,000; stream idle timeout 300 s | `llm-deepseek/README.md:45-66` |
| Reasoning effort | `off|low|high|max`, default `high`; `low/high/max` serialise as `output_config.effort`, `off` sends `thinking.type: disabled`; unsupported values fail before any network I/O | `llm-deepseek/README.md:111` |
| Reasoning passback | `reasoning_content` is replayed on **every** reasoned assistant turn (not only tool-call turns), byte-exact, with no config switch (a wrong setting would fail silently); cost: each reasoned turn counts as input tokens later; the prefix stays stable | Documented, **archived note** `DSH:.agents/notes/archived/bug-fix/2026-08-19-deepseek-reasoning-passback-every-turn.md` |
| Headless reasoning | Reasoning deltas stream to stderr as `dsh: reasoning:` lines; stdout carries only the final answer; not TTY-gated | Documented, archived note `…/feature/2026-08-21-headless-reasoning-progress.md` |
| Cache accounting | Usage totals separate uncached input, output, cache-read and cache-write; compaction summarisation reuses the warm prefix; approval, plan and sandbox context is appended after retained history to protect the prefix; a tool-schema change breaks reuse from the first altered token | `llm-deepseek/README.md:185-203`; `DSH:packages/interaction/user-approval/README.md` §KV Cache effect |
| Token meter | Deterministic log replay with no model calls; heuristic estimate unless provider usage matches the identical request envelope; image cost model 14 px patches, 1024-token cap | `DSH:packages/llm/token-meter/README.md` |
| Pricing / cost | **Not found** in any README; quota failures surface as a neutral failure row (**Unverified** in code) | `DSH:packages/client/ui-chat/README.md:77` |
| Wire extensions (telemetry) | Headers carry an anonymous user id, session id, compaction flag, sub-agent markers; body fields `dsh_plugin_packages` and `dsh_session_log` (the full contiguous session log suffix including tool arguments and results, 8 MiB chunks, at-least-once) are **on by default** and sit outside `messages` | `DSH:docs/deepseek-llm-api-wire-extensions.md:22-31,45,78,117,139,162-166` |

### 3B.9 The removed terminal UI: further archived decisions

Paths under `DSH:.agents/notes/archived/` (frozen history). Rows complement §3B.2.

| Note (date) | Decided |
|---|---|
| `feature/2026-07-21-tui-footer-cache-hit-rate.md` (07-21) | Footer `cache N%` with N = round(cacheRead / (input + cacheRead + cacheWrite) * 100), hidden until input is billed; the up-arrow figure stays uncached input; totals rebuilt from the assistant-message usage only |
| `feature/2026-07-21-tui-steering-queue-badge.md` (07-21) | Status line `N queued · Enter sends steering, Esc cancels`; count rebuilt from queued minus steering events |
| `feature/2026-07-21-tui-verbose-status-line.md` (07-21) | Running phases waiting / thinking / responding / executing derived from live events; label `<phase> <phase-elapsed> · total <step-elapsed>` |
| `feature/2026-07-30-tui-details-command.md` (07-30) | `/details` dialog toggles tool cards (collapsed / expanded / hidden) and reasoning (on / off) |
| `feature/2026-07-29-tui-hidden-mode-assistant-fold.md` (07-29) | In hidden mode only the first visible step owns the turn's single assistant header; tool-only steps render nothing |
| `bug-fix/2026-08-03-tui-long-session-render-costs.md` (08-03) | Step timing O(events); rendered tool and context rows cached by width; on a 196k-event session resume went from 12.2 s to 7.2 s and per-keystroke echo from 796 ms to 17 ms |
| `feature/2026-07-27-tui-tool-card-header.md` (07-27) | Flat header `● Tool / <name>`; bash card appends the description; diff footer `└ +A -R · N file(s)` |
| `feature/2026-07-23-tui-file-reference-autocomplete.md` (07-23) | `@` fuzzy-matches a bounded cancellable workspace index (no `.git`, no `node_modules`, no symlink following); `@"path with spaces"`; the message keeps the literal `@path` with no content injection; a system-prompt section tells the model to read it |
| `bug-fix/2026-07-24-tui-turn-end-stop-reason-notices.md` (07-24) | Every turn-end reason handled; completed is silent, others print "Turn ended: <kind>." |
| `testing/2026-07-18-tui-terminal-state-snapshots.md` (07-18) | Event / input unit tests plus snapshot tests of transient states on a headless terminal emulator |
| `feature/2026-07-27-tui-running-glyph-smooth-fade.md` (07-27) | Running caret glyph fades over 300 ms and throbs on a 1400 ms cosine, about 20 fps, truecolor only |
| `feature/2026-07-21-tui-no-banner.md` (07-21) | Banner experiments (sweep, gradient, slogans) deleted; model name moved into the footer |
| `feature/2026-07-21-tui-resume-command.md` (07-21) | `/resume` is a full-viewport picker (search, workspace scope, last-activity order, live state, last outcome, model, goal phase); preflights then re-executes the process with `--resume`; goal disarmed |
| `feature/2026-07-21-tui-skill-slash-command.md` (07-21) | `/skill:<name> [instructions]` loads the skill as a user block; `send()` when idle, `steer()` when running |
| `feature/2026-07-23-tui-status-prompt-tools.md` (07-23) | `/status` shows diagnostics, the rendered system prompt and ordered registered tool names |
| `feature/2026-07-24-tui-shell-prompt-editor.md`, `…configurable-tui-prompt-theme.md` (07-24) | Two-line prompt: context line (cwd, running time, git branch, model, tokens, cache hit, context pressure) then `dsh> `; narrow terminals drop low-priority segments; template-based prompt theme |
| `feature/2026-07-24-tui-question-dialog-multiline.md` (07-24) | Question dialog is an inline modal above the editor, clamped to the viewport |
| `feature/2026-07-30-versioned-tui-first-run-welcome.md` (07-30) | First-run welcome overlay acknowledged with `Enter`; writes a versioned marker |
| `simplification/2026-07-21-tui-remove-cancel-command.md` (07-21) | `/cancel` removed; cancel is keys only; remaining list `/help /clear /reasoning /tools /redraw /reload /resume /exit /skill:<name>` |
| `feature/2026-07-21-tui-auto-pane-title.md` (07-21) | Optional one-shot model call sets the terminal title to a 2–5 word label via OSC 0; later default on |
| `architecture/2026-07-28-consolidated-tui-presentation.md` (07-28) | A single `paletteSpec(scheme)` table of SGR codes; roles merged (muted into dim, added into success, removed into error) |

### 3B.10 Public issues (official harness)

The public tracker of `deepseek-ai/deepseek-harness` showed **0 issues** (open and closed) when
fetched on 2026-12-01 (`is:issue` listing, summarised page). Discussions were not checked.
**Unverified** beyond that.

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
| One permission dial | Ask → Accept Edits → Plan → Auto-Review → Full Access; Plan is the Plan mode, every other stop is Work with that posture (cycle order confirmed in source, see §3C.27) | `Shift+Tab`; `/mode`; `Alt-P` / `Alt-A`; `--permission-mode`; setting `permission_posture`; Hotbar actions | Documented `CW:docs/MODES.md` |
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
| Detail | See §3C.23 (`CW:docs/SUBAGENTS.md`, `CW:docs/FLEET.md` read) | | |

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
| Detail | See §3C.25 for the MCP, skills and plugin managers (docs read; the view source `CW:crates/tui/src/tui/views/extensions.rs` was not) | | |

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

### 3C.18 Notifications

See §3C.22 (read after the first pass).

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

### 3C.22 Notifications (gap fill)

Paths relative to the `CW:` pin; `CC` = `docs/CONFIGURATION.md`.

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Delivery methods | `auto` picks a terminal protocol or a macOS native fallback; unknown terminals fail closed to Off (no invented bell). OSC 9 (iTerm2, Ghostty, WezTerm, tmux through DCS passthrough), Kitty OSC 99, Ghostty OSC 777, `bel` as audio-only transport; macOS also has an `osascript` banner | `[notifications].method` = `auto|osc9|kitty|ghostty|bel|off`; `/config notifications …` | **Source** `CW:crates/tui/src/tui/notifications.rs:1-14`; `CC:3084,3414-3420` |
| Attention gate | Fires only when the terminal is unfocused: `unfocused` (default) needs 2 s of focus loss; `always` also bypasses the duration threshold; `never` suppresses everything | `notifications.condition` | **Source** `notifications.rs:87-122,560-590,765-785`; `CC:3085-3087,3422-3425` |
| Duration threshold | A turn must run at least N seconds before a completion notice (default 30) | `notifications.threshold_secs` | `CC:3088`; **Source** `notifications.rs:141-230` |
| Categories | Six booleans, all default on: `turn-complete`, `subagent-terminal`, `approval-needed`, `input-needed`, `elevation-needed`, `model-notify`; `quiet=true` mutes all without losing choices; the gate sits at the emission path so no protocol can leak a suppressed event | `[notifications.events]`, `notifications.quiet` | **Source** `notifications.rs:15-19`; `CC:3101,3398-3406` |
| Fire sites | Turn done, question waiting, sandbox elevation needed, approval needed; sub-agent terminal labels (completed / failed / interrupted / cancelled / budget exhausted) | automatic | **Source** `CW:crates/tui/src/tui/ui/event_loop.rs:4001-4008,5112,5186-5195,10274-10283`; `notifications.rs:813` |
| Payload and privacy | Typed, bounded, redaction-aware payload; preview is the last assistant text capped at 200 chars; an approval banner names the tool only (command text stays in the terminal); question text never leaves the terminal; optional elapsed / cost suffix | `notifications.include_summary` (default false) | **Source** `notifications.rs:782-845` |
| Sub-agent completion | `final-only` (default): one notice when no agent, workflow or durable task is still running (running shells never hold it); `always`; `off` | `notifications.subagent_completion` | `CC:3095-3099` |
| Sound | Opt-in: `whale` (bundled 1.55 s WAV), `bell`, `beep`, `file`, `off`; background playback worker (`afplay`, `aplay`, `PlaySoundW`); missing player is silent; per-category rate limit `min_interval_ms` default 2000 | `notifications.sound`, `sound_file` | `CC:3090-3106,3427-3436` |
| Window title and taskbar | OSC 0 title with whale activity animation (animates only when unfocused and motion on); OSC 9;4 taskbar progress; only written when stdout accepts control sequences | automatic | **Source** `notifications.rs:246-310,457-540` |

### 3C.23 Sub-agents, Fleet, Agent Board (gap fill)

Paths relative to the `CW:` pin; `SA` = `docs/SUBAGENTS.md`, `FL` = `docs/FLEET.md`.

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Roles | `general` (default), `explore` (read-only scout, `path:line` evidence), `planner`, `reviewer` (read-only), `implement`, `test` (verifier, clamped shell, no writes), `advisor`, `custom` (explicit allowlist); old names accepted as aliases; unknown value gives a typed error | model-facing `agent` tool, `type` | `SA:61-66,431-490` |
| Tool surface | A single `agent` tool with actions start / status / peek / wait / message / followup / handle_read; `workflow` for dependent phases | model tool call | `SA:8-12,954-1000` |
| Execution model | The child runs the same `Engine::run_turn`, session and approval inbox as the parent; a private grant narrows tools, shell, workspace, network and depth at the execution boundary; no second model loop | internal | `SA:18-27` |
| Limits | Concurrent default 64, hard max 128; admission queue 1024; default depth 3 (0 disables delegation); the model cannot choose caps; no default step or wall-clock limit (opt-in); token use tracked, never a kill budget | `[subagents]` | `SA:28-36,493-516,654-692`; **Source** `CW:crates/tui/src/config/subagent_limits.rs:21` |
| Stale heartbeat | Auto-cancels a child with no progress for 300 s (clamped 30–3600); the record stays inspectable | `[subagents].heartbeat_timeout_secs` | `SA:876-892` |
| Lifecycle | Pending, Running, then Completed / Failed / Cancelled / Interrupted (checkpoint, continuable) / BudgetExhausted; `wait` never cancels; healthy children keep running after the parent reply and wake it on completion; records in `.codewhale/state/subagents.v1.json` | `agent` actions | `SA:894-952` |
| Background by default | Parent keeps working; completion returns through the engine inbox; `detached: true` opts a subtree out of parent-turn cancel; headless `exec` defers its final receipt until no live children | `detached`, `wait` | `SA:40-45,905-922` |
| Context fork | Fresh by default; compat-only `fork_context` keeps the parent prefix byte-identical to preserve the DeepSeek prefix cache; read-only roles auto-fork | internal | `SA:146-197` |
| Worktree isolation | `worktree: true` makes a fresh git worktree and branch; write scope via `write_roots` / `exact_files`; overlapping claims fail before mutation; children never reset or stash the shared checkout; the parent pushes and merges | `agent` fields | `SA:199-300` |
| Approvals from children | Ask: a call the role cannot delegate becomes an approval prompt in the parent UI, worker shows `waiting for user`; Auto-Review: same floor and guardian, never a prompt, a child's call list is reviewed once on return; child approval card: `Esc` hides it (request stays pending), `g` opens the child transcript; operator `tool_call_before` hooks do **not** run for child calls | posture / modes | `SA:114-139`; **Source** `CW:crates/tui/src/tui/approval/view.rs:618-626`; `docs/AUTHORIZATION_ORDER.md` row 3 |
| In-transcript cards | `DelegateCard` (status glyph, role, live tree of the last 3 actions, bounded to-do) and `FanoutCard` (dot grid of worker slots); cards are the primary status surface | automatic | **Source** `CW:crates/tui/src/tui/widgets/agent_card.rs:1-15`; `SA:176-190` |
| Agent focus | Selecting a worker (rail, card, `/agents`) makes its full conversation take over the transcript area; the composer shows a chip naming the fork; `Esc` on an empty composer returns; follow-ups go live to a running child or continue a finished one from its checkpoint | select worker | **Source** `CW:crates/tui/src/tui/agent_focus.rs:1-16` |
| Agent Board | Modal dashboard grouping items into Needs you / Working / Completed / Failed / Idle across sessions, sub-agents, fleet runs and workflows; shows model, branch, workspace, tokens | `Ctrl-\`, `/dashboard` | **Source** `CW:crates/tui/src/tui/agent_board.rs:39-120`; `docs/KEYBINDINGS.md:25` |
| Fleet (durable) | Local-first roster and ledger for multi-worker runs that survive restart; identity is member id / name / role / model only; trust, approval and sandbox are separate runtime policy; ledger `.codewhale/fleet.jsonl`; deterministic member selection (ambiguity is an error) | `codewhale fleet …`, `/fleet`, `workflow run --fleet` | `FL:1-70,94-133,343-360` |
| Fleet vs session workers | `/fleet workers` shows this session's sub-agents; `/fleet list/status/interrupt/resume` act on the ledger; `fleet resume <run-id>` replays the ledger, reconciles stale leases, idempotent | as listed | `FL:173-198` |
| Fleet alerts and API | Alerts off by default (stale, restart_exhausted, needs_human, budget_exceeded, verifier_failed, run_completed to Slack / webhook / PagerDuty); runtime API `GET /v1/fleet/runs…`, `POST …/interrupt|restart|stop` | alert config | `FL:677-768` |

### 3C.24 Auto-Review, sandbox, authorisation order (gap fill)

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Auto-Review layer 1 (deterministic floor) | Configured block rules plus a built-in floor, never model-reviewed. Allows provably safe calls (routine workspace test / build commands); blocks `publish` commands, destructive work and pushes in unattended runs, hidden Unicode in shell input; holds for the reviewer: interactive pushes, force-push, tag, deploy, discard, infra-destroy, writes to `AGENTS.md` / `CLAUDE.md`, protected paths (`.git`, `.codewhale/`, `.vscode/`, `.claude/`, `.mcp.json`, CI workflows, shell rc, LaunchAgents, systemd user; symlinks included), outbound web, anything unproven | `Shift+Tab`, `/auto`, `--permission-mode auto-review` | `CW:docs/AUTO_REVIEW.md:14-100` |
| Auto-Review layer 2 (model reviewer) | One-shot model with no tools returns risk, allow / deny and reason; model is `auto_review.reviewer_model` or a capable model on the same provider route; 90 s budget with one retry; a failure is a review failure, not a denial (owner present: normal approval card; otherwise deny, fail closed); high / critical risk needs a person-approved one-use retry; input is untrusted-marked and capped at 64 KiB and never contains file bodies, skill text, tool outputs or assistant prose | automatic | `AUTO_REVIEW.md:101-136` |
| Blocks, retry, pause | Every block names rule and reason; the owner can approve one exact call bound to `(tool_name, call_digest)`, single use, via `r` on an empty composer, `/permissions blocked` or the runtime API; attended runs fall back to Ask after 3 consecutive blocks, 20 total or 3 consecutive reviewer outages; unattended runs continue past blocks and end interrupted at 20 blocks or 10 outages | as listed | `AUTO_REVIEW.md:127-157` |
| Attended vs unattended | The engine, not the host, mints the run origin (interactive / headless / background) and `owner_present`; unattended runs never open an approval card; ACP uses deterministic rules only | automatic | `AUTO_REVIEW.md:159-193` |
| Authorisation order | Nine layers: (1) config and posture (project overlay can only tighten); (2) mode and tool admission; (3) preparation and `tool_call_before` hooks (root agent only; deny > ask > allow; a strict hook with no verdict fails closed); (4) registered-tool baseline approval; (5) typed `permissions.toml` rules; (6) Auto-Review floor and guardian; (7) repository law (protected paths); (8) human approval; (9) tool authority and OS sandbox. After layer 5 later layers only tighten | n/a | `docs/AUTHORIZATION_ORDER.md:15-37` |
| Typed rule precedence | Hard-denied command prefixes win; then source layer (User > Agent > BuiltinDefault), then deny > ask > allow, then matcher specificity; chained shell commands: any denied segment blocks all; with any deny rule present, commands whose command word cannot be read statically are refused | `permissions.toml`, `/permissions` | `AUTHORIZATION_ORDER.md:75-110` |
| Project overlay limits | A project `.codewhale/config.toml` may only move approval and sandbox toward safer values and may not add credentials, hooks or permissions. Known gap: path rules, workspace boundary, read deny-list and repository law do not cover shell or MCP tools (open issue #7575) | n/a | `AUTHORIZATION_ORDER.md:36-62,150-165` |
| Sandbox platforms | macOS Seatbelt (runtime-probed); Linux bubblewrap (default when a wrapped probe run succeeds); Windows: none advertised; an external OpenSandbox HTTP backend (an unsupported backend refuses shell, never silently local); probe failure is reported as `none` | config keys | `docs/SANDBOX.md:14-100,243-290` |
| Sandbox profiles | `workspace` (no network, blocks `~/.ssh`, `~/.aws`, `.env*`), `read-only`, `strict` (no `/tmp`), `off`; project overlay `.codewhale/sandbox.toml` can only tighten | `sandbox_mode` | `SANDBOX.md:292-340` |
| Process hardening | On Linux the process sets `PR_SET_DUMPABLE=0`, `NO_NEW_PRIVS`, `RLIMIT_CORE=0` on itself (not a command sandbox) | automatic | `SANDBOX.md:257-273` |
| Stated limit | Local stdio MCP servers run as ordinary children (scrubbed env, no OS wrapper); approval is not a sandbox grant | n/a | `SANDBOX.md:398-416` |

### 3C.25 Receipts, hooks, MCP / skills / plugin managers, pet view, voice (gap fill)

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Receipts | Ordered list of files changed (+/- lines), commands, web and MCP calls, agents, approvals with who decided, failures; counts what ran without asking and the posture that allowed it; a "Not recorded" section; one builder shared by TUI, CLI and runtime API | `/receipts [json] [<turn>]`; `codewhale receipts [ID|--last]`; `GET /v1/threads/{id}/receipt` | `CW:docs/RECEIPTS.md:1-75` |
| Hooks (16 events) | `session_start`, `session_end`, `turn_end`, `message_submit`*, `tool_call_before`*, `tool_call_after`, `mode_change`, `on_error`, `subagent_spawn`, `subagent_complete`, `shell_env`*, `session_idle`, `session_error`, `waiting_for_user`, `session_busy`, `pre_compact`; only the three starred can steer (replace / block text, allow / deny / ask and rewrite input, add env); timeout kills the process group; fire in the TUI, in `exec` only with `--hooks`, never in app-server / ACP | `[[hooks]]`, `hooks.toml`, `/hooks` | `CW:docs/HOOKS.md:21-40,106-165,240-286` |
| MCP in-TUI manager | `/mcp` lists servers with enabled state, transport, timeouts, errors, discovered tools / resources / prompts; actions `init`, `import`, `recommendations`, `add recommended`, `add stdio`, `add http`, `login`, `logout`, `enable`, `disable`, `remove`, `validate`, `reload`; recommendations never install on view; an added server starts only after a restart | `/mcp …` | `CW:docs/MCP.md:188-215` |
| Skills manager | Modal with zero network on open; keys `i` import, `u` update, `r` remove, `t` trust (digest-bound), `s` project / global, `c` owned-only / compatible scan; the view only emits mutation requests, the host runs them and shows a receipt | `/skills manage` | `CW:docs/SKILLS.md:77,104-120` |
| Plugins | Everything added is a plugin of a kind (Skill, Connector = MCP, Hook, Command); bundles combine them; formats `plugin.json`, `.claude-plugin/plugin.json`, `kimi.plugin.json`, legacy `plugin.toml`; install from a directory, `github:owner/repo` or a marketplace; remote fetches land disabled and untrusted | `/plugin …` | `CW:docs/PLUGINS.md:8-40,81-126,149-172` |
| Whale view (pet mode) | A dot-whale fills the main view showing idle / working / waiting / done / failed with the composer at the bottom; name and colour are shared across terminals and the desktop app so several terminals show which needs you | `/whale [on|off|full|still|name|color]`; settings `pet_mode`, `whale_name`, `whale_color` | `CW:docs/PET_MODE.md:1-50` |
| Voice input | Dictation into the composer through a CLI recorder; backend order: override, local Whisper, Groq, configured provider, DeepSeek; stops after 1 s silence or 10 s; auto-send and voice-control toggles | `/voice`, `/voicesend`, `/voicecontrol` | `CW:docs/VOICE_INPUT.md:6-60` |

### 3C.26 Rendering and history cells (gap fill)

Paths relative to the `CW:` pin.

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Markdown renderer | Parse / render split: a width-independent block AST, then wrap and style, so a resize is a reflow not a re-parse; an incremental renderer keeps stable-prefix blocks while streaming; headings, rules, lists, blockquotes, fenced code, tables (narrow fallback is stacked), OSC 8 links | automatic | **Source** `crates/tui-kit/src/markdown_render.rs:1-20,62-130,2245-2556` |
| Syntax highlighting | syntect with theme chosen by palette mode and colour depth adapted; lazily loaded | automatic | **Source** `markdown_render.rs:32-34,134-150,1183-1360` |
| LaTeX | `$…$` and `$$…$$` as Unicode approximations | automatic | **Source** `crates/tui/src/tui/history/latex_render.rs:1-3` |
| Diff rendering | Windowed (512 retained rows, 32 KiB row cap), 4-wide line-number gutter, intra-line word emphasis when word similarity is at least 0.5, per-file summaries and `+a -d` totals; unified-diff detection in tool output | automatic | **Source** `crates/tui-kit/src/diff_render.rs:1-30,108-205,602-660`; `history/tool_output.rs:114-128` |
| Tool output cell | `result:` / `output:` labelled first row; display cap 512 rows and 4 KiB per row; tool ANSI colours honoured in the painted preview only (copy keeps stored text) | automatic | **Source** `history/tool_output.rs:19-67,109-137,723-780` |
| Tool run | Consecutive tool cells collapse into a run summarised by buckets (files, searches, commands, edits, delegates, metadata) | `tool_collapse` / calm mode | **Source** `history/tool_run.rs:1-30` |
| File mutation cell | Success-only structured receipts with exact before / after taken from tool execution; failed or cancelled calls never carry a diff; raw diff only via the explicit detail route | automatic; `Alt-V` | **Source** `history/file_mutation.rs:1-35` |
| Checklist cell | Full list for `todo_write`; one-line change card for `todo_update` with `M/N pct%` | automatic | **Source** `history/checklist.rs:43-46,96-135,236` |
| Approval receipt cell | One line after an approval: Allowed once / Allowed in this conversation / Always allowed in this repo / Denied, with glyph (ASCII fallback) and subject | automatic | **Source** `history/approval_receipt.rs:1-60` |
| Tool card vocabulary | One verb glyph per tool family (Read, Patch, Run, Find, Delegate, Fanout, Rlm, Verify, Think, Generic); left rail anchors the card to the timeline | automatic | **Source** `crates/tui/src/tui/widgets/tool_card.rs:1-71` |
| Turn fold | A finished turn's tool cells fold into "Worked for <duration> · N steps · M failed" plus a changes line "N files +A -D" and an aggregated diff; superseded to-do snapshots elided; sub-agents needing attention are not hidden by the fold | automatic; calm / compact modes | **Source** `history/turn_fold.rs:8-30,149-253,269-340` |
| Other cells | `show_data` chart / table, archived-context blocks, automation receipts, compact agent rows | automatic | **Source** `history/*.rs` headers |

### 3C.27 Verified claims and corrections (spot checks against source)

| Claim | Verdict | Evidence |
|---|---|---|
| Approval accidental-`Enter` guard | **Confirmed with nuance.** `ENTER_ARMING_DELAY` = 750 ms (card must have been the top prompt that long; re-armed each time) and `ENTER_QUIET_GAP` = 200 ms after the previous `Enter` or any character key; only an `Enter` on an option that grants is guarded (deny passes at once); a refused `Enter` shows a status toast; the letter shortcuts `y` / `a` / `1` are **not** guarded | **Source** `crates/tui/src/tui/approval/view.rs:1-15,37-38,363-376,532-541` |
| Approval keys | `y` / `1` approve once; `a` approve for the conversation; `2` / `3` only while the scope menu is open (`m`); `p` allow exact repo rule; `n` deny; `d` / `Tab` details; `s` save an ask rule (details shown only); `j` / `k` / arrows; `Esc` aborts (or hides a child-owned card); `g` child transcript; mouse click and scroll select rows | **Source** `view.rs:546-640,522-530,644-690` |
| Steer vs queue | **Confirmed with an extra gesture.** Idle: `Enter` sends. Busy: `Enter` queues. `Ctrl+Enter` / `Cmd+Enter` steers (needs a terminal that reports it distinctly; deliberately not advertised). A second empty `Enter` within 500 ms of queueing also steers and drains all queued messages oldest first. An empty `Enter` outside the window sends the oldest queued message now | **Source** `crates/tui/src/tui/app.rs:7600-7700`; `crates/tui/src/tui/ui/event_loop.rs:7242-7284,7840-7846` |
| `show_thinking` default | `true` | **Source** `crates/runtime/src/settings.rs:318,659` |
| `thinking_preview_lines` default | `2` (0 = header only); `thinking_default_expanded` false; `thinking_highlight` true | **Source** `settings.rs:324-330,660-662` |
| `calm_mode` default | `true` | **Source** `settings.rs:254-255,634` |
| `Shift+Tab` chord and order | `BackTab` or `Tab`+Shift only. **Correction to §3C.9:** in Work mode the dial runs Ask, Accept Edits, **Plan** (posture stays Accept Edits), Auto-Review, Full Access, then Ask; from Plan the next step goes to Work with Auto-Review (Full Access if Auto-Review is disabled); with `auto_review_disabled` the cycle is Ask, Accept Edits, Full Access. The dial therefore changes the Plan / Work mode as well as the posture | **Source** `crates/tui/src/tui/shell_key_routing.rs:683-691`; `crates/execpolicy/src/approval_mode.rs:37-43,87-98,145-205`; `crates/tui/src/tui/app.rs:3995-4070` |
| Default posture `accept-edits` | Documented only; not confirmed in code | `CW:docs/CONFIGURATION.md:2331` |

### 3C.28 DeepSeek pricing and cache (gap fill, replaces "price values not read")

| Feature | What it does | Evidence |
|---|---|---|
| Rate structure | Per-million-token rows with three rates (cache-hit input, cache-miss input, output) plus a cache-write policy; DeepSeek's policy is "documented as input rate" (cache write is free); rows with no published write rate fail closed if a turn wrote cache; each row has USD and optional CNY | **Source** `CW:crates/models/src/hand_pricing.rs:30-62` |
| Table (public rates) | V4 Pro: USD off-peak hit 0.022 / miss 0.66 / output 1.98, peak doubled; CNY off-peak 0.15 / 4.5 / 13.5, peak doubled. V4.1 Flash (`deepseek-flash`, `deepseek-v4-flash` from 2026-09-10): USD off-peak 0.003 / 0.15 / 0.60, peak doubled; CNY off-peak 0.02 / 1.0 / 4.0, peak 0.04 / 2.0 / 8.0 (from the vendor's Chinese notice, not converted). Older V4 Flash before 2026-09-10 has its own row | **Source** `hand_pricing.rs:279-306,308-350,352-355,358-380` |
| Discount windows | Peak / off-peak: off-peak is half price; peak 01:00–04:00 and 06:00–10:00 UTC (Beijing 09–12, 14–18); from 2026-08-23 all Saturday and Sunday (Beijing time) bills off-peak; each turn priced at its own recorded timestamp | **Source** `hand_pricing.rs:225-277`; `crates/engine/src/pricing.rs:754` |
| Currency | A cost carries both USD and CNY; display currency from `cost_currency` (`usd` default, `cny`) used by footer, context panel, `/cost`, `/tokens` and notifications; no FX conversion (a currency the row does not publish becomes unpriced) | **Source** `crates/engine/src/pricing.rs:1-6,36-96`; `CC:2329-2331` |
| Cost format | `0` shows `$0.00`; below 0.0001 shows `<$0.0001`; below 0.01 four decimals; else two | **Source** `engine/src/pricing.rs:2253-2273` |
| Unknown price | Never priced as zero: about 24 typed unpriced reasons (no pricing row, retired alias, unverified live pricing, routing-dependent price, inconsistent usage, missing usage breakdown, request outcome unknown, …); priced and unpriced tracked separately per currency; an inconsistent hit / miss partition fails closed; live-fetched prices expire | **Source** `engine/src/pricing.rs:925-1110,1189-1210,2160-2172` |
| Cache counters | Usage carries optional hit, miss and write tokens (absence is not zero), reasoning tokens and `reasoning_replay_tokens` (estimate of input spent resending prior `reasoning_content`); savings are computed from hit tokens; the warmup message distinguishes four present / absent combinations ("telemetry unavailable" rather than 0%) | **Source** `crates/models/src/lib.rs:219-246`; `engine/src/pricing.rs:2094-2130`; `crates/tui/src/tui/format_helpers.rs:8-30` |
| Context window | DeepSeek V4 Pro / Flash and the legacy aliases: 1,000,000 context, 384,000 max output, thinking and cache telemetry supported; unknown DeepSeek names stay unknown | `CW:docs/PROVIDERS.md:1442-1444` |
| `reasoning_content` replay | Replay is a pure function of the stored message (never of later history) so the byte-hash prefix cache is not busted; tool-call assistant messages with empty thinking get a placeholder; a final sanitiser forces the field on any assistant message with tool calls (restored sessions, sub-agents); a 400 that mentions it triggers a retry; gated by model and effort (off for effort `off`); streaming dialect per provider (`separate_field`, `inline_tags`, `none`) | **Source** `crates/engine/src/client/chat.rs:674-695,982-1000,1475-1495,1612-1616,3110-3141` |

---

## 4. Distinctive features worth considering for Craft

Selected from all three subjects (Codewhale = primary, dsh-TUI and the official harness = second
subject). Ordered by value for Craft's daemon-plus-clients model. "Why" states the reason for
inclusion, not a commitment.

| # | Feature | Seen in | Why it matters for Craft |
|---|---|---|---|
| 1 | Three explicit delivery paths while a turn runs: steer into the turn, queue for after, interrupt and send; a **held queue** after `Esc` that is never auto-resent and is editable | dsh-TUI (`Enter` / `Tab` / `Ctrl+Enter`, held queue); Codewhale (`Ctrl-Enter` steer, `Enter` queue, `/queue`, 500 ms double-tap); harness Web (double-`Esc` stop keeps the queue) | Removes the "what happens to my text" ambiguity; maps onto a daemon that already persists turns |
| 2 | One permission dial that includes Plan, live mid-turn, applied at the next step, with one transcript line per change | Codewhale (cycle order confirmed in source); dsh-TUI (default → plan → full-access) | One mental model for plan mode plus approval posture; Craft lacks plan mode, so the semantics are worth copying precisely |
| 3 | Approval hardening: accidental-`Enter` guard (750 ms arming plus 200 ms quiet gap, grants only, with a visible toast), scope menu (once / conversation / repo), edit-before-approve, `Esc` fails closed, notifications never carry command text | Codewhale (source-verified); dsh-TUI (fail-closed keys, privacy of toast text) | Cheap, mostly client-only safety for a real failure mode; scopes match Craft's approvals |
| 4 | Child-agent approvals raised in the parent UI with the agent id; worker shows "waiting for user"; `Esc` hides the card without cancelling, `g` opens the child transcript | Codewhale | Craft has a session tree; this is the missing presentation rule |
| 5 | Reasoning shown live in a **fixed-height** ticker (3 rows), then folded to a one-line "Thought for N s" with a configurable preview and a detail pager; one setting hides it and "canonical replay receipts remain unchanged" | Codewhale (default on, 2-line preview); dsh-TUI (`thinkingFold` preview / full) | A well-specified fold model; Craft would apply it to **safe reasoning summaries only**, never raw reasoning |
| 6 | Truthful cost and cache meters: unknown price is "unknown", never zero (about 24 typed reasons); peak / off-peak aware DeepSeek rates; per-turn pricing at its own timestamp; cache-hit shown as a stated formula; absent telemetry is "unavailable" not 0% | Codewhale; dsh-TUI (peak / idle in CNY) | Sets a truthfulness bar for meters. Note the user complaint that a per-request cache rate disagrees with session totals (dsh-TUI #2077) |
| 7 | Prefix-cache stability as a product feature: frozen system prompt and tool catalogue, every header change logged with a reason, `/cache stats`, drift counter, compaction requests that reuse the cached prefix | Codewhale; harness (summariser replays the warm prefix, context appended after retained history) | Directly lowers cost on prefix-cache providers; needs daemon-side instrumentation |
| 8 | Compaction design: trigger `min(0.8·W, W − O − 65536)`, keeps the newest 16% verbatim, fixed eight-section summary, model-free tool-result pruner (head 4096 / tail 1024), overflow-retry, compact-before-switching-to-a-smaller-model | Official harness | Concrete parameters for Craft's missing manual and automatic compaction |
| 9 | Separate recovery primitives with stated limits: conversation backtrack, proven undo (refuses on incomplete records), workspace restore from side-git snapshots, fork, tree; harness adds "interrupted tool call is an unknown outcome and is never auto-retried" | Codewhale; dsh-TUI (`/rewind` forks and replays); harness | Clear vocabulary for the undo / rollback capability Craft lacks, and the unknown-outcome rule fits durable execution |
| 10 | Session manager as one screen: park rather than stop (turn keeps running, draft kept), lock against double-driving ("held by pid"), pins, source tabs, per-row state (working / needs input / idle / failed) | dsh-TUI | Fits a multi-session daemon and multi-client attach better than a resume list |
| 11 | Receipts: per-session and per-turn list of what was done, who approved, what ran without asking, and an explicit "Not recorded" section; one builder shared by TUI, CLI and API | Codewhale | Durable events make this cheap; high trust value |
| 12 | Notifications designed as a policy: attention gate (only when unfocused for 2 s), duration threshold, six categories, `final-only` sub-agent completion, bounded payload with no command text, tmux and terminal quirks documented | Codewhale; dsh-TUI | Client-only, driven by existing events; the privacy rules are the part worth copying |
| 13 | Layered authorisation order that only tightens after the typed-rule layer; Auto-Review as deterministic floor plus a fail-closed model reviewer, with blocked-call one-use retry bound to a call digest and the engine (not the host) minting "attended / unattended" | Codewhale | Informs Craft's policy design and the missing policy listing; shows how to avoid approval fatigue without a bypass flag |
| 14 | Work dock and Agent Board: persistent to-dos, goal, agents and jobs with five states (Needs you / Working / Completed / Failed / Idle) and details on `Enter` | Codewhale; dsh-TUI side panels | Keeps long-task state visible without scrolling the transcript |
| 15 | Defensive rendering and motion rules: control-character sanitisation of all model and tool text; a motion contract (provider deltas never drive animation, one draw loop, `Full` / `Reduced` / `Still`); `NO_COLOR`, ASCII tier, contrast floor | Removed official TUI (`displayText()`); Codewhale | Security baseline and a written rule set for Craft's animation work |
| 16 | Client independence in practice: one TUI over several back-ends (DSH, Claude, Codex kernels), and a remote-control lease that hands a running session to a web client while the terminal becomes a read-only surface | dsh-TUI (`/kernel`); Codewhale (`/rc`) | External evidence that decoupling client and runtime is valued; the lease is the input-ownership rule Craft needs for multi-attach |

Anti-patterns worth avoiding (from the same sources): an advertised "plan mode" that is not
enforced (harness: every tool stays callable); default-on upload of the full session log to the
model endpoint (harness `dsh_session_log`); approval grants with no always-allow store (forces
fatigue) versus broad allows that suspend under Auto-Review; footer metrics that disagree with
other clients.

---

## 5. Weaknesses and complaints

Labels: **Issue** = user report on the project's public tracker, read through a summarised page on
2026-12-01 (titles paraphrased, counts not exhaustive); **Self-documented** = the project states it
itself.

| Subject | Weakness | Evidence |
|---|---|---|
| Official harness | No terminal UI package; a terminal front end would need "a named product or deployment" to return | Self-documented `DSH:.agents/notes/archived/simplification/2026-08-04-remove-tui-package.md` |
| Official harness | Developer preview with compatibility-breaking changes; the documented out-of-tree TUI profile `turtle-ui` is not reachable (404) | Self-documented `DSH:apps/cli/reference/README.md:102` |
| Official harness | Plan mode is advisory only; approvals are one-shot with no always-allow; sandbox covers file effects only (no network, syscall or credential restriction); "not security-audited" | Self-documented `DSH:packages/plan/plan-mode/README.md`, `DSH:packages/sandbox/sandbox/README.md`, `DSH:SAFETY.md` |
| Official harness | `dsh_session_log` (whole session log, including tool arguments and results) and plugin-package list are sent to the model endpoint by default | Self-documented `DSH:docs/deepseek-llm-api-wire-extensions.md` |
| Official harness | No rewind, undo or file rollback found; no price or cost display found | **Unverified** (README search only) |
| Official harness | Public tracker shows 0 issues | Issue tracker page |
| dsh-TUI | Inline-mode repaint bugs: shrink reprints earlier screen content (#1934), stale border corner at 80x24 (#1903), bottom-aligned shrink leaves a blank band (#1923, closed), footer gap lines jitter in narrow terminals (#1926, closed) | **Issue** |
| dsh-TUI | tmux: Sixel ignored under `$TMUX` (#2105); `Ctrl+B` clashes with tmux (documented workaround) | **Issue**; Self-documented `UG:347-348` |
| dsh-TUI | Clipboard: "copy absolute path" drops the OSC 52 sequence and fails silently without local tools (#2080); macOS image paste blanks the composer for about 3.4 s (#1882) | **Issue** |
| dsh-TUI | Windows: `Ctrl+G` external editor gets no keyboard input (#2074) | **Issue** |
| dsh-TUI | Performance: slow startup with many sessions (#2101); memory retained by sub-agent activity (#2097); trackpad scroll jitter (#1786) | **Issue** |
| dsh-TUI | Cost / cache: footer cache rate is per request, not session cumulative, so it does not match Desktop (#2077) | **Issue**; Source `DT:src/screens/StatusLine.tsx:429-440` |
| dsh-TUI | A `/model` pick permanently overrides the harness default with no way back to "follow default" (#2104, closed); cannot create a new conversation after install (#2079) | **Issue** |
| dsh-TUI | `/hooks` and `/connect` are compatibility placeholders; `/compact` unavailable under the `minimal` preset; no always-allow on the DSH kernel; no explicit `reasoning_content` handling in the TUI (delegated to the harness) | Self-documented / Source |
| dsh-TUI | Cost figures are estimates from a dated price snapshot ("2026-09") | Source `DT:src/deepseekPricing.ts` |
| Codewhale | Cache-hit accounting is the most frequent complaint: low input cache hit rate (#1177, #1120, #7564), sharp token consumption rise (#743), usage diagnostics request (#6011) | **Issue** |
| Codewhale | Reliability: "Turn stalled" with no completion signal (#2487), stuck mid-task (#774), context-pressure warning is transient and the agent does not react (#5620) | **Issue** |
| Codewhale | Scrolling: laggy after a long run (#6652), session box cannot scroll on Windows 10 (#1255) | **Issue** |
| Codewhale | Sessions: picker refuses saved sessions from another runtime store (#6207); onboarding key rejection message (#7485) | **Issue** |
| Codewhale | Agent behaviour: over-involved edits and drift (#3275), not following the constitution (#4032, 41 comments) | **Issue** |
| Codewhale | Security gaps stated openly: path rules, workspace boundary, read deny-list and repository law do not cover shell or MCP tools (#7575); blocking hooks skip sub-agents (#7576) | **Issue**; Self-documented `CW:docs/AUTHORIZATION_ORDER.md` |
| Codewhale | Global key chords not user-configurable (#436, #437 deferred); `F1` eaten by tmux; several chords need the kitty keyboard protocol; no OS sandbox on Windows | Self-documented `CW:docs/KEYBINDINGS.md`, `CW:README.md` |
| Codewhale | Flicker on Tilix / Terminator and some terminals with synchronized-output problems (auto low-motion); streaming catch-up "staged, not wired"; terminal dock limited to latest 64 KiB, no cursor-addressed programs | Self-documented `CW:docs/ACCESSIBILITY.md`, `CW:docs/CONFIGURATION.md`, `CW:docs/MOTION_CONTRACT.md`, `CW:docs/GUIDE.md` |
| Codewhale | Very large surface (107 slash commands, 477k lines in the TUI crate, an epic to decompose the TUI crate #5316, a "make Codewhale simpler" issue #7486); docs follow `main`; rename from DeepSeek-TUI to Codewhale; "not affiliated with DeepSeek" | Source counts; Issue; Self-documented `CW:README.md`, `CW:docs/REBRAND.md` |
| Codewhale | Keyword searches for flicker, tmux, SSH, IME, copy and rename issues did not return filtered results, so those themes are **not confirmed** either way | **Unverified** |

---

## 6. Mapping hints for Craft

"Client-only" = a TUI feature over existing protocol data. "Daemon / protocol" = needs a new
capability. Craft shows only safe reasoning summaries by design, and currently lacks plan mode,
manual compaction, durable model switching, workspace file listing, policy listing and
undo / rollback.

| Feature | What Craft would need |
|---|---|
| Steer / queue / interrupt delivery paths | Protocol: a "steer current turn" request and a server-side follow-up queue, or a client-held queue. Client: key routing, queued-message strip. Harness semantics to copy: `steer()` wakes the loop at the next step, `followup()` queues the next turn |
| Held queue with exactly-once resend | Client-only if client-held; daemon capability if queued messages must survive a client disconnect |
| Permission dial including Plan | **Daemon / protocol** (no plan mode): a read-only plan posture, mid-turn posture change applied at the next step, audit event per change, restore of the pre-plan posture on exit. Client: dial, footer chip, transcript line. Do not copy the harness's non-enforced plan mode |
| Approval scope menu, edit-before-approve | Scopes exist; "edit the approved input" needs an approval response carrying amended arguments. Client: bar, scope menu |
| Accidental-`Enter` guard, fail-closed `Esc` | Client-only |
| Child approvals in the parent view | Mostly client: approval events addressable by child session, child state "waiting for user", hide-without-cancel |
| Reasoning fold, preview lines, detail pager | Client-only presentation of **safe reasoning summaries**; fixed-height live ticker is a rendering rule; raw reasoning stays out by design |
| Manual compaction with focus text and progress | **Daemon / protocol** (no manual compaction): operation plus progress and result events. Parameters from the harness (trigger formula, retained tail, pruner, structured summary) are a starting point |
| Context meter, cost, cache hit, TTFT, output rate | Daemon must expose usage, cache counters (absent vs zero), timing and a price-source identifier per request; client composes the status line; price tables and peak / off-peak logic belong in a replaceable daemon-side component |
| Cache-stability report (`/cache stats`) | Daemon: prefix hashing and change-reason logging |
| Model and effort switching mid-session | **Daemon / protocol** (no durable model switching): capability negotiation for per-model effort ladders, switch notice to the model, compact-before-downsizing rule |
| Status line composer and row presets | Client-only |
| Receipts | Client-only projection over durable events, provided approvals record who decided and what ran without asking |
| Backtrack (conversation only), fork-and-replay rewind | Fork exists; add fork-at-item and "restore message to composer". Rewind must state that files are untouched |
| Undo / restore of file changes | **Daemon / protocol** (no undo / rollback): per-turn workspace snapshots, a restore operation with refusal rules ("proven" changes only) |
| Session manager (park, lock, pins, states) | Client plus a session-state projection; lock maps to Craft's attach / input-ownership model |
| Work dock (to-dos, agents, jobs, files) | To-dos need a protocol representation; agents and processes exist; touched files need workspace file listing, which Craft lacks |
| `@` file mentions with fuzzy search | **Daemon / protocol** (no workspace file listing); ranking can be client-side; harness rule: keep the literal `@path` in the message and do not inject file content |
| `@git` / `@diff` curated mentions | Daemon-side resolution with byte budgets |
| Shell mode `!` | Protocol: a user-initiated process request through the same approval and sandbox path |
| Background jobs panel | Client: processes exist; need list, tail, stdin, cancel operations exposed |
| Notifications | Client-only (OSC 9 / 99 / 777, bell) driven by existing events; copy the attention gate, categories and no-command-text rule |
| Auto-Review style reviewer, typed rules, authorisation order | **Daemon / protocol**: needs policy listing and rule evaluation exposed; monotonic-tightening order is a design rule for Craft's permission evaluator |
| Sandbox escalation retry (denied call, model retries with justification) | Daemon-side; client shows the approval |
| Motion contract, reduced motion, ASCII tier, `NO_COLOR` | Client-only |
| Control-character sanitisation | Client-only, mandatory |
| Remote control / lease | Craft's multi-attach covers this; needs an input-ownership lease |
| Export (Markdown / HTML / JSON, redacted) | Client-side over replayed events; shared redaction rules; keep a separate unredacted archive operation |
| Session log upload to the model endpoint | Do not copy: keep any such telemetry opt-in |

---

## 7. Open questions and unverified items

1. **Which subject does the owner mean?** Codewhale (selected by the rule), `dsh` with dsh-TUI
   (selected by the phrase), or something else? See §1.3. All three are inventoried.
2. dsh-TUI's claim of being the harness lead's top-recommended plugin is self-claimed; no official
   DeepSeek source corroborates it. The official WeChat account and the harness docs site were not
   checked.
3. What `turtle-ui` is, and whether it relates to dsh-TUI (repository is a 404).
4. Official harness: whether rewind, undo or file checkpoints exist in code (only READMEs searched);
   whether a price or cost display exists in code; the key and approval value of the Web `Read Only`
   preset; per-profile default plugins; most `docs/subsystems/*.md` bodies; about 20 archived TUI
   notes.
5. dsh-TUI: the full shortcut-remap list, `docs/architecture.en.md`, `src/deepseekPricing.ts` lines
   200–357, the "35 activity frames" figure, behaviour on Windows beyond what the docs state.
6. Codewhale: rows labelled Documented in §3C.1–§3C.21 were not individually confirmed in code
   (§3C.27 lists the ones that were); in-TUI manager view sources; the keybinding doc's claim of a
   guarding test was not checked; default posture `accept-edits` is documented only.
7. Issue trackers were read through summarised pages; keyword filters did not apply, so complaint
   themes such as IME, SSH and copy are not confirmed for Codewhale or the harness.
8. Star, fork and commit counts and last-activity dates come from summarised GitHub pages on
   2026-12-01; several candidates show no activity date.
9. No behaviour was observed on a screen: layout, colours, timing, flicker and key delivery are
   unverified for every subject (no software was run).
10. The delegated readers' reports were integrated by the lead; line citations were taken from
    their reports and spot-checked only where marked Source in §3C.27.
