# Craft TUI configuration

The TUI reads no files and no environment variables for its configuration
(the external editor's `$VISUAL`/`$EDITOR` are read when Ctrl+G is pressed,
see below).
The host that starts it (the `craft` CLI) loads the user's configuration and
maps it into `craft_tui::TuiConfig`, which is passed through
`TuiOptions::with_config`. This document describes that struct.

Configuration is validated when it is applied. An invalid value never stops
the TUI from starting: it produces a `ConfigIssue { field, problem }` with an
actionable message, the default is used instead, and the issues are shown as
notifications. `/config` shows the configuration in effect.

## In the configuration file

`craft` reads the `[tui]` section of the user configuration
(`~/.config/craft/config.toml`, or `--config`) and maps it onto `TuiConfig`
(`crates/craft-cli/src/commands/tui.rs`). Every key is optional; an unset key
keeps the default below. Keys have the names of the fields, except that
custom themes are `[[tui.themes]]` and key overrides `[[tui.keybindings]]`.
`--no-color` forces `color = false`. Before the interface opens, `craft`
prints each problem the TUI will report (`warning: config
\`tui.status_line[1]\`: unknown segment ...`) on stderr, so it is still
readable after leaving the TUI. The section is ignored by the daemon and may
not be set by project or workspace configuration files.

```toml
[tui]
theme = "solarized"
animations = "reduced"        # full | reduced | off
mouse = true
status_line = ["state", "elapsed", "approvals", "model", "tokens"]
refresh_secs = 10

[[tui.keybindings]]
scope = "component:composer"
chord = "ctrl+enter"
command = "composer.submit"

[[tui.themes]]
id = "solarized"
base = "dark"
tokens = { accent = "fg=#268bd2 bold", user = "fg=#2aa198" }
```

## Settings

