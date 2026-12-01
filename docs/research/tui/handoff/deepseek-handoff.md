# Handoff — "DeepSeek harness" TUI desk study

- Date: 2026-12-01
- State: study stopped mid-way on request; this file lets a fresh agent continue.
- Deliverable in progress: `docs/research/tui/deepseek-harness-tui-features.md` (same branch).
- Constraints that still apply: read-only desk study. Do not install, build or execute any
  third-party software; do not launch any TUI; do not look for or use credentials; do not contact
  a model API. Reading public source in shallow clones is allowed.

## 1. Confirmation

Nothing was installed, built or executed. Only `git clone --depth 1`, one `git fetch --depth 1` of
a tag, `git ls-remote`, `git ls-tree`, `git log`, and file reads (grep / sed / wc / ls) were run
against third-party repositories. No `cargo`, `npm`, `pnpm`, `pip`, `make` or script from them was
run. No credentials were read. No model API was contacted.

## 2. Identification result so far

Three plausible subjects were found. The owner must confirm which one is meant.

| Subject | URL | What it is | TUI? |
|---|---|---|---|
| DeepSeek Harness (`dsh`) | <https://github.com/deepseek-ai/deepseek-harness> | Official DeepSeek agent runtime, TypeScript on Cordis plugins, MIT, developer preview since about 2026-08-20, about 289.6k stars. Ships Web UI, desktop, ACP, headless, SDK | **No terminal UI.** First-party `@deepseek-ai/dsh-tui` (built on `pi-tui`) was deleted by a decision dated 2026-08-04 and is absent from every public tag |
| dsh-TUI | <https://github.com/ccch1mneyyy/dsh-TUI> (npm `@deepseek-harness-tui/dsh-tui`) | Community terminal UI plugin for the official harness, TypeScript / React on a ported Ink core, MIT, about 8.5k stars, v0.20.2, public beta. README says it is the first-recommended community plugin of the harness lead and was featured by the harness's official WeChat account (self-reported) | Yes — inline and fullscreen |
| Codewhale (formerly DeepSeek-TUI) | <https://github.com/codewhale-hq/CodeWhale> | Independent Rust terminal coding agent (ratatui), MIT, about 41.2k stars, v0.10.5; renamed from `deepseek-tui` at v0.8.41; "not affiliated with DeepSeek"; DeepSeek is still the default provider | Yes — the largest of the three |

Other references:

- Official docs name an out-of-tree TUI profile `github:deepseek-harness/turtle-ui`
  (`apps/cli/reference/README.md:102` in the harness repo). The repository returns 404 and the
  `deepseek-harness` GitHub organisation shows no public repositories.
- `deepseek-ai/awesome-deepseek-agent` lists 23 third-party integrations (including DeepSeek-TUI,
  Deep Code, Reasonix) and no official DeepSeek terminal CLI.
- Not yet examined (search hits only): Deep Code (`@vegamo`), `esengine/DeepSeek-Reasonix`,
  `kirineko/deepy`, `usewhale/whale`, `guoxiucai/dsh-code`, `guobaren/dsh`, PyPI `deepseek-agent`,
  `Doriandarko/deepseek-engineer`, `holasoymalva/deepseek-cli`.

**Leaning:** primary = official DeepSeek Harness as used in a terminal (`dsh` + dsh-TUI);
secondary = Codewhale. Reason: the owner's phrase is the exact name of an official product, and the
other subjects of the research wave are vendor harnesses. Counter-argument: the brief's rule says
an official harness *with a TUI* wins, otherwise the most widely used DeepSeek-focused TUI — read
strictly that selects Codewhale. Confidence: about 80% that the official harness is meant by name;
about 55% that dsh-TUI rather than Codewhale is the intended TUI. Both are inventoried so the
choice can be made late.

## 3. Sources read

Shallow clones live under `/root/.cache/craft-tui-research/deepseek-src/` (outside the repository;
re-clone if the cache is gone).

| Clone directory | Repository | Commit | Version |
|---|---|---|---|
| `deepseek-harness/` | `deepseek-ai/deepseek-harness` | `841f76d3c51966375ebed9b25512ebce4ac02079` (2026-11-28) | tag `dsh-v0.2.3-alpha.3`; tag `dsh-v0.1.0-rc.7` also fetched for `ls-tree` |
| `dsh-tui/` | `ccch1mneyyy/dsh-TUI` | `9f4906d72f72cbe9dfe58c2abed55ddfbe83fd3e` (2026-12-01) | 0.20.2 |
| `codewhale/` | `codewhale-hq/CodeWhale` | `3e383b6b1d4c3b32835c408568104ce5d4fd6107` (2026-12-01) | 0.10.5 |

### 3.1 Key file paths per TUI area

**dsh-TUI**

