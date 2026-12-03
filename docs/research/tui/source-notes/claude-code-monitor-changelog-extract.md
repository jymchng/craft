# Claude Code CHANGELOG extract: Monitor, background tasks and related behaviour

Source: `https://raw.githubusercontent.com/anthropics/claude-code/main/CHANGELOG.md`, fetched
2026-12-03 (top entry 2.1.335, 12,637 lines). Extracted with a case-insensitive match on
`monitor`, `TaskStop`, `TaskOutput`, `KillShell`, `BashOutput`,
`background (task|shell|bash|command|process)`, `ctrl+b` and `run_in_background`; unrelated matches
(Azure Monitor, multi-monitor setups, Cloud Monitoring, CloudWatch) were dropped. Entries are
quoted verbatim, newest version first. Used by `docs/research/tui/claude-code-monitor.md`.

| Version | Entry (verbatim) |
|---|---|
| 2.1.335 | Fixed resumed sessions, also in VS Code, showing "Background shell command didn't finish" for a Monitor that had expired or ended by itself |
| 2.1.335 | [VSCode] Fixed typing being lost after closing an agent's transcript or a background command's output in the new look, and the plan card's hint saying "Esc to cancel" when Escape sends your comments |
| 2.1.335 | [VSCode] Fixed most background tasks, such as dev servers, running on in Windows after their chat was closed or the window reloaded between turns |
| 2.1.334 | [VSCode] Improved background work in the new look: a Show output link opens live output and Stop, rows name the command, and monitor events show the line caught |
| 2.1.334 | [Claude Code on the web] Fixed some background tasks in a self-hosted session still counting as running after the session lost its runner; most now show "Not connected" |
| 2.1.334 | [Claude Code on the web] Fixed archiving a cloud session sometimes stopping its background tasks without asking; Archive now usually asks first when one is still running |
| 2.1.333 | Fixed Claude Desktop's Code tab showing no notice until a reload when a background command or agent finished while Claude was idle |
| 2.1.333 | Fixed internal text showing in apps after a restart with several background commands, after a failed turn, and when a skill starts over Remote Control |
| 2.1.333 | Changed SDK sessions to end background commands, monitors and wakeups once the host is gone and no subagent runs; `CLAUDE_CODE_PRINT_BG_WAIT_CEILING_MS=0` opts out; stream-json adds `keep_alive` lines |
| 2.1.332 | Added a `PreSkillShellCommand` hook event that can refuse a skill or command's inline shell commands as it loads; on 2.1.331 and older, a settings file naming it opens a dialog at start |
| 2.1.332 | Fixed Code Mode not telling Claude when a slow command moved to the background and left its script with empty output, or of the time limit on background commands in `claude -p` and the Agent SDK |
| 2.1.332 | Fixed a session sometimes losing its "needs input" status after a background task's report in Claude Desktop |
| 2.1.332 | [VSCode] Fixed the chat showing no notice when a background command, agent, workflow or monitor finished while Claude was idle |
| 2.1.331 | Fixed a Workflow agent's background shells and MCP servers sometimes being left running after it handed back its report |
| 2.1.330 | Fixed running Monitors keeping the earlier conversation in memory until they end |
| 2.1.329 | Fixed background shell commands using memory for the earlier conversation until they exit |
| 2.1.329 | Fixed Claude not being told when a background task was stopped while a cloud session was restarting |
| 2.1.329 | Fixed panels and questions being cut off at the prompt in fullscreen, `/help`, history search and the background tasks list losing rows or titles in short windows, and tables wrapping in dialogs |
| 2.1.329 | Changed the `/tasks` header and the footer's background count to one number covering shells, monitors, MCP calls, agents, workflows and scheduled tasks |
| 2.1.329 | Changed Stop and SubagentStop hooks to list a Monitor's script as `monitor`, not `shell`, in `background_tasks` |
| 2.1.328 | Improved how Claude starts dev servers in Code Mode's auto and bypass modes: Claude is told to run them as background tasks that show in `/tasks` |
| 2.1.327 | Fixed Claude not being told in auto mode when a background agent's reply to a follow-up message was dropped, and reduced repeat wake-ups there from agents waiting on background commands |
| 2.1.327 | Fixed the desktop app, Claude Code on the web and VS Code showing a raw task notification as a subagent's prompt after its background task woke it |
| 2.1.327 | Changed the Artifact publish prompt to stop offering "don't ask again" in subagents and after a background task result, someone else's message or a compaction |
| 2.1.326 | Fixed the agent rows under the prompt showing an agent as busy after its turn ended: the row now says what it is waiting on, and `/tasks` names the subagent behind each background command |
| 2.1.326 | Fixed every earlier turn's "done" line showing "1 shell still running" while a background task ran |
| 2.1.326 | Fixed long background agent and background command results wrapping under the bullet instead of lining up with their text |
| 2.1.326 | Fixed the Ctrl+O transcript hinting Ctrl+B to background a command in fullscreen, where it pages up, and showing no sign that Claude is still working |
| 2.1.326 | Fixed the Ctrl+R search, the model picker, plan approval, question previews, background shell output and `/plugin` install choices being cut off in short fullscreen windows |
| 2.1.326 | Improved Program Status Protocol (OSC 7501) reports: background commands, monitors and MCP tasks are listed, and a session waiting on them shows as working instead of done |
| 2.1.326 | Improved Monitor: when a watch expires with no events and its command wrote to stderr, Claude is now told so and told which file holds the output |
| 2.1.323 | Fixed a permission prompt when Claude read the output of its own background command or agent after entering a worktree |
| 2.1.323 | Fixed the move-to-background key doing nothing in `claude attach` and `claude agents` sessions; to detach with Ctrl+B d, press d within 800 ms of Ctrl+B |
| 2.1.321 | Fixed `claude -p` sometimes telling Claude that background commands get 30 minutes when they are stopped after 10 |
| 2.1.321 | Fixed a rare crash on permission prompts and background tasks |
| 2.1.321 | Changed background command notifications and TaskStop results to show Claude only the start and end of a command over 1,000 characters, which saves context |
| 2.1.319 | Fixed background Bash commands that finish almost instantly losing their output while being reported as completed |
| 2.1.319 | Fixed Monitor's WebSocket watch failing with "could not resolve" behind a proxy when `CLAUDE_CODE_PROXY_RESOLVES_HOSTS` is set and the machine has no DNS of its own |
| 2.1.319 | Fixed background tasks that keep running after `/clear` disappearing from the task list in Claude Code on the web until another task started or ended |
| 2.1.319 | Changed Monitor's WebSocket watch to follow a rule on every Bash command: a deny refuses it, and under an ask rule an allow on Monitor, bypass mode or auto mode no longer skips the prompt |
| 2.1.318 | Fixed the runtime in background shell details not updating while the dialog is open |
| 2.1.317 | Changed exit to skip the "Background work is running" prompt for plugin monitors |
| 2.1.314 | Fixed hooks matching Bash not running on shell commands started by the Monitor tool; such hooks can block or ask, but not approve or rewrite those commands |
| 2.1.314 | Changed hook `if` conditions such as `Monitor(tail *)` to match the Monitor tool's shell commands as `Bash(tail *)` matches Bash's |
| 2.1.310 | Added the Monitor tool and plugin monitors on Bedrock, Vertex, and Foundry, and when telemetry or nonessential traffic is disabled; long foreground sleeps are now blocked there too |
| 2.1.309 | Linux: Fixed sandbox write denies lifting when a background command outlived the session |
| 2.1.307 | Fixed a turn sometimes starting without an SDK MCP server's latest tools when a background task was running |
| 2.1.307 | Fixed a background command stopped through a connected app (such as the desktop app archiving an idle session) being reported to Claude as stopped by the user; the notice now names its output file |
| 2.1.300 | Fixed SessionEnd hooks sometimes not running when you exit while a background command is still running |
| 2.1.300 | Fixed Claude polling a background command's output file or sleeping while it runs |
| 2.1.300 | Changed exit to force-kill background commands still running 1.5 seconds after being asked to stop; in fullscreen mode they could previously be left running |
| 2.1.299 | Fixed scheduled wakeups (ScheduleWakeup) not firing while a background task was running in Agent SDK, IDE and `claude remote-control` sessions |
| 2.1.295 | Fixed Claude being told on resume that an unfinished background workflow may have been stopped by `TaskStop`, which can never be the cause |
| 2.1.295 | Fixed `claude mcp serve` background Bash results not naming the output file, and its tool description promising a notification that never arrives |
| 2.1.292 | Fixed one-shot `claude -p` and Agent SDK runs stopping a background command 5 seconds after the final result, and one-shot `claude -p` runs dropping a scheduled wakeup; both are now waited for |
| 2.1.290 | Fixed sandboxed Monitor tool commands skipping the permission prompt under sandbox auto-allow; they now follow your permission rules |
| 2.1.290 | Fixed background commands, the agents view and daemon workers sending telemetry and a feature-flag request to Anthropic behind a Claude apps gateway when no managed settings on the machine force gateway login |
| 2.1.289 | Fixed a plugin's rows above the prompt showing a stale row while the Background tasks dialog was open in fullscreen |
| 2.1.288 | Fixed fullscreen sessions exiting with "unrecoverable interface error" when opening the background tasks dialog while a plugin or mod showed rows above the prompt |
| 2.1.288 | Changed the background command time limit to apply only in unattended sessions (`-p`, Agent SDK, CI, cloud); terminal, desktop app and VS Code sessions have no limit |
| 2.1.287 | [VSCode] Added the output of background shells and Monitors to their cards in the agent map |
| 2.1.286 | Improved Bash, PowerShell and Monitor permission prompts to show the command between dashed lines, matching file edit prompts |
| 2.1.286 | Changed `--bare` to connect only the MCP servers named on the command line, send the model no system reminders, and start no background tasks; under `--bare`, a shell command that reaches its timeout now stops instead of moving to the background |
| 2.1.285 | Fixed synchronous hooks hanging Claude Code while a background process the hook started (for example `some-daemon &`) kept its output open; the hook now finishes shortly after its own process exits |
| 2.1.285 | Changed background Bash and PowerShell commands to stop after a time limit (their `timeout` with `run_in_background`, default 30 min, max 2 h); Claude is notified when one is stopped |
| 2.1.284 | Improved Monitor event rows to show what each event printed instead of repeating the description, and stopped repeating an unchanged "Waiting for N … to finish" line after every event |
| 2.1.283 | Fixed MCP progress notifications being discarded once a long-running tool call moved to the background; the background task now shows the latest progress |
| 2.1.283 | Fixed `claude plugin validate` passing plugins whose `outputStyles`, `themes`, `monitors`, or `lspServers` paths are missing or point outside the plugin directory |
| 2.1.281 | Fixed keys that arrive in one burst of input (e.g. over Remote Control), such as an arrow key followed by Enter, `x` or `s`, acting on the previous selection: a stale effort level in `/effort` and the model picker, and the previously highlighted row in `/skills`, the background task rows under the prompt, MCP server prompts and `/install-github-app` |
| 2.1.281 | Changed the background tasks list (`/tasks`): pressing `x` on a running `/ultrareview` now asks for confirmation before stopping the review |
| 2.1.281 | [Claude Tag] Fixed Claude resuming a stopped request after you press Stop in Slack, for example when a check-in fired or a background task ended; messages sent mid-response are now read |
| 2.1.280 | Fixed background shell tasks reporting benign non-zero exits (e.g. grep with no matches) as failures |
| 2.1.277 | Added a line saying a background task's update is waiting when it finishes while a panel such as `/tasks` is open |
| 2.1.277 | Removed the deprecated TaskOutput tool; Claude reads a background task's output file with Read instead, and the `taskOutputMaxChars` setting and `TASK_MAX_OUTPUT_LENGTH` no longer have any effect |
| 2.1.277 | [VSCode] Added background shells and other running tasks to the agent map, each with a Stop, and a typed `/tasks` that opens it |
| 2.1.275 | [VSCode] Fixed the "Continuing the step" notice not appearing, and the continue limit resetting, after a reload that follows a crash with background tasks still running |
| 2.1.274 | Fixed a local `claude -p --resume` started with `CLAUDE_CODE_RESUME_INTERRUPTED_TURN` not reporting background tasks the previous process left unfinished |
| 2.1.274 | Fixed background agent notifications claiming the agent had no live background work when it was still waiting on its own background task and would resume |
| 2.1.274 | Fixed headless and SDK sessions making a separate model call for every background task that finished; completions already queued are now answered by one call |
| 2.1.274 | Fixed background commands being stopped after 30 idle minutes on machines under mild memory pressure; they're now stopped only when memory is critically low, and the debug log says why |
| 2.1.274 | Improved Monitor tool notifications: a script's final output and its exit now arrive as one notification instead of two, saving a model turn |
| 2.1.271 | Added per-command `allowed_domains` to Bash, PowerShell and Monitor in auto mode with sandboxing: the hosts a command needs are reviewed with it and opened for it alone; other hosts are refused |
| 2.1.271 | Fixed Claude starting a second copy of a background command (such as a watch task or dev server) that was still running after the conversation was compacted |
| 2.1.271 | Changed Monitor watches to always have a deadline (at most 30 minutes; 10 in single-prompt `-p` runs) and notify Claude to re-arm, replacing the no-timeout `persistent` option |
| 2.1.271 | [VSCode] Fixed console windows flashing on Windows when the extension runs background commands such as git, ripgrep, and the sign-in status check |
| 2.1.269 | Fixed terminal escape codes, line breaks and oversized text from a background task's on-disk record reaching the task list and task notifications when work is resumed |
| 2.1.268 | Fixed plugins silently skipping a default monitors file or root SKILL.md that could not be checked |
| 2.1.265 | Fixed resumed sessions showing long model-facing recovery instructions in "background task didn't finish" notices instead of a short status line |
| 2.1.261 | Added `bashOutputMaxChars` and `taskOutputMaxChars` settings to raise how much command and background-task output Claude receives inline before it is saved to a file, up to 128K characters |
| 2.1.261 | Fixed plugin install hints from CLIs run in background Bash commands: they are now detected, and the raw `<claude-code-hint>` tag no longer leaks into the conversation |
| 2.1.260 | Removed the one-hour time limit on background commands started by subagents; they now run until they exit or are stopped, matching the main session |
| 2.1.257 | Fixed Proactive output style sessions busy-looping with filler messages and repeated log reads instead of idling while a background command or Monitor they started is still running |
| 2.1.257 | Fixed `claude -p` exiting about 5 seconds after its final result while a Monitor the model armed was still running; it now waits for the watch to fire or time out |
| 2.1.257 | Fixed backgrounding a turn (`←` or Ctrl+B) while a subagent or other tool was running occasionally making the background session treat that tool as rejected instead of re-running it |
| 2.1.257 | Fixed background commands that detach from their shell (for example under `timeout` or `setsid`) surviving a task stop or Claude Code exit |
| 2.1.257 | Fixed Claude not being told when you stop a background command from the tasks panel or a connected client |
| 2.1.257 | Fixed stopping a background subagent leaving its monitors running |
| 2.1.252 | Fixed background task notifications with very large failure output (for example git errors on a full disk) making the conversation exceed the API request size limit |
| 2.1.247 | Fixed fast arrow-key + Enter sequences acting on the row above the one you navigated to in history search, `/config`, `/mcp`, `/skills`, background tasks, and `/model` |
| 2.1.247 | Fixed unbounded memory growth when a hook's or background task's output file could not be written; the file now notes where output was lost |
| 2.1.247 | Fixed cloud sessions going silent when the session's container restarts between turns while a background agent, shell, or monitor is still running — the resumed session now reports the lost work |
| 2.1.243 | Fixed background subagents not waking when their last background Bash task completes |
| 2.1.239 | Fixed Ctrl+Backspace deleting one character instead of a word in search boxes |
| 2.1.236 | Improved auto mode: `Monitor` allow rules are now set aside while auto mode is active, so Monitor commands are reviewed the same way Bash commands are |
| 2.1.234 | `/goal`: when background tasks keep a goal waiting for 30+ minutes, Claude now checks in on them instead of waiting indefinitely (set `CLAUDE_CODE_GOAL_CHECKIN_MINUTES=0` to opt out) |
| 2.1.234 | Background task notifications delivered between turns are now sent to the model inside `<system-reminder>` tags, matching mid-turn delivery |
| 2.1.228 | Fixed self-hosted runners ending sessions in the gap between a background task finishing and the follow-up turn starting |
| 2.1.221 | Changed Monitor: a watch that exits without producing any output now says so instead of reporting "stream ended" |
| 2.1.218 | Fixed a retry loop that re-sent identical doomed requests after a context-overflow error with a large thinking budget; `Ctrl+B` backgrounding now applies the same background-shell caps as other paths |
| 2.1.217 | Fixed background shells sometimes becoming impossible to stop after a session is sent to the background (`/background` or `←`) or when the session exits on a heavily loaded machine, most visible on Windows |
| 2.1.216 | Fixed Esc-Esc at an idle prompt not opening the rewind picker in long-running sessions with background tasks |
| 2.1.208 | Fixed repeated "No completion record was found" notices on session resume — orphaned background tasks now collapse into a single summary |
| 2.1.208 | Fixed "Change directory" in SDK hosts (e.g. Claude Desktop) failing with "A turn is in progress" on idle sessions that have a running background task |
| 2.1.207 | Plugin hooks/monitors/MCP headersHelper: `${user_config.*}` in shell-form commands is now rejected (shell-injection fix). Hooks: use exec form (`args` array) or `$CLAUDE_PLUGIN_OPTION_<KEY>`; monitors and headersHelper: read the value inside the script (config file or the server's `env` block). |
| 2.1.205 | Fixed background tasks in the web and mobile Remote Control panels showing stale "Running" status by forwarding full task state on every membership change |
| 2.1.205 | Background task notifications now explicitly state that no human input has occurred, preventing fabricated in-transcript approvals from being acted on |
| 2.1.203 | Fixed `TaskStop` and `TaskOutput` failing to find background agents spawned by another agent — errors now list running agents by id and description |
| 2.1.203 | Fixed background task output on Windows being permanently replaced by an empty file after `/clear` |
| 2.1.203 | Changed left arrow to no longer close the background tasks, diff, and workflow detail views — press Esc instead |
| 2.1.198 | Fixed background tasks in web, desktop, and VS Code task panels getting stuck on "Running" after they finish or after resuming a session |
| 2.1.196 | Improved background session reliability: long-running commands and workflows now survive the session's process being stopped, restarted, or updated — including on Windows, where background shells are handed off instead of being killed |
| 2.1.195 | Fixed reopening a crashed background task showing a blank screen for up to 5 seconds instead of its restart |
| 2.1.193 | Added automatic memory-pressure reaping for idle background shell commands (disable with `CLAUDE_CODE_DISABLE_BG_SHELL_PRESSURE_REAP=1`) |
| 2.1.193 | Fixed backgrounding (←←) spuriously cancelling with "N background tasks would be abandoned" when all running tasks carry over to the new session |
| 2.1.186 | Fixed background task previews flashing raw tool names before the agent's plan loaded |
| 2.1.183 | Fixed background tasks started by a teammate being killed when the teammate finishes a turn |
| 2.1.179 | Fixed remote session background tasks appearing stuck as "still running" between turns |
| 2.1.178 | Fixed several subagent issues: viewing a subagent's transcript now shows tool results and live progress, messages sent while it finishes its turn are no longer dropped, and backgrounding a running subagent (ctrl+b) no longer restarts it from scratch |
| 2.1.163 | Fixed `claude -p` hanging forever after its final result when a backgrounded command never exits — background shells are now stopped ~5s after the result once stdin closes |
| 2.1.163 | Fixed background sessions in `claude agents` losing their running background tasks when reattached after a Claude Code update |
| 2.1.144 | Fixed session title being generated from plugin monitor output instead of the user's first prompt |
| 2.1.144 | Fixed background Bash tasks spawned by subagents staying "Running" in SDK task panels after the process exits |
| 2.1.143 | Fixed `/goal` evaluator firing while background shells or delegated subagents are still running |
| 2.1.141 | `claude agents`: agents that finish work but leave a background shell running now move to Completed instead of staying under Working |
| 2.1.141 | Fixed session title being derived from plugin monitor notifications before the user's first prompt |
| 2.1.141 | Fixed `/tui` silently dropping running background shells and subagents — now refuses and asks to wait for them to finish |
| 2.1.140 | Fixed `/loop` scheduling redundant wakeups to poll for background tasks that already notify on completion |
| 2.1.136 | Fixed Backspace and Ctrl+Backspace getting swapped after using Ctrl+G to open an external editor on terminals with persistent extended-key modes |
| 2.1.129 | Plugin manifests: `themes` and `monitors` should now be declared under `"experimental": { ... }`. Top-level declarations still work but `claude plugin validate` will warn |
| 2.1.117 | Fixed idle re-render loop when background tasks are present, reducing memory growth on Linux |
| 2.1.113 | Windows: `Ctrl+Backspace` now deletes the previous word |
| 2.1.105 | Added background monitor support for plugins via a top-level `monitors` manifest key that auto-arms at session start or on skill invoke |
| 2.1.98 | Added Monitor tool for streaming events from background scripts |
| 2.1.91 | Added `disableSkillShellExecution` setting to disable inline shell execution in skills, custom slash commands, and plugin commands |
| 2.1.89 | Preserved task notifications when backgrounding a running command with Ctrl+B |
| 2.1.84 | Background bash tasks that appear stuck on an interactive prompt now surface a notification after ~45 seconds |
| 2.1.83 | Fixed `Ctrl+B` interfering with readline backward-char at an idle prompt — it now only fires when a foreground task can be backgrounded |
| 2.1.83 | Deprecated `TaskOutput` tool in favor of using `Read` on the background task's output file path |
| 2.1.80 | Improved background tasks panel — left arrow now closes from the list view |
| 2.1.77 | Background bash tasks are now killed if output exceeds 5GB, preventing runaway processes from filling disk |
| 2.1.73 | Fixed background bash processes spawned by subagents not being cleaned up when the agent exits |
| 2.1.72 | Fixed slow exits when background tasks or hooks were slow to respond |
| 2.1.72 | Fixed backgrounded Ctrl+B queries losing their transcript or corrupting the new conversation after `/clear` |
| 2.1.72 | Fixed worktree isolation issues: Task tool resume not restoring cwd, and background task notifications missing `worktreePath` and `worktreeBranch` |
| 2.1.50 | Fixed memory leak where TaskOutput retained recent lines after cleanup |
| 2.1.49 | Agent definitions support `background: true` to always run as a background task |
| 2.1.47 | Fixed background tasks failing in git worktrees due to remote URL resolution reading from worktree-specific gitdir instead of the main repository config (anthropics/claude-code#26065) |
| 2.1.41 | Fixed background task notifications not being delivered in streaming Agent SDK mode |
| 2.1.30 | Improved `TaskStop` tool to display the stopped command/task description in the result line instead of a generic "Task stopped" message |
| 2.1.27 | Fixed status bar duplicating background task indicator when PR status was shown |
| 2.1.6 | Improved the `/tasks` dialog to go directly to task details when there's only one background task running |
| 2.1.6 | Changed task notification display to cap at 3 lines with overflow summary when multiple background tasks complete simultaneously |
| 2.1.4 | Added `CLAUDE_CODE_DISABLE_BACKGROUND_TASKS` environment variable to disable all background task functionality including auto-backgrounding and the Ctrl+B shortcut |
| 2.1.3 | Fixed mismatch between background task count in status bar and items shown in tasks dialog |
| 2.1.0 | Fixed background tasks failing with "git repository not found" error for repositories with dots in their names |
| 2.1.0 | Added unified Ctrl+B backgrounding for both bash commands and agents - pressing Ctrl+B now backgrounds all running foreground tasks simultaneously |
| 2.1.0 | Added filepath to full output in background bash task details dialog |
| 2.1.0 | Fixed API context overflow when background tasks produce large output by truncating to 30K chars with file path reference |
| 2.1.0 | Fixed noisy output when background tasks complete - now shows clean completion message instead of raw output |
| 2.1.0 | Fixed background task completion notifications to appear proactively with bullet point |
| 2.0.64 | Unshipped AgentOutputTool and BashOutputTool, in favor of a new unified TaskOutputTool |
| 2.0.45 | Send background tasks to Claude Code on the web by starting a message with `&` |
| 1.0.110 | Fixed reliability issues with background Bash processes |
| 1.0.71 | Background commands: (Ctrl-b) to run any Bash command in the background so Claude can keep working (great for dev servers, tailing logs, etc.) |
