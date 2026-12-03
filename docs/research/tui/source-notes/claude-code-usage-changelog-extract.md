# Claude Code changelog extract: usage, cost, stats, context, limits

Source notes for [`docs/research/tui/claude-code-usage.md`](../claude-code-usage.md).

- **Source**: <https://raw.githubusercontent.com/anthropics/claude-code/main/CHANGELOG.md>, fetched 2026-12-03. Newest entry in that file: 2.1.335. The file holds 11,283 bullet entries.
- **Label**: every entry below is **Documented** (changelog statement, quoted verbatim, version in bold). It records what the Claude Code team says it changed, not what was observed.
- **Method**: a keyword scan (usage, cost, spend, pricing, budget, stats, context, auto-compact, rate limit, usage limit, credits, status line, `rate_limits`, `context_window`, OpenTelemetry metric names, cache, token counter, `modelUsage`, `total_cost_usd`, `duration_api_ms`, `/exit`) matched 902 entries. They were sorted into the categories below. Entries that matched only on an unrelated word (memory or CPU usage, auth tokens, the WebSearch budget, Slack-bot admin pages for Claude Tag, Code Review admin pages, self-hosted runner metrics, Claude apps gateway server internals such as Postgres and IdP groups) were dropped. 600 entries are kept. Text is not reworded.
- **Surfaces**: entries tagged `[VSCode]` describe the VS Code extension. They are kept because they show how the same data is presented outside the terminal.
- **Not in the changelog**: nothing in the changelog says that `/exit` prints a cost or usage summary. What `/exit` prints is a resume hint (2.1.31, 2.1.105, 2.1.299, 2.1.317 below).

## Timeline of the `/usage` family (curated from the entries below)

| Version | Change |
|---|---|
| 0.2.108, 1.0.88 | `/cost` reporting regressions fixed. `/cost` already existed |
| 1.0.85 | Status line input gains session cost |
| 1.0.22 | SDK result field `total_cost` renamed `total_cost_usd` |
| 2.0.0 | `/usage` introduced "to see plan limits" |
| 2.0.28 | `--max-budget-usd` (SDK / print mode) |
| 2.0.64 | `/stats` shows favourite model, usage graph, streak |
| 2.1.6 | `/stats` date ranges (`r`: last 7 days, last 30 days, all time); `context_window.used_percentage` and `remaining_percentage` in the status line JSON |
| 2.1.45 | SDK `SDKRateLimitInfo` / `SDKRateLimitEvent` |
| 2.1.80 | Status line gets `rate_limits` (5-hour and 7-day `used_percentage`, `resets_at`) |
| 2.1.92 | Per-model and cache-hit breakdown in `/cost` for subscription users |
| 2.1.116 | The `Usage` tab in Settings shows 5-hour and weekly usage immediately |
| 2.1.118 | `/cost` and `/stats` merged into `/usage`; both remain as typing shortcuts that open the relevant tab |
| 2.1.144 | "extra usage" renamed "usage credits"; `/extra-usage` is now `/usage-credits` |
| 2.1.149 | `/usage` per-category breakdown: skills, subagents, plugins, MCP servers |
| 2.1.211 | `/clear` resets the session cost counter |
| 2.1.234 | Automatic continue at a usage limit; `/rate-limit-options` |
| 2.1.243 | `modelPricing` managed setting; Loops breakdown in `/usage` |
| 2.1.251 | `Prompt cache (main)` line in `/cost`; `prompt_cache` status line object; Spend limit bar behind a Claude apps gateway |
| 2.1.284 | Dollar amounts for the gateway spend limit; `/rate-limit-options` added to `/help` |
| 2.1.305 | `/usage` warnings become one-line fixes; `f` applies them |
| 2.1.312 | Usage-limit messages say "5-hour limit" instead of "session limit" |
| 2.1.326 | In fullscreen, `/usage` shows plan limit bars before session cost for subscribers; `/cost` still starts with cost |

## A. `/usage`, `/cost`, `/stats`, `/extra-usage` (`/usage-credits`), `/insights`, usage dialog and meters

131 entries.

