# 05 — Chrome and motion: launch, status, theming, notifications, animation, accessibility, updates

Source: `/root/.cache/craft-tui-research/codex-src`, tag `rust-v0.172.0`, commit `3d86e43`. All evidence paths are repo-root-relative. Line numbers were read with `cat -n` / `sed -n` / `grep -n` during this study. Research was stopped early by the coordinator; see `## NOT COVERED` at the end.

## 1. Launch sequence and preflight

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| System reduced-motion probe | First step of `run_main`. Reads the OS "reduce motion" preference once (macOS NSWorkspace, Windows `SPI_GETCLIENTAREAANIMATION`, Linux portal `org.freedesktop.appearance reduced-motion`). Result is ANDed into `tui.animations`. | Automatic at launch; restart needed after changing the OS setting | codex-rs/tui/src/lib.rs:1116-1123; codex-rs/tui/src/system_motion.rs:1-83; codex-rs/tui/src/local_settings.rs:166-189 |
| CLI argument validation before terminal takeover | Rejects `--no-daemon` with `--remote`, and `--add-dir` with `--remote`, before any screen is drawn. | `--no-daemon`, `--remote`, `--add-dir` | codex-rs/tui/src/startup_orchestration.rs:10-25 |
| Windows elevated-launch warning | On an elevated Windows launch, forces `no_daemon` and queues a startup warning. | Automatic (Windows) | codex-rs/tui/src/startup_orchestration.rs:26-37 |
| First-login composer delay | Hides the provisional composer only when no credentials env var, no system config, no `auth.json` / `config.toml` / `environments.toml`, no daemon socket and no managed config exist. | Automatic | codex-rs/tui/src/startup_preflight.rs:21-74 |
| Startup presentation load | Loads client settings before session setup: alt-screen mode, transcript mode, status-line enabled (unset or non-empty list), welcome motion, keymap, paste-burst flag. | `--no-alt-screen`, `tui.alternate_screen`, `tui.status_line`, `tui.animations`, `tui.effects.welcome` | codex-rs/tui/src/startup_presentation.rs:36-92 |
| Provisional startup composer ("startup draft") | Composer is editable and bottom-anchored while config and app-server start. Placeholder "Ask Codex to do anything"; submit shows "Waiting for startup". | Automatic | codex-rs/tui/src/startup_draft.rs:1-3; codex-rs/tui/src/startup_draft.rs:46-47; codex-rs/tui/src/startup_draft.rs:629-629; codex-rs/tui/src/startup_draft_input.rs:130-130 |
| Unsent-draft recovery | If startup fails, the terminal is restored and the unsent draft text is printed once. | Automatic | codex-rs/tui/src/startup_recovery.rs:1-5; codex-rs/tui/src/lib.rs:1098-1098 |
| One-shot terminal startup probe | One write, one shared 250 ms deadline: kitty keyboard query `CSI ? u`, alternate-scroll mode `CSI ? 1007 $ p`, DA1 `CSI c`, cursor position `CSI 6 n`, OSC 10 and OSC 11 default colours, optional kitty-graphics pixel query, and `CSI > c` only over SSH without a multiplexer. Consumed bytes are replayed into crossterm so typed keys survive. | Automatic in `tui::init` (unix) | codex-rs/tui/src/terminal_probe.rs:1-12; codex-rs/tui/src/terminal_probe.rs:27-27; codex-rs/tui/src/terminal_probe.rs:77-84; codex-rs/tui/src/terminal_probe.rs:306-352; codex-rs/tui/src/tui.rs:505-560 |
| Keyboard enhancement policy | Pushes kitty flags DISAMBIGUATE_ESCAPE_CODES + REPORT_ALTERNATE_KEYS; adds REPORT_EVENT_TYPES except on Ghostty, iTerm2, and tmux without `csi-u`. Disabled on WSL when VS Code is detected or detection is inconclusive. | Env `CODEX_TUI_DISABLE_KEYBOARD_ENHANCEMENT` (1/true/yes, 0/false/no) | codex-rs/tui/src/tui/keyboard_modes.rs:22-22; codex-rs/tui/src/tui/keyboard_modes.rs:32-72; codex-rs/tui/src/tui/keyboard_modes.rs:213-267 |
| Screen-reader probe during startup | Runs while the startup draft is visible (details in section 9). | Automatic, once per user config | codex-rs/tui/src/startup_orchestration.rs:392-392; codex-rs/tui/src/screen_reader.rs:17-57 |
| OSS provider detection / selection | Detects LM Studio / Ollama; auto-selects or shows a selection screen. | Automatic for OSS launches | codex-rs/tui/src/startup_orchestration.rs:443-455 |
| Announcement prewarm | Background fetch of the remote announcement tip, started at the top of `run_ratatui_app`. | Automatic | codex-rs/tui/src/lib.rs:1199-1199; codex-rs/tui/src/tooltips.rs:181-191 |
| Update prompt position | Release builds only. Runs before login, skipped when an initial prompt was passed on the CLI. "Update now" restores the terminal and exits with an update action. | Automatic; skipped with a non-empty CLI prompt | codex-rs/tui/src/lib.rs:1213-1237 |
| Login gate | Login screen shows only when the provider requires OpenAI auth and status is NotAuthenticated. Onboarding runs only when login (or trust) is needed. | Automatic | codex-rs/tui/src/lib.rs:1336-1357; codex-rs/tui/src/lib.rs:2552-2572 |
| Trust prompt runs after the session picker | The onboarding trust flag is hard-coded `false`; folder consent is a separate step after resume/fork selection resolves the real cwd. Skipped for the shared agents overview and for remote workspaces without an explicit cwd. | Automatic | codex-rs/tui/src/lib.rs:1328-1329; codex-rs/tui/src/lib.rs:1971-2006 |
| Verified call order inside `run_ratatui_app` | announcement prewarm (1199) → update prompt (1220) → login status (1336) → onboarding welcome+auth (1376) → resume picker (1757) → directory trust (1994) → gateway device login (2175) → GovCloud guidance (2231) → hooks review (2247). Model migration prompt runs later in app startup. Position of `tui::init` relative to these: Unverified (not traced). | Automatic | codex-rs/tui/src/lib.rs:1199-2262; codex-rs/tui/src/app/startup.rs:516-516 |