| Area | Paths |
|---|---|
| Keys, composer, delivery semantics, sessions, approvals, plan review, slash commands | `docs/interaction.en.md` (955 lines; read 1–360 and 804–955) |
| User guide (layout, panels, rendering) | `docs/user-guide.en.md` (792 lines, unread) |
| Settings and environment | `docs/configuration.en.md` (593, unread) |
| Themes | `docs/themes.en.md` (228, unread) |
| Headless CLI | `docs/cli.en.md` (114, unread) |
| Install, update, profile lifecycle | `docs/getting-started.en.md` (626, unread), `README.md` (805; read 1–200) |
| Plugins | `docs/plugins.en.md` (240, unread) |
| Architecture | `docs/architecture.en.md` (438, unread), `ADAPTER.md` |
| Command table | `src/commands.ts` (names read, lines 66–270) |
| Session modes / permission cycle | `src/sessionModes.ts` (175, unread), `src/permissionPrefs.ts` |
| DeepSeek pricing and balance | `src/deepseekPricing.ts` (357, unread), `src/deepseekBalance.ts` (86, unread) |
| UI components | `src/components/`, `src/screens/` (for example `src/screens/Chat.tsx`), `src/ink/` |

**Official harness**

| Area | Paths |
|---|---|
| Entry modes | `apps/cli/README.md` (read), `apps/cli/reference/README.md` (plugin section read), `docs/cli-help.md` |
| Removed TUI: decision | `.agents/notes/archived/simplification/2026-08-04-remove-tui-package.md` (read) |
| Removed TUI: design | `.agents/notes/archived/feature/2026-07-17-dedicated-full-screen-tui-front-door.md` (read); about 43 more notes with `tui` in the name under `.agents/notes/archived/{feature,bug-fix,architecture,simplification,testing}/` (unread; list with `ls … | grep -i tui | grep -v -E 'zh|i18n'`) |
| Reasoning handling | `.agents/notes/archived/**/2026-07-23-thinking-row-disclosure-target.md`, `…2026-08-19-deepseek-reasoning-passback-every-turn.md`, `…2026-08-21-headless-reasoning-progress.md`, `docs/deepseek-llm-api-wire-extensions.md` (all unread) |
| Commands, presets, approvals, questions | `packages/interaction/{commands,permission-presets,user-approval,user-questions,action-cards,tool-ask-user}/` READMEs (unread) |
| Plan, todo, goal, compaction | `packages/plan`, `packages/todo`, `packages/goal`, `packages/compaction` (unread) |
| Sub-agents, teams, jobs | `packages/subagent`, `packages/team`, `packages/jobs` (unread) |
| Sessions | `packages/session`, `packages/session-query`, `docs/user/session-control.md` (unread) |
| Web UI | `packages/client/ui-*` (about 70 packages), `docs/user/guide/*.md` (unread) |
| Safety | `SAFETY.md`, `packages/guard`, `packages/sandbox` (unread) |

Read English files only; skip `*.zh.md` and `*.i18n.yaml`. Files under `archived/` are frozen
history, not current authority.

**Codewhale**

| Area | Paths |
|---|---|
| Keybindings (complete) | `docs/KEYBINDINGS.md` (read) |
| Modes, approvals, flags | `docs/MODES.md` (read); `docs/AUTO_REVIEW.md`, `docs/SANDBOX.md`, `docs/AUTHORIZATION_ORDER.md` (unread) |
| User guide | `docs/GUIDE.md` (read) |
| Settings | `docs/CONFIGURATION.md` (4241 lines; read 2181–2430; Notifications at 3360, Context length at 1172, update checks at 1010 unread) |
| Slash commands | `crates/tui/src/commands/groups/**`, `crates/commands/src/**` (`CommandInfo` and `registration!`), discovery tiers in `crates/tui/src/commands/traits.rs`, descriptions in `crates/localization/locales/en.json` (`Cmd…Description`) — all extracted |
| CLI subcommands and flags | `crates/cli/src/lib.rs` (read 60–512 selectively) |
| Thinking display | `crates/tui/src/tui/streaming_thinking.rs`, `crates/tui/src/tui/history/thinking.rs` (heads read), `crates/tui/src/tui/history/turn_fold.rs` |
| Transcript cells | `crates/tui/src/tui/history/*.rs` (`tool_output.rs`, `tool_run.rs`, `file_mutation.rs`, `plan.rs`, `checklist.rs`, `approval_receipt.rs`), `crates/tui/src/tui/widgets/tool_card.rs` (unread) |
| Approval UI | `crates/tui/src/tui/approval/`, `crates/tui/src/tui/approval.rs` (unread) |
| Composer | `crates/tui/src/tui/app/composer.rs`, `paste.rs`, `file_mention.rs`, `git_mention.rs`, `vim_mode.rs` (unread) |
| Sessions | `crates/tui/src/tui/session_picker.rs`, `backtrack.rs`, `crates/tui/src/commands/groups/session/` (unread beyond command info) |
| Notifications | `crates/tui/src/tui/notifications.rs`, `crates/notify` (unread) |
| Motion, accessibility | `docs/MOTION_CONTRACT.md`, `docs/ACCESSIBILITY.md` (read) |
| Cache / DeepSeek | `docs/CACHE.md` (read), `docs/PROVIDERS.md` (DeepSeek parts read) |
| Sub-agents, Fleet | `docs/SUBAGENTS.md` (1183), `docs/FLEET.md` (961) (headings only) |
| MCP, skills, plugins, hooks | `docs/MCP.md`, `docs/SKILLS.md`, `docs/PLUGINS.md`, `docs/HOOKS.md` (headings only) |
| Receipts | `docs/RECEIPTS.md` (headings only) |
| Rename history, harness bridge | `docs/REBRAND.md`, `docs/INTEGRATIONS_DSH.md`, `docs/DSH_COMPATIBILITY.md` (partly read) |

