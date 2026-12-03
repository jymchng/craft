# Claude Code usage, cost, limits and context

Status: **complete for this study (2026-12-03)**. Desk study of the official documentation and the changelog, joined with the
existing hands-on captures in this repository, then compared with Craft's code on the integration-wave-2 head (`14ec5d2`).
No live Claude Code session was started or touched for this study.

Companion files:

- [source-notes/claude-code-usage-changelog-extract.md](source-notes/claude-code-usage-changelog-extract.md): 600 verbatim changelog entries with versions.
- [../../tui/claude-code-parity.md](../../tui/claude-code-parity.md): the parity matrix; the rows this study adds or replaces cite `Usage §n` (a section of this file) in the Evidence column; the count delta is in its §4.1.
- Earlier evidence reused: [../../tui/claude-code-hands-on-journal.md](../../tui/claude-code-hands-on-journal.md) T-MISC-01, T-STATUS-01, T-HEAD-01, T-GOAL-01; [../../tui/ux-research.md](../../tui/ux-research.md) §12; captures `docs/tui/research-captures/25-status-dialog.txt`, `26-config-tab.txt`, `28-context-command.txt`, `06-first-exchange.txt`.

## 0. Evidence labels and sources

| Label | Meaning |
|---|---|
| **Observed** | Seen in a terminal in this repository's earlier hands-on rounds (Claude Code 2.1.333, classic renderer, through tmux, on an isolated gateway endpoint with a custom `ANTHROPIC_BASE_URL`, **no claude.ai account**). Cited by capture or trial id |
| **Documented** | Stated in an official page under `https://code.claude.com/docs/en/<slug>.md` (fetched 2026-12-03; the docs describe up to version 2.1.335) or in the Agent SDK reference. Slug in brackets |
| **Changelog** | A verbatim entry of `https://raw.githubusercontent.com/anthropics/claude-code/main/CHANGELOG.md`, fetched 2026-12-03, quoted in the extract file with its version |
| **Claim** | Stated by a non-official source or an earlier repository note that this study could not reproduce |
| **Inferred** | Derived by this study from the evidence above; the reasoning is given |
| **Unverified** | Not reproducible without a claude.ai account or other access; the open question is stated |

Documentation slugs used: `costs`, `commands`, `interactive-mode`, `statusline`, `monitoring-usage`, `settings-reference`, `headless`,
`cli-reference`, `model-config`, `context-window`, `prompt-caching`, `errors`, `agent-sdk/cost-tracking`, `agent-sdk/typescript`,
`feature-availability`, `claude-apps-gateway-spend-limits`, `env-vars`. Pages for administrators and account holders (`analytics`,
`code-review-costs`, Claude Tag) were not studied beyond their titles; they describe org dashboards, not terminal behaviour.

**The central limit of this study.** Plan limits (5-hour and weekly bars, usage-credit rows, `/usage-credits`, `/rate-limit-options`,
the wait-and-continue banner) exist only for claude.ai subscribers. The only Claude Code sessions available as evidence ran against a
gateway without an account, so every plan-limit behaviour below is Documented or Changelog, never Observed.

## 1. Summary

1. `/usage` is **not** a standalone overlay in current Claude Code. Since 2.1.118 `/cost`, `/stats` and `/usage` are one dialog, the
   `Settings` dialog with tabs `Status · Config · Usage · Stats` (Observed in 2.1.333, capture 25). `/usage` and `/cost` open the Usage
   tab, `/stats` opens the Stats tab (Documented [commands]). `/cost` is an alias of `/usage` that still starts with the session
   cost; in fullscreen mode `/usage` shows plan limit bars first for subscribers (Changelog 2.1.326).
2. The **Usage tab** stacks up to five blocks: the Session block (cost, API versus wall duration, lines changed, per-model tokens with
   cache read and write, the `Prompt cache (main)` line), plan limit bars (subscribers), a plan usage breakdown with recommendations,
   a usage-credits spend row, and, behind a Claude apps gateway, a Spend limit bar. Only the Session block was Observed.
3. **Cost is always a client-side estimate** at list price from a table bundled in the client, optionally replaced by an
   administrator's `modelPricing` managed table; it resets on `/clear` and is restored on resume. With an unknown model the
   price basis is `unknown` (SDK `costBasis`).
4. `/context` is a coloured glyph grid plus a per-category table (system prompt, system tools, MCP tools and instructions, custom
   agents, memory files, skills, messages, free space, auto-compact buffer) with optimisation suggestions and an over-limit warning
   (Observed grid and table, capture 28). The same data is a public SDK call, `getContextUsage()`.
5. Claude Code has **no built-in cost or context figure in the footer**. Cost and context live in `/usage`, `/context`, the
   transient context-low notice, and the user's status line command, which receives `cost`, `context_window`, `rate_limits`,
   `prompt_cache` as JSON (Observed UX §12.1; Documented [statusline]).
6. `-p` `result` carries `total_cost_usd`, `usage`, `modelUsage`, `duration_ms`, `duration_api_ms`, `num_turns`, `terminal_reason`;
   `--max-budget-usd` caps spend in print mode (Documented [headless, agent-sdk/typescript, cli-reference]).
7. `/exit` prints a resume hint, not a cost summary (Changelog 2.1.31, 2.1.299; nothing documents a summary).
8. Craft's real position is weaker than the matrix said: **no production code prices tokens**, so every cost is `0`, the session
   cost budget is never enforced, and the turn summary and status segment print `$0.0000` (section 5). This is the first backlog item.

## 2. The command family