## 2. Onboarding screens

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Onboarding step model | Ordered steps `Welcome`, `Auth`, `GatewayDevice`, `TrustDirectory`, `GovCloudGuidance`; each reports Hidden / InProgress / Complete. Completed steps stay on screen above the active one. | Automatic | codex-rs/tui/src/onboarding/onboarding_screen.rs:71-97; codex-rs/tui/src/onboarding/onboarding_screen.rs:243-271 |
| Welcome header | Animated logo on a fixed 60x21 stage plus the line "Welcome to Codex, OpenAI's command-line coding agent". Logo is skipped when the viewport is under 64 columns or 41 rows. Unfocused terminal shows the faded pose. | Automatic; needs `tui.animations` and `tui.effects.welcome` | codex-rs/tui/src/onboarding/welcome.rs:28-31; codex-rs/tui/src/onboarding/welcome.rs:94-137; codex-rs/tui/src/onboarding/onboarding_screen.rs:155-159 |
| Replay welcome animation | Restarts the logo animation from the beginning. | `Ctrl+.` (also `Ctrl+Shift+.`) | codex-rs/tui/src/onboarding/welcome.rs:43-57; codex-rs/tui/src/onboarding/keys.rs:35-41 |
| Onboarding fixed keys | Not remappable: Up/`k`, Down/`j`, `1`/`y`, `2`/`n`, `3`, `4`, Enter, Esc, `c` copy link, quit on `q` / Ctrl+C / Ctrl+D. | Keys as listed | codex-rs/tui/src/onboarding/keys.rs:1-34 |
| Sign-in picker (primary) | Options: "Sign in with ChatGPT", "Sign in with Device Code" (only if ChatGPT login allowed), "Sign in another way" (only if API login allowed). Default highlight is ChatGPT, or "another way" when ChatGPT login is disallowed. | Up/Down, number keys, Enter | codex-rs/tui/src/onboarding/auth.rs:110-118; codex-rs/tui/src/onboarding/auth.rs:420-442; codex-rs/tui/src/onboarding/auth.rs:598-642; codex-rs/tui/src/onboarding/onboarding_screen.rs:176-182 |
| Sign-in picker (alternative methods) | Second page: "Use an OpenAI API key", "Use Amazon Bedrock", "Use Google Cloud Vertex AI", custom provider ("Choose a saved configuration or create a new one"). Provider entries appear only when their wizard is enabled. | Select "Sign in another way" | codex-rs/tui/src/onboarding/auth.rs:420-433; codex-rs/tui/src/onboarding/auth.rs:643-676 |
| Picker heading variants | Heading changes: "Sign in another way", "Choose how you want to use Codex.", or the two-line ChatGPT / API key pitch. | Automatic | codex-rs/tui/src/onboarding/auth.rs:551-569 |
| Provider setup wizard gating | Wizard shows only when login is required, feature enabled, provider is `openai`, API login allowed; local daemon supports Bedrock only; remote/cloud targets never. | Features `bedrock_setup_wizard` (Stable, default on), `gcp_setup_wizard` (Stable, default off), `gateway_setup_wizard` (Stable, default off) | codex-rs/tui/src/lib.rs:2574-2598; codex-rs/features/src/lib.rs:2384-2399; codex-rs/tui/src/lib.rs:1377-1386 |
| Browser login screen | Shimmering "Finish signing in via your browser", auth URL, copy-link hint, headless hint pointing at Device Code, Esc to cancel. | Select ChatGPT; `c` copies link; Esc cancels | codex-rs/tui/src/onboarding/auth.rs:718-770 |
| Copy-link feedback | Status strings: "Copying link…", "Copied link to clipboard", "Clipboard busy; try again", "Copy requested; check your clipboard". | `c` on the browser-login screen | codex-rs/tui/src/onboarding/onboarding_screen.rs:750-755; codex-rs/tui/src/onboarding/keys.rs:29-29 |
| Animation freeze while auth text is copyable | Whole onboarding screen stops animating while login URL / code is shown, so terminal selection is not broken by redraws. | Automatic | codex-rs/tui/src/onboarding/onboarding_screen.rs:273-281 |
| Device-code login screen | "Preparing device code login" then the URL and one-time code with two numbered steps; code "expires in 15 minutes"; phishing warning line. | Select "Sign in with Device Code" | codex-rs/tui/src/onboarding/auth/headless_chatgpt_login.rs:85-146 |
| API key entry | Paste or type key; detects `OPENAI_API_KEY`; empty key rejected with "API key cannot be empty"; workspace can disable API login. | Select "Use an OpenAI API key"; Enter saves; Esc back | codex-rs/tui/src/onboarding/auth.rs:126-126; codex-rs/tui/src/onboarding/auth.rs:865-909; codex-rs/tui/src/onboarding/auth.rs:937-937 |
| Quit-key suppression while typing | Printable quit key (`q`) is treated as text while an API-key field has text; Ctrl+C / Ctrl+D still quit. | Automatic | codex-rs/tui/src/onboarding/onboarding_screen.rs:441-441; codex-rs/tui/src/onboarding/onboarding_screen.rs:1016-1052 |
| Sign-in success screens | "✓ Signed in with your ChatGPT account" with "You're in control" / "Codex can make mistakes" notes and docs links; "✓ API key configured"; "✓ Amazon Bedrock configured" etc. | Automatic after login | codex-rs/tui/src/onboarding/auth.rs:784-820; codex-rs/tui/src/onboarding/auth.rs:844-846; codex-rs/tui/src/onboarding/auth.rs:1292-1302 |
| Gateway OAuth / device login | Separate onboarding step for gateway sign-in ("Finish signing in to your gateway in the browser."); retry with Enter. | Automatic when a gateway provider needs sign-in | codex-rs/tui/src/onboarding/auth.rs:1267-1286; codex-rs/tui/src/onboarding/onboarding_screen.rs:613-620; codex-rs/tui/src/lib.rs:2175-2175 |
| GovCloud guidance screen | One-time guidance screen; acknowledgement persisted. | Automatic; config `notice.hide_gov_cloud_guidance` | codex-rs/tui/src/lib.rs:2231-2246; codex-rs/tui/src/onboarding/onboarding_screen.rs:645-648 |
| Directory trust prompt: text | "Trust this folder? Codex can read, edit, and run files here…"; heading "Folder access" with the path; path centre-truncated when it does not fit. | Automatic for untrusted / unknown folders | codex-rs/tui/src/onboarding/trust_directory.rs:56-77; codex-rs/tui/src/onboarding/trust_directory.rs:166-188 |
| Directory trust prompt: options and default | Two options: "Trust and continue" and "Quit". Default highlight is Trust. Footer: Enter continue · Esc quit. | Up/`k`, Down/`j`, Enter, Esc | codex-rs/tui/src/onboarding/trust_directory.rs:80-141; codex-rs/tui/src/onboarding/onboarding_screen.rs:206-206; codex-rs/tui/src/onboarding/directory_trust.rs:102-113 |
| Trust needs explicit Enter | `1` / `y` only move the highlight; trust is granted only by Enter. `2` / `n` / `q` / Esc / Ctrl+C quit. Guards against terminal response bytes starting with `1`. | Keys as listed | codex-rs/tui/src/onboarding/trust_directory.rs:212-238; codex-rs/tui/src/onboarding/onboarding_screen.rs:910-910 |
| Trust prompt: git-root note | In a subdirectory of a git project, a yellow note says trust applies to the repository root and shows that path. | Automatic | codex-rs/tui/src/onboarding/trust_directory.rs:144-152; codex-rs/tui/src/onboarding/trust_directory.rs:190-197 |
| Trust prompt: restricted variants | For folders already saved as untrusted: "Open restricted" (config, hooks, exec policies stay disabled) or "Open existing task". Cancel label varies: "Quit", "Back to Agent Command Center", "Keep current directory". | Automatic | codex-rs/tui/src/onboarding/trust_directory.rs:61-69; codex-rs/tui/src/onboarding/trust_directory.rs:82-98 |
| Trust prompt: Windows sandbox hint | Footer reads "continue and create sandbox" when the Windows sandbox is not yet enabled. | Automatic (Windows) | codex-rs/tui/src/onboarding/trust_directory.rs:125-129; codex-rs/tui/src/onboarding/onboarding_screen.rs:160-175 |
| Trust re-check on resume | With a local daemon, both the current cwd and the resumed thread's saved cwd are checked; re-reads the thread after consent in case another client moved it. | Automatic | codex-rs/tui/src/onboarding/directory_trust.rs:36-152 |
| Startup hooks review | "Hooks need review" with "N hooks are new or changed." Options: "Review hooks", "Trust all and continue", "Continue without trusting (hooks won't run)". | Automatic when hooks are new or modified | codex-rs/tui/src/startup_hooks_review.rs:234-276; codex-rs/tui/src/lib.rs:2247-2262 |
| Model migration prompt | "Codex just got an upgrade. Introducing …" with a menu "Try new model" / "Use existing model"; some variants are acknowledge-only (Enter/Esc). Fallback mappings exist for retired slugs. | Automatic on startup; Up/Down, `1`, `2`, Enter, Esc | codex-rs/tui/src/model_migration.rs:49-62; codex-rs/tui/src/model_migration.rs:92-130; codex-rs/tui/src/model_migration.rs:323-339; codex-rs/tui/src/app/startup_prompts.rs:116-150; codex-rs/tui/src/app/startup_prompts.rs:313-373 |
| Working-directory prompt on resume/fork | When the session cwd differs from the current cwd: "Use session directory", "Use current directory", "Always use session directory", "Always use current directory". Esc picks session. | `1`-`4`, Up/Down, Enter, Esc; config `tui.resume_cwd` | codex-rs/tui/src/cwd_prompt.rs:37-67; codex-rs/tui/src/cwd_prompt.rs:225-254; codex-rs/tui/src/cwd_prompt.rs:294-338; codex-rs/config/src/types.rs:1079-1082 |

## 3. Session header, startup warnings, tips, announcements

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Session header | Three display lines, no border: blank, `>_ OpenAI Codex (v<version>)`, then the dimmed directory (home shown as `~`, centre-truncated to width minus 5). Each line is ellipsis-truncated to width. | Automatic at session start | codex-rs/tui/src/history_cell/session.rs:44-50; codex-rs/tui/src/history_cell/session.rs:351-372; codex-rs/tui/src/history_cell/session.rs:381-405 |
| Header: model only in raw mode | Model and reasoning effort appear only in the raw/copy rendering (`model: … `, `directory: …`), not in the styled header. | Raw output mode | codex-rs/tui/src/history_cell/session.rs:407-426 |
| Header: YOLO marker | Extra line "permissions: YOLO mode" when approval policy is Never and the sandbox is disabled or unrestricted with network. | Automatic | codex-rs/tui/src/history_cell/session.rs:279-292; codex-rs/tui/src/history_cell/session.rs:395-400 |
| First-run help list | On the first session event: "To get started, describe a task or try one of these commands:" then `/init`, `/status`, `/permissions`, `/model`, `/review`. | Automatic; `tui.show_tooltips` | codex-rs/tui/src/history_cell/session.rs:216-250 |
| Per-session tip line | On later sessions, one line "Tip: …" rendered as Markdown under the header. Omitted in the fullscreen transcript view. | `tui.show_tooltips` (default true) | codex-rs/tui/src/history_cell/session.rs:251-258; codex-rs/tui/src/history_cell/session.rs:123-150; codex-rs/tui/src/tooltips.rs:120-129; codex-rs/config/src/types.rs:946-949 |
| "model changed" notice | Header shows requested vs used model when the server substituted a model. | Automatic | codex-rs/tui/src/history_cell/session.rs:259-266 |
| Tip pool | Tips come from `assets/tooltips.txt` (47 lines, `#` comments), plus a per-OS desktop-app tip, plus announcements of experimental features. | Automatic | codex-rs/tui/src/tooltips.rs:22-46; codex-rs/tui/assets/tooltips.txt:1-12 |
| Tip selection policy | Remote announcement wins; otherwise 8-in-10 chance of the desktop-app tip; otherwise a random local tip. | Automatic | codex-rs/tui/src/tooltips.rs:49-70; codex-rs/tui/src/tooltips.rs:112-117 |
| Keymap-aware tips | `{key:context.action}` placeholders are replaced with the current binding; a tip is dropped if the action is unbound or invalid. | Automatic | codex-rs/tui/src/tooltips.rs:131-161 |
| Remote announcement tips | TOML fetched from GitHub raw with a 2000 ms timeout; entries filter on date range, version regex, target app `cli`, plan types and OS; last matching entry wins. Only the prewarmed cache is read. | Automatic; file `announcement_tip.toml` on `main` | codex-rs/tui/src/tooltips.rs:16-17; codex-rs/tui/src/tooltips.rs:193-210; codex-rs/tui/src/tooltips.rs:251-260; codex-rs/tui/src/tooltips.rs:279-299; announcement_tip.toml:1-17 |
| Turn tips | A random tip row during a turn: on the working row after 30 s, and after completed responses every 3rd turn, at most 2 per session. Row only draws when it fits the width. | Automatic | codex-rs/tui/src/app/turn_tips.rs:1-13; codex-rs/tui/src/turn_tip.rs:15-32 |
| Startup warnings cell | Startup diagnostics render no inline lines; they are retained in the transcript and counted by the footer warning notice. MCP failures carry per-server details and a "Sign-in required." suffix. | Automatic; view with `/warnings` | codex-rs/tui/src/history_cell/startup_warnings.rs:10-18; codex-rs/tui/src/history_cell/startup_warnings.rs:52-84; codex-rs/tui/src/app/startup_warnings.rs:7-63 |
| Startup warning sources | Invalid / missing theme, project config warning, daemon launch warning, system bwrap warning, Linux NFS SQLite permissions, MCP server startup failures. | Automatic | codex-rs/tui/src/lib.rs:2116-2124; codex-rs/tui/src/app/startup.rs:347-350; codex-rs/tui/src/app/startup.rs:989-993; codex-rs/tui/src/app/startup_prompts.rs:103-114; codex-rs/tui/src/app/startup_warnings.rs:66-96; codex-rs/tui/src/chatwidget/mcp_startup.rs:207-213 |
| In-transcript update notice | "✨ Update available! <current> -> <latest>" with the update command (or a link to installation options) and the release-notes URL. | Automatic when a newer version is cached | codex-rs/tui/src/history_cell/notices.rs:21-59 |
| Server version notice | Informational notice when the connected app-server is older or a different build. | `tui.show_server_version_notice` (default true) | codex-rs/tui/src/update_versions.rs:22-44; codex-rs/config/src/types.rs:951-954 |

