# Claude Code `/effort`: reasoning effort end to end, and craft's gaps

- Status: complete (desk study of first-party docs, API docs and changelog, plus existing hands-on captures; no new live Claude Code session was run).
- Date: 2026-12-03. Claude Code version baseline: changelog head 2.1.335; the isolated-hub captures were taken on 2.1.333.
- Changelog evidence (verbatim, 335 entries): [source-notes/claude-code-effort-changelog-extract.md](source-notes/claude-code-effort-changelog-extract.md).
- Matrix rows that came out of this study: [../../tui/claude-code-parity.md](../../tui/claude-code-parity.md) (rows tagged `Effort §n` in the Evidence column).

## 0. Method, sources and evidence labels

| Label | Meaning |
|---|---|
| **Observed** | Seen hands-on in a terminal. All Claude Code observations here come from earlier owner-run isolated-hub trials already in the repo (captures under `docs/tui/research-captures/`, journal `docs/tui/claude-code-hands-on-journal.md` T-MISC-01), version 2.1.333, model `gpt-6-luna` through a local gateway. This study ran no new Claude Code session (lessons-learned §4). |
| **Documented** | First-party page, URL cited. Pages were fetched as `.md` mirrors on 2026-12-03. |
| **Claim** | GitHub issue or blog only, not verified against a build. |
| **Inferred** | Reasoned from other evidence; stated as such. |

Sources (all fetched 2026-12-03):

- Claude Code docs, `https://code.claude.com/docs/en/<slug>.md`: `model-config`, `commands`, `settings`, `settings-reference`, `env-vars`, `cli-reference`, `interactive-mode`, `keybindings`, `sub-agents`, `skills`, `statusline`, `headless`, `hooks`, `agent-view`, `workflows`, `fast-mode`, `prompt-caching`, `errors`, `agent-sdk/typescript`, `agent-sdk/python`.
- Anthropic API docs, `https://platform.claude.com/docs/en/build-with-claude/`: `effort`, `effort-per-message`, `thinking`, `adaptive-thinking`.
- Claude Code changelog: `https://raw.githubusercontent.com/anthropics/claude-code/main/CHANGELOG.md`.
- GitHub issues `anthropics/claude-code` #33937, #80301, #34077, #65651, #30726, #49612, #50099, #49538, #93219 (search result titles and snippets only; not opened individually).
- Harness: this agent's own context (see §5.4).

Existing repo evidence reused: `docs/research/tui/claude-code-tui-features.md` §2.7, `docs/research/tui/handoff/digest-platform-partial.md` ("Model, effort, thinking and fast mode", verified 2026-12-01), `docs/tui/ux-research.md`, captures 03, 05, 08, 24, 26, 50, 51, 60, 63.

## 1. Summary

1. **`/effort` is a first-class, per-model, persisted control.** Levels `low`, `medium`, `high`, `xhigh`, `max`, plus `auto` (clear) and `status`. Without an argument it opens a slider (arrows, `Enter` saves, `s` session-only, `Tab` toggles the separate **Ultracode** setting). Documented.
2. **Effort is not "extended thinking".** On current models it is the single control for adaptive reasoning depth. It is sent as `output_config.effort` (not inside `thinking`). The fixed-budget `thinking.budget_tokens` mode survives only on Opus 4.6 and Sonnet 4.6 (behind an env var). Documented.
3. **Resolution order has five sources**, and a per-model saved level (`modelSettings`) replaced the old global `effortLevel` in 2.1.251. Documented.
4. **`ultrathink` still exists.** It adds an in-context instruction for one turn and, in the terminal prompt, raises that turn to `xhigh` (rainbow word). "think", "think hard", "think more" are no longer keywords. Documented.
5. **craft today** has one narrow slice: a session-level, durable `reasoning_effort` of `minimal|low|medium|high` set through `session.set_model` (picker or `/model <m> <effort>`), applied from the next turn. The Anthropic adapter turns it into a fixed `thinking.budget_tokens`, never `output_config.effort`. There is no `/effort`, no `xhigh`/`max`/`auto`, no per-turn effort, no per-model saved default, no `--effort`, no config key, no skill or agent-definition effort beyond a lossy mapping, no display of the level anywhere but the picker.

## 2. The `/effort` command

### 2.1 Syntax and levels