| Command | What it does | Evidence |
|---|---|---|
| `/usage` | Opens the Settings dialog on the Usage tab: session cost, plan usage limits and activity stats; on Pro, Max, Ultra, Team, Enterprise also the breakdown of what counts against plan limits; behind a Claude apps gateway that tracks spend, the spend through the gateway | Documented [commands, costs]; Observed tab row (capture 25) |
| `/cost` | Alias of `/usage`; opens the Usage tab; in fullscreen it still starts with cost, where `/usage` starts with plan bars for subscribers | Documented [commands]; Changelog 2.1.118, 2.1.326 |
| `/stats` | Alias of `/usage` that opens the Stats tab: favourite model, usage graph and heatmap, streak, most active day, daily token chart; `r` cycles last 7 days, last 30 days, all time; Ctrl+S copies a screenshot to the clipboard; token totals include cache tokens with a breakdown by input, output, cache read, cache write (2.1.221); counts subagent usage (2.1.89); days follow local time (2.1.330) | Documented [commands]; Changelog 2.0.64, 2.1.6, 2.1.84, 2.1.89, 2.1.221, 2.1.246, 2.1.330, 2.1.334 |
| `/context [all]` | Coloured grid of context usage, per-category breakdown, optimisation suggestions, over-limit warning. In fullscreen the per-item breakdown collapses; `all` expands it | Documented [commands]; Observed (capture 28) |
| `/status` | Opens the Settings dialog on the Status tab: version, session name, session id, `Session kind` (`interactive`, `background job · attached`, `background job · unattended`), peer address, cwd, auth source, base URL, model, setting sources, managed-settings and organisation-policy state, auto mode server, features disabled by `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC`. Runs while a turn is busy | Documented [commands]; Observed (capture 25) |
| `/config` | Same dialog on the Config tab. Settings that matter here: Auto-compact, Idle compaction, Continue automatically at usage limit, Show turn duration, Verbose output, Terminal progress bar, Auto-compact window row (2.1.334) | Observed (capture 26); Changelog 2.1.302, 2.1.334 |
| `/autocompact [auto\|<tokens>]` | Sets the auto-compact window; saved per model under `modelSettings`; slider UI with Home/End and clicks; `--autocompact` for one launch; opens mid-turn in fullscreen | Documented [commands, model-config]; Changelog 2.1.221, 2.1.288, 2.1.326 |
| `/usage-credits` (formerly `/extra-usage`) | Opens usage-credit billing settings in the browser; Team and Enterprise members without billing access send a request to their admin after a confirmation; hidden by `DISABLE_EXTRA_USAGE_COMMAND`; not available with API-key auth | Documented [commands, costs, env-vars]; Changelog 2.1.144 |
| `/rate-limit-options` | Menu shown when a claude.ai limit blocks a request: wait and continue automatically, add usage credits, upgrade, stop. Opens by itself once per reset window at the user's own terminal | Documented [commands, interactive-mode] |
| `/upgrade`, `/passes` | Browser upgrade page; guest passes | Documented [commands] |
| `/insights` | Writes an HTML report on how the user works, from up to 200 unseen sessions, to `~/.claude/usage-data/report.html`; costs tokens; not in cloud sessions | Documented [commands, costs] |
| `/team-onboarding` | Onboarding guide from 30 days of local usage history | Documented [commands] |
| `/skill-doctor`, `/plugin` | Token cost of loaded skills and plugins (`~N tok · never used` in `/plugin`) | Observed (T-PLUG-05); Changelog 2.1.261, 2.1.139 |
| `/statusline` | Writes a status line script from natural language | Documented [commands, statusline] |
| `/goal` | Overlay with live elapsed, turns and tokens; end line `✔ Goal achieved (1m · 1 turn · 1k tokens)` | Observed (T-GOAL-01) |
| `/compact`, `/clear`, `/model`, `/effort` | Change what the next request costs; `/clear` resets the session cost counter | Documented [costs, prompt-caching] |

Commands that run while a turn is busy include `/status`, `/tasks` and `/usage` (Documented [commands]); in fullscreen dialogs such as `/theme` and `/help` also open at once (2.1.234).

## 3. Surfaces, one by one

### 3.1 The Usage tab

**Session block** (Observed in the earlier round for the first four lines; the full block is Documented [costs]):

```text
Estimated cost:        $0.55
Total duration (API):  6m 20s
Total duration (wall): 6h 33m 10s
Total code changes:    0 lines added, 0 lines removed
Usage by model:
   claude-sonnet-4-6:  1.2k input, 5.3k output, 940.0k cache read, 50.0k cache write ($0.55)
Prompt cache (main):   14 requests · 91% of input tokens from cache · 2 misses (last 6m 10s ago, 310.2k tokens re-cached) · 1 expected rebuild (compaction or tool-result clearing) · warm (1h TTL, last activity 40s ago)
```

- The dollar figure is computed locally from token counts at list price unless a `modelPricing` table is in effect; then the line carries the note `at your organization's configured rates`. It is an estimate, "not an invoice" (Documented [costs, settings-reference]).
- **When it resets.** Totals reset on `/clear`; before 2.1.211 they accumulated for the life of the process (Documented [costs]; Changelog 2.1.211). Totals are written to the transcript at normal exit and restored on `--resume`, so a resumed session reports its whole spend; before 2.1.277 headless resumes started at zero (Documented [agent-sdk/cost-tracking]; Changelog 2.1.277).
- **What the totals cover.** `total_cost_usd` and `modelUsage` count every model call through the query pipeline: main loop, subagents, compaction, workflow agents, mods' `$.model.*` calls (2.1.325). The permission classifier and token-counting requests are excluded (Documented [agent-sdk/typescript]). `/stats` includes subagents since 2.1.89.
- **Data-residency premium.** A response billed at 1.1× (`inference_geo: "us"`) is multiplied by 1.1 in the cost, the status line and `--max-budget-usd` (Documented [costs]; Changelog 2.1.239). Fast mode surcharges and a Sonnet 5.5 cache-read price of $0.10 per million tokens are also modelled (Changelog 2.1.296).
- **`Prompt cache (main)` line** (requires 2.1.251; likely-cause text 2.1.260): request count, share of input tokens read from cache, misses (re-processed content the cache already held: more than 5% and at least 2,000 tokens, with no compaction or tool-result clearing to explain it), expected rebuilds, and `warm`/`cold` with the TTL (`5m` or `1h`). Main conversation only, not subagents. Reads cache token fields from API responses, so it works on every provider and gateway. When no response reported cache tokens it ends with `no prompt caching reported by the API` (Documented [costs, statusline]). The 5-minute form was Observed (`18 requests · 93% of input tokens from cache · warm (5m TTL, last activity …)`, T-MISC-01).
- **Narrow terminals and accessibility.** Rows were cut off in narrow terminals (fixed 2.1.305); progress bars overlapped their `Resets …` labels (2.1.119); the unused part of a bar looked full in the light and ANSI themes (2.1.326); screen readers read each limit once (2.1.335). Ctrl+C or Ctrl+D pressed twice closes the dialog instead of quitting (2.1.280). Up and Down move between the tab row and the content; a list responds to keys only while it has focus (2.1.281). Rendering of tall screens in short windows was fixed (2.1.331). Performance fixes for machines with many sessions (2.1.121, 2.1.152, 2.1.332, 2.1.333) show that `/usage` and `/stats` scan local transcripts.

**Plan limit bars** (subscribers; Documented, not Observed):