## 4. Empty-state / welcome animation

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Procedural logo animation | Not frame files: a 3D-lit morph between the OpenAI and Codex marks (SVG path data), rasterised to braille cells (U+2800 + dot bits) on a stage of at most 60x24 cells. | Onboarding welcome; fresh-conversation screen | codex-rs/tui/src/empty_state_animation.rs:1-2; codex-rs/tui/src/empty_state_animation.rs:235-287; codex-rs/tui/src/empty_state_animation/paths.rs:3-10; codex-rs/tui/src/empty_state_animation/renderer.rs:13-15 |
| Timing | 50 ms frame interval; spin lasts 10.8 s (two rotations per 7.2 s loop); then settles. Focus / static fade is 400 ms with a smootherstep easing to 18% opacity. | Automatic | codex-rs/tui/src/empty_state_animation.rs:32-34; codex-rs/tui/src/empty_state_animation/sequence.rs:5-18 |
| Fresh-conversation blossom | New conversations show the settled, faded logo centred on screen with no animation scheduled. Hidden when motion is reduced, the composer has a draft, the stage would be under 14 rows, or it overlaps other content. | Automatic on an empty new thread | codex-rs/tui/src/empty_state_animation.rs:193-233; codex-rs/tui/src/startup_draft.rs:203-209 |
| Click to replay | Left click on the drawn logo (no modifiers) replays the spin from the settled pose, then fades back. | Mouse left click on the logo | codex-rs/tui/src/empty_state_animation.rs:91-109 |
| Eligibility allowlist | Logo stays only while the transcript holds startup-metadata cells (session header, clear-screen header, session info, startup warnings, deprecation notice, update notice, session notice, server-version warning). Any other cell counts as activity. | Automatic | codex-rs/tui/src/empty_state_animation/policy.rs:8-29 |
| Lighting adapts to terminal colours | Light backgrounds reuse the terminal foreground as the key light; dark backgrounds use a fixed blue/cyan studio palette. Fallback bg (15,20,37) and fg (210,221,235) when the probe failed. | Automatic | codex-rs/tui/src/empty_state_animation/lighting.rs:15-37; codex-rs/tui/src/empty_state_animation.rs:236-246 |
| Colour-depth fallback for the logo | ANSI-256: colours quantised to 4 bits per channel and cached (4096 entries). ANSI-16 / unknown: default colour, with DIM below 50% opacity. | Automatic | codex-rs/tui/src/empty_state_animation.rs:260-286 |

## 5. Working / status row

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Status row layout | One line above the composer: activity bullet, shimmering header (default "Working"), `(elapsed • esc to interrupt)`, optional ` · inline message`, optional hook status. Line is ellipsis-truncated to width. | Automatic while a turn runs | codex-rs/tui/src/status_indicator_widget.rs:1-7; codex-rs/tui/src/status_indicator_widget.rs:94-115; codex-rs/tui/src/status_indicator_widget.rs:225-293 |
| Elapsed timer format | `0s` … `59s`, `1m 00s` … `59m 59s`, `1h 00m 00s`. Timer is pause-aware and can show a phase clock without resetting turn time. | Automatic | codex-rs/tui/src/status_indicator_widget.rs:77-92; codex-rs/tui/src/status_indicator_widget/timer.rs:8-57 |
| Interrupt hint | ` • <key> to interrupt` after the elapsed time; can be hidden or rebound. Default key Esc. | Esc (remappable) | codex-rs/tui/src/status_indicator_widget.rs:108-109; codex-rs/tui/src/status_indicator_widget.rs:177-183; codex-rs/tui/src/status_indicator_widget.rs:255-263 |
| Details lines | Up to 3 wrapped, dimmed detail lines under the header with prefix `  └ `; overflow truncated with an ellipsis. | Automatic | codex-rs/tui/src/status_indicator_widget.rs:47-48; codex-rs/tui/src/status_indicator_widget.rs:134-151; codex-rs/tui/src/status_indicator_widget.rs:189-214 |
| Hook status overflow | Hook activity joins the row if it fits; otherwise it moves to its own `  └ ` line. | Automatic | codex-rs/tui/src/status_indicator_widget.rs:272-284 |
| Standalone hook status row | When no turn owns a status row: `• <Message>` with shimmer. | Automatic | codex-rs/tui/src/bottom_pane/hook_status.rs:13-32 |
| Background terminals summary | "N background terminal(s) running · /ps to view · /stop to close"; rendered dim, clipped to width, nothing under 4 columns. | Automatic; `/ps`, `/stop` | codex-rs/tui/src/bottom_pane/unified_exec_footer.rs:50-66 |
| Status row redraw cadence | 32 ms while progress or shimmer animates; 1000 ms (clock tick only) when animations are off or the header is bidi text with progress off. | `tui.animations`, `tui.effects.progress`, `tui.effects.shimmer` | codex-rs/tui/src/status_indicator_widget.rs:301-320; codex-rs/tui/src/status_indicator_widget.rs:352-381 |
| Header shimmer restart | Changing the header text restarts its shimmer clock; repeating the same header keeps the phase. | Automatic | codex-rs/tui/src/status_indicator_widget.rs:126-132 |

## 6. Footer, hints and shortcut sheet

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Footer modes | `HistorySearch`, `QuitShortcutReminder`, `ShortcutOverlay(view)`, `EscHint`, `ComposerEmpty`, `ComposerHasDraft`. Typing resets transient modes to `ComposerEmpty`. | Automatic | codex-rs/tui/src/bottom_pane/footer.rs:161-222 |
| Footer indent | Footer and status content start 2 columns in (`FOOTER_INDENT_COLS`). | n/a | codex-rs/tui/src/ui_consts.rs:10-11; codex-rs/tui/src/bottom_pane/footer.rs:239-246 |
| Shortcuts hint | "<key> for shortcuts" on an empty, focused composer with no popup. First hint dropped when space is short. | Default `?` (from keymap) | codex-rs/tui/src/bottom_pane/chat_composer/passive_hints.rs:316-329; codex-rs/tui/src/bottom_pane/footer.rs:311-323 |
| Agents hint | "← for agents" on an empty composer when agent navigation is available; also appended to the status line as a suffix. | Left arrow | codex-rs/tui/src/bottom_pane/chat_composer/passive_hints.rs:317-325; codex-rs/tui/src/bottom_pane/footer.rs:830-846 |
| Queue hint | "<key> to queue message" (short form "to queue") while a task runs and the composer has a draft. | Default Tab (from keymap) | codex-rs/tui/src/bottom_pane/chat_composer/passive_hints.rs:287-299 |
| Plan mode indicator | Magenta "Plan mode" with "(shift+tab to cycle)" when idle and typing is possible; cycle hint dropped first when narrow. | Shift+Tab | codex-rs/tui/src/bottom_pane/footer.rs:135-159; codex-rs/tui/src/bottom_pane/chat_composer/passive_hints.rs:262-274 |
| Goal status indicator | Magenta label when not in Plan mode: "Pursuing goal (usage)", "Goal paused (/goal resume)", "Goal stalled…", "Goal hit usage limits…", "Goal unmet…", "Goal achieved…". | `/goal` | codex-rs/tui/src/bottom_pane/footer.rs:554-586; codex-rs/tui/src/bottom_pane/chat_composer/passive_hints.rs:275-280 |
| IDE context indicator | Cyan "IDE context", shortened to "IDE" when narrow. | Automatic when IDE context is active | codex-rs/tui/src/bottom_pane/chat_composer/passive_hints.rs:281-286 |
| Shell mode indicator | Light-red "Shell mode" while the draft is a `!` shell command. | Type `!` | codex-rs/tui/src/bottom_pane/chat_composer.rs:3774-3782; codex-rs/tui/src/bottom_pane/chat_composer/passive_hints.rs:260-260 |
| Vim mode indicator | Vim mode span from the textarea, shown on the indicator side. | `/vim`, `tui.vim_mode_default` | codex-rs/tui/src/bottom_pane/chat_composer/passive_hints.rs:261-261; codex-rs/tui/src/bottom_pane/chat_composer.rs:1531-1533 |
| Context meter | "N% context left", or "<tokens> used" when the percentage is unknown, or "100% context left". Hidden when the status line is enabled, when hidden by state, in side conversations, or in shell mode. | Automatic | codex-rs/tui/src/bottom_pane/footer.rs:929-947; codex-rs/tui/src/bottom_pane/chat_composer/passive_hints.rs:330-347 |
| Side-conversation label | Magenta bold "Side" plus parts; key hints for "to switch", "to close", "to archive", "for side" are styled as keys. | Automatic | codex-rs/tui/src/bottom_pane/footer.rs:616-639; codex-rs/tui/src/bottom_pane/chat_composer/passive_hints.rs:300-307 |
| Active agent label | Agent name in secondary style when the status line is disabled; otherwise appended to the status line after ` · `. | Automatic | codex-rs/tui/src/bottom_pane/chat_composer/passive_hints.rs:308-315; codex-rs/tui/src/bottom_pane/footer.rs:796-828 |
| Warning notice | "⚠ N warning(s) · <key> to view" at the trailing edge; degrades to "⚠ N · <key>" then "⚠ N". Budget is half the hint row, minimum 14 columns. Hidden during popups, flashes, searches and quit hints. | `/warnings` or its bound key | codex-rs/tui/src/bottom_pane/chat_composer/warning_notice.rs:20-30; codex-rs/tui/src/bottom_pane/chat_composer/warning_notice.rs:32-101 |
| Hint row collapse algorithm | Navigation/actions left, indicators right. Collapse order: drop Shortcuts, shorten Plan, Warning, IDE, Action, shorten Warning again, drop Agents. If a row still overflows it is refilled by priority: Action, Side, Shell, Vim, Plan, Goal, IDE, Warning, Context, SideNav, AgentName, Agents, Shortcuts. | Automatic by width | codex-rs/tui/src/bottom_pane/chat_composer/passive_hints.rs:1-6; codex-rs/tui/src/bottom_pane/chat_composer/passive_hints.rs:140-193 |
| Second hint row | A second row is requested only when an input mode (Shell, Vim, Plan) and a current action (queue, active side conversation) each fit alone but not together. | Automatic by width | codex-rs/tui/src/bottom_pane/chat_composer/passive_hints.rs:44-48; codex-rs/tui/src/bottom_pane/chat_composer/passive_hints.rs:102-124 |
| Hint separators and painting | Labels joined with ` · ` in secondary style; right group is right-aligned; lone context meter keeps one extra column of inset. | Automatic | codex-rs/tui/src/bottom_pane/chat_composer/passive_hints.rs:195-245 |
| When the passive row shows | Passive (status / context) content shows in `ComposerEmpty` always and in `ComposerHasDraft` only when no task runs; never during search, quit reminder, shortcut overlay or Esc hint. | Automatic | codex-rs/tui/src/bottom_pane/footer.rs:848-860 |
| Quit reminder | "<key> again to quit" for 1 s. The double-press quit behaviour is compiled off (`DOUBLE_PRESS_QUIT_SHORTCUT_ENABLED = false`). | Ctrl+C / Ctrl+D | codex-rs/tui/src/bottom_pane/footer.rs:908-912; codex-rs/tui/src/bottom_pane/mod.rs:249-258 |
| Esc hint | "esc again to edit previous message" (or "esc esc to edit previous message") after the first Esc while idle. | Esc | codex-rs/tui/src/bottom_pane/footer.rs:205-211; codex-rs/tui/src/bottom_pane/footer.rs:914-927 |
| History-search prompt | Footer shows "reverse-i-search: ". | Default Ctrl+R (from keymap) | codex-rs/tui/src/bottom_pane/footer.rs:756-758 |
| Voice hint item | First footer hint `voice` with label starting "● " renders a red dot (live microphone). | Voice mode | codex-rs/tui/src/bottom_pane/footer.rs:888-906 |
| Footer flash | A temporary footer line with an expiry; owners schedule the redraw; replacing the draft clears it. | Internal API | codex-rs/tui/src/bottom_pane/chat_composer/footer_state.rs:1-13; codex-rs/tui/src/bottom_pane/chat_composer/footer_state.rs:393-400 |
| Shortcut sheet: toggle | Toggles between the base footer and the overlay; stays put during a quit reminder. Close hint "<key> / esc close". | Default `?`; Esc closes | codex-rs/tui/src/bottom_pane/footer.rs:184-203; codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:327-340 |
| Shortcut sheet: groups | "Keyboard shortcuts" with groups Compose (Commands `/`, Mention files `@`, Shell command `!`, New line, Paste image, External editor, Search history, Edit last message), Session (Queue/Send message, Change mode, Less/More reasoning, Voice, Agents, Subagents, Inspect activity, Interrupt/Quit), Transcript (Open transcript, Find text, Scroll, Start selection, Top / latest). Built from the runtime keymap. | `?` | codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:122-207 |
| Shortcut sheet: keyboard view | Optional tenkeyless keyboard diagram highlighting keys with unmodified bindings; switch key is the first free of Tab, F1–F12. Falls back to the list ("Keyboard unavailable") when too narrow. | Tab or first free F-key | codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:1-4; codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:37-92; codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:225-325 |
| Shortcut sheet: layout and clipping | Groups flow into three, two or one column (4-column gap). Footer line "/keymap customize". When clipped: "… resize to see all". Paste shortcut shows Ctrl+Alt+V on WSL. | Automatic by size | codex-rs/tui/src/shortcut_help.rs:1-10; codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:125-129; codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:342-366 |
| Legacy single-line footer layout | `single_line_footer_layout` (queue / cycle-hint fallbacks) is compiled for tests only; production uses `passive_hints`. | n/a | codex-rs/tui/src/bottom_pane/footer.rs:360-371; codex-rs/tui/src/bottom_pane/footer.rs:24-24 |