- **Documented** (`commands`, `/effort [level|auto|status|ultracode [on|off]]`): "Set the effort level: `low` to `xhigh`, `max`, or `auto`; `status` prints it. `ultracode` or `ultracode on` turns ultracode on for the session, and `ultracode off` turns it off; the `ultracode` key persists. `max` is session-only. The `on` and `off` arguments require Claude Code v2.1.284 or later. ... Works in `-p` on v2.1.205 or later."
- **Documented** (`model-config`, "Set the effort level"): "run `/effort` with no arguments to open an interactive slider, `/effort` followed by a level name to set it directly, or `/effort auto` to clear your saved level for the active model".
- **Documented**: `/effort auto` clears the saved level for the active model only; other models' entries and any top-level `effortLevel` stay (`settings-reference#modelsettings`).
- **Documented**: `/effort status` prints `Effort level: auto` (no level is sent) or `Effort level: auto (currently <level>)` (a level is still sent, for example when `maxEffortLevel` caps the model). Before 2.1.304 it printed a guessed level.
- **Documented**: Tab completion of `/effort` arguments since 2.1.335 (changelog).
- **Observed** (slash menu, capture 05): `/effort     Set the model's effort level`.
- **Claim to avoid**: older sources list only `low|medium|high`. Changelog 2.1.72 "Simplified effort levels to low/medium/high (removed max)" was later reversed: `xhigh` arrived in 2.1.111, and `max` is a valid session-only level in the current docs (issues #65651, #80301 confirm the slider reaches `max`).

### 2.2 No-argument behaviour: the slider

- **Documented**: opens an interactive slider, starting at the current effort (fixed in 2.1.147 "opening with the slider on the wrong level"). Left/Right move one level (rebindable: `effortSlider:decreaseEffort`/`increaseEffort`, 2.1.284), `Tab` toggles Ultracode (`effortSlider:toggleUltracode`), `s` applies to this session only (`effortSlider:thisSessionOnly`, 2.1.257), `Enter` and `Escape` cannot be rebound (`keybindings`, "Effort slider actions"). Mouse clicks work in fullscreen (2.1.326). Slider labels were "Speed"/"Intelligence" and became "Faster"/"Smarter" in 2.1.154. The levels above an organisation cap are not offered (`model-config`, organisation limits).
- **Observed** (journal T-MISC-01): "`/effort`: slider low…max with `Ultracode off, Tab to toggle`". No capture file of the slider exists in the repo (gap in our evidence: only the journal row).
- **Observed** (capture 24, `/model` picker, v2.1.333): `◉ xHigh effort ←/→ to adjust` above `s to use this session only · Enter to save · Esc to cancel`. Note the picker capitalises `xHigh`; the header, spinner and footer use lowercase `xhigh`.
- **Documented**: screen-reader mode renders the selector as a numbered list with a typed number (2.1.233); the slider honours "Reduce motion" (2.1.161); `/model` and `/effort` fit at about 40 columns (2.1.327); Ctrl+C or Ctrl+D pressed twice closes the dialog instead of quitting (2.1.280).

### 2.3 Persistence

- **Documented** (`model-config`): a level typed after `/effort`, or `Enter` in the slider or `/model` picker, "save the level as your default and apply it in later sessions"; `s` applies to the session only. The save is per model, under `modelSettings.<canonical-model>.effortLevel` in user settings (2.1.251; "Before v2.1.251, `/effort` wrote" the top-level `effortLevel` key). `/effort` also confirms when the chosen level will persist (2.1.162).
- **Documented**: `max` is never persisted ("Unless you set it through the `CLAUDE_CODE_EFFORT_LEVEL` environment variable, Claude Code applies `max` to the current session only"); neither `effortLevel` nor `modelSettings` accepts `max` or `ultracode` (issues #80301, #35904 report the silent discard as surprising; Claim).
- **Documented**: in a `-p` run, in the Agent SDK, in a session attached to a remote worker, and from a phone/browser through Remote Control, `/effort` applies to that session only; "The message that `/effort` prints says which happened" (`settings-reference#effortlevel`, `model-config`).
- **Documented**: concurrent sessions do not affect each other (2.1.133 "Fixed `/effort` in one session unexpectedly changing the effort level of other concurrent sessions").
- **Documented**: a background (agent-view) session keeps the effort you set across supervisor restarts; one that took its effort from settings re-reads the settings file at each restart (`agent-view`).

### 2.4 When it applies

- **Documented** (`model-config`, "When a new effort level starts"): "once `/effort` confirms the new level, the next message you send runs at that level." While Claude works, a queued message (`keep going`) is delivered after the current tool calls and runs at the new level. `/effort` itself runs immediately, not queued (since 2.1.73 "work while Claude is responding", and for third-party providers/telemetry-off since 2.1.243; before 2.1.242 it could be queued until the turn ended).
- **Documented**: the session header and statusline show the new level immediately, "even before it starts"; the prompt's effort indicator says a mid-task change "may wait for your next message" (2.1.312). The spinner, OpenTelemetry values and transcripts show "the level in force" (2.1.312).
- **Documented** (`prompt-caching#changing-effort-level`): on most models a change invalidates the prompt cache, so Claude Code asks for confirmation ("Change effort level?") while the cache is warm. On Fable 5.1 and later, Opus 5.5, Sonnet 5.5 and Haiku 5.5 (API key or subscription) it applies without asking. Not with Bedrock, Vertex, gateway, `CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS` or HIPAA.
- **Documented**: mid-turn `/model` behaves differently: after the cache warning, the new model is used from the next request in the same turn (`interactive-mode#when-claude-code-sends-what-you-queued`).

### 2.5 Interaction with the `/model` picker

- **Documented** (`commands`, `/model`): "For models that support it, use left/right arrows to adjust effort level. With no argument, opens a picker; press `s` on a row to switch for the current session only." "The new level starts with your next message at the latest. Until then, Claude can keep working at the old level, even on a new model." A source that outranks the pick (the env var) wins and the picker shows it (2.1.323 "model picker ... showing a picked effort level that `CLAUDE_CODE_EFFORT_LEVEL` overrides").
- **Documented**: arrows no longer wrap past the ends (2.1.293: wrapping "could accidentally save Low as a model's default effort"). The picker says a `max` pick is not saved (2.1.295).
- **Documented**: `/model` accepts a model argument only; there is no effort argument (`/model [model]`). craft's `/model <model> <effort>` is an extension.
- **Documented**: the effort slider appears in `/model` only "when a supported model is selected" (`model-config#check-the-effort-level-you-set`).

## 3. Per-model support, defaults, fallbacks, gateways

### 3.1 Level support per model

**Documented** (`model-config#adjust-effort-level`; levels table also in the API `effort` page):

| Model | Levels |
|---|---|
| Fable models, Opus 5.5, Sonnet 5.5, Haiku 5.5, Opus 5, Sonnet 5, Opus 4.8, Opus 4.7 | `low medium high xhigh max` |
| Opus 4.6, Sonnet 4.6 | `low medium high max` (no `xhigh`) |
| Any other model | no effort support ("Models not listed here do not support effort") |

The API page additionally lists Opus 4.5 as effort-capable (only extended-thinking model with effort; works alongside `budget_tokens`) but the Claude Code table does not. Inferred: Claude Code does not offer it. Claude Code ships capability data to the SDK: `supportsEffort`, `supportedEffortLevels`, `supportsAdaptiveThinking` on model info (changelog 2.1.49; `agent-sdk/typescript` lines 5266-5281).

### 3.2 Default level per model

**Documented** (`model-config`, resolution step 5): Fable 5.2, Opus 5.5, Sonnet 5.5 and Haiku 5.5 default to `medium`; Opus 4.7 defaults to `xhigh`; other models in the table default to `high`. An organisation can set a default effort for its default model.

- **Contradiction inside the docs** (Documented on both sides): the API `effort` page says "the API default is `high`" for Fable 5.2 and Sonnet 5.5 ("`high` is the default on the Claude API") and `medium` only for Opus 5.5 and Haiku 5.5. Claude Code applies `medium` to Fable 5.2 and Sonnet 5.5 itself. So Claude Code's default is client-chosen, not the API's.
- **Documented history** (changelog): 2.1.68 Opus 4.6 medium for Max/Team; 2.1.94 default medium to high for API-key, Bedrock/Vertex/Foundry, Team, Enterprise; 2.1.117 Pro/Max on Opus 4.6 and Sonnet 4.6 high; 2.1.154 Opus 4.8 high; 2.1.280 "Changed an effort level saved before `/effort` became per-model to no longer apply to newly released models such as Opus 5.5; they start at their default".
- **Documented**: Opus 5.5 guidance: "start at `medium` rather than carrying over the level you used on Opus 5"; "The effort scale is calibrated per model, so the same level name does not represent the same underlying value across models."

### 3.3 Switching to a model that does not support the level

- **Documented**: "If you set a level the active model does not support, Claude Code falls back to the highest supported level at or below the one you set. For example, `xhigh` runs as `high` on Opus 4.6." The statusline and hooks show the level that ran (`statusline`, `hooks`). `/effort max` is no longer denied for unknown or future model IDs (2.1.98).
- **Documented**: because levels are saved per model, a model switch uses that model's saved level, else a top-level `effortLevel` where it applies, else the model default. A level saved before 2.1.251 in the user file's top-level key keeps applying to Opus 5, Fable 5.1 and earlier but not to Opus 5.5 and later (`settings-reference#effortlevel`). Model switches from the mobile app/claude.ai keep the previous model's saved level when none is saved for the new one (2.1.332).
- **Documented**: a model with no effort support: the session header, footer and `effort.level` field (statusline, hooks) are absent; `CLAUDE_EFFORT` is unset; the picker shows no slider; the "with X effort" banner is suppressed (2.1.128).
- **Documented**: automatic fallback after a safety classifier flag keeps the effort level the flagged request ran at (2.1.287); a one-turn `ultrathink` or skill level applies to that turn only (`model-config#effort-level-after-a-fallback`).
- **Documented**: subagents and teammates on a different model than the main conversation use that model's saved level or its default, not the session's (2.1.317; `model-config#effort-level-of-subagents-and-teammates`).

### 3.4 Gateways and third-party providers

- **Documented** (`model-config#customize-pinned-model-display-and-capabilities`, `env-vars`): Claude Code enables effort by matching the model ID against known patterns, so Bedrock ARNs and custom deployments may lose it. `ANTHROPIC_DEFAULT_{OPUS,SONNET,HAIKU,FABLE}_MODEL_SUPPORTED_CAPABILITIES` and `ANTHROPIC_CUSTOM_MODEL_OPTION_SUPPORTED_CAPABILITIES` take values `effort`, `xhigh_effort`, `max_effort`, `thinking`, `adaptive_thinking`, `interleaved_thinking`. (The 2.1.84 changelog named them `..._MODEL_SUPPORTS`; the docs now say `_SUPPORTED_CAPABILITIES`. Inferred: renamed.) A `behavesAs` field in `modelOverrides` options maps an unknown newer model to a known model's capabilities and effort defaults (`settings-reference`).
- **Documented**: `CLAUDE_CODE_ALWAYS_ENABLE_EFFORT=1` sends the effort parameter even for unrecognised model IDs, except models known to reject it (Opus 4.1, Sonnet 4.5, Haiku 4.5 and earlier).
- **Documented**: gateways that reject the `effort-2025-11-24` beta value or mid-conversation system messages get a retry without them (2.1.310). An unknown 400/422 is retried unchanged and then without earlier thinking blocks (2.1.334; `CLAUDE_CODE_DISABLE_REPLAYED_THINKING_PROBE`).
- **Documented**: `maxEffortLevel` is applied client-side before each request, "so it holds on every provider, including Amazon Bedrock, Google Cloud's Agent Platform, and Microsoft Foundry". Enterprise per-role caps are server-delivered. A server 400 `Invalid effort level` after a cap makes Claude Code lower the level, retry and say which level it uses (2.1.314).
- **Documented**: the `ultrathink` turn raise does not work on Bedrock, Vertex or a Claude apps gateway; set the level instead.
- **Documented**: on Bedrock/Foundry thinking cannot always be turned off; lower effort instead. Bedrock inference-profile ARNs now get `output_config.effort` and show the effort option in `/model` (2.1.122, 2.1.70).

## 4. API mapping, thinking, Alt+T, `ultrathink`, fast mode

### 4.1 What goes on the wire

- **Documented** (API `effort`): Messages API `output_config.effort` (`low|medium|high|xhigh|max`). "With no value, the model's default level applies." Setting the model default equals omitting it. Effort is "a behavioral signal, not a strict token budget" that covers every output token (text, tool calls, thinking). "Don't pass `adaptive` as an `effort` value: `adaptive` is a thinking mode, not an effort level." Managed Agents take `effort` on the model object.
- **Documented** (API `thinking`, `adaptive-thinking`): thinking is adaptive (`thinking: {type: "adaptive"}`, or no field) on current models; effort is "the primary control". Legacy `thinking: {type: "enabled", budget_tokens}` remains for older models (Opus 4.5). Sonnet 5.5 rejects `disabled` and offers `between_tools`. Opus 5.5 returns 400 for `disabled` at every level. Opus 5 and Haiku 5.5 reject `disabled` at `xhigh`/`max`. Changing the resolved effort between requests can invalidate cache breakpoints; the beta `mid-conversation-output-config-2026-07-01` lets a `role: "system"` message with `output_config.effort` change effort mid-conversation while keeping the cache (Fable 5.x, Opus 5/5.5, Sonnet 5.5, Haiku 5.5).
- **Documented** (Claude Code): "Fable models, Sonnet 5 and later, Haiku 5.5, and Opus 4.7 and later always use adaptive reasoning. The fixed thinking budget mode and `CLAUDE_CODE_DISABLE_ADAPTIVE_THINKING` don't apply to them." On Opus 4.6 and Sonnet 4.6, `CLAUDE_CODE_DISABLE_ADAPTIVE_THINKING=1` reverts to the fixed budget set by `MAX_THINKING_TOKENS` (capped one below max output tokens, never below 1,024).
- **Documented**: with thinking turned off on the Anthropic API, Claude Code sends effort `high` instead of `xhigh`/`max` to models known not to accept that pair (Opus 5; 2.1.251). The error `Effort 'xhigh' isn't available with thinking turned off on this model` (2.1.243) tells the user `/effort high` or to unset `MAX_THINKING_TOKENS=0`. A request failing with thinking off on models that cannot turn it off is resent without that setting (2.1.334).
- **Documented**: `CLAUDE_CODE_EFFORT_LEVEL=auto|unset` makes Claude Code send no effort level at all, so the API default applies (`model-config#send-no-effort-level`).

### 4.2 Thinking toggle and display

- **Documented** (`interactive-mode`, `keybindings`): `Option+T` (macOS) / `Alt+T` toggles extended thinking for the session (`chat:thinkingToggle`, Meta+T); `Option+O`/`Alt+O` toggles fast mode (`chat:fastMode`, Meta+O). The thinking toggle "Has no effect on Opus 5.5, Sonnet 5.5, Haiku 5.5, or the Fable models, which always use extended thinking" and shows "Thinking can't be turned off" there (2.1.281). Global default: `/config` thinking mode, saved as `alwaysThinkingEnabled`; `MAX_THINKING_TOKENS=0` or `--thinking disabled` (2.1.166) disable it on the API. History: toggle was `Tab` (2.0.0), moved to `Alt+T` (2.0.72), `/config` row (2.0.67), `/t` per-prompt disable (1.0.115, Claim: not in current docs).
- **Documented**: thinking is collapsed by default; `Ctrl+O` shows the reasoning as gray italic text; interactive API sessions receive redacted thinking blocks unless `showThinkingSummaries: true` (2.1.89). All thinking tokens are billed even when collapsed.
- **Observed** (captures 08, 60; v2.1.333): spinner line `✽ Finagling… (27s · ↓ 172 tokens · thinking with xhigh effort)`. Documented (changelog): spinner status words "still thinking", "thinking more", "almost done thinking" (2.1.116), amber warm-up after 10 s (2.1.141), "deep in thought" after 45 s (2.1.271), fullscreen "Thinking for Ns" counter (2.1.152).

### 4.3 `ultrathink` and the other keywords

- **Documented** (`model-config#use-ultrathink-for-one-off-deep-reasoning`): "Include `ultrathink` anywhere in your prompt to request deeper reasoning on that turn without changing your session effort setting. Claude Code recognizes the keyword and adds an in-context instruction. Claude Code passes other phrases such as "think", "think hard", and "think more" through as ordinary prompt text and doesn't recognize them as keywords."
- **Documented**: in the terminal prompt (2.1.311+), VS Code chat box and desktop app local sessions (2.1.316+), the word turns rainbow when it can raise the turn, and the turn runs at `xhigh`. The rainbow does not show when the word is quoted, bracketed, in a path or command, or the prompt starts with `/`. Typed while Claude works, it raises the rest of that turn. It cannot raise when `CLAUDE_CODE_EFFORT_LEVEL` is below `xhigh`, `maxEffortLevel` is below `xhigh`, an org limit applies, the model lacks `xhigh`, or the provider is Bedrock/Vertex/gateway. `CLAUDE_CODE_DISABLE_ULTRATHINK=1` turns the keyword and its instruction off (2.1.316). Skills may include `ultrathink` in their content.
- **Documented history**: 0.2.44 "just say 'think' or 'think harder' or even 'ultrathink'"; 1.0.123 stopped triggering on negations ("don't think"); 2.1.68 "Re-introduced the "ultrathink" keyword to enable high effort for the next turn" (so it had been removed between 2.1.0 and 2.1.68; no removal entry exists in the changelog, Inferred from "Re-introduced"); 2.1.311 changed it to `xhigh`. Issues #34077 and #49612 (Claim) show users first got `high`, not `max`.
- **Contradiction with the existing matrix and inventory**: `claude-code-tui-features.md` §2.7 labels `ultrathink` "Claim (S27, S38). Not tested" and the matrix says "no `ultrathink` keyword" is a gap needing "Daemon: per-turn effort". It is Documented in the first-party docs and is a real, version-gated feature. It is a one-turn effort override plus an injected instruction.
- **Related, not effort**: `ultracode` (setting, `/effort ultracode`, `--effort ultracode`, slider Tab toggle) plans a dynamic workflow for each substantive task; it is separate from the level since 2.1.284. The word `ultracode` in a prompt triggers one workflow (`workflowKeywordTriggerEnabled`). craft defers workflows (lessons-learned §1), so Ultracode is out of scope here.

### 4.4 Fast mode (`/fast`, Alt+O)

- **Documented** (`fast-mode`): a high-speed configuration of the same model, "up to 2.5x faster at a higher cost per token", on Fable 5.2, Opus 5.5 and Opus 5 on the Anthropic API (Opus 4.8 and 4.7 removed). Toggle with `/fast [on|off]` (dialog: Space toggles, Enter confirms), `Alt+O`, or `"fastMode": true`. A `↯` icon appears beside the prompt. Fast mode and standard speed keep separate prompt caches. It is independent of effort ("use fast mode with a lower effort level for maximum speed"). `/fast` runs immediately while Claude works but applies from the next turn. Billed from usage credits on subscriptions.
- **Inferred**: for craft this is an Anthropic account/pricing feature (matrix `n.a.`), kept at P3. A generic "speed tier" provider option is the only portable part.

## 5. Other surfaces

### 5.1 Settings, environment, flags, SDK, frontmatter

| Surface | Detail | Source |
|---|---|---|
| `modelSettings.<model>.effortLevel` | per-model saved level (`low\|medium\|high\|xhigh`), written by `/effort` and the picker, since 2.1.251; per-model `maxEffortLevel` (2.1.267) | Documented (`settings-reference#modelsettings`) |
| `effortLevel` | top-level default for models without a saved level; legacy form in user settings (does not apply to Opus 5.5 and later); applies to every model in project/local/managed/`--settings` | Documented |
| `maxEffortLevel` | cap on every provider, any settings file; lowest cap wins; managed cap per role on Enterprise | Documented (2.1.267) |
| `ultracode`, `workflowKeywordTriggerEnabled` | workflow setting, not a level | Documented |
| `alwaysThinkingEnabled`, `showThinkingSummaries` | thinking on/off default and summary display | Documented |
| `CLAUDE_CODE_EFFORT_LEVEL` | highest priority; `low..max`, or `auto`/`unset` to send none; overrides `--effort`, `/effort`, settings, skill/subagent frontmatter | Documented |
| `CLAUDE_CODE_SUBAGENT_EFFORT` | default for subagents and workflow agents when nothing else names a level (2.1.316); not forks, forked skills, teammates | Documented |
| `CLAUDE_EFFORT` | set in Bash-tool subprocesses and hook commands (2.1.133) | Documented |
| `CLAUDE_CODE_DISABLE_ULTRATHINK`, `CLAUDE_CODE_DISABLE_ADAPTIVE_THINKING`, `CLAUDE_CODE_DISABLE_THINKING`, `MAX_THINKING_TOKENS`, `DISABLE_INTERLEAVED_THINKING`, `CLAUDE_CODE_ALWAYS_ENABLE_EFFORT`, `*_SUPPORTED_CAPABILITIES` | compatibility and capability switches | Documented |
| `--effort <level>` | `low\|medium\|high\|xhigh\|max\|ultracode`; one session; overrides `modelSettings`/`effortLevel`; also on `claude agents` (dispatch default) | Documented (`cli-reference`, `agent-view`) |
| `--thinking disabled`, `/config thinking=false` | thinking switches | Documented / changelog 2.1.166, 2.1.181 |
| `-p` / headless | `/effort <level>` works in `-p` (2.1.205+, session only), also `/model`, `/fast`; `--effort` works with print | Documented (`commands`, `headless`) |
| Agent SDK | TS `query` option `effort: 'low'..'max'`; Python `effort: EffortLevel`; `applyFlagSettings({effortLevel})` (accepts `"ultracode"`; `null` returns to the model default); `settingSources`/`"userSettings"` write saves per model; subagent definition `effort` accepts a level or an **integer**; model info `supportsEffort`, `supportedEffortLevels`; init message `effort` only for Remote Control clients | Documented (`agent-sdk/typescript`, `agent-sdk/python`) |
| Subagent frontmatter `effort:` | `low..max`, overrides session level but not the env var; Agent tool takes a per-invocation `effort` parameter (2.1.292) which survives resume; precedence: env var, parent subagent's effort or the turn's one-off level, `CLAUDE_CODE_SUBAGENT_EFFORT`, then the session level (same model only) | Documented (`sub-agents#choose-an-effort-level`) |
| Skill frontmatter `effort:` | applies to the rest of the turn the skill runs in (or the forked subagent with `context: fork`); `${CLAUDE_EFFORT}` substitution in skill content (2.1.120); ignored for skills supplied by MCP servers (`skills#skill-features-that-dont-apply`) | Documented |
| Status line | stdin JSON `effort.level` (`low..max`; the level that ran, not a skill/subagent/`ultrathink` one; absent without effort support) and `thinking.enabled`, `fast_mode` | Documented (`statusline`) |
| Hooks | `effort.level` in hook input on tool-context events; `$CLAUDE_EFFORT` | Documented (`hooks`) |
| `/status`, `/config` | `/config` has a Model row (search "effort" finds it, 2.1.330) and a Thinking mode row (Observed, capture 26: `Thinking mode  on`). `/status` content not documented for effort. | Documented / Observed |
| OpenTelemetry, transcripts | `effort` attribute on `api_request`, `cost.usage`, `token.usage`, `api_error` (2.1.117), `llm_request` span (2.1.274); transcripts record the effort on each assistant message (2.1.212); `/usage` warns about `max` effort (2.1.299) | Documented (changelog) |
| Agent view | `/effort <level>` in the dispatch input sets what new sessions start with (2.1.299); `/effort default` undoes it | Documented |
| Remote Control / VS Code / cloud | effort selectors in the phone/browser, VS Code model pill, cloud routine model picker | Documented (changelog 2.1.234, 2.1.257, 2.1.260, 2.1.312) |

### 5.2 `/code-review` shares the vocabulary

`/code-review [low|medium|high|xhigh|max|ultra]` reuses the effort words as review depth (it is a bundled skill, not the model effort). Documented (`commands`). Not part of this study's gap list.

### 5.3 Organisation caps

Documented: Enterprise per-role per-model effort limits (2.1.195) and the `maxEffortLevel` managed key (2.1.267). Levels above the cap are hidden in the picker; naming one runs at the cap; a warning goes to stderr in plain `--print`, otherwise to the debug log. craft has no such policy; session equivalence rules out parent-to-child narrowing but not an operator-level cap (Inferred; owner decision needed if wanted).

### 5.4 Harness observation

**Observed** (this agent's own context): the harness that launched this research agent passes a numeric reasoning-effort value (`10`) in the task prompt. **Inferred**: a numeric scale is what the SDK's subagent `effort: ... | number` form carries; it shows that a numeric effort exists next to the named levels. No other behaviour was observed.

## 6. UI rendering details

| Place | What is shown | Source |
|---|---|---|
| Welcome header | `<model> with <level> effort · <billing>` (for example `gpt-6-luna with xhigh effort · API Usage Billing`); suppressed when no effort support or none sent | Observed (captures 03, 50, 51); Documented (2.1.69, 2.1.128) |
| Hub header | `New sessions: <model> · <level> effort · <cwd>` | Observed (captures 62-64, 75-82) |
| Prompt indicator, narrow panes | `◉ xhigh · /effort` on the row under the rule at 60x20; the status footer "briefly shows the level set for your session" at start-up and on change | Observed (capture 51, v2.1.333); Documented (`model-config#check-the-effort-level-you-set`) |
| Spinner | `thinking with xhigh effort` as the last parenthesised field, grey ramp 246-250 | Observed (captures 08, 60) |
| Picker | `◉ xHigh effort ←/→ to adjust` | Observed (capture 24) |
| Glyphs | `○ ◐ ●` for low/medium/high with "a brief notification instead of a persistent icon" (2.1.72, Documented, since superseded); `◉` observed at `xhigh` in 2.1.333. Per-level glyph mapping beyond `◉`=`xhigh` is not observed. | Documented / Observed |
| Colour | theme overrides exist for "the effort/ultracode status badge colors" (2.1.239); `ultrathink` rainbow (2.1.311); `ultracode` plain since 2.1.282. Exact colours of the effort chip are not recorded. | Documented |
| Fullscreen header, subagent view | the viewed subagent's own effort, not the session's (2.1.222, 2.1.323); `/tasks` rows name the subagent model and effort (2.1.243, 2.1.314 doc) | Documented |
| VS Code | effort label/slider and Ultracode switch in the model pill | Documented |
| Contradiction | `docs/tui/ux-research.md` §7 says the footer never shows model or effort ("only in the header, which scrolls away"). The capture-51 narrow indicator and the 2.1.312/2.1.326 notices show an effort indicator and notice in the prompt area. Correct the UX note: the indicator is conditional (narrow panes, recent change). | Observed / Documented |

## 7. What craft has today (read on `14ec5d2`)

| Area | Fact | Code |
|---|---|---|
| Domain type | `ReasoningEffort { Minimal, Low, Medium, High }`, serde snake_case; ordered. No `xhigh`, `max`, `auto` (auto = unset `Option`). | `crates/craft-domain/src/entities/provider.rs:12` |
| Session config | `SessionConfig.reasoning_effort: Option<ReasoningEffort>`, overlay child-over-parent | `crates/craft-domain/src/entities/session.rs:142,213` |
| Capability gate | one bool `reasoning` (`supports_reasoning_effort`); no level list, no default | `provider.rs:158`; `crates/craft-provider/src/provider.rs:90` |
| Protocol | `SessionConfig.reasoning_effort` (string) is also accepted on `session.create`; `session.set_model` patch `reasoning_effort: Option<Option<String>>` ("`low`, `medium`, `high`; `null` clears"); `Session.configuration.reasoning_effort` string; `model.list` capability tag `reasoning` | `crates/craft-protocol/src/methods/session_controls.rs:46`; `dto/session.rs:81`; `dto/catalog.rs:39` |
| Application | `set_model` validates through the catalog (`reasoning_unsupported`), is idempotent, writes the session config (durable), expected-revision conflict check | `crates/craft-application/src/services/session_controls.rs:195`, `catalog.rs:260` |
| Runtime | request builder: effort from `session.config.reasoning_effort.or(profile.reasoning_effort)` only when the model supports reasoning; config is read at turn start, so a change applies from the next turn | `crates/craft-runtime/src/agent/model.rs:122`, `turn.rs:149` |
| Anthropic adapter | `thinking: {type: enabled, budget_tokens}` with budgets 1024/2048/8192/24576 capped at half of `max_tokens`, error if below 1024. Never sends `output_config.effort`, never `adaptive`. Built-in model table knows only Claude 3.x/4.x names; Opus 4.6+/5.x need an override. | `crates/craft-provider/src/adapters/anthropic/wire.rs:28,253,506` |
| OpenAI-compatible adapter | `reasoning_effort: minimal|low|medium|high` | `.../openai_compatible/wire.rs:49,214` |
| Subagent definitions | frontmatter `effort`: `low|medium|high`, with `xhigh`/`max` mapped to `high`; spawn applies the definition's effort unless the request names one; parent config is overlaid (not clamped) | `crates/craft-daemon/src/agent_definitions/parse.rs:468`; `crates/craft-application/src/services/orchestration.rs:1208` |
| TUI picker | `EFFORTS = [default, low, medium, high]`; `←/→` clamp (no wrap); row `Effort  < high >  (←/→ to adjust)`; `Applies from the next turn`; no `s` session-only (the change is already session-scoped and durable); a non-reasoning model shows `not supported` and clears the override | `crates/craft-tui/src/state/controls.rs:47`, `screens/model.rs:60-111,296` |
| TUI command | `/model [model [effort]]`; no `/effort`; success notice `Set model to X with <effort> effort; it applies from the next turn`; refusal text for unsupported reasoning | `crates/craft-tui/src/commands/controls.rs:33-110`, `dispatch/controls.rs:360,439` |
| Display | status segment `model` shows the model id only; no effort in header, footer, spinner or hub row | `crates/craft-tui/src/layouts/status.rs:171` |
| CLI | no `--effort`; `-p --model` only; `session create` has `--model` only | `crates/craft-cli/src/cli.rs:123,714` |
| Config schema | no default-effort key | `crates/craft-config` (no match) |
| Skills | no `effort` frontmatter field | `crates/craft-skills` (no match) |
| Thinking toggle | no Alt+T, `alwaysThinkingEnabled`, or thinking on/off; reasoning summaries render as a dim `∴` line; Ctrl+O expands | `crates/craft-tui/src/themes/mod.rs:851`; `screens/conversation/blocks.rs:467` |
| Hooks / status JSON | no hook runner; no user status command | matrix rows `/statusline`, hooks |
| Docs | `docs/architecture/agent-runtime.md:29`, `docs/extensions/providers.md:281`, `docs/extensions/agents.md:73`, `docs/api/requests.md:177` describe the four-level model | docs |

Finding against the existing matrix: the `/model` row is correct ("has"), the `/effort [level]` row ("partial") is right but too coarse, and the "Effort levels and `ultrathink`" row hides at least ten distinct behaviours (levels, per-model support, defaults, persistence scope, resolution order, wire format, per-turn raise, subagent/skill override, display, caps). Several matrix claims are also stale: the `/model` row says "effort ←/→" without noting it is a four-value picker that includes `default`; the thinking/fast key row bundles three keys.

## 8. Timeline (derived from the changelog extract)

Versions as in `source-notes/claude-code-effort-changelog-extract.md`. Entry text is verbatim there.

| Version | Change |
|---|---|
| 0.2.44 | "think", "think harder", "ultrathink" keywords introduced for thinking mode |
| 1.0.115 | `/t` disables thinking in a prompt; richer thinking display |
| 1.0.123 | keywords no longer trigger on negation ("don't think") |
| 2.0.0 | Tab toggles thinking (sticky) |
| 2.0.67, 2.0.72 | thinking default on for Opus 4.5; config moved to `/config`; toggle moved from Tab to Alt+T |
| 2.1.36 | fast mode for Opus 4.6 |
| 2.1.49 | SDK model info gains `supportsEffort`, `supportedEffortLevels` |
| 2.1.68 | Opus 4.6 default medium for Max/Team; "ultrathink" re-introduced |
| 2.1.69 | effort shown in the logo and spinner ("with low effort") |
| 2.1.72 | levels simplified to low/medium/high (max removed) with `○ ◐ ●`; `/effort auto` resets |
| 2.1.73 | `/effort` works while Claude is responding |
| 2.1.76 | `/effort` slash command added |
| 2.1.80 | `effort` frontmatter for skills and slash commands; `/effort` shows what auto resolves to |
| 2.1.94 | default medium to high for API key, 3P, Team, Enterprise |
| 2.1.111 | `xhigh` added (Opus 4.7); `/effort` opens an interactive slider |
| 2.1.117 | OTel `effort` attribute; Opus/Sonnet 4.6 default high for Pro/Max |
| 2.1.119, 2.1.120, 2.1.133 | status line `effort.level`; `${CLAUDE_EFFORT}`; hook `effort.level` and `$CLAUDE_EFFORT` |
| 2.1.142-2.1.143 | `claude agents --effort`; background sessions keep effort |
| 2.1.154 | Opus 4.8 default high; slider labels "Faster"/"Smarter" |
| 2.1.160 | `ultracode` keyword replaces `workflow` |
| 2.1.162 | `/effort` confirms persisted default |
| 2.1.195 | Enterprise per-role effort caps |
| 2.1.203 | `--effort ultracode` |
| 2.1.205 | `/effort` in `-p` |
| 2.1.212, 2.1.214, 2.1.243 | transcript records effort; subagent status line; `/tasks` shows subagent effort |
| 2.1.251 | `/effort` saves per model (`modelSettings`) |
| 2.1.257 | `s` in `/effort` = this session only |
| 2.1.260 | cache preserved on effort change (Fable 5.1) |
| 2.1.267 | `maxEffortLevel` setting |
| 2.1.280 | pre-per-model saved level no longer applies to new models |
| 2.1.284 | Ultracode becomes its own toggle; slider keybindings |
| 2.1.292 | Agent tool `effort` parameter |
| 2.1.304 | `/effort status` stops guessing when no level is sent |
| 2.1.311 | `ultrathink` raises the turn to `xhigh`, rainbow only where it works |
| 2.1.316 | `CLAUDE_CODE_DISABLE_ULTRATHINK`, `CLAUDE_CODE_SUBAGENT_EFFORT` |
| 2.1.317 | subagents on another model use that model's level |
| 2.1.335 | Tab completion for `/effort` arguments |

## 9. Gap list (craft work needed, prioritised)

Needs: D = daemon/protocol, P = provider crate, T = TUI, C = CLI, S = skills/agents. Session equivalence applies: a child's effort is never clamped to its parent's.

**P0**: none. Effort is not a daily core interaction.

**P1 (expected by Claude Code users)**

1. **G1. Wire effort correctly for Anthropic (P).** Send `output_config.effort` (`low|medium|high|xhigh|max`) and use adaptive thinking for models that always adapt; keep `budget_tokens` only for models that need it. Today craft sends a fixed budget, which is wrong for Opus 4.7+, Fable, Sonnet 5+ and Haiku 5.5. Add the `effort-2025-11-24` beta handling and a retry without it for gateways. Needs a model capability table that carries supported levels and the default (G2).
2. **G2. Level model and per-model capabilities (D+P).** Replace `ReasoningEffort {Minimal..High}` by a protocol/domain enum covering `low medium high xhigh max` (keep `minimal` for OpenAI-compatible mapping) and extend `ModelCapabilities`/`model.list` with `supported_effort_levels` and `default_effort`. Add "fall back to the highest supported level at or below" when the session level is unsupported (instead of today's hard `reasoning_unsupported` error), and an `auto` value (send nothing).
3. **G3. `/effort` command and slider (T).** `/effort [level|auto|status]`, no-argument slider with the levels the model supports, current level preselected, no wrap, hint row; Tab completion; busy-time (runs immediately, applies from the next turn). Reuse `session.set_model`.
4. **G4. Show the level (T).** Effort in the status line (new segment `effort`), the spinner suffix `thinking with <level> effort`, and the hub's "new sessions" line; hidden when the model has no effort. Evidence: captures 03, 08, 51, 60, 62.
5. **G5. Persisted per-model default (D+C).** A config key or user preference storing a level per model (daemon-owned, readable by every client) with a precedence order modelled on Claude Code's (env var, session pick, launch flag, saved, model default). Define `max` as session-only. This is the daemon half of "Enter saves, `s` session only"; the TUI picker then gains the two confirmations.
6. **G6. `--effort` and `CRAFT_EFFORT_LEVEL` (C).** `craft --effort`, `craft -p --effort`, `session create --effort`, an env var with the highest priority and `auto`/`unset`. CLI parity row `--effort`.
7. **G7. Agent-definition and Agent-tool effort (S+D).** Stop collapsing `xhigh`/`max` to `high` in `parse.rs`; carry the full level; add a per-spawn `effort` argument to the delegate tool; add `CRAFT_SUBAGENT_EFFORT`-style default. Apply "different model than the main conversation uses that model's default" only if the owner wants it (Inferred: with session equivalence a child inherits the parent's effort unless it sets its own).

**P2 (nice to have)**

8. **G8. One-turn raise: `ultrathink` (D+T).** Per-turn effort override on `turn.start` (session config unchanged), an injected instruction, `xhigh` where supported, rainbow highlight where it can apply, a disable switch. Requires G2 and G1. Keyword detection must ignore quotes, paths, commands, `/` prompts and non-human input.
9. **G9. Skill `effort:` frontmatter and `${CRAFT_EFFORT}` substitution (S).** Turn-scoped override while the skill runs. `craft-skills` has no field today.
10. **G10. Effort in hooks and status JSON (D).** `effort.level` and an environment variable for tool subprocesses, once hooks and a status command exist (matrix rows `/statusline`, hooks).
11. **G11. Thinking controls (D+T).** Alt+T toggle and a `thinking` session option (on/off), `showThinkingSummaries`-style display setting, "can't be turned off" notice on always-adaptive models, `MAX_THINKING_TOKENS` equivalent. Needs a thinking-config field in `GenerationParams`.
12. **G12. Cache-aware change prompt (D+T).** On models where effort changes invalidate the cache, ask before applying while the cache is warm; skip on models where it is preserved. Needs cache-warmth data (`session.context` already carries cache stats) and per-model flags.
13. **G13. Effort caps (D).** An operator `maxEffortLevel` in daemon config applied before each request, per model; picker hides higher levels. Decide first whether craft wants an operator cap at all.
14. **G14. Telemetry and records (D).** Record the level in effect on each assistant message and request span (Claude Code does since 2.1.212 and 2.1.117).
15. **G15. Mid-conversation effort without cache loss (P).** Adopt the beta `mid-conversation-output-config` system-message form for models that support it.

**P3**

16. **G16. Fast mode (`/fast`, Alt+O).** Anthropic speed tier; at most a generic provider "speed" option. Keep `n.a.`.
17. **G17. Gateway capability overrides.** `supported_capabilities` per model in provider config for `effort`, `xhigh_effort`, `max_effort`, `thinking`, `adaptive_thinking` (craft already has `model_capabilities` overrides; extend them).
18. **G18. Ultracode.** Out of scope until workflows land (Wave 7, deferred).

Doc fixes that belong with the work: `docs/extensions/agents.md:73`, `docs/extensions/providers.md:281`, `docs/api/requests.md:177`, `docs/architecture/agent-runtime.md:29`, the `/effort` text in `docs/tui/claude-code-parity.md` and the footer remark in `docs/tui/ux-research.md` §7.

## 10. What could not be verified

- No live Claude Code session was driven. The slider's exact layout, its colours and the per-level glyphs beyond `◉` at `xhigh` are not captured; only the journal line for T-MISC-01 and the `/model` picker capture exist. A follow-up trial in the isolated hub (started by the owner) should capture `/effort`, `/effort status`, `ultrathink` rainbow, the "Change effort level?" cache dialog and the 40-column indicator.
- The observed header said `xhigh effort` on a custom gateway model. Why a non-Anthropic model id showed an effort level (a pinned capability, a settings level or the forced default) is Inferred, not established.
- Behaviours dated by version (for example 2.1.284 Ultracode toggle) come from the docs' version notes and the changelog, not from running those builds.
- GitHub issues were read as search snippets; their reproduction was not checked.
- The `/status` panel's effort content is undocumented and was not seen.
- The `thinking`-off compatibility matrix per model (which models reject `disabled` at which level) is taken from the API docs; the lists change per model release.