## 4. Findings so far (condensed)

- The official harness deliberately has no terminal UI. Its removed TUI design is still documented
  in archived notes and contains reusable ideas: transcript rebuilt from the durable log, send vs
  steer, `/status` with KV-cache rate, footer with context occupancy, control-character
  sanitisation through `displayText()`, strict TTY requirement with loud failure.
- dsh-TUI is a rich Claude-Code-style TUI over the harness: launchpad landing page, three delivery
  paths while busy (`Enter` steer, `Tab` queue, `Ctrl+Enter` interrupt-and-send), held queue after
  `Esc`, double-`Esc` rewind, `/tree` and `/fork`, `/btw` side question, side panel column with nine
  panels, fullscreen draft editor, vim mode, image tokens with preview, Mermaid and LaTeX
  rendering, context bar, TPS, cache hit rate, DeepSeek balance, kernel switch between DSH, Claude
  and Codex back-ends. About 60 local slash commands are listed in the deliverable.
- Codewhale: 107 slash commands (complete table in the deliverable), a complete keybinding catalogue,
  one permission dial (Ask → Accept Edits → Plan → Auto-Review → Full Access) that is live mid-turn,
  approval bar with scope menu and accidental-`Enter` guard, reasoning shown live then folded under
  "Thought for N s", prefix-cache stability instrumentation (`/cache stats`), status line composer,
  receipts, three separate recovery primitives (backtrack, proven undo, workspace restore), work
  dock, Agent Board, motion contract and accessibility toggles.
- DeepSeek-specific items found: prefix (KV) cache stability rules, cache-hit display, cost
  estimates from DeepSeek rates with USD / CNY display, DeepSeek balance display, mandatory
  `reasoning_content` replay for `deepseek-v4*`, 1M-token context handled by default
  auto-compaction at 80%.

## 5. Done vs not done against the deliverable outline

| # | Section | State |
|---|---|---|
| 1 | Identification: candidates table, choice, rationale, confidence | **Done** for the three main subjects; minor candidates are TODO rows; final choice awaits the owner |
| 2 | Method and versions | **Done** |
| 3 | Feature inventory | **Partial** — see below |
| 4 | Distinctive features for Craft | **Done (first pass)**, 18 items; revisit after §3 is complete |
| 5 | Weaknesses / complaints from issues | **Not done** — only self-documented limitations; no issue tracker read |
| 6 | Mapping hints for Craft | **Done (first pass)** |
| 7 | Open questions | **Done**, reflects current gaps |

Feature inventory detail:

| Area | dsh-TUI | Official harness | Codewhale |
|---|---|---|---|
| Launch and onboarding | partial | entry modes done | done |
| Layout | partial | n/a (Web UI unread) | done |
| Input composer | done (doc level) | removed-TUI summary only | done (doc level) |
| Slash commands (complete) | local commands done; registry commands not | **not done** (`packages/interaction/commands`) | **done** (Source) |
| Keybindings (complete) | global and editing done; panel, session-manager, approval keys not | not done | **done** (Documented) |
| Conversation rendering, reasoning | partial | removed-TUI summary only | reasoning done; markdown / code / diff detail partial |
| Streaming | partial | not done | done |
| Tool / command display | not done | removed-TUI summary only | partial |
| Approval / permission / sandbox | **not done** | **not done** | done (doc level); Auto-Review and sandbox detail not |
| Sessions | partial | not done | done |
| Context management | partial | not done | done |
| Model / effort / provider | partial | removed-TUI `/model` only | done |
| Planning / todo / goal | not done | not done | done (doc level) |
| Sub-agents / background | not done | not done | partial |
| MCP / skills / plugins / hooks | not done | not done | partial |
| Theming / status line | not done | removed-TUI palette only | done |
| Notifications | partial (unverified setting names) | not done | **not done** |
| Mouse / scroll / vim | partial | n/a | done |
| Animations, accessibility | not done | n/a | done |
| Headless | unverified | done | done |
| Diagnostics, update | partial | not done | done |
| DeepSeek-specific | **not done** (pricing / balance files unread) | **not done** | done (doc level; price values not read) |