## 7. Configurable status line

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Status line config | Ordered list of item ids rendered as the footer's contextual row. Unset means defaults; an empty list disables it. | `tui.status_line` (array of strings) | codex-rs/config/src/types.rs:1028-1033; codex-rs/tui/src/startup_presentation.rs:70-73 |
| Default items | `model-with-reasoning`, `current-dir`, `thread-name`. | Default | codex-rs/tui/src/chatwidget.rs:483-483 |
| Item catalogue (31 ids) | `model` (alias `model-name`), `model-with-reasoning`, `reasoning`, `current-dir`, `project-name` (aliases `project`, `project-root`), `hostname`, `git-branch`, `pull-request-number`, `branch-changes`, `run-state` (alias `status`), `permissions`, `approval-mode` (alias `approval`), `context-remaining`, `context-used` (alias `context-usage`), `five-hour-limit`, `weekly-limit`, `codex-version`, `context-window-size`, `used-tokens`, `total-input-tokens`, `total-output-tokens`, `thread-credits`, `estimated-thread-cost`, `thread-id` (alias `session-id`), `fast-mode`, `daybreak`, `raw-output`, `thread-name`, `thread-title`, `workspace-headline`, `task-progress`, `profile`, `provider` (alias `model-provider`). | `tui.status_line` | codex-rs/tui/src/bottom_pane/status_line_setup.rs:45-169 |
| Item availability rules | Descriptions state omission rules: git items omitted outside a repo, limits/context omitted when unknown, tokens omitted when zero, thread id omitted until the thread starts, credits/cost/headline Enterprise only. | Automatic | codex-rs/tui/src/bottom_pane/status_line_setup.rs:180-241 |
| `/statusline` setup UI | Multi-select picker "Configure Status Line": toggle items, reorder (left/right per module doc), live preview, confirm persists items and colour flag, cancel restores. First rows: optional provider actions, then "Use theme colors". | `/statusline` | codex-rs/tui/src/bottom_pane/status_line_setup.rs:1-8; codex-rs/tui/src/bottom_pane/status_line_setup.rs:319-412; codex-rs/tui/src/slash_command.rs:131-131 |
| Theme-derived item colours | Each item maps to an accent class (model, path, branch, state, usage, limit, metadata, mode, thread, progress) resolved from syntax-theme scopes; fallback ANSI cyan / green / magenta. Thread name/title use the per-thread colour. | `tui.status_line_use_colors` (default true); "Use theme colors" row | codex-rs/config/src/types.rs:1038-1041; codex-rs/tui/src/bottom_pane/status_line_style.rs:28-109; codex-rs/tui/src/bottom_pane/status_line_style.rs:130-186 |
| Status line colour safety | ANSI-16 terminals replace RGB / indexed theme colours with the ANSI fallback; otherwise colours pass through the contrast helper. Control characters stripped from item text. | Automatic | codex-rs/tui/src/bottom_pane/status_line_style.rs:143-177 |
| Separator and PR link | Items joined with ` · `. The pull-request number is underlined and carries a hyperlink. | Automatic | codex-rs/tui/src/bottom_pane/status_line_style.rs:18-18; codex-rs/tui/src/bottom_pane/status_line_style.rs:178-182 |
| Narrow-width behaviour | Native line wraps across rows when more than one row is available; the last visible row (or a single row) is ellipsis-truncated. Unfocused rendering drops hyperlinks. | Automatic by width | codex-rs/tui/src/bottom_pane/status_line.rs:119-164; codex-rs/tui/src/bottom_pane/status_line.rs:166-200 |
| Custom status line provider (MCP) | The provider is an MCP tool advertising `_meta["openai/ui"].entrypoints[]` with `type: "statusline"` and a `ui://` resource URI. The TUI polls that resource and renders a UI tree. Not a shell command. | Feature `tui_extensions_statusline` (Experimental "Custom status line", default off); `tui.status_line_provider`; `/statusline` rows "Choose a status line provider" / "Create a custom status line" | codex-rs/features/src/lib.rs:1191-1198; codex-rs/tui/src/app/startup.rs:68-75; codex-rs/tui/src/statusline_provider/descriptor.rs:22-67; codex-rs/config/src/types.rs:1035-1036; codex-rs/tui/src/bottom_pane/status_line_setup.rs:328-353 |
| Provider discovery and polling timings | Lookup timeout 5 s; inventory head start 2 s; at most 4 concurrent probes; reader waits / retries on a 1 s cadence. | Automatic | codex-rs/tui/src/statusline_provider.rs:28-36; codex-rs/tui/src/statusline_provider/discovery.rs:20-21; codex-rs/tui/src/chatwidget/statusline_reader.rs:1-1; codex-rs/tui/src/chatwidget/statusline_reader.rs:294-308 |
| Provider-facing snapshot | State handed to the provider has sections `account`, `app`, `config`, `thread` (TypeScript types exported in tests as `statusline.d.ts`). | Automatic | codex-rs/tui/src/chatwidget/statusline_state.rs:23-40 |
| Status line metrics | Counter `codex.statusline.first_prompt` with mode `feature_off` / `custom` / `builtin`, honouring analytics consent. | Automatic | codex-rs/tui/src/statusline_metrics.rs:52-87 |
| Effort-change status-line transition | When reasoning effort changes to Max or Ultra, the status line slides out, the letters `M A X` / `U L T R A` assemble, hold and fade, then the new line fades in. Skipped on ANSI-16 / unknown colour. | Reasoning effort change; `tui.animations` + `tui.effects.effort` | codex-rs/tui/src/bottom_pane/effort_status_line.rs:1-12; codex-rs/tui/src/bottom_pane/effort_status_line.rs:34-45 |