- Windows: a rolling 5-hour window and a weekly window shared across all models, plus model-family weekly rows that can appear (Opus, Sonnet, Fable) (Documented [errors, costs]; Changelog 2.1.283, 2.1.89 hides the redundant Sonnet-only bar on Pro and Enterprise). Each row is a percentage used with a `Resets …` label; the label shows the calendar date for the weekly window (2.1.136) and a clock time for the 5-hour window. Bars fill as usage increases (2.0.52 after a short-lived "% remaining" form in 2.0.50 to 2.0.51, back to "% used").
- Data source: a plan-usage endpoint (the SDK and status line receive the same numbers from response headers). When the endpoint is rate limited, `/usage` shows the last bars loaded within 60 minutes with a `Showing last-known usage` note and its age; `r` retries; with no snapshot it says the endpoint is rate limited and `rate limited until 3:14am` means only that the limits cannot be fetched until then (Documented [costs]; Changelog 2.1.208, 2.1.304). Editor windows and non-interactive sessions on one machine share a read made in the last minute (2.1.275). Repeated calls back off (2.1.284).
- Setup tokens and `CLAUDE_CODE_OAUTH_TOKEN` keep only the session and weekly bars and the dialog says why the rest are missing (2.1.323).
- Cloud sessions link to Settings → Usage on claude.ai where limits cannot be shown (2.1.319).

**Plan usage breakdown** (Pro, Max, Ultra, Team, Enterprise; Documented [costs]; requires 2.1.149):

- *Attribution*: recent usage by skill, subagent, plugin and MCP server as a percentage of the total; an MCP server's share counts only requests that consumed its tool result (2.1.222).
- *Recommendations*: one row each, starting with a share of recent usage of at least 10%, such as `25%  Trim ~/code/api/CLAUDE.md · 49k tokens per request`; the share says how much of the usage the row applies to, not what the change saves; rows can add up above 100%. Warnings exist for max effort, workflows, always-on context, large tool results and large prompt-cache misses (2.1.299, 2.1.311). Each warning is a one-line fix that names its source (2.1.305).
- *Loops*: a row per heaviest `/loop` or session-scoped scheduled task with run count, total and per-run tokens and last run (2.1.243).
- Keys: `d` and `w` switch between the last 24 hours and 7 days; `f` applies the fixes the footer announces (`f to fix 2 of 3`; runs `/effort` rows and sends Claude a prompt for rows it can act on; hidden while Remote Control is connected; requires 2.1.305); `r` retries the plan-usage request. Figures are approximate and computed from local session history, so other devices and claude.ai are not included.

**Usage-credits row** (Documented [costs]): shown while usage credits are on. Pro, Max, Ultra: spend this month against the monthly spend limit, or `Unlimited`. Team and Enterprise: own spend against any limit that applies to the member. Shows 0% before the first spend when a limit exists (2.1.236). The `Unlimited` and "off" wording was fixed when credits had run out (2.1.329).

**Gateway rows** (Documented [claude-apps-gateway-spend-limits]): a `Spend limit` bar (2.1.251), dollar amounts such as `$271.40 / $500.00 spent this month` (2.1.284), and, with no cap, `Spend (UTC)`: `$13.06 today · $80.76 this week · $272.06 this month` (2.1.319). Warnings fire at 75% and 95% of the most-consumed cap. The percentage comes from `anthropic-ratelimit-unified-*` response headers that the gateway adds; dollars come from a separate request about every five minutes.

**Stats tab** (Documented / Changelog only; not captured): see the `/stats` row in section 2. Two layout facts are known: an activity heatmap (one cell per day; a timezone bug put Sunday under Monday, 2.1.246) and a daily token chart; the favourite model and streak statistics date from 2.0.64.

### 3.2 Cost estimation and pricing

| Fact | Evidence |
|---|---|
| Computed locally from a price table bundled with the client, at list price; can drift when prices change, the client does not know the model, or billing rules cannot be modelled | Documented [agent-sdk/cost-tracking] |
| `modelPricing` (managed scope only) replaces list price: `multiplier` (greater than 0, up to 10; markup needs 2.1.271) and `overrides` per model with `input`, `output`, `cacheRead`, `cacheWrite` (and, since 2.1.334, `cacheWrite5m`, `cacheWrite1h`, `longPrompt`); ignored in user, project and local settings; applies to `/usage`, the status line, SDK `total_cost_usd`, `--max-budget-usd`, OTel cost | Documented [settings-reference, costs]; Changelog 2.1.243, 2.1.271, 2.1.334 |
| A gateway can push its `pricing:` block to clients as managed settings so `/cost` and telemetry match its spend meter | Changelog 2.1.268 |
| Unknown model: the SDK `modelUsage[model].costBasis` is `unknown` when neither the list nor the managed table matched | Documented [agent-sdk/typescript] |
| An earlier repository note says the dialog "flags the estimate as inaccurate for unknown models". The wording was not reproduced here | Claim (`docs/research/tui/claude-code-tui-features.md` §2.13) |
| The `/model` picker prices stay at list price even with `modelPricing`; third-party providers no longer see Anthropic API prices in the picker (2.1.31) | Documented [costs]; Changelog 2.1.31 |
| `--max-budget-usd` (print mode only) checks the same estimate, counts subagent spend, can be passed ("leave headroom"), and stops background subagents when reached (2.1.217). The result then has subtype `error_max_budget_usd` and `terminal_reason: "budget_exhausted"` | Documented [cli-reference, agent-sdk/typescript]; Changelog 2.0.28, 2.1.217 |
| Spend from `/clear`: totals start over; in the SDK streaming-input mode `/clear` also resets and emits a conversation-reset message | Documented [agent-sdk/cost-tracking] |

**Differences by sign-in** (Documented [costs, feature-availability, interactive-mode, statusline]):

| Sign-in | Session block | Plan bars and breakdown | Status line `rate_limits` | Limit message and wait |
|---|---|---|---|---|
| claude.ai Pro, Max, Ultra | shown, "not relevant for billing"; usage is included | shown; usage-credits row | `five_hour`, `seven_day` | session, weekly, model limits; wait and continue |
| claude.ai Team, Enterprise | shown | shown; seat allowance on a rolling 5-hour and weekly window; own spend row | present | same, plus spend-limit variants |
| Anthropic Console API key | shown; this is the billing view | absent | absent | HTTP 429 from the key's rate limit; no reset to wait for |
| Bedrock, Vertex, Foundry | shown; list price, no analytics to Anthropic | absent | absent | provider 429 wording; telemetry and error reporting to Anthropic off by default |
| Claude apps gateway | shown; plus spend-limit bar or `Spend (UTC)` | gateway bar only | `spend_limit` | gateway's own `spend limit reached · resets Dec 1` message |
| Other LLM gateway (`ANTHROPIC_BASE_URL`) | shown; model may be unknown, so cost basis `unknown` | absent | absent | wait offered only while a saved claude.ai login is the active credential |