| Field | Type | Default | Meaning | Validation |
|---|---|---|---|---|
| `theme` | string | `dark` (`monochrome` without colour) | theme id | must be a built-in or custom theme |
| `custom_themes` | list of `ThemeSpec` | none | user themes | each spec is validated; an invalid one is ignored |
| `keybindings` | list of `{scope, chord, command}` | none | overrides; `command: "none"` unbinds | scope, chord and command id are checked |
| `default_screen` | string | `conversation` | route shown at start-up | must exist and need no session |
| `ascii` | bool | detected from the locale | force ASCII (`true`) or Unicode glyphs | |
| `color` | bool | detected (`NO_COLOR`, `TERM`) | force colour on or off | |
| `mouse` | bool | `true` | mouse reporting: wheel scrolling, click to expand an entry; while it is on, the terminal's own selection usually needs Shift held while dragging | ignored when the terminal has no mouse support |
| `editor_mode` | `normal` \| `vim` | `normal` | composer editing: readline keys, or vim modes (Claude Code's `editorMode`) | other values are reported; `normal` is used |
| `bell` | bool | `false` | ring the bell on warnings and errors | |
| `reduced_motion` | bool | `false` | at most `animations = reduced` | |
| `animations` | `full` \| `reduced` \| `off` | `full` | motion (see below) | other values are reported |
| `toast_secs` | 1..=60 | 4 | lifetime of information notifications; warnings stay at least six seconds, errors until dismissed | out of range: default |
| `refresh_secs` | 1..=3600 | 5 | interval of the background refresh of sessions and approvals | out of range: default |
| `status_line` | list of segment ids | every segment | status-line segments in order of priority | unknown ids are reported and skipped |
| `markdown` | bool | `true` | render assistant messages as Markdown | |
| `syntax_highlighting` | bool | `true` | highlight fenced code | |
| `expand_tool_output` | bool | `false` | show tool output expanded instead of as a preview | |
| `tool_preview_lines` | 1..=50 | 3 | output lines of a collapsed result | out of range: default |
| `text_measure` | 40..=400 | 100 | widest text column of the transcript | out of range: default |
| `composer_max_rows` | 1..=50 | a third of the terminal, at least 3 | most rows the composer may take | out of range: default |
| `paste_collapse_lines` | 1..=1000 | 8 | pastes with more lines become a placeholder | out of range: default |
| `alternate_screen` | bool | when the terminal has one | use the alternate screen | |
| `keyboard_enhancement` | bool | when the terminal supports it | ask for distinct modified keys (Shift+Enter as a new line) | |
| `extensions` | map of id to value | none | initial state of registered extensions | unknown ids are reported |
| `left_opens_hub` | bool | `true` | `Left` twice on an empty composer leaves to the agent hub (the session keeps running) | |
| `hub_refresh_secs` | 1..=60 | 2 | refresh interval of the agent hub while it is visible and the server cannot push its feed (`feed.replay` pulls, or phase 0 polling without a feed; 10 s while the terminal is unfocused; doubling up to 30 s after failures). With a pushed feed nothing is polled | out of range: default |

`hub_pins` is no longer read (the key is still accepted in `config.toml`):
pins, the manual order and folded groups are the principal's hub preferences
on the daemon (`hub.preferences.*`), shared by every client. `craft agents
--workspace <path>` scopes the hub to one directory tree
(`TuiOptions::with_hub_workspace`).

The start screen is chosen by the host with `TuiOptions::with_entry`:
`Entry::Conversation` (`craft`) or `Entry::Agents` (`craft agents`, the agent
hub without a conversation).

## Status-line segments

Segments are shown in the configured order and dropped from the right when
the terminal is narrow, so the order is the priority. A segment without a
value is omitted. A connection problem is always shown first.

<!-- generated:segments -->
| Order | Segment id |
|---|---|
| 1 | `permission` |
| 2 | `state` |
| 3 | `elapsed` |
| 4 | `approvals` |
| 5 | `model` |
| 6 | `context` |
| 7 | `queue` |
| 8 | `workspace` |
| 9 | `processes` |
| 10 | `agents` |
| 11 | `tokens` |
| 12 | `cost` |
| 13 | `mode` |
| 14 | `attachment` |
| 15 | `clients` |
| 16 | `loading` |
| 17 | `connection` |
<!-- /generated:segments -->

What each segment shows and where it comes from is in
[`design.md`](design.md#6-status-line-research-144).

## Themes

Built in: `dark`, `light`, `high-contrast`, `monochrome`.

A custom theme is a `ThemeSpec { id, base, tokens }`: it starts from a
built-in theme (`base`, default `dark`) and overrides tokens. A token value is
a space-separated list of `fg=<colour>`, `bg=<colour>` and modifiers (`bold`,
`dim`, `italic`, `underlined`, `reversed`). Colours are ANSI names (`red`,
`light-blue`, `dark-gray`, …), `#rrggbb`, or an index `0`-`255`.

Tokens: `base`, `dim`, `accent`, `ok`, `warn`, `error`, `selection`, `focus`,
`border`, `user`, `assistant`, `tool`, `diff_add`, `diff_del`, `diff_hunk`,
`diff_context`, `line_number`, `header`, `status`, `prompt`, `user_band`,
`heading`, `code`, `code_block`, `gutter`, `link`, `quote`, `focus_line`,
`badge`, `syn_keyword`, `syn_string`, `syn_comment`, `syn_number`, `syn_type`,
`syn_function`, `syn_constant`.

An unknown base, an unknown token or an unparsable value rejects the whole
theme with one issue per problem.

The theme is adapted to the terminal: 24-bit colours become the nearest
256-colour or 16-colour entry (`COLORTERM`, `TERM`), subtle backgrounds are
dropped below 256 colours, and without colour (`NO_COLOR`, `TERM=dumb`) the
monochrome theme is used.

## Motion

| `animations` | Behaviour |
|---|---|
| `full` | spinner, sweep, blinking marker of running tools, completion flash, streaming caret |
| `reduced` | every indicator is static; elapsed counters keep updating once per second |
| `off` | plain state glyphs; the output does not depend on the animation clock |

`full` becomes `reduced` when `reduced_motion` is set and on terminals
without colour or Unicode. The timings are listed in
[`design.md`](design.md#10-motion).

## Terminal behaviour

* Raw mode, the alternate screen, bracketed paste and focus reporting are
  enabled on entry and restored on every exit path (normal exit, error,
  panic, SIGINT/SIGTERM/SIGHUP).
* The kitty keyboard protocol is enabled only when the terminal answers the
  query; mouse reporting unless `mouse` is `false`.
* Nothing but the renderer writes to the terminal while the TUI is active,
  with two deliberate exceptions, both run by the event loop for an effect:
  `/copy` writes one OSC 52 sequence (the terminal puts the text on the
  clipboard; over SSH and in tmux with `set-clipboard on` too), and Ctrl+G
  hands the terminal to the external editor.

## External editor

Ctrl+G in the composer opens the draft (collapsed pastes expanded) in
`$VISUAL`, else `$EDITOR`, else `vi`. These two variables are the only
environment the TUI reads, and only when the key is pressed. The command is
split on whitespace (`code --wait` works) and started directly, never
through a shell. The draft is written to a new file in the temporary
directory (created exclusively, mode 0600, removed afterwards); while the
editor runs the TUI stops reading the keyboard and leaves the alternate
screen. When the editor exits successfully the file's text replaces the
draft (one undo step); otherwise the draft is unchanged and a warning says
why.

## Prompt history

Submitted inputs are remembered (500 entries) with the workspace and the
session they were sent to. Up and Down browse the inputs of the open
session's workspace; Ctrl+R searches them and Ctrl+S in the search switches
between this workspace, this session and all sessions.

The history lives in memory unless the host passes a store:
`TuiOptions::with_prompt_history(Arc<dyn PromptHistoryStore>)`. The TUI calls
`load()` once at start-up and `append(&entry)` on a blocking worker for each
new input; the store owns the file format and its location.