## 6. Next steps, in priority order

1. **Get the owner's decision** on the primary subject (official harness + dsh-TUI, or Codewhale).
   It determines where the remaining effort goes.
2. dsh-TUI: read `docs/interaction.en.md` lines 361–803 (sessions, rewind, `/btw`, trajectory,
   settings, model / preset, workspaces, fullscreen and mouse, questionnaires, plan review, **tool
   approval**), then `docs/user-guide.en.md`, `docs/configuration.en.md`, `docs/themes.en.md`,
   `docs/cli.en.md`. Fill §3A.6 into proper tables.
3. dsh-TUI DeepSeek specifics: `src/deepseekPricing.ts`, `src/deepseekBalance.ts`; grep `cache` and
   `reasoning` under `src/`.
4. Official harness: READMEs of `packages/interaction/*` (complete built-in command list,
   permission presets, approval scopes), `packages/plan`, `todo`, `goal`, `compaction`, `subagent`,
   `team`, `jobs`, `session*`; `docs/deepseek-llm-api-wire-extensions.md`; the reasoning notes
   listed in §3.1. Then the remaining archived TUI notes for the removed-TUI table.
5. Complaints: read GitHub issues and discussions for all three repositories (sort by reactions and
   comments; look for flicker, scroll, copy, Windows, tmux, SSH, CJK / IME, long-session
   performance, approval fatigue, cost surprises, rename confusion, missing-TUI requests on the
   harness). Fill §5 with issue numbers.
6. Codewhale gaps: notifications (`docs/CONFIGURATION.md` from line 3360), `docs/SUBAGENTS.md`,
   `docs/FLEET.md`, `docs/AUTO_REVIEW.md`, `docs/SANDBOX.md`, `docs/RECEIPTS.md`, `docs/HOOKS.md`,
   `docs/MCP.md` "In-TUI Manager", `docs/SKILLS.md` "Skills Manager (TUI)", `docs/PET_MODE.md`,
   `docs/VOICE_INPUT.md`; DeepSeek price table (grep `deepseek` in `crates/models`).
7. Spot-check Documented rows against source for the highest-value items (approval keys in
   `crates/tui/src/tui/approval/`, thinking toggles, steer / queue routing in
   `crates/tui/src/tui/ui/handlers.rs` and `user_input.rs`).
8. Fill the minor candidate rows in §1.2 and corroborate dsh-TUI's "officially recommended" claim
   from an official source.
9. Revisit §4 (target 10–15 items after pruning) and §6, then remove the INCOMPLETE banner.

## 7. Pitfalls and dead ends

- **Sub-agents could not be started** (concurrency limit reached). Six parallel reader briefs were
  prepared and all were refused; do not assume delegation is available.
- `git clone` from an isolated worktree agent is refused unless the destination is a full literal
  absolute path (no `cd` + relative path).
- `https://github.com/deepseek-harness/turtle-ui` is a 404; do not spend time on it without a new
  lead.
- WebFetch returns 403 for datacamp.com and thenewstack.io; `https://deepseek.com/harness/en/`
  only returns a "Page moved" stub pointing at `/en/harness/` (not followed).
- The npm registry JSON for `@deepseek-harness-tui/dsh-tui` is about 1.1 MB; a single WebFetch
  reads only the first 100k characters. Use the cloned repository instead.
- GitHub pages summarised by WebFetch show empty "Languages" and "Releases" sections; star counts
  are approximate.
- Codewhale's TUI crate is about 477k lines (`ui/tests.rs` alone is 38k). Do not read whole files;
  start from the docs, then grep.
- Codewhale slash commands are registered three ways: `CommandInfo { name: … }` literals, a
  `registration!` macro (`crates/commands/src/debug/undo.rs`), and constants for usage strings.
  A single grep misses some; cross-check with `Cmd…Description` keys in `en.json`.
  `sample` and `feat015ctx` are test fixtures; `/pet` and `/lane` are unlisted on purpose.
- Codewhale docs follow `main` and can be ahead of the latest release.
- The harness repository is large (24.5k files). Its `.agents/notes/archived/` tree is the only
  place the removed TUI is described; those notes are frozen and partly superseded by each other.
- Web summaries of the dsh-TUI README produced a few items not found in source (`/review`, `/diff`,
  `/usage`, `/auth`; notification setting names; headless commands). They are labelled Unverified
  in the deliverable — confirm in the clone before relying on them.