### 3.3 `/context`

**Observed** (capture 28, model `gpt-6-luna` behind a gateway):

```text
❯ /context
  ⎿  Context usage
     ⛀ ⛀ ⛀ ⛁ ⛁ ⛁ ⛶ ⛶ ⛶ ⛶ ⛶ ⛶ ⛶ ⛶ ⛶ ⛶ ⛶ ⛶ ⛶ ⛶   gpt-6-luna
     ⛶ … (10 rows of 20 cells)                      22.2k/1m tokens (2%)
                                                    Estimated tokens by category
                                                    ⛁ System prompt: 1.6k (0.2%)
                                                    ⛁ System tools: 2.6k (0.3%)
                                                    ⛁ Custom agents: 251 (<0.1%)
                                                    ⛁ Skills: 5.6k (0.6%)
                                                    ⛁ Messages: 12.1k (1%)
                                                    ⛶ Free space: 944.8k (94%)
                                                    ⛝ Autocompact buffer: 33k (3%)
     Auto-compact window:  1m tokens
```

- Grid: 20 columns by 10 rows of cells; `⛁` filled, `⛀` partly filled, `⛶` free, `⛝` the auto-compact buffer at the end of the last row. The legend sits to the right of the grid, the model name on its first line and `used/window tokens (percent)` on its second. Each cell carries a colour per category; the SDK payload has `color`, `isFilled` and `squareFullness` per cell (Documented [agent-sdk/typescript]). The actual palette was not captured in colour: Unverified.
- Rows by category (SDK ids, Documented): `system_prompt`, `system_tools`, `mcp_tools`, `mcp_instructions` (2.1.283), `mcp_tools_deferred`, `system_tools_deferred`, `custom_agents`, `memory_files`, `skills`, `messages`, `autocompact_buffer`, `compact_buffer`, `free_space`; each has `kind` `used | free | buffer | deferred`. Below the legend, lists per memory file, MCP tool, agent and skill (skills grouped by source and plugin, with token estimates that account for the model's tokenizer, 2.1.139), and a message breakdown: tool calls, tool results, attachments, assistant and user messages, per tool type. `/context all` expands the lists; each list keeps its 10 largest rows in the text sent to the model (2.1.319).
- Suggestions: context-heavy tools, memory bloat, capacity warnings (2.1.74).
- Warning when over the limit: `Context exceeds the 200k-token limit by 94k tokens — run /compact or /clear to continue.`; when the exceeded limit is a compaction window: `Context is 94k tokens past the 200k-token compaction window — run /compact to reduce usage.` The commands named change to `/clear` only when `DISABLE_COMPACT` is set (Documented [errors]; Changelog 2.1.216).
- Source of the numbers: the last response's usage plus a local estimate for messages added since, so `/context` can read higher than the status line until the next response (2.1.281; Documented [statusline]). Per-category counts use token-counting API requests (not billed on the Anthropic API) or, when unavailable, a local estimate (2.1.261). Output goes to the screen, not into the conversation (2.1.129 fixed a leak of the grid into the model's context; 2.1.319 sends the model only the table).
- Available in the SDK as `getContextUsage({detail: 'full' | 'summary'})` and works from Remote Control clients (2.1.110) and on Bedrock and Vertex (1.0.126).

### 3.4 Context warnings and auto-compaction

| Fact | Evidence |
|---|---|
| Auto-compact is on by default; `autoCompactEnabled`, `DISABLE_AUTO_COMPACT`, `DISABLE_COMPACT` | Documented [settings-reference, env-vars] |
| Default window: the model's context limit, except `auto` on current 1M-window models, which compacts near 400K (2.1.334; 967K when `/autocompact 1M` is chosen; the first run on `auto` prints a tip telling the user how to opt out) | Documented [model-config]; Changelog 2.1.247, 2.1.334 |
| Models Claude Code does not recognise are assumed to have a 1M window since 2.1.323 (200K before); `CLAUDE_CODE_MAX_CONTEXT_TOKENS` corrects it; a startup warning names the assumed window | Changelog 2.1.323, 2.1.325; Documented [model-config]; Observed (the gateway model showed `1m`, capture 28) |
| Context-low warning: a transient notification in the status-line row (`Context left until auto-compact`, wording from 2.1.15), no persistent row since 2.1.97; the warning threshold was raised from 60% to 80% in 1.0.51 | Changelog 1.0.51, 2.1.15, 2.1.97; Documented [statusline] |
| Hard stop text: `Context limit reached · /compact or /clear to continue` (interactive) or `Prompt is too long` (`-p`); with auto-compact off the line adds `· auto-compact is off · /config to turn it on` | Documented [errors]; Changelog 2.1.235 |
| Failure text when automatic compaction failed: `Prompt is too long · automatic compaction failed: <error>`; a single-exchange conversation cannot be compacted and the message gives the request size | Documented [errors] |
| Thrash guard: three compactions in a row that refill to the limit stop with an actionable error naming instruction files when they dominate the context; a circuit breaker stops after three failed attempts | Changelog 2.1.76, 2.1.89, 2.1.335 |
| Idle compaction: a 200K+ token conversation idle for about 54 minutes is compacted before the 1-hour cache expires; `idleCompaction: false`, `/config` row, `CLAUDE_CODE_IDLE_COMPACT_MIN_TOKENS` | Changelog 2.1.299, 2.1.302 |
| Per-subagent window (`autoCompactWindow` in frontmatter) | Changelog 2.1.296 |
| Idle-return hint after 75+ minutes: `new task? /clear to save tokens`, showing the current context size, not cumulative tokens | Changelog 2.1.84, 2.1.92, 2.1.301 |
| Pro users see a footer hint when returning after the cache expired, showing roughly how many tokens the next turn sends uncached; Pro and Max see a warning when resuming an inactive conversation would use a noticeable share of the 5-hour limit | Changelog 2.1.92, 2.1.304 |
| `SessionStart` resume hooks receive staleness and the estimated re-cache cost | Changelog 2.1.251; Observed (new payload keys `estimated_cache_write_usd`, `prompt_cache_likely_expired`, `seconds_since_last_response`, T-FS-01) |
| Context percentage in the status line input: `used_percentage` is input tokens only (`input + cache creation + cache read`), measured against the model's full window, not the compaction window | Documented [statusline, model-config] |