- **2.1.335** Fixed the report URL from `/insights` not opening on Windows or when the path contains spaces
- **2.1.335** Improved `/usage` for screen readers: each limit's percentage is now read once, not twice
- **2.1.335** [VSCode] Fixed the Account & usage dialog vanishing when a permission request arrived
- **2.1.335** [VSCode] Improved the session list: you can drop a session anywhere on a group, not only on its header, and View details opens Account & usage there instead of in a chat
- **2.1.334** Fixed `/stats` leaving out today where daylight saving time skips midnight, and showing no models after switching date range while scrolled
- **2.1.334** Fixed `/insights` failing when a saved session contains a tool call with no name (anthropics/claude-code#101933)
- **2.1.333** Improved memory use in terminal sessions, in sessions that load a mod, and in `/usage` on machines with many recent sessions
- **2.1.333** [VSCode] Fixed Account & Usage showing "Anthropic Console" for an auth token
- **2.1.333** [VSCode] Fixed `/focus` answering that it isn't available, and the slash command list showing an internal command and ranking `/usage-credits` before `/usage`
- **2.1.332** Fixed resuming a session and `/stats` freezing for seconds when a transcript holds many damaged lines
- **2.1.332** Fixed keys lagging for seconds while `/stats` reads large session transcripts, also after the dialog is closed, and with debug logging on while a language server floods its stderr
- **2.1.332** Improved peak memory use and speed of `/usage` on machines with many recent sessions
- **2.1.332** [VSCode] Fixed the blocked microphone's tooltip being cut off, long addresses running out of Web Fetch rows, usage bars looking full in High Contrast, and a Thinking row jumping away when clicked
- **2.1.331** Fixed the first-run theme list showing too few themes in short windows, and /usage and other tall screens coming out garbled there
- **2.1.331** [VSCode] Fixed the spend limit message telling Team and Enterprise members to run `/usage-credits`, which can't send a request to their admin from the panel
- **2.1.330** Fixed `/stats` counting new activity in UTC days instead of your local time zone
- **2.1.329** Fixed `/usage-credits` asking Pro and Max users to log in again after opening the browser, and the link disappearing after 8 seconds if the browser doesn't open and a task stops for usage credits
- **2.1.329** Fixed `/usage` saying usage credits are off when they had run out or reached the monthly limit, and `/model` not telling Pro and Max users when that limit blocks a model that runs on usage credits
- **2.1.329** [VSCode] Fixed screen readers not announcing a permission request that arrived while the Account & Usage dialog was open until that dialog was closed
- **2.1.328** Fixed the `/usage` plugin total stopping at 2,000 tokens on 1M context models, and low token estimates in `/usage` and `/plugin` when no model is picked
- **2.1.326** Fixed `/usage-credits` saying "Request sent to your admin" when the request was refused; people who have billing access themselves are now pointed to the usage settings page
- **2.1.326** Fixed the unused part of `/usage` bars looking full in the light and ANSI themes
- **2.1.326** Changed `/usage` in fullscreen mode to show plan limit bars before session cost for subscribers; `/cost` still starts with cost
- **2.1.325** Fixed `/stats` showing an Active days total that was one day too high
- **2.1.325** Fixed `/insights` saying a report was ready when no session qualified for analysis, and writing two values into its HTML report without escaping them
- **2.1.325** Changed `/cost`, `$.session.usage()`, `--max-budget-usd` and the cost and token metrics to count a mod's `$.model.complete` and `$.model.classify` calls
- **2.1.323** Fixed `/usage` hiding limit bars for setup tokens and `CLAUDE_CODE_OAUTH_TOKEN`: it keeps the session and weekly bars and says why the rest are missing
- **2.1.323** Fixed `/usage` showing a whole-session percentage beside a subagent type's name, and saying sessions ran 8 hours when it only counts hours with requests
- **2.1.323** Changed the spend limit and 1M context errors, and `/usage-credits`, in cloud sessions and under Remote Control: they no longer give a web address
- **2.1.319** Added spend for today, this week and this month to `/usage` for developers behind a Claude apps gateway who have no spend limit, when the gateway runs this version or later
- **2.1.319** Improved the contrast of faint gray secondary text, such as hints, details in `/stats`, `/model` and `/sandbox`, and rejected-action messages
- **2.1.319** Improved `/usage` in cloud sessions: it now links to Settings → Usage on claude.ai in a case where plan limits can't be shown
- **2.1.317** Gateway: Fixed the status line and `/usage` showing a developer's own spend limit as 100% used after their group's pooled budget ran out
- **2.1.311** Fixed `/usage` never showing large prompt-cache misses under "What's contributing to your limits usage?"
- **2.1.305** Fixed `/usage` rows being cut off in narrow terminals
- **2.1.305** Improved `/usage`: each warning is now a one-line fix that names its source, and `f` applies the fixes; the same fixes appear in VS Code and `/doctor`
- **2.1.304** Improved `/usage` to say when a rate limit on usage data ends instead of "try again in a moment"
- **2.1.299** Added `/usage` warnings for max effort, workflows, always-on context and large tool results
- **2.1.299** Fixed `/usage`, the approaching-limit warning (terminal and VS Code) and the status line sometimes showing more than 100% used (anthropics/claude-code#92238)
- **2.1.296** Updated `/cost`, the status line, `--max-budget-usd` and the SDK's cost figures to price Sonnet 5.5 cache reads at $0.10 per million tokens (was $0.20)
- **2.1.295** Fixed `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` hiding the Claude apps gateway spend limit in `/usage` and the status line. The spend limit request goes to the gateway the session is signed in to
- **2.1.288** Improved the `/usage-credits` message shown to Team and Enterprise members whose organization has turned off usage credit requests
- **2.1.287** [VSCode] Fixed a user's own `/usage` or `/context` command opening the extension's dialog instead of running when picked from the command menu
- **2.1.286** Fixed `/usage` not crediting an MCP server for a tool call made while that server was still connecting or had only just connected, such as right after a restart
- **2.1.285** Fixed `/cost` and SDK `modelUsage` reporting a turn under the wrong model when the server answered a refusal with a different fallback model than the client expected
- **2.1.284** Added dollar amounts to the Claude apps gateway spend limit in `/usage` and the status line (for example "$271.40 / $500.00 spent this month") when the gateway runs this version or later; the status line's `rate_limits.spend_limit` also gains `used_usd`, `limit_usd` and `period`
- **2.1.284** Fixed repeated calls to the plan-usage endpoint after it rate-limits or rejects your login: `/usage`, `/extra-usage` and IDE usage views now back off instead of re-asking
- **2.1.284** Fixed usage-limit warnings suggesting `/upgrade` to users already on the highest Max plan; the warnings and `/upgrade` itself now point at `/usage-credits` when it is available
- **2.1.284** Improved the usage-limit wait: the limit's state and the countdown with the usage-credits option now show as one block under the prompt, and limit messages no longer repeat the countdown
- **2.1.283** Fixed the weekly Fable limit not appearing in `/usage` and the VS Code usage meters when telemetry is disabled
- **2.1.282** Fixed an unanswered Fable usage-credits prompt switching models in SDK-hosted sessions such as Claude Desktop; the turn now ends instead, and Remote Control clients now see the model-switch notice
- **2.1.282** Fixed `/model` with a full Fable model id stopping at an API error instead of opening the usage-credits prompt when the plan needs usage credits that aren't turned on yet
- **2.1.281** Added an auto mode recommendation to `/insights` that estimates how many permission prompts auto mode could have handled in your recent sessions
- **2.1.281** Improved keyboard navigation in tabbed dialogs such as `/permissions` and `/usage`: ↑/↓ move focus between the tab row and the content, and a list responds to keys only while it has focus
- **2.1.280** Fixed Ctrl+C or Ctrl+D pressed twice in most dialogs (`/model`, `/effort`, `/config`, `/status`, `/usage`, `/plugin`, `/sandbox`, `/permissions`, `/artifacts`, `/mobile`, `/login`, `/upgrade`, `/usage-credits`, `/install-github-app`, `/setup-bedrock`, `/setup-vertex`) quitting Claude Code instead of closing the dialog
- **2.1.280** Improved `/cost` cache-miss causes to name thinking mode and thinking display changes
- **2.1.277** [VSCode] Added the session's cost and token usage to the Account & usage dialog and the session manager where plan limits do not apply (Vertex, Bedrock, Foundry, API key)
- **2.1.274** Fixed error hints in Claude Desktop sessions to suggest slash commands like `/usage-credits` instead of CLI flags that cannot be used there
- **2.1.273** Fixed `/login`, `/upgrade`, and `/extra-usage` discarding earlier thinking from the conversation, which forced a full prompt-cache rewrite on the next request
- **2.1.271** Fixed fast mode under `CLAUDE_CODE_RETRY_WATCHDOG` failing the turn on a usage-credits limit, or retrying an overload at fast speed, instead of falling back to standard speed
- **2.1.269** Fixed `/insights` failing on Bedrock, Vertex, Foundry, and gateway deployments whose account can't reach the default Opus model by using the session model there instead
- **2.1.269** [VSCode] Fixed the sidebar usage meter keeping a stale per-model weekly limit row after the account loses that limit
- **2.1.269** [VSCode] Fixed the session list jumping down when the Account & usage header appeared a moment after opening the Claude side bar
- **2.1.268** Added to the Claude apps gateway: with `pricing:` set in `gateway.yaml`, signed-in Claude Code clients receive the same rates through managed settings, so `/cost` and telemetry match the spend meter
- **2.1.268** Fixed long-context 429s on Fable models showing the usage-credits consent prompt instead of the 1M-context message on Pro and Team plans
- **2.1.261** Fixed `/usage` and the VS Code usage panel dropping a model-specific weekly limit row when the usage endpoint is rate limited or when opened right after startup
- **2.1.261** [VSCode] Fixed the sidebar usage meter staying empty on a new window until the Account & usage dialog was opened, and a 0% usage limit being left out of the meter
- **2.1.260** Added a likely cause for prompt-cache misses (e.g. tool definitions or system prompt changed, idle past the TTL) to `/cost` and the status line's `prompt_cache` field
- **2.1.257** [VSCode] Added collapsible ACCOUNT & USAGE and SESSION MANAGER section headers to the session list panel, with the account email, the usage meter, and a View details link opening the usage dialog
- **2.1.257** [VSCode] Fixed the session list panel's usage meter staying blank after the panel loads; it now shows the last known usage immediately
- **2.1.251** Added a Spend limit bar to `/usage` and a `rate_limits.spend_limit` status line field for developers behind a Claude apps gateway with spend limits
- **2.1.251** Added a per-session prompt-cache line to `/cost` (hit ratio, misses, tokens re-cached, warm/cold) and a matching `prompt_cache` object for status line scripts
- **2.1.251** Fixed `/usage-credits` for Team and Enterprise members whose admin set the org's usage-credit limit to $0: it now offers to ask the admin instead of saying a cap was reached
- **2.1.248** Added `/usage-credits` for Enterprise organizations billed through AWS Marketplace, self-serve Enterprise, and Enterprise trials, so members can request a higher usage limit from their admin
- **2.1.248** Fixed rate-limit, usage, and fast-mode messages telling you to run `/usage-credits` when that command isn't available for your organization (e.g. hidden with `DISABLE_EXTRA_USAGE_COMMAND`)
- **2.1.246** Fixed `/stats` activity heatmap showing each day's activity one cell off (Sunday's count under Monday) in timezones east of UTC
- **2.1.243** Added a Loops breakdown to `/usage`: per-loop run count, total tokens, tokens per run, and last run, so runaway or chatty `/loop` tasks are easy to spot
- **2.1.243** Added `modelPricing` managed setting so an organization's contracted per-model rates and discount multiplier are used for `/cost`, the status line, and telemetry cost figures instead of list price
- **2.1.243** Fixed the status line `rate_limits` fields and `/usage` still showing a rate-limit window's pre-reset usage percentage after the window reset while the session was idle
- **2.1.239** Cost estimates (`/cost`, status line, `--max-budget-usd`) now include the 1.1× US-only-inference premium for data-residency workspaces
- **2.1.239** Fixed `/insights` echoing literal `<message>` tags in its response on some models
- **2.1.236** Fixed the Fable 5 first-time usage-credits prompt auto-selecting the fallback model after 60 seconds with no answer when using Remote Control
- **2.1.236** `/usage` now shows the usage-credits spend row for Team and Enterprise members, and shows a capped row at 0% before anything is spent
- **2.1.232** Fable 5 is offered as an advisor in `/advisor` again for organizations with Fable access, with usage-credits consent set up through `/model fable`
- **2.1.222** Fixed `/usage-credits` on Team and Enterprise showing "you've already sent a usage credit request" for members whose earlier request was dismissed, blocking them from sending a new one
- **2.1.222** Fixed `/usage` overattributing usage to MCP servers: a server's share now reflects only the requests that actually consumed its tool results, instead of every turn after any call to it
- **2.1.211** Changed `/usage-credits` to ask for confirmation before sending a request to organization admins
- **2.1.208** Changed the Fable 5 usage-credits consent prompt to start with the decline option focused
- **2.1.208** Fixed `/usage` showing stale cached bars over fresher data, and `/mcp` not reclassifying placeholder servers after config edits
- **2.1.208** `/usage` now shows your last-known usage bars with an "as of" note when the usage endpoint is rate-limited, instead of an error screen
- **2.1.207** Fixed `/usage-credits` amount inputs silently stripping malformed values (e.g. a pasted timestamp) to digits; malformed amounts are now rejected with an error, and amounts over $1,000 require a typed confirmation
- **2.1.191** Fixed `claude agents` sending builtin slash commands like `/usage` to background sessions as prompt text instead of showing a hint
- **2.1.181** Fixed `/stats` "Most active day" and daily token chart dates showing one day early in UTC-negative timezones
- **2.1.174** [VSCode] Added usage attribution to the Account & usage dialog (`/usage`) showing cache misses, long context, subagents, and per-skill/agent/plugin/MCP breakdowns over the last 24h or 7d
- **2.1.161** Fixed `/usage-credits` starting a re-login for Team and Enterprise admins instead of pointing to the organization's usage settings page
- **2.1.149** `/usage` now shows a per-category breakdown of what's driving your limits usage — skills, subagents, plugins, and per-MCP-server cost
- **2.1.149** Fixed `/insights` crashing when cached session-meta files are missing optional fields
- **2.1.144** Renamed "extra usage" to "usage credits" across CLI copy; `/extra-usage` is now `/usage-credits` (old name still works)
- **2.1.136** Fixed `/usage` weekly reset showing time of day instead of the calendar date
- **2.1.136** Fixed `/insights` crash when session history contains tool calls with malformed input fields
- **2.1.132** Fixed `/usage` Ctrl+S hanging when copying the stats screenshot to the clipboard on Linux/X11
- **2.1.132** Improved visual consistency in slash command dialogs and `/login`, `/upgrade`, `/extra-usage` dialog spacing
- **2.1.121** [VSCode] `/context` now opens a native token usage dialog
- **2.1.121** Fixed `/usage` leaking up to ~2GB of memory on machines with large transcript histories
- **2.1.121** Fixed `/usage` returning "rate limited" after a stale OAuth token — now refreshes automatically
- **2.1.121** Fixed `/usage` dialog content being clipped when no-flicker mode is off
- **2.1.120** [VSCode] `/usage` now opens the native Account & Usage dialog instead of returning plain-text session cost
- **2.1.119** Fixed `/usage` progress bars overlapping with their "Resets …" labels
- **2.1.118** Merged `/cost` and `/stats` into `/usage` — both remain as typing shortcuts that open the relevant tab
- **2.1.113** `/extra-usage` now works from Remote Control (mobile/web) clients
- **2.1.113** Fixed `/insights` crashing with `EBUSY` on Windows
- **2.1.101** Fixed `/insights` sometimes omitting the report file link from its response
- **2.1.92** Added per-model and cache-hit breakdown to `/cost` for subscription users
- **2.1.89** Fixed `/stats` undercounting tokens by excluding subagent usage, and losing historical data beyond 30 days when the stats cache format changes
- **2.1.89** `/usage` now hides redundant "Current week (Sonnet only)" bar for Pro and Enterprise plans
- **2.1.84** Stats screenshot (Ctrl+S in /stats) now works in all builds and is 16× faster
- **2.1.69** Fixed `/stats` crash when transcript files contain entries with missing or malformed timestamps
- **2.1.69** Fixed Android app crash when running local slash commands (`/voice`, `/cost`) in Remote Control sessions
- **2.1.63** Fixed local slash command output like /cost appearing as user-sent messages instead of system messages in the UI
- **2.1.50** VSCode: Added `/extra-usage` command support in VS Code sessions
- **2.1.37** Fixed an issue where /fast was not immediately available after enabling /extra-usage
- **2.1.14** [VSCode] Added `/usage` command to display current plan usage
- **2.1.6** Added date range filtering to `/stats` command - press `r` to cycle between Last 7 days, Last 30 days, and All time
- **2.1.0** Improved `/stats` output
- **2.0.64** /stats now provides users with interesting CC stats, such as favorite model, usage graph, usage streak
- **2.0.52** Fixed `/usage` command progress bars to fill up as usage increases (instead of showing remaining percentage)
- **2.0.51** Switched `/usage` back to "% used"
- **2.0.47** Improved error handling in `/usage`
- **2.0.0** /usage command to see plan limits
- **1.0.88** Fixed incorrect usage tracking in /cost.
- **0.2.108** Fixed a regression in /cost reporting

## B. Plan limits, rate limits, usage credits, reset and wait

127 entries.

- **2.1.335** [VSCode] Improved the new look: the sessions view puts sessions first with usage limits at the bottom, and the `/` menu, right-click menu, session history and Account and usage are easier to read
- **2.1.334** [VSCode] Fixed the limit-reached banner in the panel calling the weekly limit "weekly Sonnet limit" on Pro and Enterprise plans
- **2.1.334** [VSCode] Fixed the usage limit banner in the new look still saying the limit was hit after it had reset, and added a note to its warning when usage credits are on
- **2.1.333** Gateway: Added `error.details.error_code: spend_limit_reached` to the 429 for a user's reached spend limit
- **2.1.332** Fixed a usage limit being reported as reached to Remote Control, IDE and SDK clients after it had already reset
- **2.1.332** Fixed idle compaction being skipped for subscribers still well under their weekly limit
- **2.1.332** Fixed replies that start with phrases like "You've used" or "You've hit your" showing as a red usage limit error
- **2.1.330** Improved `/ultrareview`'s cost confirmation on Team and Enterprise plans: it now says how much of your monthly spend limit is left when that is less than a review usually costs
- **2.1.329** Fixed the spend limit menu showing your spend as your monthly limit and wrapping its rows under the pointer in narrow windows
- **2.1.329** Fixed `/passes` showing the wrong number of passes after a server error, and offering usage credits for sharing when no guest passes are left
- **2.1.329** [VSCode] Fixed the limit banner not saying when usage credits are in use, and the session survey covering that banner and the usage credits card
- **2.1.328** Fixed the error shown when usage credits run out mid-response, which named a rate limit
- **2.1.327** Fixed a half-typed `!` command running on an extra Enter after the usage limit menu
- **2.1.327** Changed a workflow paused at a usage limit in the terminal to stay paused after a login, until the earlier login returns or you type a prompt
- **2.1.327** Fixed a turn hanging when a mod's `$.model.complete` or `$.model.classify` call met a usage limit: the call now gets the API's error at once; mods should handle that error
- **2.1.327** Fixed messages to cloud and Remote Control sessions being reported as failed with a stale address after a timeout or rate limit; Claude now says when a message may have arrived
- **2.1.327** Fixed the spend limit menu reporting a changed limit when the server refused it
- **2.1.326** Fixed the spend limit menu removing the monthly limit without asking when Backspace and Enter were pressed as it opened
- **2.1.326** Fixed the usage limit menu erasing your draft and opening while you were typing
- **2.1.326** Fixed the automatic session recap being sent after a reply billed to usage credits; `/recap` still works
- **2.1.326** Fixed an upgrade hint appearing under an old usage limit message after the limit had reset
- **2.1.326** Fixed the effort level notice reappearing after every permission prompt or dialog, and the usage limit warning and other notices not appearing while the context warning showed
- **2.1.326** Changed "Continue automatically at usage limit" to stop with a notice, sending nothing, when your login changes or ends during the wait
- **2.1.326** [VSCode] Fixed the usage-limit banner's "Request more" button for Team and Enterprise members coming back after each press without sending anything, after you signed in again during a session
- **2.1.325** Removed "ask your admin to raise it" from spend limit and shared budget errors in cloud sessions and under Remote Control
- **2.1.323** Added an options menu (stop, switch to usage credits, upgrade) when a model needs usage credits that are turned off or used up
- **2.1.323** Fixed the "Now using usage credits" notice repeating or not showing past the weekly Fable limit when Claude Code made a quick side request on a smaller model, such as naming the session
- **2.1.323** Fixed Fable's weekly limit showing no reset time and no options menu in the terminal
- **2.1.323** Fixed a wait chosen in the usage limit menu silently moving to a later reset when its request was refused; the menu now opens
- **2.1.323** Fixed the spend limit menu offering a lower limit when your current limit couldn't be loaded
- **2.1.323** Fixed Remote Control showing nothing while Claude Code asks whether to use usage credits: the question now also shows in the Claude app
- **2.1.323** Changed workflows in the desktop app's Code tab to pause at a usage limit and continue after it resets
- **2.1.323** [VSCode] Fixed the "Buy usage credits on claude.ai" button counting as agreement to pay for Fable while usage credits were off
- **2.1.323** [VSCode] Fixed the Fable usage warning in the VS Code and JetBrains panels naming usage credits when they're off or used up
- **2.1.321** Fixed the "Draws from usage credits" note showing after a switch to Fable on Enterprise seats whose plan includes Fable
- **2.1.321** Fixed fast mode losing replies, switching models or retrying for minutes when fast serving is rate-limited, overloaded or failing; it now tries standard speed on the same model first
- **2.1.321** Fixed Claude Desktop not showing spend limit warnings behind a Claude apps gateway whose policy has no `code:` rules
- **2.1.321** Gateway: Improved spend limits on a busy replica, which now skips fewer checks and records spend sooner
- **2.1.321** Improved the Claude apps gateway's spend limit error: the reset now shows in your local time, such as "resets 4pm (America/Los_Angeles)"
- **2.1.319** Fixed Remote Control sessions still showing "Limit reached" on other devices after a usage limit was lifted outside the session
- **2.1.319** Improved the Claude apps gateway's spend limit error: it reads "spend limit reached · resets Dec 1", then `admin.blocked_message` if one is set
- **2.1.318** Fixed the "Now using usage credits" notice reappearing about every 30 seconds while a background subagent is running
- **2.1.318** Fixed workflows re-running finished agents when resumed after a usage limit
- **2.1.318** Improved "Ask your admin for more usage" in the usage limit menu to send the request in one step
- **2.1.316** Added pooled group budgets to the Claude apps gateway: one monthly budget that a group's members share, on top of each member's own limit, set with `pooled_budget` on the spend limits admin API
- **2.1.314** Fixed "Continue automatically at usage limit" continuing more than three times without a prompt from you when a task restarted itself between waits (a /goal check-in, a background or scheduled task)
- **2.1.314** Fixed sessions staying untitled when the first prompt failed (for example on a usage limit) and the conversation continued afterward
- **2.1.312** Changed usage limit messages to call the 5-hour window the "5-hour limit" instead of the "session limit"
- **2.1.312** [VSCode] Changed usage limit resets to show a clock time ("Resets at 3:10 PM") and to say "5-hour limit"
- **2.1.311** Fixed standard-context sessions stopping with "Usage credits required for 1M context" when a request ran over 200K tokens; Claude Code now compacts the conversation and continues
- **2.1.305** Added `CLAUDE_CODE_RETRY_WATCHDOG_USAGE_LIMIT_RECHECK_MS` so unattended retry mode (`CLAUDE_CODE_RETRY_WATCHDOG`) notices a usage limit that was lifted before its reset
- **2.1.304** Added a warning on Pro and Max plans when resuming an inactive conversation would use a noticeable share of your 5-hour usage limit: resume anyway, or start a new conversation and Claude can look up the previous one if you refer to it
- **2.1.302** Fixed prompt suggestions spending usage credits on models your plan pays for only with credits: they are now skipped after a reply billed to credits
- **2.1.301** Added `CLAUDE_CODE_RETRY_WATCHDOG_MAX_USAGE_LIMIT_WAIT_MS` so unattended retry mode (`CLAUDE_CODE_RETRY_WATCHDOG`) ends a request at a usage limit that resets too far away instead of waiting
- **2.1.301** Fixed a case where switching to a model with a smaller context window could spend usage credits on a summary by the previous model without asking first
- **2.1.301** [VSCode] Added a "Get more usage" link to the usage-limit banner for Pro and Max plans in the VS Code and JetBrains panels
- **2.1.300** [VSCode] Fixed fast mode staying on after usage credits ran out, which made each request be refused and re-sent; it now turns off until you turn it back on, with an error notice
- **2.1.299** Improved background agent notifications: they now say when an agent is only waiting on its own background work, got a message too late for its result, or was stopped by a usage limit
- **2.1.295** Improved headless `rate_limit_event` usage-limit warnings to say whether the account has extra usage turned on
- **2.1.292** Fixed the usage limit alert repeating once per background agent when agents failed on a limit that had already stopped the main conversation
- **2.1.292** Changed usage limit messages to write claude.ai settings links with https:// so terminals and apps can make them clickable
- **2.1.284** Added `/rate-limit-options` to `/help` and the command menu for claude.ai subscribers, so the usage-limit notices that mention it point to a command you can find
- **2.1.284** Fixed typing a message during an automatic usage-limit wait taking the wait out of the "Continue automatically at usage limit" setting's control when that turn hit the limit again
- **2.1.282** Updated the `claude-api` skill: pre-output refusal billing now links to the How refusals are billed docs, mid-stream refusals bill at normal rates, and pre-output refusals count against rate limits
- **2.1.281** Fixed fast mode retrying rate-limited requests back to back when the server sent `Retry-After: 0`
- **2.1.281** Improved Claude Desktop sign-in and usage-limit error messages to point at the app instead of terminal commands
- **2.1.277** Fixed rate-limited artifact publishes telling Claude to stop retrying; Claude is now told nothing was published and when to send the same publish again
- **2.1.274** Improved Claude apps gateway sign-in rate limit errors: `/login` now explains the refusal, and the gateway log says which limit was hit and which setting to change
- **2.1.273** Improved `/autofix-pr`: when `gh pr view` fails it now shows gh's own error (sign-in, SAML, rate limit) instead of a generic exit-code line
- **2.1.271** Improved dynamic workflows to pause when you hit your usage limit and continue automatically when it resets, instead of dropping the affected agents
- **2.1.269** Fixed `/goal` runs silently stalling after API errors, network drops, or token limits: the goal now retries with backoff, or pauses and says why, including until a usage limit resets
- **2.1.269** [VSCode] Fixed Switch account making a tab forget its dismissed usage-limit warnings when you sign back in as the same account
- **2.1.268** Improved the "Usage credits required for 1M context" message to say that usage credits turned on mid-session take effect after restarting Claude Code
- **2.1.267** Fixed the usage-limit warning flickering on and off during a session when requests for different models or modes report different limit windows
- **2.1.251** Fixed `claude --bg --model fable` on Max plans stopping to ask for usage credits while the interactive session on the same account still had Fable allowance
- **2.1.248** Fixed the `ScheduleWakeup` tool definition changing between a session and its `--resume` when the account had entered usage overage, causing a full prompt-cache miss on the resumed session's first turn
- **2.1.239** The usage-limit message shown when your monthly spend limit is already used up now also says when your session or weekly limit resets
- **2.1.239** Fixed runaway session-title syncing to Remote Control when two Claude Code processes shared one background job's state (2.1.232 regression); title updates are now deduplicated and rate-limited
- **2.1.239** [VSCode] "View usage" in the usage-limit banner now sits inline with the warning text instead of floating mid-banner
- **2.1.238** Fixed `CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION=true` not keeping prompt suggestions on when your account is near, but not over, its usage limit
- **2.1.238** Cross-session messaging: a session whose inbox drops your messages (rate limit or full queue) now tells your session, instead of the messages vanishing silently
- **2.1.234** Claude Code now continues your session automatically when a claude.ai usage limit resets; turn it off in `/config` ("Continue automatically at usage limit")
- **2.1.232** Fixed usage-limit guidance suggesting unavailable slash commands in SDK and remote sessions
- **2.1.227** Fixed feature flags being evaluated without the user's subscription tier when a session started with an expired login token, which could wrongly prompt Max plan users to enable usage credits for Fable
- **2.1.221** Fixed Team and Enterprise spend-limit message incorrectly blaming the org's monthly limit instead of your individual spend limit
- **2.1.221** Changed fast mode to report on the stream when usage credits run out mid-session, instead of failing silently
- **2.1.219** Fixed the Fable model row showing "Requires usage credits" for plans that include it, when a stale cache had baked the label in
- **2.1.216** Improved the spend limit adjustment prompt to show the server's reason when a spend limit change is rejected
- **2.1.212** Improved web search and web fetch reliability by retrying 529 errors and rate-limited requests with bounded backoff
- **2.1.200** Fixed subagents cut off by a rate limit before producing any text output returning an empty result instead of failing cleanly
- **2.1.199** Fixed subagents cut off by a rate limit or server error silently failing instead of returning their partial work to the parent
- **2.1.199** Fixed subagents reporting API errors (e.g. usage limit reached) as successful results — the error is now reported to the parent agent
- **2.1.199** Transient server rate-limit errors (429s unrelated to your usage limit) are now retried automatically with backoff for subscribers instead of failing the turn
- **2.1.196** Fixed the rate-limit warning flickering off and rate-limit telemetry being over-counted when multiple parallel requests were in flight at the moment a usage limit was hit
- **2.1.174** Fixed the "Fable 5 is now consuming usage credits" banner incorrectly showing for enterprise accounts with usage-based billing
- **2.1.172** Fixed sessions using 1M context without usage credits getting permanently stuck — the session now automatically compacts back under the standard context limit
- **2.1.166** Claude Code now retries a turn once on the fallback model when the API rejects an unexpected non-retryable error; auth, rate-limit, request-size, and transport errors still surface immediately
- **2.1.128** Fixed Remote Control showing an empty "Opening your options…" message on rate limit instead of actionable upsell options
- **2.1.119** Fixed spurious "GitHub API rate limit exceeded" hints when `gh` output contained PR titles mentioning "rate limit"
- **2.1.116** Bash tool now surfaces a hint when `gh` commands hit GitHub's API rate limit, so agents can back off instead of retrying
- **2.1.116** The Usage tab in Settings now shows your 5-hour and weekly usage immediately and no longer fails when the usage endpoint is rate-limited
- **2.1.113** Fixed compacting a resumed long-context session failing with "Extra usage is required for long context requests"
- **2.1.111** Fixed 429 rate-limit errors on Bedrock/Vertex/Foundry referencing status.claude.com (it only covers Anthropic-operated providers)
- **2.1.108** Improved error messages: server rate limits are now distinguished from plan usage limits; 5xx/529 errors show a link to status.claude.com; unknown slash commands suggest the closest match
- **2.1.105** Fixed 429 rate-limit errors showing a raw JSON dump instead of a clean message for API-key, Bedrock, and Vertex users
- **2.1.101** Improved rate-limit retry messages to show which limit was hit and when it resets instead of an opaque seconds countdown
- **2.1.98** Fixed rate-limit upsell text being hidden after message remounts
- **2.1.97** Fixed rate-limit upgrade options disappearing after context compaction
- **2.1.94** Fixed agents appearing stuck after a 429 rate-limit response with a long Retry-After header — the error now surfaces immediately instead of silently waiting
- **2.1.90** Fixed an infinite loop where the rate-limit options dialog would repeatedly auto-open after hitting your usage limit, eventually crashing the session
- **2.1.89** Fixed misleading "Rate limit reached" message when the API returned an entitlement error — now shows the actual error with actionable hints
- **2.1.84** [VSCode] Added rate limit warning banner with usage percentage and reset time
- **2.1.80** Added `rate_limits` field to statusline scripts for displaying Claude.ai rate limit usage (5-hour and 7-day windows with `used_percentage` and `resets_at`)
- **2.1.79** Fixed enterprise users being unable to retry on rate limit (429) errors
- **2.1.78** Added `StopFailure` hook event that fires when the turn ends due to an API error (rate limit, auth failure, etc.)
- **2.1.78** [VSCode] Fixed "API Error: Rate limit reached" when selecting Opus — model dropdown no longer offers 1M context variant to subscribers whose plan tier is unknown
- **2.1.75** Added 1M context window for Opus 4.6 by default for Max, Team, and Enterprise plans (previously required extra usage)
- **2.1.45** Added `SDKRateLimitInfo` and `SDKRateLimitEvent` types to the SDK, enabling consumers to receive rate limit status updates including utilization, reset times, and overage information
- **2.1.30** Fixed rate limit message showing incorrect "/upgrade" suggestion for Max 20x users when extra-usage is unavailable
- **2.1.6** Fixed rate limit warning appearing at low usage after weekly reset (now requires 70% usage)
- **2.1.6** Fixed rate limit options menu incorrectly auto-opening when resuming a previous session
- **2.0.51** To give you room to try out our new model, we've updated usage limits for Claude Code users. See the Claude Opus 4.5 blog for full details
- **2.0.51** Pro users can now purchase extra usage for access to Opus 4.5 in Claude Code
- **2.0.51** Usage limit notifications now easier to understand
- **2.0.50** Improved clarity of 5-hour session limit warning message
- **2.0.49** Improved clarity of usage limit warning message
- **2.0.11** Fixed Opus fallback rate limit errors appearing incorrectly

## C. Cost, pricing, budget

51 entries.

- **2.1.334** Added `cacheWrite5m`, `cacheWrite1h` and, for Haiku 5.5, `longPrompt` to `modelPricing`, and `cache_write_5m`, `cache_write_1h`, `long_prompt` to gateway `pricing.overrides`; old keys still work
- **2.1.331** Fixed "Ask your admin" asking to raise your own limit when your team's pooled group budget blocked you, and saying "Request sent" when an admin had approved your request in the last few minutes
- **2.1.327** Fixed `/resume` listing one session fewer than the window has room for, and a 'Resend your message' hint after most spend caps, where resending can't help
- **2.1.326** Improved the message shown when a team's pooled group budget is used up: it now says when the budget resets
- **2.1.326** Changed automatic compaction in plan mode to use the model answering you, such as Opus with `opusplan`, so it can cost more
- **2.1.321** Added Claude Fable 5.2 (`claude-fable-5-2`), now the default Fable model — 1M context, $8/$40 per Mtok with $0.20/Mtok cache reads
- **2.1.314** Fixed model IDs spelled with a dot behind an LLM gateway, such as `claude-opus-4.8`, being treated as an older model with the wrong context window, output limit, effort, thinking mode and cost
- **2.1.302** Fixed a cloud session's cost and usage restarting from zero after the session resumed in a new process
- **2.1.299** Fixed a mod that submits a prompt at the end of every turn keeping a headless run going past `--max-turns`, `--max-budget-usd`, an interrupt, or the end of the host's conversation
- **2.1.296** Fixed token counts for Haiku 5.5 and other models that take only adaptive thinking, which failed behind some gateways and were counted with budget thinking elsewhere
- **2.1.295** Fixed the Claude apps gateway's admin spend view showing a developer's old groups and group cap after their session stopped carrying groups
- **2.1.286** Fixed the Claude apps gateway's spend meter pricing 1-hour prompt cache writes at the cheaper 5-minute rate, and counting only the first model call's input tokens on streamed turns that run a server-side tool such as web search
- **2.1.284** Added Claude Sonnet 5.5 (`claude-sonnet-5-5`), now the default Sonnet model on the Anthropic API — 1M context, $2/$10 per Mtok with $0.20/Mtok cache reads
- **2.1.284** Changed retries after a dropped connection mid-response to share one budget with the rest of the request's retries, so a failing request gives up sooner
- **2.1.281** [VSCode] Fixed the session manager's cost and usage block wrapping mid-text on a narrow side bar, and showing totals from a previous login after an account switch
- **2.1.280** Added Claude Opus 5.5 (`claude-opus-5-5`), now the default Opus model — 1M context, $4/$20 per Mtok with $0.20/Mtok cache reads
- **2.1.277** Fixed a headless resume (`claude -p --resume`, the SDK, a VS Code extension window reload) starting the session's cost and usage totals at zero; headless sessions now save their totals at exit
- **2.1.274** Improved the Claude apps gateway's spend-limit check under load: it now takes one database round trip instead of four, so fewer checks time out on a busy gateway
- **2.1.273** Changed `OTEL_LOG_TOOL_DETAILS=1` to also include real agent, skill, plugin and MCP server names on cost and token metrics
- **2.1.271** Added support for a `multiplier` above 1, up to 10, in the `modelPricing` managed setting and the Claude apps gateway `pricing` block, for marked-up internal chargeback rates
- **2.1.261** Added `/skill-doctor` to show which loaded skills go unused and what they cost in context, so you can prune them
- **2.1.257** Added Claude Fable 5.1 (`claude-fable-5-1`), now the default Fable model — 1M context, $10/$50 per Mtok with $0.25/Mtok cache reads
- **2.1.251** Added `PreModelSwitch` and `PostModelSwitch` hook events (block, confirm, or annotate a model switch); `SessionStart` resume hooks now receive session staleness and the estimated re-cache cost
- **2.1.246** Fixed the status line's cost and duration resetting to zero after navigating to the agents view and back
- **2.1.243** Updated the `/model` picker and the bundled `claude-api` skill to show Sonnet 5's $2/$10 per Mtok pricing as its standard list price rather than a limited-time promo
- **2.1.239** Persistent retry mode (`CLAUDE_CODE_RETRY_WATCHDOG`) now fails immediately on organization spend-limit and out-of-credits errors instead of waiting indefinitely for a reset
- **2.1.234** Reduced the context cost of loading the built-in `claude-api` skill from ~200k+ tokens to ~25k by loading reference docs on demand
- **2.1.225** Added gateway spend-limit support to Claude Code's usage warning; the limit-reached message now names the cap, its reset time, and the operator's message (requires the gateway on 2.1.225)
- **2.1.218** Fixed gateway spend metering to price Bedrock application-inference-profile ARNs and other config-mapped upstream model IDs at the configured model's rates
- **2.1.218** Fixed a retry loop that re-sent identical doomed requests after a context-overflow error with a large thinking budget; `Ctrl+B` backgrounding now applies the same background-shell caps as other paths
- **2.1.217** Fixed `--max-budget-usd` not stopping background subagents: once the cap is reached, new spawns are denied and running background agents are halted
- **2.1.214** Fixed session cost and token telemetry double-counting on streams that emit multiple cumulative `message_delta` frames
- **2.1.212** Added a per-session cap on subagent spawns (default 200, override with `CLAUDE_CODE_MAX_SUBAGENTS_PER_SESSION`) to stop runaway delegation loops; `/clear` resets the budget
- **2.1.211** Fixed `/clear` not resetting the session cost counter — the statusline's cost now starts at $0 after `/clear`
- **2.1.197** Introducing Claude Sonnet 5: now the default model in Claude Code, with a native 1M-token context window and promotional pricing of $2/$10 per Mtok through August 31. Update to version 2.1.197 for access. https://www.anthropic.com/news/claude-sonnet-5
- **2.1.186** Fixed session cost not showing for usage-based Enterprise and Team subscribers
- **2.1.154** Fast mode on Opus 4.8 is now available at a fraction of its previous cost: 2x the standard rate for 2.5x the speed
- **2.1.154** Fixed the /model picker not showing fast mode pricing on the Default option for API (pay-as-you-go) users when fast mode is on
- **2.1.143** Added projected context cost (per-turn and per-invocation token estimates) to the `/plugin` marketplace browse pane
- **2.1.139** Added `claude plugin details <name>` to show a plugin's component inventory and projected per-session token cost
- **2.1.128** Fixed sub-agent summaries firing repeatedly while a sub-agent's transcript is static, capping worst-case token cost on idle sub-agents
- **2.1.117** OpenTelemetry: `user_prompt` events now include `command_name` and `command_source` for slash commands; `cost.usage`, `token.usage`, `api_request`, and `api_error` now include an `effort` attribute when the model supports effort levels. Custom/MCP command names are redacted unless `OTEL_LOG_TOOL_DETAILS=1` is set
- **2.1.97** Improved image handling: pasted and attached images are now compressed to the same token budget as images read via the Read tool
- **2.1.77** Fixed cost and token usage not being tracked when the API falls back to non-streaming mode
- **2.1.72** Fixed prompt cache invalidation in SDK `query()` calls, reducing input token costs up to 12x
- **2.1.32** Skill character budget now scales with context window (2% of context), so users with larger context windows can see more skill descriptions without truncation
- **2.1.31** Removed misleading Anthropic API pricing from model selector for third-party provider (Bedrock, Vertex, Foundry) users
- **2.0.30** Fixed a bug where `/context` would sometimes fail with "max_tokens must be greater than thinking.budget_tokens" error message
- **2.0.28** SDK: added --max-budget-usd flag
- **1.0.85** Status line input now includes session cost info
- **1.0.22** SDK: Renamed `total_cost` to `total_cost_usd`

## D. Context window, `/context`, auto-compact

135 entries.

- **2.1.335** Fixed `/context` listing MCP tools as deferred after the API endpoint had refused tool search
- **2.1.335** Fixed the one-time auto-compact prompt opening over a history search or menu
- **2.1.335** Improved the "Autocompact is thrashing" error to name instruction files such as CLAUDE.md when they take up more of the context than anything else
- **2.1.335** [VSCode] Fixed the context usage indicator showing full after a session went back from the 400K auto-compact window to 1M
- **2.1.335** [VSCode] Fixed `/memory` not leading to CLAUDE.md files: the Memory dialog now has an Instructions row, and Context usage no longer points to the removed `/agents`
- **2.1.334** Added an Auto-compact window row to `/config` to see and change the size that `/autocompact` sets
- **2.1.334** Fixed needless auto-compaction, or a false "Prompt is too long" error, after a response hit the output token limit before it wrote any text
- **2.1.334** Fixed `/context` drawing the compact buffer as used space when auto-compact is off
- **2.1.334** Fixed /compact and auto-compact sometimes keeping the model's draft notes in front of the conversation summary
- **2.1.334** Changed auto-compact's per-model auto setting to near 400K on most current 1M models, `-p` and SDK runs too (rolling out; on now with third-party providers or telemetry off); see `/autocompact`
- **2.1.333** Fixed reading a larger file, large MCP results, `@` mentions and `/context` hanging for 10 minutes or more when the token count request got no answer
- **2.1.333** Fixed the spinner staying on "Running SessionStart hooks…" until the turn ended after a mod's `session.compact` hook replaced an auto-compaction (anthropics/claude-code#106462)
- **2.1.332** Fixed turns ending in "Prompt is too long" after repeated auto-compaction failures when one more compaction at the context limit could have kept them going
- **2.1.332** Improved `/context`: shorter output in fullscreen, so the total is less likely to scroll off in a short window, and the legend names its unit once
- **2.1.332** Changed Claude Desktop's Code tab on Anthropic's API to ignore a `CLAUDE_CODE_AUTO_COMPACT_WINDOW` under 200K in your own settings beside a gateway address; use `/autocompact` instead
- **2.1.331** Fixed /compact and auto-compact sometimes losing part of the conversation summary when the summary quoted certain XML tags
- **2.1.331** [VSCode] Fixed the context usage indicator disappearing after an API error, "Prompt is too long", or a slash command
- **2.1.331** [VSCode] Fixed a quick double click in the panel pressing a button or row that appeared after the first click, or starting a second compaction from the context usage circle
- **2.1.330** Fixed `/context` undercounting system tools in Code Mode before Claude's first reply
- **2.1.330** Fixed the system prompt keeping the earlier model's instructions when the model was changed after `/context` but before the first message
- **2.1.330** Fixed some Claude Desktop sessions on third-party providers, other than scheduled tasks, ending a turn with "Prompt is too long" when a PDF larger than the context window followed a long conversation
- **2.1.329** Fixed sessions started from a pre-warmed process ignoring the `autoCompactWindow` setting in the project's `.claude/settings.json`
- **2.1.329** Fixed `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE` staying in effect in a running session after it is removed from settings.json
- **2.1.329** Fixed auto-scroll, the PR status badge, the auto-compact warning and the ultracode tag not following the `/config` switches that control them in a running session
- **2.1.326** Fixed the `/context` grid, API errors such as "Credit balance too low", "Waiting for API response" and retry notices, "esc to interrupt" and "Interrupted" being cut off or jumbled in narrow terminals
- **2.1.326** Improved `/autocompact` and `/scroll-speed` with a slider that shows every value, takes Home, End and (in fullscreen) clicks, and fits narrow terminals
- **2.1.325** Changed `CLAUDE_CODE_MAX_CONTEXT_TOKENS` to also set the context window of unrecognized model IDs that start with `claude-`, such as a gateway's `claude-sonnet-latest`
- **2.1.323** Fixed running `/compact` again, or after a command such as `/context`, summarizing away a message that Claude had not answered yet
- **2.1.323** Improved the Claude apps gateway's `/v1/models` to state `max_input_tokens` for models whose context window is certain on every upstream
- **2.1.323** Changed the context window assumed for a model ID that Claude Code doesn't recognize from 200K to 1M; use `/autocompact` to compact earlier, or `CLAUDE_CODE_DISABLE_1M_CONTEXT=1` to keep 200K
- **2.1.323** Changed `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE` in Anthropic-hosted cloud sessions to stop applying to auto-memory extraction and, in some sessions, to `/btw`; the main conversation still follows it
- **2.1.321** Fixed context usage estimates overcounting tool definitions when exact token counts are unavailable
- **2.1.319** Fixed `/context` sending its full visual grid to Claude on every later turn; Claude now reads only the table
- **2.1.319** Improved `/context` at the terminal so the table Claude reads stays short: each list keeps its 10 largest rows, and MCP tools that load on demand share one row per server until they're called
- **2.1.316** Fixed `/model <id>` not warning when the model isn't recognized by this version and auto-compact will assume a 200K context window
- **2.1.314** Improved `/context` speed in sessions with ten thousand or more MCP tools
- **2.1.312** Changed a subagent's `autoCompactWindow` to lower the window set by `CLAUDE_CODE_AUTO_COMPACT_WINDOW`, where it had no effect before; it still never raises that window
- **2.1.307** Fixed some "Autocompact is thrashing" errors in turns that read many PDF pages, images or other large tool results
- **2.1.307** Fixed `/autocompact` in cloud sessions going back to the default window after the session restarted
- **2.1.305** Fixed `/effort` and `/autocompact` settings not applying when the model name differed from a `modelOverrides` value by letter case or a `[1m]` tag
- **2.1.304** Fixed model switches, messages and interrupts waiting behind a context usage check in SDK and desktop sessions
- **2.1.304** Fixed `CLAUDE_CODE_AUTO_COMPACT_WINDOW=200k` silently setting a 100K window: the variable now accepts `k` and `M` suffixes like `--autocompact`, and warns when a value is out of range or ignored
- **2.1.302** Fixed `/autocompact` and `/effort` saving to the wrong model when a gateway names Opus 4 or 4.1 with a prefix, such as `anthropic/claude-opus-4-1`
- **2.1.301** Fullscreen mode: Fixed `/compact` and auto-compact briefly freezing the UI while the visible transcript is rebuilt
- **2.1.301** Improved switching to a model with a smaller context window: a conversation too long for the new model is now summarized by the previous model first
- **2.1.300** Fixed `/autocompact` warning about high token usage when you choose a smaller auto-compact window
- **2.1.296** Added `autoCompactWindow` to subagent frontmatter and `--agents` definitions, so a subagent can auto-compact earlier than the main conversation's window
- **2.1.295** Improved token counts behind a Claude apps gateway on Amazon Bedrock, which `/context` and large file reads use: the gateway now gets them from AWS's CountTokens API instead of a one-token model request. Grant `bedrock:CountTokens` to use it
- **2.1.288** Fixed long conversations failing with "Prompt is too long" instead of auto-compacting when the last reply reported zero token usage
- **2.1.288** Fixed the first request in a fresh environment or after a model switch using the built-in output limit and auto-compact window, not the server's; that request may now wait up to 1.5 seconds
- **2.1.288** Changed `/autocompact` to save the auto-compact window per model, so each model keeps its own setting when you switch
- **2.1.287** Changed Opus 4.7+ and Fable to use a 1M context window by default on Bedrock, Vertex, Foundry and the Claude apps gateway, with no `[1m]` suffix (`CLAUDE_CODE_DISABLE_1M_CONTEXT=1` keeps 200K)
- **2.1.286** Improved the model fallback notice and the autocompact-thrashing error to say when a fallback dropped the context window from 1M to 200K tokens
- **2.1.285** Fixed switching models mid-session with a `set_model` request (such as the Agent SDK's `setModel`) leaving the new model on the built-in output-token limit and auto-compact window until restart
- **2.1.285** Changed sessions behind a custom `ANTHROPIC_BASE_URL` to use the 1M context window of models that have one (Opus 4.7+, Sonnet 5+, Fable); run `/autocompact 200k` if your gateway stops at 200K
- **2.1.283** Fixed `/context` not counting MCP server instructions: they now appear as their own row and count toward the total
- **2.1.283** Changed the `/model` picker's Opus row and the Default model's name to drop "(1M context)" where Opus already has a 1M context window; the window is unchanged
- **2.1.281** Fixed `/context` total leaving out messages added since the last response; it now matches its categories and can read higher than the status line
- **2.1.281** Improved the `/` menu, `/skills`, `/context` and the `/plugin` Installed list to show skills synced from claude.ai by their short name when no other command uses it, not `anthropic-skills:<name>`
- **2.1.280** Fixed the Claude app showing a missing or stale context usage figure for Remote Control and cloud sessions right after /compact or /clear
- **2.1.280** Changed `/autocompact`'s footer hint to name ←/→, the keys that adjust other ordered values
- **2.1.273** Fixed the context meter and auto-compact counting advisor-tool turns at roughly twice their real context size, which made auto-compact fire at about half the real window
- **2.1.273** Fixed Remote Control clients attached to a Claude Desktop, VS Code or JetBrains session being refused when they ask for the session's context window usage
- **2.1.271** Fixed `--resume` dropping the 1M context window (`[1m]`) when the resumed session's model family differs from the configured default model
- **2.1.271** [VSCode] Fixed the prompt cache clock's hover text appearing only after a delay, and the auto-compact icon showing the browser's own tooltip beside its popup
- **2.1.269** Fixed sessions getting permanently stuck on "Prompt is too long" when auto-compaction had no complete earlier exchange to summarize (mostly Agent SDK sessions with very large prompts)
- **2.1.267** Fixed `/context` and other local command output rendering blank on mobile clients
- **2.1.261** Changed `/context` token counting to use a local estimate when the token-counting API is unavailable, instead of extra small-model requests
- **2.1.260** Fixed `model: fable` agents ignoring the `[1m]` tag on an `ANTHROPIC_DEFAULT_FABLE_MODEL` pin and silently running with a 200K context window
- **2.1.260** Improved auto-compact for 1M-context models: Opus and Fable sessions now compact shortly before the 1M-token limit, and recovery compaction on very large contexts no longer times out at 10 minutes
- **2.1.251** Fixed a "switch to Opus 1M for 5x more context" tip that appeared even when the current Opus model already has a 1M context window
- **2.1.247** Changed Sonnet 5's default auto-compact window to its full 1M context, so sessions on the 1M window now auto-compact at about 967K tokens instead of about 934K
- **2.1.235** Improved the context-limit error to say when auto-compact is off and point to `/config` to re-enable it
- **2.1.234** `/add-dir <path>` can now be used while Claude is working; `/add-dir`, `/autocompact`, `/theme`, `/help`, `/config` and `/advisor` dialogs open mid-turn in the fullscreen TUI
- **2.1.233** Improved apps gateway error forwarding: 400/413 errors from Vertex, Foundry, and Claude Platform on AWS upstreams now carry the upstream's own message; fixes a bug with auto-compact on apps gateway
- **2.1.223** Changed `CLAUDE_CODE_DISABLE_1M_CONTEXT` to hold every Claude model with a native 1M window to 200K via auto-compaction, not just a fixed list; a startup warning now appears when auto-compaction isn't holding the session to 200K
- **2.1.223** Changed auto-compact to keep sessions on unrecognized model IDs within the assumed context window instead of letting them grow past it; set `CLAUDE_CODE_DISABLE_UNKNOWN_MODEL_WINDOW_ENFORCEMENT=1` to restore the previous behavior
- **2.1.218** Fixed `/context` reporting stale pre-compact token usage after compacting from the message picker
- **2.1.217** Fixed auto-compact never triggering for Claude Opus 4.8 on Bedrock and `/compact` failing once over the limit
- **2.1.216** `/context` now shows an explicit warning when the conversation exceeds the context window, and a failed `/compact` displays as an error
- **2.1.208** Fixed the context window (and auto-compact indicator) briefly resetting to 200k after the CLI auto-updates, causing a false "100% context used" when resuming long-context sessions
- **2.1.196** Fixed `/context` showing 0 tokens for all tool groups on Bedrock
- **2.1.169** The "CLAUDE.md is too long" warning threshold now scales with the model's context window
- **2.1.149** Fixed `/config` exit summary reporting phantom changes to auto-compact and theme when toggling unrelated settings
- **2.1.141** Fixed `/model` in one session silently changing the autocompact threshold in other concurrent sessions
- **2.1.139** `/context all` per-skill token estimates now account for the model's tokenizer and show rounded values
- **2.1.139** `/context` now shows the providing plugin's name for plugin-sourced skills
- **2.1.132** Fixed statusline `context_window` token counts reflecting cumulative session totals instead of current context usage
- **2.1.129** Fixed `/context` dumping its rendered ASCII visualization grid into the conversation, wasting ~1.6k tokens per call
- **2.1.128** Fixed sessions on 1M-context models with a smaller autocompact window being falsely blocked with "Prompt is too long" before reaching the actual API limit
- **2.1.120** Auto-compact in auto mode now displays `auto` (lowercase, no token count) instead of a misleading token value
- **2.1.119** Fixed skills invoked before auto-compaction being re-executed against the next user message
- **2.1.117** Fixed Opus 4.7 sessions showing inflated `/context` percentages and autocompacting too early — Claude Code was computing against a 200K context window instead of Opus 4.7's native 1M
- **2.1.111** Fixed `/context` grid rendering with extra blank lines between rows
- **2.1.110** `/context`, `/exit`, and `/reload-plugins` now work from Remote Control (mobile/web) clients
- **2.1.108** Fixed Agent tool prompting for permission in auto mode when the safety classifier's transcript exceeded its context window
- **2.1.101** Fixed `/context` Free space and Messages breakdown disagreeing with the header percentage
- **2.1.97** Improved context-low warning to show as a transient footer notification instead of a persistent row
- **2.1.92** Fixed idle-return "/clear to save X tokens" hint showing cumulative session tokens instead of current context size
- **2.1.89** Fixed autocompact thrash loop — now detects when context refills to the limit immediately after compacting three times in a row and stops with an actionable error instead of burning API calls
- **2.1.86** Skill descriptions in the `/skills` listing are now capped at 250 characters to reduce context usage
- **2.1.76** Fixed auto-compaction retrying indefinitely after consecutive failures — a circuit breaker now stops after 3 attempts
- **2.1.74** Added actionable suggestions to `/context` command — identifies context-heavy tools, memory bloat, and capacity warnings with specific optimization tips
- **2.1.69** Fixed API 400 errors in forked agents (autocompact, summarization) when resuming sessions that were interrupted mid-tool-batch
- **2.1.69** Fixed memory retention in in-process teammates where the parent's full conversation history was pinned for the teammate's lifetime, preventing GC after `/clear` or auto-compact
- **2.1.69** Fixed `/context` showing identical token counts for all MCP tools from a server
- **2.1.51** Tool results larger than 50K characters are now persisted to disk (previously 100K). This reduces context window usage and improves conversation longevity.
- **2.1.50** Added `CLAUDE_CODE_DISABLE_1M_CONTEXT` environment variable to disable 1M context window support
- **2.1.50** Opus 4.6 (fast mode) now includes the full 1M context window
- **2.1.41** Fixed auto-compact failure error notifications being shown to users
- **2.1.27** Fixed /context command not displaying colored output
- **2.1.21** Fixed auto-compact triggering too early on models with large output token limits
- **2.1.20** Fixed duplicate output in some commands like `/context`
- **2.1.15** Fixed the "Context left until auto-compact" warning not disappearing after running `/compact`
- **2.1.14** Fixed a regression where the context window blocking limit was calculated too aggressively, blocking users at ~65% context usage instead of the intended ~98%
- **2.1.14** Fixed `/context` command to show the same token count and percentage as the status line in verbose mode
- **2.1.14** Fixed an issue where `/config`, `/context`, `/model`, and `/todos` command overlays could close unexpectedly
- **2.1.14** Fixed slash command autocomplete selecting wrong command when typing similar commands (e.g., `/context` vs `/compact`)
- **2.1.9** Added `auto:N` syntax for configuring the MCP tool search auto-enable threshold, where N is the context window percentage (0-100)
- **2.1.7** Fixed context window blocking limit being calculated using the full context window instead of the effective context window (which reserves space for max output tokens)
- **2.1.7** Enabled MCP tool search auto mode by default for all users. When MCP tool descriptions exceed 10% of the context window, they are automatically deferred and discovered via the MCPSearch tool instead of being loaded upfront. This reduces context usage for users with many MCP tools configured. Users can disable this by adding `MCPSearch` to `disallowedTools` in their settings.
- **2.1.6** Added `context_window.used_percentage` and `context_window.remaining_percentage` fields to status line input for easier context window display
- **2.1.0** Fixed slash commands passed as CLI arguments (e.g., `claude /context`) not being executed properly
- **2.1.0** Fixed skill token estimates in `/context` to accurately reflect frontmatter-only loading
- **2.0.74** Improved `/context` command visualization with grouped skills and agents by source, slash commands, and sorted token count
- **2.0.72** Fixed `/context` command not respecting custom system prompts in non-interactive mode
- **2.0.70** Added `current_usage` field to status line input, enabling accurate context window percentage calculations
- **2.0.65** Added context window information to status line input
- **2.0.64** Made auto-compacting instant
- **2.0.8** /context: Fix counting for thinking blocks
- **1.0.126** Enable /context command for Bedrock and Vertex
- **1.0.88** Status line input now includes `exceeds_200k_tokens`
- **1.0.86** Added /context to help users self-serve debug context issues
- **1.0.51** Increased auto-compact warning threshold from 60% to 80%
- **0.2.98** Fixed an issue where auto-compact was running twice

## E. Status line (cost, context, rate limits and related fields)

23 entries.

- **2.1.333** [VSCode] Fixed plugin panes and pop-ups: status lines changing places at each update, a new pane opening behind one whose pressed control went away, and tall pop-ups opening past their title
- **2.1.327** Fixed `/statusline` writing to `~/.claude/settings.json` when `CLAUDE_CONFIG_DIR` points to another folder
- **2.1.326** Fixed the custom status line disappearing and the screen jumping on Ctrl+C, in `!` shell mode and while pasting an image
- **2.1.326** Fixed a custom status line keeping its old width, folder and session name after a terminal resize, `/cd` or `/rename` (anthropics/claude-code#107291)
- **2.1.326** Fixed "esc to interrupt" missing beside a custom status line and showing while Esc would go to a panel or footer item
- **2.1.290** Fixed agent view losing a background session's `/loop` run count, countdown and live status line after the session enters a worktree that it creates
- **2.1.265** Fixed resumed sessions showing long model-facing recovery instructions in "background task didn't finish" notices instead of a short status line
- **2.1.234** Added a GitLab merge request badge to the footer and statusline: repos with a GitLab remote and an authenticated glab CLI show MR !N with draft/pending/green states
- **2.1.169** Fixed footer hints (e.g. "esc to interrupt") not showing for users with a custom statusline
- **2.1.153** Status line commands now receive `COLUMNS` and `LINES` environment variables so scripts can size output to the terminal width
- **2.1.145** Status line JSON input now includes GitHub repo and PR information when detected
- **2.1.141** Fixed multi-line statusline output dropping or corrupting rows when any line exceeds terminal width
- **2.1.119** Status line: stdin JSON now includes `effort.level` and `thinking.enabled`
- **2.1.111** Fixed `/clear` dropping the session name set by `/rename`, causing statusline output to lose `session_name`
- **2.1.98** Added `workspace.git_worktree` to the status line JSON input, set whenever the current directory is inside a linked git worktree
- **2.1.97** Added `refreshInterval` status line setting to re-run the status line command every N seconds
- **2.1.97** Added `workspace.git_worktree` to the status line JSON input, set when the current directory is inside a linked git worktree
- **2.1.86** Fixed statusline showing another session's model when running multiple Claude Code instances and using `/model` in one of them
- **2.1.79** Fixed custom status line showing nothing when workspace trust is blocking it
- **2.1.77** Fixed status line not updating when vim mode is toggled on or off
- **2.1.69** Added `worktree` field to status line hook commands with name, path, branch, and original repo directory when running in a `--worktree` session
- **2.1.51** Fixed a security issue where `statusLine` and `fileSuggestion` hook commands could execute without workspace trust acceptance in interactive mode.
- **2.1.47** Added `added_dirs` to the statusline JSON `workspace` section, exposing directories added via `/add-dir` to external scripts (anthropics/claude-code#26096)

## F. OpenTelemetry metrics and events (usage-related)

45 entries.

- **2.1.330** Added easel, a built-in mod that draws charts when asked and under MCP metrics results, on Pro, Max and, where available, Team and Enterprise on macOS and Linux; turn automatic charts off in `/config`
- **2.1.328** Fixed one malformed `OTEL_RESOURCE_ATTRIBUTES` entry dropping the variable's other labels from metric points, events, and spans. Now only that entry is left off
- **2.1.328** Changed subagent progress summaries in terminal sessions on the Anthropic API to be written by the default small fast model from short notes, also with telemetry off, using far fewer tokens
- **2.1.326** Added `OTEL_RESOURCE_INCLUDE_HOST` to include `host.name` and `host.id` in OpenTelemetry resource attributes (off by default)
- **2.1.326** Changed Cowork cloud sessions to hold an organization's OpenTelemetry export until the first turn; a session that gets no message now sends nothing, so `claude_code.session.count` can fall
- **2.1.323** Fixed one malformed `OTEL_RESOURCE_ATTRIBUTES` entry dropping all of that variable's attributes from the OpenTelemetry resource; the others are now kept, and `/status` names the one left off
- **2.1.321** Fixed OpenTelemetry repository attributes (`vcs.*`) missing from Claude Desktop sessions that start on a pre-started process
- **2.1.319** Fixed the OpenTelemetry `claude_code.session.count` metric counting Agent SDK `prewarm()` processes that were never claimed; a pre-started process now counts once, when it is claimed
- **2.1.318** Changed subagent progress summaries on Bedrock, Vertex, Foundry, or with telemetry off: on a cold prompt cache, one can now wait up to 5 minutes for the subagent's pending response
- **2.1.317** Added `anthropic.plan`, `anthropic.seat_type`, `anthropic.provider` and `anthropic.custom_base_url` to OTel metrics, events and spans
- **2.1.314** Changed idle compaction to also run for subscribers with telemetry turned off, and on Bedrock, Vertex, Foundry and LLM gateways once the one-hour prompt cache is on
- **2.1.302** Fixed `classifier_category` missing from OpenTelemetry `tool_decision` events for most auto mode classifier blocks, and new `tool_decision` attributes pushing out `tool_use_id`, `tool_source` and `tool_parameters` when `OTEL_LOGRECORD_ATTRIBUTE_COUNT_LIMIT` is low
- **2.1.300** Added `cache_creation_5m_tokens` and `cache_creation_1h_tokens` to the OpenTelemetry `api_request` event, splitting cache writes by lifetime
- **2.1.300** Added OpenTelemetry GenAI semantic-convention attributes to trace spans, such as `gen_ai.provider.name`, `gen_ai.conversation.id`, `gen_ai.tool.name` and `error.type`
- **2.1.274** Added `effort` attribute to the `claude_code.llm_request` OpenTelemetry trace span, matching the `api_request` event
- **2.1.274** Improved `OTEL_LOG_RAW_API_BODIES=file:<dir>` output: a new `index.jsonl` and `request_body_id` / `message.id` event attributes link each response to its request file and transcript message
- **2.1.269** Added `OTEL_METRICS_INCLUDE_REPOSITORY` to tag OpenTelemetry metrics and events with `vcs.*` repository attributes; commit events get `vcs.ref.head.*` with `OTEL_LOG_TOOL_DETAILS`
- **2.1.259** Fixed the prompt cache being invalidated when the OAuth token refreshed in sessions with telemetry disabled
- **2.1.259** Fixed OpenTelemetry metrics and events from cloud sessions missing the `user.email`, `organization.id`, and `user.account_uuid` attributes
- **2.1.246** Fixed telemetry and metrics requests to Anthropic carrying the API key configured for a third-party gateway (`ANTHROPIC_BASE_URL`); a credential is now only sent to its own host
- **2.1.246** Improved attribution of usage telemetry to your organization for workload identity federation sessions, events sent while `apiKeyHelper` runs at startup, and after a login token expired while idle
- **2.1.243** Improved attribution of usage telemetry to your organization for sessions that authenticate with `ANTHROPIC_AUTH_TOKEN` directly against the Anthropic API, so its data-handling settings apply
- **2.1.216** Fixed the Prometheus metrics endpoint (`OTEL_METRICS_EXPORTER=prometheus`) emitting invalid `# UNIT` lines
- **2.1.214** Added `message.uuid`, `client_request_id`, and `tool_source` attributes to OpenTelemetry log events for message-level correlation and tool provenance
- **2.1.214** Added `CLAUDE_CODE_OTEL_CONTENT_MAX_LENGTH` to configure the 60 KB truncation limit on OpenTelemetry content attributes
- **2.1.202** Added `workflow.run_id` and `workflow.name` OpenTelemetry attributes to telemetry emitted by workflow-spawned agents, so a workflow run's activity can be reconstructed from OTel data
- **2.1.172** Added `model` attribute to the `claude_code.lines_of_code.count` OTEL metric
- **2.1.161** `OTEL_RESOURCE_ATTRIBUTES` values are now included as labels on metric datapoints, so you can slice usage metrics by custom dimensions like team or repo
- **2.1.161** Fixed OpenTelemetry log events (`user_prompt`, `api_request`, `tool_result`, `tool_decision`) being silently dropped when emitted before telemetry initialization completed
- **2.1.152** Added the session entrypoint as an OpenTelemetry metric attribute (`app.entrypoint`, opt-in via `OTEL_METRICS_INCLUDE_ENTRYPOINT=true`)
- **2.1.145** Added `agent_id` and `parent_agent_id` attributes to `claude_code.tool` OTEL spans, and fixed trace parenting so background subagent spans nest under the dispatching Agent tool span
- **2.1.139** API requests from subagents now carry `x-claude-code-agent-id` / `x-claude-code-parent-agent-id` headers, and `claude_code.llm_request` OTEL spans include `agent_id` / `parent_agent_id` attributes
- **2.1.139** Fixed `claude_code.active_time.total` OpenTelemetry metric not being emitted in `--print` mode
- **2.1.129** The `claude_code.pull_request.count` OTel metric now counts PRs/MRs created via MCP tools, not just shell commands
- **2.1.126** `claude_code.skill_activated` OpenTelemetry event now fires for user-typed slash commands and carries a new `invocation_trigger` attribute (`"user-slash"`, `"claude-proactive"`, or `"nested-skill"`)
- **2.1.122** OpenTelemetry: numeric attributes on `api_request`/`api_error` log events are now emitted as numbers, not strings
- **2.1.120** Fixed `DISABLE_TELEMETRY` / `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` not suppressing usage metrics telemetry for API and enterprise users
- **2.1.108** Fixed subscribers who set `DISABLE_TELEMETRY` falling back to 5-minute prompt cache TTL instead of 1 hour
- **2.1.105** Fixed `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` in one project's settings permanently disabling usage metrics for all projects on the machine
- **2.1.101** Improved beta tracing to honor `OTEL_LOG_USER_PROMPTS`, `OTEL_LOG_TOOL_DETAILS`, and `OTEL_LOG_TOOL_CONTENT`; sensitive span attributes are no longer emitted unless opted in
- **2.1.85** Fixed crash when `OTEL_LOGS_EXPORTER`, `OTEL_METRICS_EXPORTER`, or `OTEL_TRACES_EXPORTER` is set to `none`
- **2.1.41** Added `speed` attribute to OTel events and trace spans for fast mode visibility
- **2.1.30** Added token count, tool uses, and duration metrics to Task tool results
- **1.0.39** New Active Time metric in OpenTelemetry logging
- **1.0.28** New attributes (terminal.type, language) in OpenTelemetry logging

## G. Headless and SDK result fields not listed above (entries on `modelUsage`, `total_cost_usd`, `duration_api_ms` and `--max-budget-usd` are in A, C and H)

1 entry.

- **2.1.283** Fixed SDK sessions losing a deferred tool call or finished tool result when a turn ended early, a held approval prompt after a worker restart, and a non-streaming fallback's `result.usage`

## H. Prompt-cache accounting and warnings

41 entries.

- **2.1.335** [VSCode] Changed the prompt cache clock in the new look to show only once the cache has likely expired or after a compaction, without a countdown
- **2.1.331** Added `gen_ai.usage.*`, `gen_ai.response.model` and `gen_ai.operation.name` to `claude_code.llm_request` trace spans; `gen_ai.usage.input_tokens` includes prompt cache tokens
- **2.1.318** Changed background subagents to move a shell command to the background after 3 minutes on all providers, so the prompt cache doesn't expire while it runs
- **2.1.314** Added idle compaction to VS Code and Claude Desktop's Code tab: a 200K+ token conversation left idle is summarized, and the summary is used on your next message if the prompt cache has expired
- **2.1.311** Fixed `/effort` not warning about a prompt cache miss in plan mode when the plan model differs from the session model
- **2.1.304** Fixed self-paced `/loop` wakeups scheduled at the 1-hour maximum firing just after the 1-hour prompt cache expired, so those wakeups no longer re-read the conversation uncached
- **2.1.302** Fixed a prompt cache miss when a tool added mid-session was loaded again through ToolSearch or after compaction
- **2.1.299** Added idle compaction in the terminal: a 200K+ token conversation left idle for about 54 minutes is compacted before its one-hour prompt cache expires, so your next message doesn't reprocess it all
- **2.1.296** [VSCode] Fixed the prompt cache clock reading warm after the panel caught up on messages late, such as after the display was off or a remote window reconnected
- **2.1.281** Fixed a session resumed after a restart during a pending permission prompt sending a different history than before, which broke the prompt cache from that point
- **2.1.281** Improved auto mode after resuming a session in a new process: the permission classifier can now reuse its earlier prompt cache instead of rewriting it
- **2.1.277** Fixed sessions continued after `/clear` (restart, `--continue`, `--resume`) missing part of their first message when a SessionStart hook printed output, causing a full prompt-cache miss
- **2.1.277** Fixed attachments recorded earlier in a conversation being re-rendered after a resume or relaunch, which dropped extended thinking and missed the prompt cache
- **2.1.275** Fixed a restored memory file's age note changing between requests after a compaction or resume, which caused prompt cache misses
- **2.1.275** [VSCode] Fixed the prompt cache clock showing too few minutes after reopening a session with a message sent while Claude was working
- **2.1.269** Fixed the prompt cache being partially invalidated on the turn after a response was cut off at the output-token limit and automatically resumed
- **2.1.269** Fixed prompt cache misses in cloud sessions by waiting briefly for server configuration before the first request
- **2.1.269** [VSCode] Fixed the footer's prompt cache clock hiding its minutes when the panel is narrow
- **2.1.269** [VSCode] Fixed the prompt cache clock and reopen notice for a session compacted after its last reply and then closed, which now reads as cold when reopened
- **2.1.267** Fixed switching models with /model re-sending every tool definition (a prompt-cache miss); commit and PR attribution text now arrives as a conversation note that updates on model changes
- **2.1.267** Fixed prompt-cache misses and dropped extended thinking when a claude.ai connector's tools change between a session and its resume
- **2.1.261** Fixed in-process agent-team teammates re-sending their first-turn tool and skill announcements on the second turn, which changed the request prefix and missed the prompt cache
- **2.1.259** Fixed blocking Stop hooks causing the turn after a block to lose the model's reasoning from that turn and, on some models, miss the prompt cache
- **2.1.257** Fixed sessions with an advisor model set missing the prompt cache on background requests (compaction, `/recap`, prompt suggestions) and re-sending the full conversation uncached each time
- **2.1.248** Added `experimental.cacheTtl` (`"5m"` or `"1h"`) to agent frontmatter: a per-agent prompt cache TTL used when no subagent TTL setting is configured
- **2.1.243** Added `promptCacheTtl` and `subagentPromptCacheTtl` settings so API-key and cloud-provider users can keep a 1-hour prompt cache on the main conversation while subagents stay at 5 minutes
- **2.1.238** Fixed the `/model` and `/effort` cache-miss warning appearing when the prompt cache had already expired
- **2.1.221** Improved Stats panel to count cache tokens in its token totals, with a breakdown by input, output, cache read, and cache write
- **2.1.152** Fixed `cache_creation_input_tokens` reporting as 0 in transcript and result usage when the API reports cache writes only via the nested `cache_creation` breakdown
- **2.1.129** Fixed 1-hour prompt cache TTL being silently downgraded to 5 minutes
- **2.1.128** Fixed sub-agent progress summaries missing the prompt cache (~3× `cache_creation` reduction)
- **2.1.108** Added `ENABLE_PROMPT_CACHING_1H` env var to opt into 1-hour prompt cache TTL on API key, Bedrock, Vertex, and Foundry (`ENABLE_PROMPT_CACHING_1H_BEDROCK` is deprecated but still honored), and `FORCE_PROMPT_CACHING_5M` to force 5-minute TTL
- **2.1.97** Fixed `--resume` cache misses and lost mid-turn input from attachment messages not being saved to the transcript
- **2.1.92** Pro users now see a footer hint when returning to a session after the prompt cache has expired, showing roughly how many tokens the next turn will send uncached
- **2.1.90** Fixed `--resume` causing a full prompt-cache miss on the first request for users with deferred tools, MCP servers, or custom agents (regression since v2.1.69)
- **2.1.89** Fixed prompt cache misses in long sessions caused by tool schema bytes changing mid-session
- **2.1.86** Improved prompt cache hit rate for Bedrock, Vertex, and Foundry users by removing dynamic content from tool descriptions
- **2.1.62** Fixed prompt suggestion cache regression that reduced cache hit rates
- **2.1.50** Fixed prompt suggestion cache regression that reduced cache hit rates
- **2.1.49** Fixed prompt suggestion cache regression that reduced cache hit rates.
- **2.1.42** Improved prompt cache hit rates by moving date out of system prompt

## I. Token counters and other usage mentions

38 entries.

- **2.1.328** Fixed the token counts on the spinner and for subagents counting a retried reply twice, missing replies that were not streamed, and standing still while Claude thinks
- **2.1.326** Fixed auto mode staying on its local classifier, which counts toward usage, because of a stale saved value, such as one from an older Claude Code
- **2.1.325** Fixed token counting on Amazon Bedrock sending the conversation to Bedrock when the `allowedProviders` managed setting does not allow it
- **2.1.325** Changed prompt suggestions in the terminal to refresh less often after 8 turns in a row started by background or scheduled tasks, saving usage until you press a key or return to the terminal
- **2.1.318** Gateway: Improved the warning when AWS CountTokens fails on Amazon Bedrock: it says Claude Code, not the gateway, counts after the 501, and points at IAM only when AWS denies access
- **2.1.317** Fixed screen readers speaking a running subagent's elapsed time and token count on every change in screen reader mode
- **2.1.307** Fixed subagent transcripts recording placeholder token usage and an empty stop reason for streamed responses
- **2.1.301** Fixed the "new task? /clear to save tokens" hint coming back right after you interrupt a response
- **2.1.299** Fixed the fullscreen "Update installed" notice being hidden behind the idle "/clear to save tokens" hint; it now shows beside the hint
- **2.1.283** Improved the compaction spinner: its timer now starts when compaction begins and it counts the summary's tokens as they stream, replacing the percentage bar
- **2.1.281** Fixed the stop reason being lost when a proxy sends a trailing usage-only frame
- **2.1.281** Changed `CLAUDE_CODE_AUTO_MODE_SERVER` to also apply on a direct Anthropic API connection: `0` opts out of the server-side auto mode classifier (the local classifier then counts toward usage), `1` opts in
- **2.1.281** Changed /workflows: each run's row leads with its status icon and elapsed time, and a narrow terminal keeps the run's name and time, dropping the agent and token counts first
- **2.1.273** Fixed sub-agents and background agents being reported as failed, with their result never delivered, when the final streamed reply omitted token usage or carried no model id
- **2.1.260** Fixed Bedrock model discovery, token counting and AWS SSO/STS credential calls failing with "unable to get local issuer certificate" when the corporate root CA is only in the OS certificate store
- **2.1.260** Improved the Claude apps gateway on Amazon Bedrock: input tokens for an aborted request are now counted with AWS's free CountTokens API (grant `bedrock:CountTokens`) instead of a one-token request
- **2.1.257** Fixed the token counter freezing or crawling after switching to another subagent's transcript, and made background subagents' and teammates' counters update live while a response streams
- **2.1.217** Fixed screen reader mode's startup announcement being cut off by the first prompt render, and the thinking status row re-rendering every few seconds to update elapsed time and token counts
- **2.1.212** Reduced token usage in inter-agent messaging: `SendMessage` bodies are no longer duplicated into replayed history and tool results
- **2.1.196** Improved `/code-review` workflow: merged five cleanup finders into one, cutting token usage by roughly 25%
- **2.1.166** Fixed a recurring "image could not be processed" error and extra token usage when an unprocessable image was sent in a session
- **2.1.122** Fixed Vertex AI `count_tokens` endpoint returning 400 errors for users behind proxy gateways
- **2.1.111** `/skills` menu now supports sorting by estimated token count — press `t` to toggle
- **2.1.98** Improved transcript entries to carry final token usage instead of streaming placeholders
- **2.1.97** Improved transcript accuracy: per-block entries now carry the final token usage instead of the streaming placeholder
- **2.1.86** Read tool now uses compact line-number format and deduplicates unchanged re-reads, reducing token usage
- **2.1.84** Token counts ≥1M now display as "1.5m" instead of "1512.6k"
- **2.1.69** Reduced token usage on multi-agent tasks with more concise subagent final reports
- **2.1.49** Improved startup performance by reducing HTTP calls for analytics token counting
- **2.1.49** Improved startup performance by batching MCP tool token counting into a single API call
- **2.1.47** Fixed spinner showing "0 tokens" counter before any tokens have been received (anthropics/claude-code#26105)
- **2.1.6** [VSCode] Fixed usage indicator not updating after manual compact
- **2.1.2** [VSCode] Fixed usage display not updating after manual compact
- **2.1.0** Fixed spinner token counter to properly accumulate tokens from subagents during execution
- **2.1.0** Improved token count display in spinner to include tokens from background agents
- **2.0.71** Bedrock: Environment variable `ANTHROPIC_BEDROCK_BASE_URL` is now respected for token counting and inference profile listing
- **2.0.64** Bedrock: Improve efficiency of token counting
- **0.2.72** Updated spinner to indicate tokens loaded and tool usage

## J. Exit, resume and idle-return hints; idle compaction

8 entries.

- **2.1.317** Improved the "Resume this session with" hint shown at exit to repeat the flags you launched with (for example `--chrome --debug`) ahead of `--resume`
- **2.1.302** Added an `Idle compaction` row to `/config` for turning idle compaction off or back on; the notices shown after an idle compaction now say how to turn it off
- **2.1.299** Added `CLAUDE_CODE_IDLE_COMPACT_MIN_TOKENS` to change idle compaction's 200K-token minimum; `"idleCompaction": false` in settings.json turns it off. Both need v2.1.290 or later
- **2.1.299** Changed the resume command printed at exit: it names the session by its ID and no longer by its name, so that nothing in a session name can run when the line is pasted
- **2.1.299** Changed the resume command printed at exit of a worktree session: it uses `-w` and `-r` if the long flags do not fit the terminal. If neither fits a kept worktree, rows above it say where to run it
- **2.1.105** Fixed "Resume this session with..." hint not printing on exit after `/resume`, `--worktree`, or `/branch`
- **2.1.84** Added idle-return prompt that nudges users returning after 75+ minutes to `/clear`, reducing unnecessary token re-caching on stale sessions
- **2.1.31** Added session resume hint on exit, showing how to continue your conversation later