## 8. Terminal title and terminal status protocols

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Terminal title config | Ordered list of item ids written to the window/tab title. | `tui.terminal_title` (array of strings) | codex-rs/config/src/types.rs:1043-1050 |
| Default title items | `activity`, `thread-name`, `project-name`. | Default | codex-rs/tui/src/chatwidget/status_surfaces.rs:26-29 |
| Title item catalogue (25 ids) | `app-name`, `project-name` (alias `project`), `current-dir`, `activity` (alias `spinner`), `run-state` (alias `status`), `thread-name`, `thread-title` (alias `thread`), `git-branch`, `context-remaining`, `context-used` (alias `context-usage`), `five-hour-limit`, `weekly-limit`, `codex-version`, `used-tokens`, `total-input-tokens`, `total-output-tokens`, `thread-credits`, `estimated-thread-cost`, `thread-id` (alias `session-id`), `fast-mode`, `daybreak`, `model` (alias `model-name`), `model-with-reasoning`, `reasoning`, `task-progress`. | `tui.terminal_title` | codex-rs/tui/src/bottom_pane/title_setup.rs:24-89; codex-rs/tui/src/bottom_pane/title_setup.rs:91-140 |
| Title separators | Items joined with space-pipe-space, except a plain space on either side of the activity item. | Automatic | codex-rs/tui/src/bottom_pane/title_setup.rs:178-193 |
| Title spinner | Braille frames `⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏` advancing every 100 ms while a task runs or MCP is starting. Prefixed with `●` while the microphone is listening. | `activity` item; `tui.animations` + `tui.effects.progress` | codex-rs/tui/src/chatwidget/status_surfaces.rs:31-36; codex-rs/tui/src/chatwidget/status_surfaces.rs:1048-1068; codex-rs/tui/src/chatwidget/status_surfaces.rs:1082-1095 |
| Action-required title | When blocked on the user the activity item becomes "[ ! ] Action Required", blinking with "[ . ] Action Required" every 1 s. | Automatic; blink needs `tui.animations` + `tui.effects.title` | codex-rs/tui/src/chatwidget/status_surfaces.rs:38-43; codex-rs/tui/src/chatwidget/status_surfaces.rs:1097-1101; codex-rs/config/src/tui_effects.rs:22-23 |
| Task progress in title | "Tasks <done>/<total>" from the last `update_plan` snapshot. | `task-progress` item | codex-rs/tui/src/chatwidget/status_surfaces.rs:1115-1122 |
| `/title` setup UI | Multi-select picker "Configure Terminal Title" with ordering, live preview (applied to the real title while browsing), confirm, cancel restore. Works while disconnected. | `/title` | codex-rs/tui/src/bottom_pane/title_setup.rs:250-301; codex-rs/tui/src/slash_command.rs:130-130 |
| Title write path | OSC 0 terminated with BEL. Text is sanitised (controls, bidi / invisible characters, whitespace runs) and capped at 240 chars. Under GNU Screen (`STY` set) the title is forced to printable ASCII. Previous title is not restored; clear writes an empty title. | Automatic | codex-rs/tui/src/terminal_title.rs:1-21; codex-rs/tui/src/terminal_title.rs:31-36; codex-rs/tui/src/terminal_title.rs:67-109 |
| OSC 7501 lifecycle status | Emits `OSC 7501 ; state=<idle,working,blocked,done,error>:app=codex[:kind=permission,question,auth]`. Skipped on VTE older than 0.54. Cleared with `state=clear`. | Automatic | codex-rs/tui/src/terminal_program_status.rs:1-6; codex-rs/tui/src/terminal_program_status.rs:25-26; codex-rs/tui/src/terminal_program_status.rs:92-134; codex-rs/tui/src/terminal_program_status.rs:219-239; codex-rs/tui/src/terminal_program_status.rs:248-272 |
| iTerm2 session status (OSC 21337) | Direct iTerm2 sessions (no multiplexer, no Screen) also get `status=Idle/Working/Waiting`, an indicator colour (#00d75f, #ff9500, #5f87ff) and bounded detail text. | Automatic in iTerm2 | codex-rs/tui/src/terminal_program_status.rs:109-123; codex-rs/tui/src/terminal_program_status.rs:230-234; codex-rs/tui/src/terminal_program_status.rs:250-257 |

## 9. Theming and colour

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Syntax theme config | Kebab-case theme name; when set it overrides light/dark auto-detection. | `tui.theme` | codex-rs/config/src/types.rs:1052-1057 |
| Bundled themes (two_face) | 32 embedded themes: ansi, base16 (+ eighties-dark, mocha-dark, ocean-dark, ocean-light, 256), catppuccin (frappe, latte, macchiato, mocha), coldark (cold, dark), dark-neon, dracula, github, gruvbox (dark, light), inspired-github, 1337, monokai-extended (+ bright, light, origin), nord, one-half (dark, light), solarized (dark, light), sublime-snazzy, two-dark, zenburn. | `/theme` or `tui.theme` | codex-rs/tui/src/render/highlight.rs:1-4; codex-rs/tui/src/render/highlight.rs:160-194 |
| Bundled "model" themes | Six extra `.tmTheme` assets shipped in the binary: ada, babbage, curie, cushman, dali, davinci. A custom file with the same name takes precedence. | `/theme` or `tui.theme` | codex-rs/tui/src/render/model_themes.rs:7-28; codex-rs/tui/src/render/highlight.rs:467-470 |
| Custom themes | Any valid `.tmTheme` under `$CODEX_HOME/themes/` is listed (suffix "(custom)") and loadable by file stem. | Drop a file in `$CODEX_HOME/themes/` | codex-rs/tui/src/render/highlight.rs:200-206; codex-rs/tui/src/render/highlight.rs:433-466; codex-rs/tui/src/theme_picker.rs:341-345 |
| Adaptive default theme | Light terminal background selects `catppuccin-latte`; otherwise `catppuccin-mocha`. | Automatic when `tui.theme` is unset | codex-rs/tui/src/render/highlight.rs:209-216 |
| Theme validation warnings | Unknown name: "Theme \"…\" not found. Using the default theme." Unparseable custom file gets its own warning. Both become startup warnings. | Automatic | codex-rs/tui/src/render/highlight.rs:132-158; codex-rs/tui/src/lib.rs:2116-2124 |
| `/theme` picker | Searchable list "Select Syntax Theme" with live preview on cursor move, restore on cancel, persist on confirm. Preview is a diff snippet: side panel when at least 44 columns are available, otherwise a 4-line stacked snippet. | `/theme`; also `/config` → Theme | codex-rs/tui/src/theme_picker.rs:1-20; codex-rs/tui/src/theme_picker.rs:130-138; codex-rs/tui/src/theme_picker.rs:312-410; codex-rs/tui/src/slash_command.rs:132-132 |
| Light/dark detection | Terminal default fg/bg come from OSC 10 / OSC 11 (startup probe, cached). A background is "light" when luma `0.299r+0.587g+0.114b` exceeds 128. | Automatic | codex-rs/tui/src/terminal_probe.rs:29-36; codex-rs/tui/src/terminal_palette.rs:105-138; codex-rs/tui/src/terminal_palette.rs:200-213; codex-rs/tui/src/color.rs:1-5 |
| Colour depth detection | Levels TrueColor / Ansi256 / Ansi16 / Unknown from the `supports_color` crate. Windows Terminal (`WT_SESSION`, or detected name at Ansi16) is promoted to TrueColor unless `FORCE_COLOR` is set. | Env `FORCE_COLOR`, `WT_SESSION` | codex-rs/tui/src/terminal_palette.rs:6-21; codex-rs/tui/src/terminal_palette.rs:43-76 |
| Colour depth downgrade | TrueColor: RGB as is. Ansi256: nearest of xterm colours 16–255 by perceptual (Lab) distance. Ansi16 / Unknown: terminal default colour. | Automatic | codex-rs/tui/src/terminal_palette.rs:78-90; codex-rs/tui/src/terminal_palette.rs:231-234; codex-rs/tui/src/color.rs:14-75 |
| UI accent | ChatGPT Blue 200 (99,168,248); a darker blue (28,100,200) on light backgrounds. A theme may override via the `codex.accent` scope on 256-colour or truecolor terminals. | Automatic; theme scope `codex.accent` | codex-rs/tui/src/style.rs:21-30; codex-rs/tui/src/style.rs:139-156 |
| Secondary text style | Uses a measured blend (60% fg over bg) instead of the terminal DIM attribute, then the contrast helper. | Automatic | codex-rs/tui/src/style.rs:217-228 |
| Selection style | ChatGPT blue fill chosen by light/dark background; falls back to bold reverse video when the background is unknown or the fill cannot be resolved. | Automatic | codex-rs/tui/src/style/contrast.rs:35-60 |
| Per-thread colours | Thread name colour is derived from the full thread id over accent colours scanned from the active syntax theme; recomputed when the theme changes. | Automatic | codex-rs/tui/src/thread_color.rs:1-4; codex-rs/tui/src/thread_color.rs:22-60 |
| NO_COLOR handling | `NO_COLOR` is not referenced anywhere in `codex-rs/tui/src` (grep). It is reported only by `codex doctor`. Any effect inside the TUI would come from the `supports_color` crate: Unverified (crate source not in this repo). | Env `NO_COLOR`, `--no-color` (doctor) | codex-rs/cli/src/doctor.rs:1993-2012; codex-rs/tui/src/terminal_palette.rs:14-21 |

## 10. Animation and motion

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Master animation switch | Enables welcome screen, shimmer and spinners. | `tui.animations` (default true); `/config` → Effects → Animations | codex-rs/config/src/types.rs:930-933; codex-rs/tui/src/config_panel/render.rs:61-71 |
| Per-effect switches | `starfield`, `shimmer`, `welcome`, `effort`, `progress`, `title`; all default true and each also requires `tui.animations`. | `tui.effects.<name>` | codex-rs/config/src/tui_effects.rs:7-37; codex-rs/config/src/types.rs:938-940 |
| Motion mode abstraction | `MotionMode::{Animated, Reduced}`; callers must pick an explicit reduced-motion fallback (`Hidden` or `StaticBullet`). | Internal | codex-rs/tui/src/motion.rs:1-39 |
| Frame scheduler | Actor-style `FrameRequester` / scheduler coalesces redraw requests; draw notifications are clamped to 120 FPS (8.33 ms minimum interval). | Internal | codex-rs/tui/src/tui/frame_requester.rs:1-13; codex-rs/tui/src/tui/frame_rate_limiter.rs:1-31; codex-rs/tui/src/tui.rs:106-106 |
| Loading spinner glyph | 10 braille frames, 100 ms each; optional start delay; reduced motion shows a static `◌`. | Internal (`loading_glyph`) | codex-rs/tui/src/motion.rs:41-71 |
| Activity bullet | Truecolor terminals: shimmering `•`. Others: `•` / dim `◦` blinking every 600 ms. Reduced motion: hidden or a static dim `•`. | Status row, exec cells, MCP and search cells | codex-rs/tui/src/motion.rs:73-85; codex-rs/tui/src/motion.rs:101-115; codex-rs/tui/src/exec_cell/render.rs:203-210 |
| Generic shimmer (`shimmer_text`) | Time-synchronised sweep from process start: period 2 s over text length plus 10 cells of padding each side; cosine band of half-width 5 cells; blends default fg toward default bg at up to 90% and sets BOLD. Non-truecolor fallback steps DIM / normal / BOLD. | Onboarding login banners, hook status, loading labels | codex-rs/tui/src/shimmer.rs:21-80; codex-rs/tui/src/motion.rs:87-99 |
| Status-header shimmer (`summary_shimmer`) | Separate algorithm: waits 600 ms, then a 1 s sweep every 4 s; band half-width is 10% of text width, minimum 3 columns; per-grapheme alpha 0.5–1.0 of fg over bg. Requires truecolor plus known fg/bg, else static dim text. | Working row header | codex-rs/tui/src/summary_shimmer.rs:1-7; codex-rs/tui/src/summary_shimmer.rs:26-66 |
| Bidi-safe motion | Text containing RTL or Arabic-Indic digits is never shimmered per cell; it renders as one dim span. | Automatic | codex-rs/tui/src/motion.rs:89-89; codex-rs/tui/src/summary_shimmer.rs:38-42 |
| Onboarding shimmer cadence | Login banners request a frame every 100 ms while shimmering. | Automatic | codex-rs/tui/src/onboarding/auth.rs:725-732; codex-rs/tui/src/onboarding/auth/headless_chatgpt_login.rs:98-102 |
| Effort "ignition" animation | One-shot composer animation when reasoning effort becomes Max or Ultra; random style Wave / Aurora / Pulse (never the same twice); 33 ms frames; durations 900–1600 ms by style and tier. Static on terminals without 256-colour or truecolor. | Reasoning effort change; `tui.effects.effort` | codex-rs/tui/src/bottom_pane/effort_ignition.rs:1-11; codex-rs/tui/src/bottom_pane/effort_ignition.rs:41-44; codex-rs/tui/src/bottom_pane/effort_ignition.rs:63-93; codex-rs/tui/src/bottom_pane/effort_ignition_styles.rs:16-20 |
| Composer starfield | Brief braille "stars" fill blank composer cells for a new Astra task with an untouched prompt; 150 ms tick, 15 s idle timeout, 1 s fade. | `tui.effects.starfield`; `/config` → Effects → "Composer stars" | codex-rs/tui/src/bottom_pane/chat_composer/sparkle.rs:1-11; codex-rs/tui/src/bottom_pane/chat_composer/sparkle.rs:37-39; codex-rs/tui/src/bottom_pane/chat_composer/sparkle_field.rs:18-18 |
| Streaming commit tick | Transcript commit animation ticks at the target frame interval (8.33 ms). | Automatic | codex-rs/tui/src/app.rs:489-489 |

## 11. Notifications

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Notification events | `AgentTurnComplete`, `ExecApprovalRequested`, `EditApprovalRequested`, `ElicitationRequested`, `PlanModePrompt`, `AsyncQuestion`. | Automatic | codex-rs/tui/src/chatwidget/notifications.rs:26-34; codex-rs/tui/src/chatwidget/turn_runtime.rs:240-240; codex-rs/tui/src/chatwidget/tool_requests.rs:293-349; codex-rs/tui/src/chatwidget/questions.rs:51-51 |
| Notification text | Turn complete: first 200 graphemes of the response, whitespace-normalised, or "Agent turn complete". Others: "Approval requested: …", "Codex wants to edit <file or N files>", "Approval requested by <server>", "Plan mode prompt: …", "Question: …". | Automatic | codex-rs/tui/src/chatwidget/notifications.rs:36-67; codex-rs/tui/src/chatwidget/notifications.rs:98-131 |
| Event filter | `tui.notifications` is `true` / `false` or a list of type names: `agent-turn-complete`, `approval-requested`, `plan-mode-prompt`, `async-question`. | `tui.notifications` (default true) | codex-rs/config/src/types.rs:751-762; codex-rs/tui/src/chatwidget/notifications.rs:69-96 |
| Coalescing and priority | One pending notification per frame; approval / question / plan prompts (priority 1) are not replaced by turn-complete (priority 0). Posted on the next draw. | Automatic | codex-rs/tui/src/chatwidget/notifications.rs:5-23; codex-rs/tui/src/chatwidget/notifications.rs:80-89 |
| Focus gating | Default: notify only while the terminal is unfocused; `always` notifies regardless. | `tui.notification_condition` = `unfocused` (default) or `always`; `/config` → "Notify when" | codex-rs/config/src/types.rs:785-793; codex-rs/tui/src/tui.rs:130-135; codex-rs/tui/src/tui.rs:1116-1125 |
| Method selection | `auto` picks OSC 9 on Ghostty, iTerm2, Kitty, Warp, WezTerm and BEL everywhere else. OSC 777 is only used when set explicitly. | `tui.notification_method` = `auto` (default), `osc9`, `osc777`, `bel` | codex-rs/config/src/types.rs:764-772; codex-rs/tui/src/notifications/mod.rs:20-34; codex-rs/tui/src/notifications/mod.rs:58-67 |
| OSC wire format | OSC 9: `ESC ] 9 ; body BEL`. OSC 777: `ESC ] 777 ; notify ; Codex ; body ST`. Control chars become spaces; `;` becomes a fullwidth semicolon for OSC 777; Ghostty body capped at 255 bytes with an ellipsis; wrapped in tmux DCS passthrough under tmux. | Automatic | codex-rs/tui/src/notifications/osc.rs:13-14; codex-rs/tui/src/notifications/osc.rs:29-37; codex-rs/tui/src/notifications/osc.rs:59-85 |
| BEL backend | Writes a single `\x07`; message text is discarded. | `tui.notification_method = "bel"` or auto fallback | codex-rs/tui/src/notifications/bel.rs:11-24 |
| Backend failure handling | A write error logs a warning and disables notifications for the rest of the process. | Automatic | codex-rs/tui/src/tui.rs:1127-1143 |
| Test notification | `/config` → "Test notification" sends one after 5 s, bypassing the focus filter. | `/config` | codex-rs/tui/src/config_panel/mod.rs:358-364; codex-rs/tui/src/app/config_panel.rs:157-157; codex-rs/tui/src/tui/notification_preview.rs:6-14 |
| `/config` notification toggle | "Notifications" toggle; shown as unavailable when a custom event list is set in `config.toml`. | `/config` | codex-rs/tui/src/config_panel/mod.rs:329-357 |
| External `notify` program | Top-level `notify = ["prog", "arg"]`: spawned after each completed turn with one extra argument, a JSON payload (`type: "agent-turn-complete"`). Independent of the TUI notification settings. | `notify` (top-level config) | codex-rs/config/src/config_toml.rs:256-258; codex-rs/core/src/config/mod.rs:806-827; codex-rs/hooks/src/legacy_notify.rs:16-45 |
| Pet notifications | The terminal pet shows a state bubble: Running ("Thinking"), Waiting ("Needs input"), Review ("Ready"), Failed ("Blocked"), with lifetimes 3 min, 24 h, 7 days, 1 h. | Pet enabled | codex-rs/tui/src/pets/ambient.rs:41-44; codex-rs/tui/src/pets/ambient.rs:47-90 |

## 12. Accessibility

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Screen-reader detection | One-time probe with a 450 ms budget: macOS VoiceOver, Windows `SPI_GETSCREENREADER` or Narrator running in the same session, Linux AT-SPI `ScreenReaderEnabled` / `IsEnabled` or an Orca D-Bus name. | Automatic on first run with a user config file | codex-rs/tui/src/screen_reader.rs:1-24; codex-rs/tui/src/screen_reader.rs:111-185; codex-rs/tui/src/screen_reader_windows.rs:1-58 |
| What screen-reader mode changes | If a reader is detected and the user has not set `tui.animations`, it writes `tui.animations = false` to the user config. It always writes `tui.screen_reader_detection_done = true`, which skips future probes (either value skips). No other behaviour change was found in the files read. | `tui.screen_reader_detection_done`; set `tui.animations` to override | codex-rs/tui/src/screen_reader.rs:33-99; codex-rs/config/src/types.rs:935-936; codex-rs/tui/src/local_settings.rs:181-188 |
| OS reduced-motion support | An OS "reduce motion" request disables everything governed by `tui.animations` for the session without changing persisted config. Linux probe has a 250 ms timeout. | OS accessibility setting | codex-rs/tui/src/system_motion.rs:1-20; codex-rs/tui/src/system_motion.rs:50-78; codex-rs/tui/src/local_settings.rs:189-189 |
| Reduced-motion fallbacks | Spinner becomes `◌`, activity bullet becomes hidden or a static `•`, shimmer becomes plain text, fresh-conversation logo is hidden. | `tui.animations = false` or OS setting | codex-rs/tui/src/motion.rs:60-62; codex-rs/tui/src/motion.rs:80-98; codex-rs/tui/src/empty_state_animation.rs:205-212 |
| Minimum text contrast | Informative foregrounds are resolved against their real background with a 4.5 minimum contrast before palette reduction; ANSI colours owned by the terminal are left untouched. Cache capped at 512 entries. | Automatic | codex-rs/tui/src/style/contrast.rs:1-33; codex-rs/tui/src/style.rs:198-215 |
| Title sanitisation | Title text strips control and bidi / invisible formatting characters (Trojan-Source class) and collapses whitespace. | Automatic | codex-rs/tui/src/terminal_title.rs:10-16; codex-rs/tui/src/terminal_title.rs:124-140 |
| Clock format | Host 12 h / 24 h preference detected once; unknown keeps 12-hour output. | Automatic | codex-rs/tui/src/clock_format.rs:1-23 |
| Narrow-width guards | Shared display-width helpers and guards that return `None` when a fixed prefix leaves no content width, so callers render a prefix-only fallback. | Automatic | codex-rs/tui/src/width.rs:1-24 |

## 13. Update flow

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Update check gating | Whole module is compiled only in release builds. Skipped when disabled in config or when the build is a source build (version 0.0.0). | `check_for_update_on_startup` (top-level, default true) | codex-rs/tui/src/updates.rs:1-30; codex-rs/tui/src/update_versions.rs:17-20; codex-rs/config/src/config_toml.rs:551-551; codex-rs/core/src/config/mod.rs:4521-4521 |
| Check cadence and caching | Cached in `$CODEX_HOME/version.json` (`latest_version`, `last_checked_at`, `dismissed_version`). If missing or older than 20 hours, a background refresh is spawned; this run uses the previously cached value, so a new release surfaces on the next launch. | Automatic | codex-rs/tui/src/updates.rs:32-58; codex-rs/tui/src/updates_cache.rs:9-27 |
| Version sources | GitHub `releases/latest` (tag must start with `rust-v`); Homebrew installs use the cask API; npm / bun / pnpm / Vite+ installs additionally require the npm `latest` dist-tag to match and the version to have tarball and integrity metadata. Daemon-managed installs skip the check. | Automatic | codex-rs/tui/src/updates.rs:60-148; codex-rs/tui/src/update_versions.rs:1-15; codex-rs/tui/src/npm_registry.rs:4-69 |
| Update prompt | Full-screen picker "Update available · <current> → <latest>" with "Release notes:" URL. Options: "Update now (runs `<command>`)", "Skip", "Skip until next version". Default highlight Update now. | Up/`k`, Down/`j`, `1`/`2`/`3`, Enter; Esc / Ctrl+C / Ctrl+D = Skip | codex-rs/tui/src/update_prompt.rs:42-42; codex-rs/tui/src/update_prompt.rs:104-156; codex-rs/tui/src/update_prompt.rs:203-250 |
| Prompt preconditions | Shown only when a newer version is cached, it was not dismissed, and the install method maps to an update action. | Automatic | codex-rs/tui/src/update_prompt.rs:50-60; codex-rs/tui/src/updates.rs:150-166 |
| "Skip until next version" | Persists `dismissed_version`; the prompt stays hidden until a different latest version appears. | Option 3 | codex-rs/tui/src/update_prompt.rs:95-100; codex-rs/tui/src/updates_cache.rs:29-48 |
| Per-install-method commands | npm: `npm install -g @openai/codex`; bun: `bun install -g @openai/codex`; Vite+: `vp install -g @openai/codex`; pnpm: `pnpm add -g @openai/codex`; brew: `brew upgrade --cask codex`; standalone Unix: `sh -c` fetching `https://chatgpt.com/codex/install.sh`; standalone Windows: PowerShell `irm https://chatgpt.com/codex/install.ps1`; daemon: `codex app-server daemon update`. Unknown install method: no action. | "Update now" (runs after the TUI exits) | codex-rs/tui/src/update_action.rs:8-80; codex-rs/tui/src/update_action.rs:192-206 |
| Release notes link | `https://github.com/openai/codex/releases/latest`, shown in the prompt and in the transcript notice. | n/a | codex-rs/tui/src/update_prompt.rs:42-42; codex-rs/tui/src/history_cell/notices.rs:57-59 |

## 14. `/config`, `/experimental`, `/keymap` (summary level)

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| `/config` panel | Searchable catalogue of settings grouped by section. Entries seen: Theme, Effects, Tips, Status line colors, Status line display, Terminal title display, Notifications, Notify when, Test notification, Keyboard shortcuts, Start in Vim mode, Paste detection, Mouse scroll speed, Automatic recaps, Session picker layout, Resume directory, Model providers, Copy on select, Deselect after copy, Right-click paste, Collapse turn details. | `/config` | codex-rs/tui/src/config_panel/mod.rs:1-4; codex-rs/tui/src/config_panel/mod.rs:275-463; codex-rs/tui/src/slash_command.rs:97-97 |
| `/config` Effects sub-view | "Effects" view with two toggles: "Animations" and "Composer stars" (unavailable with reason "Turn on Animations to show Astra task stars" when animations are off). | `/config` → Effects | codex-rs/tui/src/config_panel/render.rs:41-119 |
| `/experimental` menu | Fetches server experimental features (pages of 100, at most 10 pages), shows checkboxes, saves through a config batch write. Copy notes that some features need a new task or server restart. | `/experimental` | codex-rs/tui/src/experimental_features.rs:1-60; codex-rs/tui/src/bottom_pane/experimental_features_view.rs:80-129; codex-rs/tui/src/slash_command.rs:154-154 |
| `/keymap` picker | Three-step guided remap: choose action, choose replace / add / remove, capture a key, a two-stroke chord, or a leader-prefixed key. Writes `tui.keymap.<context>.<action>`. | `/keymap`; `tui.keymap` | codex-rs/tui/src/keymap_setup.rs:1-18; codex-rs/config/src/types.rs:1084-1089; codex-rs/tui/src/slash_command.rs:151-151 |

## 15. Pets and Daybreak

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Terminal pets | Ambient animated sprite drawn with a terminal image protocol near the composer. Built-in pets are downloaded on demand into a `$CODEX_HOME` cache; custom pets live at `$CODEX_HOME/pets/<pet-id>/pet.json`. | `/pets` ("choose or hide the terminal pet"); `tui.pet`; `tui.pet_anchor` = `composer` (default) or `screen-bottom` | codex-rs/tui/src/pets/mod.rs:1-14; codex-rs/tui/src/pets/mod.rs:59-60; codex-rs/config/src/types.rs:1059-1069; codex-rs/config/src/types.rs:804-812; codex-rs/tui/src/slash_command.rs:133-133 |
| Built-in pet catalogue | Eight pets: Codex, Dewey, Fireball, Rocky, Seedy, Stacky, BSOD, Null Signal. Spritesheets are 8x9 frames of 192x208 px (WebP). | `/pets` | codex-rs/tui/src/pets/catalog.rs:10-74 |
| Pet image protocols | Kitty graphics, Kitty local-file (recent iTerm2), or Sixel. Unsupported in tmux and Zellij and on old iTerm2, each with an explanatory message. Kitty / WezTerm detected by env vars first. | Automatic | codex-rs/tui/src/pets/image_protocol.rs:31-35; codex-rs/tui/src/pets/image_protocol.rs:63-77; codex-rs/tui/src/pets/image_protocol.rs:119-169 |
| Pet asset download | CDN `https://persistent.oaistatic.com/codex/pets/v1`, cache dir `cache/tui-pets`, 60 s timeout, 4 MiB cap. | Automatic on selection | codex-rs/tui/src/pets/asset_pack.rs:27-31 |
| Pet picker | "Select Pet" / "Choose a pet to wake in the terminal."; searchable; first entry "Disable terminal pets". | `/pets` | codex-rs/tui/src/pets/picker.rs:121-126; codex-rs/tui/src/pets/picker.rs:151-151 |
| Pet motion gating | Pet frames stop advancing when animations are disabled; frame rate capped at 60 fps, 256 frames max. | `tui.animations` | codex-rs/tui/src/pets/ambient.rs:189-190; codex-rs/tui/src/pets/ambient.rs:212-213; codex-rs/tui/src/pets/model.rs:29-30 |
| Pets feature stage | No `Feature::` flag gates pets (grep of the features crate for a pet id returned nothing). Stage: Unverified beyond that absence. | n/a | codex-rs/tui/src/pets/mod.rs:1-14 |
| Daybreak | An account-scoped cyber access program selected per turn. Requires the OpenAI provider with ChatGPT sign-in or a Daybreak-enabled API key, and a model whose catalogue entry lists the program. Errors tell the user to use `/daybreak` to turn it off. | `/daybreak` ("turn Daybreak on or off"); status / title item `daybreak` | codex-rs/tui/src/daybreak.rs:1-38; codex-rs/tui/src/daybreak.rs:40-104; codex-rs/tui/src/slash_command.rs:140-140; codex-rs/tui/src/bottom_pane/status_line_setup.rs:145-146 |
| Daybreak feature stage | `Feature::CliDaybreak`, key `cli_daybreak`, Stable, default enabled. | `features.cli_daybreak` | codex-rs/features/src/lib.rs:1644-1647 |

## Feature flags looked up

| Feature | What it does | How invoked (key / command / flag / config key) | Evidence |
|---|---|---|---|
| `Feature::TuiExtensionsStatusLine` | Custom (MCP) status line. Experimental, default off; menu text "Restart the TUI, then use /statusline." | `features.tui_extensions_statusline` | codex-rs/features/src/lib.rs:1191-1198 |
| `Feature::BedrockSetupWizard` | Bedrock onboarding wizard. Stable, default on. | `features.bedrock_setup_wizard` | codex-rs/features/src/lib.rs:2384-2387 |
| `Feature::GcpSetupWizard` | Vertex AI onboarding wizard. Stable, default off. | `features.gcp_setup_wizard` | codex-rs/features/src/lib.rs:2390-2393 |
| `Feature::GatewaySetupWizard` | Custom provider / gateway wizard. Stable, default off. | `features.gateway_setup_wizard` | codex-rs/features/src/lib.rs:2396-2399 |
| `Feature::CliDaybreak` | Daybreak. Stable, default on. | `features.cli_daybreak` | codex-rs/features/src/lib.rs:1644-1647 |
| `Feature::TuiWorkspace` | Stable, default on. | `features.tui_workspace` | codex-rs/features/src/lib.rs:1179-1182 |
| `Feature::TuiMultiBackend` | Under development, default off. | `features.tui_multi_backend` | codex-rs/features/src/lib.rs:1185-1188 |
| `Feature::CollaborationModes` | Stage `Removed`, `default_enabled: true` (Plan mode indicator still referenced 53 times in the TUI). | `features.collaboration_modes` | codex-rs/features/src/lib.rs:2366-2369 |
| `Feature::FastMode` / `Feature::UltrafastMode` | Both Stable, default on. | `features.fast_mode`, `features.ultrafast_mode` | codex-rs/features/src/lib.rs:2414-2423 |
| `Feature::Goals` | Stable, default on. | `features.goals` | codex-rs/features/src/lib.rs:2318-2321 |
| `Feature::PreventIdleSleep` | Platform-conditional stage; experimental name "Prevent sleep while running". Default value: Unverified (line not read). | `features.prevent_idle_sleep` | codex-rs/features/src/lib.rs:2456-2465 |

## Constants and timings

- `MIN_FRAME_INTERVAL` = 8_333_334 ns (120 FPS cap) — codex-rs/tui/src/tui/frame_rate_limiter.rs:13
- `TARGET_FRAME_INTERVAL` = `MIN_FRAME_INTERVAL` — codex-rs/tui/src/tui.rs:106
- `COMMIT_ANIMATION_TICK` = `TARGET_FRAME_INTERVAL` — codex-rs/tui/src/app.rs:489
- Spinner `FRAME_DURATION` = 100 ms; `FRAMES` = `⠋ ⠙ ⠹ ⠸ ⠼ ⠴ ⠦ ⠧ ⠇ ⠏` (10) — codex-rs/tui/src/motion.rs:58-59
- Reduced-motion spinner glyph = `◌` — codex-rs/tui/src/motion.rs:61
- Activity bullet blink half-period (non-truecolor) = 600 ms — codex-rs/tui/src/motion.rs:112
- Generic shimmer: `padding` = 10 cells; `sweep_seconds` = 2.0; `band_half_width` = 5.0; highlight blend factor 0.9 — codex-rs/tui/src/shimmer.rs:27-54
- Generic shimmer fallback thresholds: intensity < 0.2 DIM, < 0.6 normal, else BOLD — codex-rs/tui/src/shimmer.rs:71-80
- Summary shimmer: `START_DELAY` = 600 ms; `SWEEP_SECONDS` = 1.0; `INTERVAL_SECONDS` = 4.0 — codex-rs/tui/src/summary_shimmer.rs:26-28
- Summary shimmer band half-width = max(10% of width, 3 cols); alpha = 0.5 + 0.5·intensity — codex-rs/tui/src/summary_shimmer.rs:49-61
- Status row redraw = 32 ms animated, 1_000 ms clock-only — codex-rs/tui/src/status_indicator_widget.rs:306-314
- `STATUS_DETAILS_DEFAULT_MAX_LINES` = 3; `DETAILS_PREFIX` = `  └ ` — codex-rs/tui/src/status_indicator_widget.rs:47-48
- Empty-state `FRAME_INTERVAL` = 50 ms; `SETTLED_BLOSSOM` = 0.5 — codex-rs/tui/src/empty_state_animation.rs:32-34
- Empty-state `STATIC_FADE` = 400 ms; `STATIC_OPACITY` = 0.18; `LOOP_SECONDS` = 7.2; `SPIN_DURATION` = 10_800 ms — codex-rs/tui/src/empty_state_animation/sequence.rs:5-9
- Empty-state `MAX_COLUMNS` = 60; `MAX_ROWS` = 24; first-screen `STAGE_ROWS` = 21, `MIN_STAGE_ROWS` = 14 — codex-rs/tui/src/empty_state_animation/renderer.rs:13-14; codex-rs/tui/src/empty_state_animation.rs:201-202
- Welcome `MIN_ANIMATION_HEIGHT` = 41; `MIN_ANIMATION_WIDTH` = 64; `ANIMATION_WIDTH` = 60; `ANIMATION_HEIGHT` = 21 — codex-rs/tui/src/onboarding/welcome.rs:28-31
- Onboarding shimmer frame request = 100 ms — codex-rs/tui/src/onboarding/auth.rs:728; codex-rs/tui/src/onboarding/auth/headless_chatgpt_login.rs:101
- `TERMINAL_TITLE_SPINNER_INTERVAL` = 100 ms; `TERMINAL_TITLE_ACTION_REQUIRED_INTERVAL` = 1 s — codex-rs/tui/src/chatwidget/status_surfaces.rs:36-39
- `MAX_TERMINAL_TITLE_CHARS` = 240 — codex-rs/tui/src/terminal_title.rs:36
- `MIN_VTE_VERSION_WITH_SAFE_OSC` = 5400 — codex-rs/tui/src/terminal_program_status.rs:26
- `QUIT_SHORTCUT_TIMEOUT` = 1 s; `DOUBLE_PRESS_QUIT_SHORTCUT_ENABLED` = false — codex-rs/tui/src/bottom_pane/mod.rs:249-258
- `FOOTER_CONTEXT_GAP_COLS` = 1 — codex-rs/tui/src/bottom_pane/footer.rs:91
- `LIVE_PREFIX_COLS` = 2; `FOOTER_INDENT_COLS` = 2 — codex-rs/tui/src/ui_consts.rs:10-11
- Warning notice budget = max(available/2, 14) columns — codex-rs/tui/src/bottom_pane/chat_composer/warning_notice.rs:41-42
- Shortcut help `COLUMN_GAP` = 4 — codex-rs/tui/src/shortcut_help.rs:10
- `STATUS_LINE_SEPARATOR` = ` · `; saturation 85%; brightness 100% — codex-rs/tui/src/bottom_pane/status_line_style.rs:18-20
- Statusline provider `LOOKUP_TIMEOUT` = 5 s; `INVENTORY_HEAD_START` = 2 s; `MAX_CONCURRENT_PROBES` = 4 — codex-rs/tui/src/statusline_provider.rs:28; codex-rs/tui/src/statusline_provider/discovery.rs:20-21
- Statusline reader retry / deadline = 1 s — codex-rs/tui/src/chatwidget/statusline_reader.rs:294-308
- Effort ignition: `CHARGE` = 150 ms; `IGNITION_FRAME_TICK` = 33 ms; totals (Max, Ultra) Wave 1000/1300, Aurora 1300/1600, Pulse 900/1250 ms; `PROMPT_ACCENT_ALPHA` = 0.86 — codex-rs/tui/src/bottom_pane/effort_ignition.rs:41-44; codex-rs/tui/src/bottom_pane/effort_ignition.rs:83-93
- Effort ignition styles: `WAVE_HALF_WIDTH` = 9.0; `PULSE_HALF_WIDTH` = 4.5; `SPARK_START` = 900 ms; `SPARK_FRAME` = 100 ms; glyphs `· ✦ ✧` — codex-rs/tui/src/bottom_pane/effort_ignition_styles.rs:16-20
- Effort status line: `SCROLL_OUT` = 620 ms; `LABEL_ASSEMBLE` = 700 ms; `LABEL_HOLD` = 360 ms; `LABEL_FADE_OUT` = 340 ms; `STATUS_FADE_IN` = 480 ms; frame tick 33 ms — codex-rs/tui/src/bottom_pane/effort_status_line.rs:34-45
- Composer starfield: `FRAME_TICK` = 150 ms; `IDLE_TIMEOUT` = 15 s; `IDLE_FADE` = 1 s; 8 braille dot glyphs — codex-rs/tui/src/bottom_pane/chat_composer/sparkle.rs:37-39; codex-rs/tui/src/bottom_pane/chat_composer/sparkle_field.rs:18
- Turn tips: `WORKING_DELAY` = 30 s; `COMPLETION_INTERVAL` = 3; `COMPLETION_LIMIT` = 2 — codex-rs/tui/src/app/turn_tips.rs:11-13
- Announcement fetch timeout = 2000 ms — codex-rs/tui/src/tooltips.rs:255
- App-tip probability = 8/10 — codex-rs/tui/src/tooltips.rs:65
- `AGENT_NOTIFICATION_PREVIEW_GRAPHEMES` = 200; question summary cap 30 graphemes — codex-rs/tui/src/chatwidget/notifications.rs:126-131
- `GHOSTTY_BODY_BYTES` = 255 — codex-rs/tui/src/notifications/osc.rs:14
- Test notification delay = 5 s — codex-rs/tui/src/app/config_panel.rs:157
- Terminal probe `DEFAULT_TIMEOUT` = 250 ms; `MAX_TERMINAL_PROBE_BYTES` = 1024; `MAX_STARTUP_PROBE_BYTES` = 64 KiB; `MAX_TERMINAL_CSI_BYTES` = 64 — codex-rs/tui/src/terminal_probe.rs:27; codex-rs/tui/src/terminal_probe.rs:69-71
- Screen-reader `DETECTION_TIMEOUT` = 450 ms — codex-rs/tui/src/screen_reader.rs:17
- Linux reduced-motion portal timeout = 250 ms — codex-rs/tui/src/system_motion.rs:53
- Update check staleness = 20 hours — codex-rs/tui/src/updates.rs:38
- `MIN_TEXT_CONTRAST` = 4.5; `MAX_CACHED_FOREGROUNDS` = 512 — codex-rs/tui/src/style/contrast.rs:18-19
- Light-background threshold: luma > 128 — codex-rs/tui/src/color.rs:1-5
- Secondary text blend alpha = 0.6 — codex-rs/tui/src/style.rs:222
- Theme picker `WIDE_PREVIEW_MIN_WIDTH` = 44; left inset 2; frame padding 1 — codex-rs/tui/src/theme_picker.rs:130-136
- Startup draft: `STARTUP_EVENT_BATCH_SIZE` = 64; `STARTUP_PASTE_NEWLINE_TIMEOUT` = 120 ms — codex-rs/tui/src/startup_draft.rs:46-47
- Pets: lifetimes Running 3 min, Failed 1 h, Waiting 24 h, Review 7 d; target height 75 px; composer gap 10 px; row height 15 px — codex-rs/tui/src/pets/ambient.rs:37-44
- Pets: `MAX_PET_FRAMES` = 256; `MAX_ANIMATION_FPS` = 60 — codex-rs/tui/src/pets/model.rs:29-30
- Pets download: timeout 60 s; max 4 MiB — codex-rs/tui/src/pets/asset_pack.rs:30-31
- Key chords: `CHORD_REVEAL_DELAY` = 350 ms; `KEY_CHORD_TIMEOUT` = 1 s — codex-rs/tui/src/keymap/chords.rs:31-32
- Plugin catalogue loading: delay 1 s, interval 100 ms — codex-rs/tui/src/chatwidget/plugin_catalog.rs:65-66
- Realtime split-flap `FRAME_INTERVAL` = 45 ms; `MICROPHONE_METER_INTERVAL` = 100 ms — codex-rs/tui/src/chatwidget/realtime_split_flap.rs:20; codex-rs/tui/src/chatwidget/realtime.rs:63
- Backtrack overlay animation tick = 50 ms — codex-rs/tui/src/app_backtrack.rs:470
- `WORKSPACE_HEADLINE_REFRESH_INTERVAL` = 5 min — codex-rs/tui/src/workspace_messages.rs:5

## Notes / surprises

- The "ASCII welcome animation" is not ASCII and has no frame files or variants. It is a procedural 3D-lit braille render of a morph between the OpenAI and Codex marks. `codex-rs/tui/assets` holds only `inline_visualization`, `prompt_for_init_command.md`, `themes`, `tooltips.txt`.
- The session header is not a bordered card and does not show the model in styled output. A border helper exists in the same file (`with_border_with_inner_width`, session.rs:14-41) but the header does not use it.
- Startup warnings render zero inline lines. They surface as the footer notice "⚠ N warnings" and through `/warnings`.
- Double-press Ctrl+C quit is compiled off (`DOUBLE_PRESS_QUIT_SHORTCUT_ENABLED = false`) although the reminder text and timeout remain.
- `single_line_footer_layout`, the documented width-collapse logic in `footer.rs`, is `#[cfg(test)]` only. The live collapse logic is `chat_composer/passive_hints.rs`.
- There are two distinct shimmer algorithms: a continuous 2 s sweep (`shimmer.rs`) and a "1 s sweep every 4 s after a 600 ms delay" variant for the working header (`summary_shimmer.rs`).
- Notification auto-detection never selects OSC 777. Only five terminals get OSC 9; everything else, including VS Code, Windows Terminal, Alacritty and Apple Terminal, gets a bare BEL with no message text.
- A single notification write error disables notifications for the rest of the process.
- The custom status line is an MCP tool contract (`openai/ui` entrypoint of type `statusline`, `ui://` resource, polled), not an external shell command. It is Experimental and default off.
- The update check never blocks startup: the result of today's background check is only shown on the next launch.
- Screen-reader detection edits the user's `config.toml` (sets `tui.screen_reader_detection_done`, and `tui.animations = false` when a reader is found).
- `NO_COLOR` does not appear in `codex-rs/tui/src`.
- The directory-trust prompt deliberately ignores `1` / `y` as a confirm: only Enter grants trust, to stop stray terminal response bytes from granting it.
- `bedrock_setup_wizard` is Stable and default on, so first-run sign-in can offer Amazon Bedrock without any flag.
- `Feature::CollaborationModes` has stage `Removed` yet `default_enabled: true`.
- The terminal emits lifecycle state through OSC 7501 and, in iTerm2, OSC 21337, in addition to the title.
- The codebase references model slugs `gpt-6-sol`, `gpt-6-luna`, `gpt-6-astra` and reasoning tiers Max / Ultra with dedicated celebration animations.
- Windows Terminal is promoted to truecolor even when `supports_color` reports 16 colours, unless `FORCE_COLOR` is set.

## NOT COVERED

Reading was stopped by the coordinator before these were examined. Nothing below is verified.

- Voice mode: `codex-rs/tui/voice.md` and `chatwidget/realtime.rs` were not read (only two interval constants and the footer voice dot were seen).
- Provider wizards in detail: `onboarding/bedrock.rs`, `onboarding/gcp.rs`, `onboarding/gateway.rs`, `onboarding/gateway_login.rs` fields, validation and screens.
- `device_login.rs` beyond its module line (`prefer_device_login` logic), and `local_chatgpt_auth.rs` (test-only module, not analysed).
- `app/startup.rs` in depth: exact position of the model migration prompt, unarchive prompt, security setup prefetch, and `tui::init` relative to the other launch steps.
- Conditions that trigger the startup hooks review (`startup_hooks_review.rs` logic beyond its strings).
- Per-item value formatting for status line and title items (`chatwidget/status_surfaces.rs` body), the run-state vocabulary, invalid-item warnings, git branch lookup.
- `statusline_provider/inventory.rs`, `chatwidget/statusline_reader/resource.rs`, `chatwidget/statusline_state/{account,usage}.rs`, and the `ui_tree` rendering used by extension status lines.
- `bottom_pane/shortcut_overlay/keyboard.rs` (diagram width and layout) and `key_hint.rs` (key label rendering, ASCII fallbacks).
- `bottom_pane/shortcut_hud.rs`, `bottom_pane/voice_strip.rs`, `bottom_pane/pending_input_preview.rs` (queued-message hints), `chat_composer/reconnect.rs`.
- `terminal-detection` crate: the full terminal name list and detection rules.
- `terminal_probe/windows.rs`, `terminal_probe/windows_replay.rs`, `terminal_probe/terminal_identity.rs`, `startup_replay.rs`.
- `codex-rs/tui/styles.md` (style guide) and the remainder of `style.rs` (user message, plan, hover, table styles).
- Diff / highlight rendering beyond theme selection; `diff_scope_backgrounds`.
- Pets: `frames.rs`, `sixel.rs`, `preview.rs`, `model.rs` custom-pet schema, anchor placement maths.
- Daybreak UI: the `/daybreak` command handler and notices as rendered.
- `/config` remaining machinery (`toggle.rs`, `input.rs`, section names) and the `/experimental` and `/keymap` views beyond module docs and strings.
- `backend_banners` rendering and actions; `clock_format.rs` detection implementation.
- The resume picker shown at startup; `worktree_startup.rs`; `oss_selection.rs` screens.
- Value of `TRANSCRIPT_REFLOW_DEBOUNCE` (app/resize_reflow.rs) and other resize timings.
- Whether `supports_color` honours `NO_COLOR` inside the TUI (crate source outside this repo).
- Default value and stage branches of `Feature::PreventIdleSleep`; any feature flags not listed in the table above.
- `tui.auto_recap`, `tui.alternate_screen` behaviour, and `[notice]` hide-keys other than `hide_gov_cloud_guidance`.