### 3.5 Limits, warnings and waiting (subscribers)

All Documented or Changelog; none Observed.

- **Messages** [errors]: `You've hit your session limit · resets 3:45pm`, `You've hit your weekly limit · resets Mon 12:00am`, `You've hit your Opus limit · resets 3:45pm`, `You've hit your Sonnet limit · resets 3:45pm`. Session and weekly limits apply to all models; Opus and Sonnet limits apply per family, so `/model` to another family keeps the user working (each model has its own cache, so the next request is uncached). The wording "session limit" became "5-hour limit" in 2.1.312; the docs page still shows the older text.
- **Warning before the limit**: `You've used 85% of your session limit · resets 3:45pm` [errors]; shown at 70% and above (2.1.6); for gateways at 75% and 95% [claude-apps-gateway-spend-limits]. The warning no longer flickers when requests report different windows (2.1.267) and never shows above 100% (2.1.299).
- **Spend-limit variants** [errors]: `You've hit your monthly spend limit · raise it at https://claude.ai/settings/usage…`, `… individual spend limit · ask your admin…`, `… org's monthly spend limit …`, `… team's shared budget …`; the gateway's lowercase `spend limit reached · resets Dec 1` and `This request exceeds your group's budget`. On subscriptions with usage-based billing the words say `usage limit`.
- **Wait and continue** (2.1.234; on by default in interactive claude.ai sessions) [interactive-mode]: two lines under the prompt, `Usage limit reached · limit resets 3:45pm` and `Continuing automatically at 3:45pm · Esc to cancel`; at the reset `Continuing shortly · Esc to cancel`, then in the conversation `Usage limit reset · Continuing automatically`; after a laptop sleep of more than about 30 minutes `Your usage limit has reset` / `Press enter to continue`. It does not resend the last message; permissions still apply. At most three automatic continuations, then `Automatic continue stopped after repeated usage-limit hits`. Esc or Ctrl+C cancels (`Automatic continue cancelled`). Not started for Remote Control or teammate sessions, resets more than 24 hours away, a family limit when another family is in use, background sessions, `-p`, API keys, cloud providers or gateways without a saved claude.ai login. Setting: `autoContinueAtUsageLimit` (user or managed; `/config key=value` can only turn it off).
- **Unattended retry** (`CLAUDE_CODE_RETRY_WATCHDOG`): `…_MAX_USAGE_LIMIT_WAIT_MS`, `…_USAGE_LIMIT_RECHECK_MS` (2.1.301, 2.1.305); fails at once on organisation spend limits (2.1.239).
- **Usage-credits consent and spend-limit menu**: an options menu (stop, switch to usage credits, upgrade) when a model needs usage credits that are off (2.1.323); a spend-limit adjust prompt that can raise or remove the monthly limit without leaving the CLI; errors such as `Could not update your spend limit: <reason>` [errors].
- **Server throttle**: `API Error: Server is temporarily limiting requests (not your usage limit)`, told apart by the absence of the unified quota headers, retried with backoff since 2.1.199; `Request rejected (429) · this may be a temporary capacity issue…` for API-key and cloud-provider limits [errors].
- **Headless**: `rate_limit_event` with `status: allowed | allowed_warning | rejected`, `resetsAt`, `utilization`, `errorCode: "credits_required"`, `overageEnabled` (2.1.295) [agent-sdk/typescript].

### 3.6 In the transcript

| Element | What it shows | Evidence |
|---|---|---|
| Spinner suffix | `Deciphering… (10m 27s · ↓ 5.5k tokens)`: elapsed time and a live, approximate count of the turn's **output** (text, tool calls, thinking, foreground subagents); resets each turn and on compaction; hidden until output arrives, when the row is too narrow, and in screen-reader mode; the arrow points down while output arrives or tools run; `1.8k`-style above 1000, `1.5m` from 1M | Documented [costs]; Observed (Anim §4.4); Changelog 2.1.84, 2.1.328 |
| Verbose mode counter | A token counter in the notification area showing the size of the context as the last response reported it, not the per-turn count | Documented [statusline] |
| Turn end line | `✻ Worked for 10s · done 12:58 PM` (the verb varies: Worked, Baked, Cooked); `showTurnDuration` hides it; may end `· 1 monitor still running` | Observed (capture 06, T-MON-01); Documented [settings-reference] |
| Goal | `✔ Goal achieved (1m · 1 turn · 1k tokens)` and a live overlay of elapsed, turns and tokens | Observed (T-GOAL-01) |
| Subagent rows | `◯ <type> … <elapsed> · ↓ <tokens> tokens`, live while the response streams (2.1.257) | Documented; Observed (subagent study) |
| Transcript viewer (Ctrl+O) | A timestamp and the model on each assistant message | Documented [interactive-mode] |
| Local command output | `/cost` and other local output appear as system messages, not user messages (2.1.63) | Changelog 2.1.63 |
| Terminal progress bar | `Terminal progress bar` setting (OSC 9;4) | Observed (capture 26) |

### 3.7 The status line

- Built-in footer: shows **no** model, branch, cost or token figure (Observed UX §12.1). A custom `statusLine` command renders in its own row above the footer badges and replaces some footer hints (Documented [statusline]; Observed capture 50).
- JSON fields (Documented [statusline]): `cost.total_cost_usd` (estimate; resets on `/clear`), `cost.total_duration_ms` (wall, accumulates across resumes), `cost.total_api_duration_ms`, `cost.total_lines_added`, `cost.total_lines_removed`; `context_window.total_input_tokens`, `total_output_tokens`, `context_window_size`, `used_percentage`, `remaining_percentage`, `current_usage {input_tokens, output_tokens, cache_creation_input_tokens, cache_read_input_tokens}` (null until the first response and after `/compact` until the next call); `exceeds_200k_tokens` (fixed threshold); `rate_limits.five_hour|seven_day {used_percentage, resets_at}` and `rate_limits.spend_limit {used_percentage, resets_at, used_usd, limit_usd, period}` (present only for Pro, Max, Ultra or behind a gateway with a cap, and only after the first response; each window can be absent and is dropped after its `resets_at`); `prompt_cache {warm, caching_observed, ttl, expires_at, requests, misses, expected_rebuilds, hit_ratio, cache_write_tokens, miss_recache_tokens, last_miss_at, last_miss_cause, miss_causes, recache_tokens_if_cold}`; plus `fast_mode`, `effort.level`, `thinking.enabled`, model, workspace, session, worktree and PR fields. Observed keys in 2.1.333 (T-STATUS-01) matched, without `rate_limits`.
- Refresh: once at start and resume, then after a new assistant message, `/compact`, a permission-mode change, a vim-mode toggle, a `command` change, an optional `refreshInterval` (at least 1 s), and when a `rate_limits` window passes its `resets_at` or a warm cache reaches `expires_at`; debounced at 300 ms; an in-flight run is cancelled by a newer trigger; the command receives `COLUMNS` and `LINES` (2.1.153) [statusline].
- Runs locally and "does not consume API tokens"; hidden during the help menu and permission prompts; output shown only after exit code 0; blank until workspace trust is accepted.

### 3.8 Exit

`/exit` prints `Resume this session with` plus the command (2.1.31); the command names the session by id, not name (2.1.299), repeats launch flags (2.1.317) and can be overridden by `CLAUDE_CODE_RESUME_HINT_COMMAND` (2.1.323). No document or changelog entry mentions a cost or usage summary at exit. Inferred: current Claude Code does not print one. Earlier versions are Unverified.

### 3.9 Headless and Agent SDK

- `--output-format json` returns one object; `stream-json` (with `--verbose`) ends with a `result` message. Success arm fields (Documented [agent-sdk/typescript]): `subtype`, `is_error`, `duration_ms`, `duration_api_ms`, `num_turns`, `result`, `stop_reason`, `total_cost_usd`, `usage`, `modelUsage`, `permission_denials`, `terminal_reason`, optional `structured_output`, `ttft_ms`, `fast_mode_state`, `result_index`. Error subtypes: `error_max_turns`, `error_during_execution`, `error_max_budget_usd`, `error_max_structured_output_retries`; they still carry cost and usage. Observed keys in a `-p` JSON result: `result`, `duration_ms`, `duration_api_ms`, `is_error`, `modelUsage`, `fast_mode_state` (T-HEAD-01).
- `usage` is the **main loop only**, per turn in streaming input mode; `total_cost_usd` and `modelUsage` carry the running total for the call plus restored totals from a resumed session. Per-step `output_tokens` on assistant messages is a placeholder; read output from the result. After a crash the cost fields can be zero.
- `ModelUsage`: `inputTokens`, `outputTokens`, `thinkingTokens`, `cacheReadInputTokens`, `cacheCreationInputTokens`, `cacheCreationEphemeral5mInputTokens`, `…1h…`, `webSearchRequests`, `costUSD`, `contextWindow`, `maxOutputTokens`, `canonicalModel`, `provider`, `costBasis`.
- `usage.cache_creation.ephemeral_1h_input_tokens` and `…5m…` show which TTL the writes used [prompt-caching].
- `claude -p --resume` restores and reports the whole session's cost (2.1.277) [headless].
- `system/api_retry` events carry `attempt`, `max_retries`, `retry_delay_ms`, `error_status` and an `error` category including `rate_limit`, `billing_error`, `overloaded` [headless].
- Messages from `/context` and `/usage` sent as prompts arrive as ordinary assistant messages; `SDKLocalCommandOutputMessage` is not emitted [agent-sdk/typescript].

### 3.10 OpenTelemetry

Documented [monitoring-usage]. Eight metrics: `claude_code.session.count`, `lines_of_code.count` (type `added|removed`, `model`), `pull_request.count`, `commit.count`, `cost.usage` (USD), `token.usage` (type `input|output|cacheRead|cacheCreation`), `code_edit_tool.decision`, `active_time.total` (type `user|cli`). Cost and token counters are incremented after each API request and carry `model`, `query_source` (`main|subagent|auxiliary|plugin_model_complete|plugin_model_classify`), `speed`, `effort`, and attribution `agent.name`, `skill.name`, `plugin.name`, `mcp_server.name`, `mcp_tool.name` (redacted unless `OTEL_LOG_TOOL_DETAILS=1`). Events: `api_request` (cost, durations, all token kinds including `cache_creation_5m_tokens`), `api_error`, `api_refusal`, `compaction` (`pre_tokens`, `post_tokens`), `subagent_completed`, `tool_result`, and others. Prometheus export strips the `USD`, `tokens`, `s` units. `DISABLE_TELEMETRY` and `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` switch usage metrics off (Changelog 2.1.105, 2.1.120).

### 3.11 `/insights`

Not a usage counter. It is a model-run analysis (the tokens count against the user's plan or API usage) of up to 200 unseen local sessions that writes `~/.claude/usage-data/report.html` and a timestamped copy; reports follow `cleanupPeriodDays` (30 days by default). Works on any plan and provider; a recommendation of how many permission prompts auto mode could have handled was added in 2.1.281 [costs].

## 4. What Claude Code does **not** show

Observed or Documented absences: no cost or token figure in the built-in footer; no cost summary at exit; the plan limit rows do not appear without a claude.ai login (the observed session's `/usage` had only the Session block, T-MISC-01); the Stats tab and the breakdown are computed from local transcripts only, never from other devices or claude.ai; `usage` in the SDK result excludes subagents.

## 5. Craft today (code read on `14ec5d2`)

| Area | What exists | Code |
|---|---|---|
| Usage record | One `UsageRecord` per provider attempt: session, turn, runtime, provider, model, tokens, `cost_micro_usd`, `duration_ms` (request latency), time. `TokenUsage` holds input, output, cached input, reasoning. **No cache-write count** (the provider layer has `cache_write_tokens`, dropped in `to_tokens`) and the `Reported`/`Estimated` source is not stored | `craft-domain/src/entities/usage.rs`, `common.rs:49`; `craft-provider/src/types.rs:430`; `craft-runtime/src/agent/model.rs:83` |
| Price table | **None.** `CostEstimator` is an optional trait; the only implementation is a test double. The daemon's `AgentRunner::builder()` never calls `.cost_estimator(...)`, so every `cost_micro_usd` is `0`. No pricing key in `craft-config`; `ModelInfo` carries no price | `craft-runtime/src/agent/hooks.rs:12`; `craft-daemon/src/compose/stack.rs:325`; `craft-protocol/src/dto/catalog.rs:24` |
| Cost budget | Session `budgets.max_cost_micro_usd` exists in the domain and protocol (`max_cost_micros`) and the loop checks it, but without an estimator the check cannot fire. No CLI or TUI way to set it | `craft-domain/src/entities/session.rs:44`; `craft-runtime/src/agent/turn.rs:369` |
| `session.usage` | Totals, per-provider/model rows, requests, optional `children` roll-up (`include_children`); sums over the durable records. No durations, no cache writes, no lines changed, no attribution | `craft-protocol/src/methods/session_controls.rs:128,213`; `craft-daemon/src/adapters/usage.rs` |
| `session.context` | Model and source, window, max output, session cap, last request input and cached tokens, compaction strategy and threshold, last compaction. No categories | `craft-protocol/src/methods/session_controls.rs:128` |
| Category data inside the runtime | The context engine builds `system`, `messages`, `tools` and counts them (`input_tokens`, `budget_tokens`, `applied`) per request but does not persist or report the split | `craft-runtime/src/context/engine.rs:143` |
| TUI `/usage` `/cost` `/context` | One overlay with two tabs, `Context` and `Usage` (Tab switches). Context: model, window, max output, session cap, last request size and share, cached tokens, a 20-cell `█░` bar, compaction strategy, threshold as a share of the input budget, last summary, and a line saying the category breakdown is not reported. Usage: cost (flagged `no price reported for these models` when zero with requests), requests, tokens with cached share and reasoning, per-model rows. `include_children` is sent as `false` | `craft-tui/src/screens/usage.rs`; `craft-tui/src/client/controls.rs:63`; `craft-tui/src/commands/controls.rs:139-167` |
| Status segments | `context` ("N% context left", shown from 50% used, warns at the daemon's threshold or 80%), `tokens` (last turn), `cost` (the **last turn's** cost). Default list includes all three | `craft-tui/src/layouts/status.rs:74-92, 190-225, 365-385` |
| Turn summary | `completed in 4s · 1.2k in / 356 out tokens · $0.0000` from `Turn.token_usage` and `Turn.cost_usage` | `craft-tui/src/screens/conversation/blocks.rs:1176-1196` |
| Hub usage column | Cost when above zero, else tokens | `craft-tui/src/screens/agents/render.rs:39` |
| Headless result | `usage {input_tokens, output_tokens, cached_tokens?, reasoning_tokens?}`, `total_cost_usd` (the **turn's** cost, `null` without cost), `cost {currency, micros}`, `duration_ms` (wall), `num_turns` (model round trips), `permission_denials`. No `modelUsage`, no `duration_api_ms`, no session total, no `--max-budget-usd` | `craft-cli/src/commands/headless/schema.rs:259-290`; `docs/getting-started/headless.md` |
| Metrics | In-process registry with Prometheus text; `craft_provider_tokens_total{direction=input\|output}` incremented in the router and again in the agent loop; `craft_provider_estimated_cost_usd_total` is declared but **never incremented**; no OTLP export | `craft-observability/src/metrics.rs:705-730`; `craft-runtime/src/agent/model.rs:661`; `craft-provider/src/router/attempt.rs:253`; `docs/operations/monitoring.md:139-142` |
| Rate limits | The provider layer parses `retry-after`; retries are recorded as `provider.retry.scheduled` events (reason, backoff). No provider rate-limit header is read; the TUI shows no retry or wait state | `craft-provider/src/adapters/common.rs:185`; `craft-domain/src/events/execution_payloads.rs:269` |
| User status command, `/stats`, `/insights`, spinner token counter, cache warm or cold | Absent | n/a |

### Contradictions with the existing matrix

1. *Turn summary (row ~203)* said "cost empty without pricing". The code always sets `cost_usage` (`craft-server/src/mapping/turn.rs:64`), so the summary and the status segment show `$0.0000` on every turn. This is wrong data, not an empty field.
2. *`/usage` row (~126)* and *usage dialog row (~259)* listed the gap as durations, lines changed and unpriced marker. The larger gap is that **no price table exists** (so cost is always zero), and cache-write tokens are not recorded. API duration data already exists in `UsageRecord.duration_ms` but is not exposed.
3. *`pricing depends on the configured price table` (WP3 row ~448)* implied a table exists. None does (`craft-config` has no pricing key).
4. *`/usage` (`/cost`, `/stats`) as one row* hid that `/stats` is a separate Stats tab with cross-session history, and that Claude Code's `/usage` is a tab of the Settings dialog.
5. *Rate-limit and plan-limit display, usage-limit wait (rows ~260-261)* were marked n.a. and P3 together. The plan windows are account-specific, but the equivalent Craft problem (a provider 429 with `retry-after`, a daemon-owned wait that survives client exit) is not, and nothing in the TUI shows it.
6. *Prompt cache indicator (~270)* was `missing`, P3. The cache-read share already shows in the Usage tab (cached input per model), so the hit-ratio half is `partial`; warm or cold, TTL and misses remain missing.
7. *Custom status line fields (~335)* implied `cost` is a status segment equal to Claude Code's. Craft's `cost` segment shows the last turn, Claude Code's `cost.total_cost_usd` is the session total; Claude Code's built-in footer has no cost segment at all.

## 6. Differences that follow from Craft's architecture (design notes, Recommendation)

- **Sessions are durable and daemon-owned, so cost state must be too.** Claude Code keeps counters in process memory, writes them to the transcript at exit, and loses them in a crash (SDK docs describe zeroed totals after a crash). Craft already persists a record per request; session totals are always recomputable. Craft should keep the rule that the daemon, not the client, computes cost, and should expose **session-lifetime** totals, not turn totals, in every client.
- **`/clear` in Claude Code resets cost; in Craft `/clear` makes a new session.** The new session starts at zero for free, and the old one keeps its totals.
- **Sessions are equivalent (owner decision).** A child session's usage is its own; the parent's own totals never include it (`ChildrenUsage` roll-up is separate). Claude Code folds subagent spend into the parent's `total_cost_usd`. Craft should offer the roll-up as a labelled addition, not narrow or merge records.
- **Provider-agnostic cost.** Craft talks to Anthropic and OpenAI-compatible providers and gateways. Plan windows and `/usage-credits` have no equivalent. The honest equivalents are: a price table (list prices plus user overrides in configuration), per-session budgets (tokens, cost, time) already in the domain, and the provider's own rate-limit headers when present.
- **Unknown cost must be unknown.** Claude Code estimates with `costBasis: unknown` for unrecognised models. Craft's `cost_micros: u64` cannot say "unpriced" (the TUI works around it by treating a zero as unpriced); the protocol needs an explicit unpriced state before cost is shown anywhere else.

## 7. Prioritised gap list (backlog)

P0: none. Cost visibility is P1 because users hit it daily and it is currently misleading.

| # | Pri | Gap | Why | Needs |
|---|---|---|---|---|
| 1 | P1 | **Price table and `CostEstimator` in the daemon.** List prices for the known models plus `[pricing]` overrides in configuration (input, output, cache read, cache write, optional multiplier); `unpriced` when no row matches; wire into `AgentRunner`; increment `craft_provider_estimated_cost_usd_total` | Without it cost is `0`, the session cost budget is dead code and `--max-budget-usd` cannot exist | Daemon + config; test with a recorded provider response |
| 2 | P1 | **Stop showing `$0.0000`.** Make `cost_micros` carry an explicit unpriced state (or an `estimated: false` flag) in `Turn.cost_usage`, `session.usage` and the headless result; hide the turn-line cost and `cost` segment when unpriced | Wrong data on every turn today | Protocol (additive field) + TUI + CLI |
| 3 | P1 | **Session-lifetime cost in the status segment and `/usage`**, with the child-session roll-up (`include_children: true`) shown as `+ N child sessions` | Matches `cost.total_cost_usd`; subagents ship today | TUI only (daemon has `children`) |
| 4 | P1 | **Context categories.** Report system prompt, tools, instructions, skills, messages (and, when present, MCP) per request, with the auto-compact buffer; render the 20×10 grid and table; over-limit warning | `/context` parity; `/context` is the first tool users use for "why is it slow or costly" | Runtime persists the engine's split (event or session record); `session.context` gains `categories`; TUI grid |
| 5 | P1 | **Expose what is already recorded:** per-session API duration (sum of `UsageRecord.duration_ms`), wall duration, request count in `session.usage`; show them in `/usage` | Two of the four Session-block lines | Protocol (additive) + TUI |
| 6 | P1 | **Record cache-write tokens** (and 5m/1h split where the provider reports it) in `TokenUsage` and `UsageRecord`; show per-model `cache read / write` | Needed for correct Anthropic prices and for the cache lines | Domain + storage migration + provider mapping |
| 7 | P2 | Headless `result`: `modelUsage` per model (from `session.usage`), `duration_api_ms`, session-total `total_cost_usd`, `terminal_reason`, subtype `error_max_budget_usd` | Scripts and SDK parity | CLI + protocol |
| 8 | P2 | `--max-budget-usd` (and a session budget setting in config/TUI) over the existing cost budget | Needs item 1 | CLI + config |
| 9 | P2 | Rate-limit and retry visibility: render `provider.retry.scheduled` (reason, delay), read provider rate-limit headers when present (`anthropic-ratelimit-*`, `x-ratelimit-*`), show a daemon-owned "waiting for the provider until HH:MM" state that survives client exit; optional auto-continue after a long `retry-after` | The real equivalent of the 5-hour/weekly wait; Craft can be better because the wait is daemon-owned | Daemon + protocol event + TUI |
| 10 | P2 | `/stats`: cross-session and cross-day report (by day, model, workspace) from the usage records; a TUI tab with range cycling | `/stats` is an alias in Claude Code | Daemon: `usage.report`; TUI |
| 11 | P2 | `/autocompact [n]` and a window row in `/config`; show the window and buffer in `/context` | Existing missing row | Daemon: compaction threshold setting; TUI |
| 12 | P2 | Live output-token counter beside the spinner (main turn, resets per turn and after compaction), fed by per-request usage events | Visible in every turn | Daemon: usage deltas on the stream; TUI |
| 13 | P2 | Attribution of usage by agent, skill and tool/MCP server (Claude Code's `/usage` breakdown and OTel attributes); add `agent`/`skill` to usage records | Where cost goes | Domain + storage + TUI |
| 14 | P2 | User status command receives JSON including `cost`, `context_window`, `prompt_cache`, `rate_limits`-equivalent | Status line parity | TUI (WP7) + fields above |
| 15 | P2 | OpenTelemetry-style export of token and cost counters with cache kinds and model/agent attributes; remove the double count of `craft_provider_tokens_total` (router and runner both increment it; Inferred from code, verify with a test) | Operations | craft-observability |
| 16 | P3 | Prompt cache line: warm or cold, TTL, misses with likely cause | Documented in `/usage`; Craft already has per-request cached tokens | Daemon: provider cache metadata |
| 17 | P3 | Usage recommendations and the `f` fix shortcut | Needs 13; high value for cost control | Daemon + TUI |
| 18 | P3 | `/usage` and `/context` tab shape: Settings-style dialog with `Status · Config · Usage · Stats` tabs | Visual parity gate | TUI |
| 19 | P3 | Idle-return and resume hints (`/clear to save N tokens`, re-cache estimate) | Cost nudge; depends on cache metadata | TUI + daemon |
| 20 | P3 | Per-skill token estimates in `/skills`; model picker prices from the price table | Convenience | TUI |
| 21 | P3 | `/insights`-style report as a bundled skill; `/exit` cost line (optional, Claude Code has none) | Low | content |
| n.a. | | Plan bars, `/usage-credits`, `/rate-limit-options`, `/upgrade`, `/passes`, usage-credit and gateway spend rows, `Spend (UTC)`, fast-mode pricing, data-residency 1.1× | Anthropic account or product specific. Craft's equivalents are items 1, 8, 9 | |

## 8. Not verified, and why

| Item | Reason |
|---|---|
| Plan limit bars, usage-credit rows, breakdown, recommendations, Loops rows, `f` and `d`/`w` keys, the exact bar glyphs and colours, reset-label placement | Needs a claude.ai subscription session. No such session was available, and attaching to the owner's sessions is forbidden (lessons-learned §4) |
| The Stats tab layout (heatmap glyphs, chart shape) | Not captured in the earlier rounds; the observed session never opened the tab |
| The colours of the `/context` grid | The capture is monochrome text |
| Whether the Usage tab, Stats tab and `/cost` start order differ in the classic renderer from fullscreen | Documented only for fullscreen (2.1.326) |
| Wording of the "estimate may be inaccurate" note for unknown models | Earlier note; not reproduced in captures |
| Whether older Claude Code printed a cost line at exit | Not documented; version history before the changelog's first usage entries was not checked |
| The behaviour of the wait-and-continue banner, spend-limit menu, usage-credit consent prompts | Account-only |
| Whether `craft_provider_tokens_total` is really double counted (router and agent loop share one registry in the daemon) | Reasoned from `compose/providers.rs:156` and `compose/stack.rs:335`; no test run |
| Anything about Claude Code releases after 2.1.335 | Documentation snapshot date |
