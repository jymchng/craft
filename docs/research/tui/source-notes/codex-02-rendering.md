# 02 - Conversation rendering, streaming and tool-execution display (Codex CLI TUI)

Source: `/root/.cache/craft-tui-research/codex-src`, tag `rust-v0.172.0`, commit `3d86e43`. Read-only source inspection; binary not run.
Status: study stopped early on handoff. Every row below cites lines that were read. See `## NOT COVERED` at the end.

## 1. Message layout, turn separators, render modes

| Feature | What it does | How invoked / when shown (key / command / flag / config key) | Evidence |
|---|---|---|---|
| History cell abstraction | Every transcript entry is a `HistoryCell` with separate renderings: `display_lines` (main view), `compact_hyperlink_lines` (owned transcript), `transcript_lines` (Ctrl+T overlay), `raw_lines` (raw mode) | Always | codex-rs/tui/src/history_cell/mod.rs:201-370 |
| Rich vs raw render mode | `HistoryRenderMode::Rich` (serialized `standard`) or `Raw` (`raw`); raw emits plain copy-friendly lines | `/raw` toggles; config `tui.raw_output_mode` (default false) | codex-rs/tui/src/history_cell/mod.rs:164-169; codex-rs/tui/src/chatwidget/slash_dispatch.rs:496-499; codex-rs/config/src/types.rs:976-979 |
| User prompt prefix glyph | Typed prompt starts with `› ` (bold dim); continuation lines indented two spaces | Every submitted user message | codex-rs/tui/src/history_cell/messages.rs:285-311 |
| Spoken prompt marker | Voice-transcribed prompt uses `› ` in red bold; leading whitespace trimmed | `UserMessagePresentation::Spoken` | codex-rs/tui/src/history_cell/messages.rs:250-256,285-289 |
| User prompt background band | Whole prompt block (plus one blank padded line above and below) gets a fill: white blended 16% on dark terminals, black 2% on light; fixed greys when background unknown | Every user message | codex-rs/tui/src/style.rs:103-127; codex-rs/tui/src/history_cell/messages.rs:316-328 |
| User prompt wrap width | Wraps at `width - (LIVE_PREFIX_COLS + 1)`, i.e. 2-col gutter plus 1-col right margin; FirstFit algorithm | Always | codex-rs/tui/src/history_cell/messages.rs:262-276; codex-rs/tui/src/ui_consts.rs:10 |
| User prompt markdown | Typed prompts without inline elements are rendered as Markdown; falls back to literal prose when no visible markup | Automatic | codex-rs/tui/src/history_cell/messages.rs:202-205,290-307 |
| User prompt inline elements | Text elements (mentions, placeholders) coloured with the accent colour when the background allows | Automatic | codex-rs/tui/src/history_cell/messages.rs:108-181 |
| User prompt sanitising | CSI sequences and control characters stripped (tabs/newlines kept) | Always | codex-rs/tui/src/history_cell/messages.rs:40-102 |
| Image labels in user prompt | Image placeholders not already in the text are listed above the message; image-only turns stay visible | Prompt with local/remote images | codex-rs/tui/src/history_cell/messages.rs:216-227,271-276,317-326 |
| Long URL in user prompt | Oversized URL tokens are force-split inside the gutter, each fragment keeps the full OSC 8 destination | Automatic | codex-rs/tui/src/history_cell/messages.rs:377-396 |
| Async question replies | Structured replies render as `↪ ` + `Re: ` caption then indented Markdown answer | `UserMessagePresentation::AsyncReplies` | codex-rs/tui/src/history_cell/messages.rs:30-37,279-283; codex-rs/tui/src/history_cell/async_replies.rs:47-61 |
| Assistant message prefix | First line `• ` (dim), all later lines two-space indent; wrapped continuation keeps the line's leading whitespace | Every assistant message | codex-rs/tui/src/history_cell/messages.rs:538-557,756 |
| Source-backed assistant cell | After streaming, the run of stream cells is replaced by one `AgentMarkdownCell` holding raw Markdown; re-rendered at the new width on resize; render cached | `ConsolidateAgentMessage` event | codex-rs/tui/src/history_cell/messages.rs:591-617,723-772; codex-rs/tui/src/chatwidget/streaming.rs:160 |
| Assistant content width | Markdown rendered at `width - 2` (prefix columns reserved) | Always | codex-rs/tui/src/history_cell/messages.rs:729-750 |
| Final-message separator ("Worked for") | Dim, 2-space-indented text label (no rule line): `Worked for {h}h {m}m {s}s`, `<1s` when zero, then completion time, joined with ` • ` | After the assistant's final answer of a turn | codex-rs/tui/src/history_cell/separators.rs:106-141,143-160 |
| Completion timestamp | Time only for today, `%b %-d at ` prefix for other days, year added for other years; host clock format | Same separator | codex-rs/tui/src/history_cell/separators.rs:12-19,123-136 |
| Runtime metrics in separator | Appends `Local tools: N calls (dur)`, `Inference: …`, `WebSocket: …`, `TTFT: …`, `TBT: …` | Feature `runtime_metrics` (UnderDevelopment, default off). Unverified: where the TUI gates on it | codex-rs/tui/src/history_cell/separators.rs:173-257; codex-rs/features/src/lib.rs:1488-1491 |
| Composite cells | Parts joined with one blank line | Slash-command outputs etc. | codex-rs/tui/src/history_cell/base.rs:215-229 |
| Interruption notice | `■ Conversation interrupted - use /feedback if something went wrong` in secondary style | Turn interrupted | codex-rs/tui/src/history_cell/notices.rs:347-356 |
| Owned fullscreen transcript | TUI owns scrolling/selection/search of the transcript | Config `tui.fullscreen_transcript` (default true) | codex-rs/config/src/types.rs:981-984 |
| Collapse turn details | Summarise tool calls and collapse completed turns in the fullscreen transcript | Config `tui.collapse_turn_details` (default false) | codex-rs/config/src/types.rs:986-988 |
| Transcript hint text | Hints read `{ctrl+t label} to view transcript` | Shown inside truncation notices | codex-rs/tui/src/ui_consts.rs:12-17 |

## 2. Markdown elements

| Feature | What it does | How invoked / when shown (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Parser | `pulldown-cmark` with strikethrough and tables; task lists enabled only when `tui.rendering.lists` is on | All Markdown rendering | codex-rs/tui/src/markdown_render.rs:484-506 |
| Headings | `#`…`######` marker is kept in the output; H1 bold+underlined, H2 bold, H3 bold+italic, H4-H6 italic; foreground from syntax-theme `markup.heading.*` scopes | Automatic | codex-rs/tui/src/markdown_render.rs:176-185,880-902 |
| Emphasis / strong / strikethrough | Italic, bold, crossed-out; colours from theme `markup.italic` / `markup.bold` | Automatic | codex-rs/tui/src/markdown_render.rs:194-196,792-794 |
| Inline code | Foreground from theme `markup.inline.raw` scope, accent colour fallback | Automatic | codex-rs/tui/src/markdown_render.rs:186-193 |
| Unordered lists | Marker `• ` (or literal `- ` when `tui.rendering.lists` is off) | Automatic | codex-rs/tui/src/markdown_render.rs:1154-1164 |
| Ordered lists | `{n}. ` marker, light blue patched by theme `markup.list.numbered` | Automatic | codex-rs/tui/src/markdown_render.rs:197-199,1165-1171 |
| Nested list indent | Marker width `depth * 4 - 3`; body indent `width + 1` (bullets) or `width + 2` (ordered) | Automatic | codex-rs/tui/src/markdown_render.rs:1147-1186 |
| List spacing policy | Three modes: `AfterMultiline` (native scrollback), `Compact` (while streaming in owned transcript), `Uniform` (completed, redrawable) | Chosen by view; not user config | codex-rs/tui/src/markdown_render/list_spacing.rs:6-15; codex-rs/tui/src/chatwidget/streaming.rs:873-879; codex-rs/tui/src/history_cell/messages.rs:784-790 |
| Task lists | `☑` / `☐` replace the bullet; ordered numbering kept | `- [x]` / `- [ ]`; config `tui.rendering.lists` | codex-rs/tui/src/markdown_render/task_lists.rs:8-27; codex-rs/tui/src/markdown_render.rs:689-698 |
| Blockquote | `> ` prefix, green patched by theme `markup.quote` | Automatic | codex-rs/tui/src/markdown_render.rs:208-210,912-925 |
| Horizontal rule | Rendered as literal `———` | `---` | codex-rs/tui/src/markdown_render.rs:677-685 |
| Raw HTML | Printed verbatim line by line (no interpretation) | Block or inline HTML | codex-rs/tui/src/markdown_render.rs:686-687,1015-1056 |
| Footnotes | Not supported: footnote option not enabled; reference/definition events ignored | n/a | codex-rs/tui/src/markdown_render.rs:491-494,688,800-803 |
| Markdown images | `Tag::Image` start/end are no-ops (no image fetch). Unverified: exact fate of alt text | `![alt](url)` | codex-rs/tui/src/markdown_render.rs:800-803,852-855 |
| Web links | Label then ` (url)` suffix; link style = accent + underline | `[label](https://…)` | codex-rs/tui/src/markdown_render.rs:204-207,2361-2376 |
| Hidden link destinations | On terminals assumed OSC 8 capable (Ghostty, iTerm2, WezTerm, Kitty, VS Code, Alacritty, Windows Terminal, Konsole, GNOME Terminal, VTE, Rex) only the styled label is shown; tmux/screen/dumb/Apple Terminal/Warp/unknown keep the URL | Automatic terminal detection; `STY` or non-TTY forces URL | codex-rs/tui/src/markdown_render/web_links.rs:57-104 |
| Bare URL styling | Detected bare `http(s)` URLs get link style without colouring surrounding prose | Automatic | codex-rs/tui/src/markdown_render/web_links.rs:22-55; codex-rs/tui/src/terminal_hyperlinks.rs:723-753 |
| OSC 8 hyperlinks | Hyperlink metadata carried beside text and emitted only at buffer/scrollback write; `ESC ] 8 ;; url BEL text ESC ] 8 ;; BEL` | Automatic for http/https with a host | codex-rs/tui/src/terminal_hyperlinks.rs:1-4,821-848 |
| Hyperlink destination kinds | Agent, Web, TrustedFile, Document(location) | Internal | codex-rs/tui/src/terminal_hyperlinks.rs:75-90 |
| Hyperlink size cap | Destinations over 8 KiB stay plain text; control chars stripped | Automatic | codex-rs/tui/src/terminal_hyperlinks.rs:43-44,836-841 |
| Local file links | Label kept, target appended as ` (path)` in inline-code style; absolute paths shortened relative to session cwd; forward slashes | `[label](/abs/path#L10)` etc. | codex-rs/tui/src/markdown_render.rs:2377-2431; codex-rs/tui/src/markdown_render/local_links.rs:99-103,247-252 |
| Line/column suffixes | Accepts `:line`, `:line:col`, ranges, and `#L12C3-L14C9` fragments | Local link targets | codex-rs/tui/src/markdown_render/local_links.rs:16-28,163-178 |
| File citation directive | `codex-file-citation{path=…}` becomes a local file link with no label | Assistant-authored directive | codex-rs/tui/src/markdown_render/inline_directives.rs:129-133,218-248 |
| Follow-up directive | `:codex-followup[label]{…}` renders just its label (inline Markdown allowed) | Assistant-authored directive | codex-rs/tui/src/markdown_render/inline_directives.rs:22-46,194-216 |
| Git action directives | `::git-stage`, `::git-commit`, `::git-create-branch`, `::git-push`, `::git-create-pr` are stripped from visible text and parsed as actions | Assistant-authored directive | codex-rs/tui/src/git_action_directives.rs:59-90,183-196 |
| Code-comment directive | `::code-comment{title body file start end priority}` rewritten to `- [Pn] title — file:start-end` plus indented body | Review output | codex-rs/tui/src/git_action_directives.rs:92-136 |
| Thread links | `codex://threads/<id>` handled inside the TUI, never emitted as OSC 8 | Markdown link to a thread | codex-rs/tui/src/thread_links.rs:1-10; codex-rs/tui/src/terminal_hyperlinks.rs:814-819 |
| Trusted workspace file links | Relative paths validated to stay inside the workspace, fixed extension allow-list | Spoken assistant cells | codex-rs/tui/src/terminal_hyperlinks.rs:103-135; codex-rs/tui/src/history_cell/spoken_artifacts.rs:1-14 |
| Tables: grid layout | Borderless columns; header row bold in theme colour, `━` rule under header, `─` rule between every body row; 2-col gap, 1-col cell padding | Pipe tables; config `tui.rendering.tables` | codex-rs/tui/src/markdown_render.rs:137-140,1549-1553,1596-1622 |
| Table separator colour | Foreground blended 20% toward text colour (truecolor/256); dim on 16-colour | Automatic | codex-rs/tui/src/style.rs:82,134 |
| Table column classes | Columns classed TokenHeavy (tokens >= 20 cols), Narrative (avg >= 4 words or >= 28 cols) or Compact | Automatic | codex-rs/tui/src/markdown_render.rs:1722-1777 |
| Table width allocation | Natural widths shrunk by priority TokenHeavy, Narrative, Compact; soft floor 16; hard minimum 3 per column | Width-constrained render | codex-rs/tui/src/markdown_render.rs:1675-1720,1790-1812 |
| Table key/value fallback | When the grid cannot fit or cells become tall strips, body rows are transposed into key/value records separated by muted rules | Automatic | codex-rs/tui/src/markdown_render.rs:1555-1568,1581-1593; codex-rs/tui/src/markdown_render/table_key_value.rs:18-35 |
| Table pipe fallback | Header-only table that cannot fit is printed as raw pipe rows | Automatic | codex-rs/tui/src/markdown_render.rs:1570-1578,2019-2032 |
| Table spillover rows | One-cell rows without pipe syntax are pulled out and printed after the table | Lenient-parser artefacts | codex-rs/tui/src/markdown_render.rs:1502-1516 |
| Fenced-table unwrapping | ` ```md ` / ` ```markdown ` fences containing a header+delimiter pair are unwrapped so the table renders | Agent messages only | codex-rs/tui/src/markdown.rs:9-22,291,310 |
| Tables disabled | Table (and Markdown-fenced table) source preserved as a literal code block | `tui.rendering.tables = false` | codex-rs/tui/src/markdown_render/source_tables.rs:1-36 |
| Math / LaTeX | `$…$`, `$$…$$`, `\(…\)`, `\[…\]` converted to Unicode layout; unsupported expressions restored verbatim; code/links/HTML protected | Config `tui.rendering.math` (default true) | codex-rs/tui/src/markdown_render/math.rs:1-18,82-107; codex-rs/tui/src/markdown_render/math/render.rs:1-11,81-94 |
| Math structures | `\frac` (inline form `((a)/(b))`), `\sum`/`\int` stacked limits in display mode, `aligned`, `pmatrix`, `\boxed`, `\underset`, `\overset`, `\substack` | Same | codex-rs/tui/src/markdown_render/math/render.rs:244-260; codex-rs/tui/src/markdown_render/math/render/structured.rs:1-4,171-172 |
| Mermaid diagrams | Completed ` ```mermaid ` fences replaced by a Unicode box-drawing diagram; nodes/edges coloured from theme scopes | Config `tui.rendering.mermaid` (default true) | codex-rs/tui/src/markdown_render.rs:1233-1250; codex-rs/tui/src/markdown_render/mermaid.rs:39-87 |
| Mermaid coverage | flowchart/graph, sequenceDiagram, stateDiagram(-v2), classDiagram, erDiagram subsets | Same | codex-rs/mermaid/README.md:7-15; codex-rs/mermaid/src/lib.rs:1-6 |
| Mermaid fallback | On unsupported syntax / too wide / over limits: dim notice line then the highlighted source | Automatic | codex-rs/tui/src/markdown_render/mermaid.rs:43-61 |
| Rendering preferences | `tui.rendering.{mermaid,math,tables,lists}`, all default true; disabled renderers keep original source | config.toml | codex-rs/config/src/tui_rendering.rs:7-30; codex-rs/tui/src/markdown_render/preferences.rs:17-39 |
| Inline visualization directive | `::codex-inline-vis{…}` becomes `Open <name> visualization in the browser` plus a file link, else `_Visualization unavailable on this device._` | Assistant directive; disabled under full-disk-write sandbox | codex-rs/tui/src/inline_visualization.rs:29-33,49-56,231-255,264-275 |
| Terminal visualization instructions | Appends developer instructions asking the model for ASCII diagrams/tables/trees | Feature `terminal_visualization_instructions` (UnderDevelopment, default off) | codex-rs/tui/src/terminal_visualization_instructions.rs:4-29; codex-rs/features/src/lib.rs:2210-2213 |

## 3. Code blocks and syntax highlighting

| Feature | What it does | How invoked / when shown (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Highlighter library | `syntect` with `two_face` grammar and theme bundles (about 250 languages) | Fenced code blocks, diffs, shell commands | codex-rs/tui/src/render/highlight.rs:1-13,84-86 |
| Language lookup | First token of the info string; aliases `csharp`, `golang`, `python3`, `shell`, `cu`, `cppm` etc.; then token, name, case-insensitive name, extension | Automatic | codex-rs/tui/src/markdown_render.rs:1204-1213; codex-rs/tui/src/render/highlight.rs:608-646 |
| Theme source | 32 bundled theme names plus custom `{CODEX_HOME}/themes/{name}.tmTheme`; six model-named built-ins (ada, babbage, curie, cushman, dali, davinci) | Config `tui.theme`; `/theme` picker | codex-rs/tui/src/render/highlight.rs:199-207,487-520; codex-rs/tui/src/render/model_themes.rs:7-23; codex-rs/config/src/types.rs:1053-1057; codex-rs/tui/src/slash_command.rs:132 |
| Adaptive default theme | `catppuccin-latte` on light terminal background, else `catppuccin-mocha` | No theme configured | codex-rs/tui/src/render/highlight.rs:209-216 |
| Style conversion | Foreground and bold only; background, italic and underline from themes deliberately dropped | Always | codex-rs/tui/src/render/highlight.rs:576-600 |
| Highlight size limits | Skipped (plain text) above 512 KiB, 10 000 lines, or any line over 4 KiB | Automatic | codex-rs/tui/src/render/highlight.rs:25-28,648-667,752-766 |
| Code blocks not wrapped | Code block lines are not word-wrapped by the Markdown writer (test `does_not_wrap_code_blocks`) | Always | codex-rs/tui/src/markdown_render.rs:2930 |
| Markdown prose colours | Heading/emphasis/list/quote/link foregrounds come from the active syntax theme's markup scopes | Always | codex-rs/tui/src/markdown_render.rs:41-43,165-212 |
| Streaming code highlight | Open top-level language-tagged fence is highlighted append-only by retaining syntect parser state | During streaming | codex-rs/tui/src/render/highlight_streaming.rs:1-36; codex-rs/tui/src/streaming/code_fence.rs:1-22 |

## 4. Reasoning / thinking

| Feature | What it does | How invoked / when shown (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Reasoning header in status row | Last non-empty summary line (bold markers stripped) becomes the live status header; default header `Working` | While reasoning deltas arrive | codex-rs/tui/src/chatwidget/streaming.rs:16-31,49-68,436-479 |
| Reasoning not in scrollback | Completed reasoning is stored as a transcript-only cell: empty in the main view, visible in the Ctrl+T transcript | Automatic | codex-rs/tui/src/history_cell/messages.rs:485-498,888-903 |
| Reasoning style in transcript | Markdown rendered dim + italic with `• ` prefix | Ctrl+T transcript | codex-rs/tui/src/history_cell/messages.rs:448-477 |
| Reasoning inside exploring groups | Reasoning between read/list/search calls is retained inside the group so it does not split it | Automatic | codex-rs/tui/src/exec_cell/render.rs:213-220; codex-rs/tui/src/chatwidget/streaming.rs:501-508 |
| Raw reasoning content | Raw reasoning text deltas are consumed only when enabled | Config `show_raw_agent_reasoning` (default false) | codex-rs/tui/src/chatwidget/streaming.rs:416-423; codex-rs/tui/src/chatwidget/protocol.rs:182-191; codex-rs/config/src/config_toml.rs:410-412 |
| Hide reasoning config | `hide_agent_reasoning` exists in config. Unverified: no reference found under `codex-rs/tui/src` | config.toml | codex-rs/config/src/config_toml.rs:405-408 |
| Status header shimmer | Brightness-only sweep per grapheme: 600 ms start delay, 1 s sweep every 4 s; static dim without truecolor; plain under reduced motion | Animations enabled (`tui.animations`) | codex-rs/tui/src/summary_shimmer.rs:1-7,25-66; codex-rs/config/src/types.rs:930-933 |

## 5. Streaming mechanics

| Feature | What it does | How invoked / when shown (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Newline-gated commits | Deltas buffered; source is committed to the renderer only at newline boundaries | Assistant and plan streams | codex-rs/tui/src/markdown_stream.rs:1-9; codex-rs/tui/src/streaming/controller.rs:150-179 |
| Two-region model | Stable region queued for scrollback; mutable tail shown in the active-cell slot | Always while streaming | codex-rs/tui/src/streaming/controller.rs:1-10; codex-rs/tui/src/history_cell/messages.rs:809-866 |
| Incremental render | Completed top-level blocks retained; only the final block is re-rendered per delta | Always | codex-rs/tui/src/streaming/render.rs:1-41 |
| Commit tick interval | Commit animation ticks every `TARGET_FRAME_INTERVAL` = 8.33 ms (120 FPS), missed ticks delayed | Started on first enqueued line, stopped when idle | codex-rs/tui/src/app.rs:489; codex-rs/tui/src/tui.rs:106; codex-rs/tui/src/tui/frame_rate_limiter.rs:12-13; codex-rs/tui/src/app/event_dispatch.rs:1298-1310 |
| Smooth mode | One queued line drained per tick | Default | codex-rs/tui/src/streaming/chunking.rs:118-125,200-203 |
| Catch-up mode | Whole queue drained in one tick; entered at queue depth >= 8 lines or oldest line >= 120 ms | Automatic under backlog | codex-rs/tui/src/streaming/chunking.rs:82-90,200-227 |
| Catch-up exit hysteresis | Exit when depth <= 2 and age <= 40 ms held for 250 ms; re-entry suppressed 250 ms unless severe (>= 64 lines or >= 300 ms) | Automatic | codex-rs/tui/src/streaming/chunking.rs:92-116,229-260 |
| Opportunistic catch-up | Each delta also runs a catch-up-only tick immediately | Every delta that enqueues | codex-rs/tui/src/chatwidget/streaming.rs:777-780,889-892; codex-rs/tui/src/streaming/commit_tick.rs:29-38,90-93 |
| Replay drain | Replay scope commits all stable lines at once | History replay | codex-rs/tui/src/streaming/commit_tick.rs:83-89 |
| Reveal animation | Line-at-a-time reveal only; no per-character animation found | n/a | codex-rs/tui/src/streaming/chunking.rs:1-7 |
| Table holdback | From a header (+ delimiter) row onward the table stays in the mutable tail until its block is stable, so new rows can reflow columns | Agent and plan streams | codex-rs/tui/src/streaming/controller.rs:12-21; codex-rs/tui/src/streaming/table_holdback.rs:1-33,77-92 |
| Partial-line prose preview | The unterminated last line is previewed live (max 8192 bytes); never enters scrollback; skipped for lines with pipes, indentation, `>` or fence starts; unfinished link destinations and follow-up directives withheld | Outside tables and fences | codex-rs/tui/src/streaming/prose_preview.rs:1-5,17,44-80; codex-rs/tui/src/streaming/controller.rs:181-203; codex-rs/tui/src/streaming/table_holdback.rs:94-99 |
| Math mid-stream | Unfinished display equation is kept out of scrollback and previewed as wrapped source until closed | `$$` / `\[` open | codex-rs/tui/src/streaming/controller.rs:184-197; codex-rs/tui/src/markdown_render/streaming.rs:23-24 |
| Mermaid mid-stream | Fence stays mutable while last block; closing fence swaps source for diagram; resize can swap back | During streaming | codex-rs/tui/src/streaming/controller.rs:23-26 |
| Resize during stream | Re-render at new width and rebuild the queued stable region from the emitted line count | Terminal resize | codex-rs/tui/src/streaming/controller.rs:28-34 |
| Finalize | Full source re-rendered once; remaining lines emitted; source handed to consolidation | Stream end | codex-rs/tui/src/streaming/controller.rs:205-223 |
| Status row hidden while streaming | Status indicator hidden while lines commit, restored when queues go idle | Automatic | codex-rs/tui/src/chatwidget/streaming.rs:782-807 |
| Queue age tracking | Each queued line stores its enqueue instant for the policy | Internal | codex-rs/tui/src/streaming/mod.rs:31-34,92-106 |

## 6. Exec (command) cells

| Feature | What it does | How invoked / when shown (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Command header | `• Running <cmd>` while active, `• Ran <cmd>` when done, `• You ran <cmd>` for user shell commands | Shell tool call / user shell command | codex-rs/tui/src/exec_cell/render.rs:503-531 |
| Status bullet colours | `•` green bold on exit 0, red bold on non-zero, animated marker while running | Automatic | codex-rs/tui/src/exec_cell/render.rs:508-515 |
| Activity marker animation | Truecolor: shimmering `•`; otherwise blink `•` / `◦` every 600 ms; reduced motion: static dim `•` | `tui.animations` | codex-rs/tui/src/exec_cell/render.rs:203-210; codex-rs/tui/src/motion.rs:73-85,101-113 |
| Command text | `bash -lc` wrapper stripped; command highlighted as bash | Always | codex-rs/tui/src/exec_cell/render.rs:535-540; codex-rs/tui/src/render/highlight.rs:768-771 |
| Command continuation | Extra command lines prefixed `  │ `, at most 2 shown; no hyphenation | Multi-line / wrapped commands | codex-rs/tui/src/exec_cell/render.rs:542-602,881-885 |
| Output block prefix | First output row `  └ `, later rows 4 spaces; output dimmed | Completed command | codex-rs/tui/src/exec_cell/render.rs:186-192,604-619,881-885 |
| Agent command output preview | First 3 screen rows only, then `+N lines (<ctrl+t> to view transcript)`; a partly shown logical line counts as hidden; each line bounded to 16 KiB before wrapping | Agent commands, main view | codex-rs/tui/src/tool_output.rs:1-36,113-128; codex-rs/tui/src/exec_cell/render.rs:194-201 |
| Empty output | `(no output)` dim | Command with no output | codex-rs/tui/src/exec_cell/render.rs:606-611 |
| User shell output | Up to 50 lines head + 50 tail logically, then middle-truncated to 50 screen rows with `… +N lines` | User shell command (`!cmd`) | codex-rs/tui/src/exec_cell/render.rs:44,625-677,809-812 |
| Head/tail helper | `output_lines`: first N and last N lines with `… +N lines (<hint>)` between; N = `TOOL_CALL_MAX_LINES` 5 | Used by patch-failure cell | codex-rs/tui/src/exec_cell/render.rs:43,118-184,353-360; codex-rs/tui/src/history_cell/patches.rs:160-173 |
| ANSI in output | Output lines parsed through `codex_ansi_escape` then dimmed | Always | codex-rs/tui/src/exec_cell/render.rs:30,186-192 |
| Exploring group | Consecutive read / list / search commands merge into one cell titled `Exploring` (active) / `Explored` | Parsed commands all Read/ListFiles/Search, not user shell | codex-rs/tui/src/exec_cell/model.rs:252-263; codex-rs/tui/src/exec_cell/render.rs:362-378 |
| Exploring rows | `Read a, b` (adjacent reads coalesced, names de-duplicated), `List path`, `Search query in path`, `Run cmd`; verb in accent colour; rows under `  └ ` | Same | codex-rs/tui/src/exec_cell/render.rs:381-449,479-496 |
| Exploring exit codes | Appends ` (exit N)` / ` (command exit N)` in red; search exit 1 shown dim (no matches) | Non-zero exit | codex-rs/tui/src/exec_cell/render.rs:454-477 |
| Exploring group lifetime | Group stays open for adjacent exploring calls, even after a failed one | Automatic | codex-rs/tui/src/exec_cell/model.rs:182-185 |
| Compact command row (owned transcript) | One clipped header (`Ran` / `Running` / `Exited (status N)` / `Background output`), ` …` if multi-line, last 3 output lines | Owned fullscreen transcript | codex-rs/tui/src/exec_cell/compact.rs:68-131; codex-rs/tui/src/history_cell/activity_preview.rs:7 |
| Compact exploring row | Header + 3 rows, header gains ` · N nonzero exit(s)` | Owned transcript | codex-rs/tui/src/exec_cell/render.rs:241-269 |
| Disclosure metadata | Cells report whether hidden details exist (`Generic` or `OutputLines(n)`) for in-place expansion | Owned transcript | codex-rs/tui/src/history_cell/activity_preview.rs:9-15; codex-rs/tui/src/exec_cell/compact.rs:20-66 |
| Full transcript view of a command | `$ ` (magenta) + highlighted command, full output, then `✓` or `✗ (code)` and ` • <duration>` | Ctrl+T transcript | codex-rs/tui/src/exec_cell/transcript.rs:17-70 |
| Duration display | Duration is rendered only in the transcript result line; main-view command cell shows none | Ctrl+T | codex-rs/tui/src/exec_cell/transcript.rs:51-64; codex-rs/tui/src/exec_cell/render.rs:503-684 |
| Live output while running | Output deltas appended to the active cell and redrawn | Task running | codex-rs/tui/src/chatwidget/command_lifecycle.rs:59-78; codex-rs/tui/src/exec_cell/model.rs:231-250 |
| Live output bound | Everything kept up to 1 MiB; beyond that first and last 50 lines kept, each line head/tail-truncated | Automatic | codex-rs/tui/src/exec_cell/live_output.rs:5-28 |
| Interrupted command | Active cell marked failed (exit code 1, elapsed as duration) and flushed to history | Turn interrupted | codex-rs/tui/src/chatwidget.rs:1499-1516; codex-rs/tui/src/exec_cell/model.rs:187-201 |
| Background terminal interaction (in exec cell) | `Interacted with \`cmd\`, sent \`input\`` (input preview 80 chars) or `Waited for \`cmd\`` | Unified exec stdin/poll | codex-rs/tui/src/exec_cell/render.rs:45,82-110,516-531 |
| Background terminal notice cell | Empty in main view; transcript shows `↳ Interacted with background terminal · cmd` + input, or `• Waited for background terminal` | Ctrl+T transcript | codex-rs/tui/src/history_cell/exec.rs:1-4,40-88 |
| `/ps` output | `Background terminals` list: up to 16 processes, command snippet 80 graphemes (newline shown `↵`), recent output under `↳`, ` [...]` truncation, `... and N more running` | `/ps`; `/stop` stops all | codex-rs/tui/src/history_cell/exec.rs:147-257,268-274; codex-rs/tui/src/slash_command.rs:134-135 |
| Tool-call labels | Output-free labels: `Read x`, `Searched for q in p`, `Listed files in p`, `Ran cmd`, with ` (exit N)` | Used by summaries | codex-rs/tui/src/exec_cell/render.rs:295-336 |

## 7. Patch / diff display

| Feature | What it does | How invoked / when shown (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Patch header | Single file: `• Added/Deleted/Edited <path> (+N -M)`; multiple: `• Edited N files (+N -M)`; `+N` green, `-M` red | apply_patch result | codex-rs/tui/src/diff_render.rs:432-481 |
| Per-file sub-header | `  └ <path> (+N -M)` per file with blank line between files | Multi-file patch | codex-rs/tui/src/diff_render.rs:483-497 |
| Rename display | `old → new` in headers; highlighting uses destination extension | Move path present | codex-rs/tui/src/diff_render.rs:450-457,499-502 |
| Path display | Relative to session cwd when under it | Always | codex-rs/tui/src/diff_render.rs:789-799 |
| Line layout | Right-aligned line number gutter, sign `+` / `-` / space, content; body indented 4 spaces | Always | codex-rs/tui/src/diff_render.rs:1-8,503-516,884-911 |
| Hunk separator | `⋮` (dim) between hunks | Update diffs | codex-rs/tui/src/diff_render.rs:660-671 |
| Syntax highlighting in diffs | By file extension; whole file for adds, per hunk for updates (parser state kept within a hunk) | Automatic | codex-rs/tui/src/diff_render.rs:23-28,522-528,549-551,674-688 |
| Diff highlight limit | Highlighting skipped when the patch exceeds the highlight limits | Large diffs | codex-rs/tui/src/diff_render.rs:645-652 |
| Wrapping | Hard wrap at available width, styles preserved; continuation rows get a blank gutter | Long lines | codex-rs/tui/src/diff_render.rs:30-33,942-953 |
| Tabs | Tab rendered as 4 spaces | Always | codex-rs/tui/src/diff_render.rs:52-55,938 |
| Background fills | Dark: add `#213A2B`, delete `#4A221D`; light: add `#dafbe1`, delete `#ffebe9` with stronger gutter fills; 256-colour indices; 16-colour is foreground-only | Terminal background + colour level | codex-rs/tui/src/diff_render.rs:57-79,1176-1199 |
| Theme scope backgrounds | Syntax theme `markup.inserted` / `markup.deleted` (or `diff.*`) backgrounds override the fixed palette | Rich colour levels | codex-rs/tui/src/diff_render.rs:17-21 |
| Light/dark detection | From probed terminal background | Automatic | codex-rs/tui/src/diff_render.rs:1090-1102 |
| Colour level | From stdout colour level; Windows Terminal promoted to truecolor unless `FORCE_COLOR` set | Env `WT_SESSION`, `FORCE_COLOR` | codex-rs/tui/src/diff_render.rs:1104-1174 |
| Foreground contrast | Syntax colours re-resolved against the painted row fill, dim removed | Always | codex-rs/tui/src/diff_render.rs:913-934 |
| Compact patch preview | Header plus first 3 diff lines per file | Owned transcript | codex-rs/tui/src/history_cell/patches.rs:47-54; codex-rs/tui/src/diff_render.rs:382-390,513-515 |
| Patch failure | `✘ Failed to apply patch` (magenta bold) + stderr dim under `  └ `; main view limits to 5 head + 5 tail lines | apply_patch failure | codex-rs/tui/src/history_cell/patches.rs:126-146,154-177 |
| Raw diff width | Raw mode renders the summary at width 10 000 | Raw mode | codex-rs/tui/src/history_cell/mod.rs:102; codex-rs/tui/src/history_cell/patches.rs:72-78 |
| `/diff` view | Runs `git diff --color` (tracked) plus `--no-index` diffs for untracked files, shown in an alt-screen static pager titled `D I F F`; `No changes detected.` when empty | `/diff` | codex-rs/tui/src/chatwidget/slash_dispatch.rs:501-525; codex-rs/tui/src/get_git_diff.rs:51,73-78,85,105-111; codex-rs/tui/src/app/event_dispatch.rs:1672-1691 |
| `/diff` safety | Git hooks disabled, textconv/ext-diff off, 30 s per-command timeout | Same | codex-rs/tui/src/get_git_diff.rs:18-28,73-78 |

## 8. MCP, dynamic and other tool cells

| Feature | What it does | How invoked / when shown (key / command / flag / config key) | Evidence |
|---|---|---|---|
| MCP call header | `• Calling` / `• Called` + `server.tool(json-args)`; bullet green/red/animated; server and tool in accent, args dim, optional ` (environment id)` | MCP tool call | codex-rs/tui/src/history_cell/mcp.rs:147-170,845-867 |
| MCP invocation wrapping | If the invocation does not fit on the header line it moves under `  └ ` and wraps | Narrow width | codex-rs/tui/src/history_cell/mcp.rs:193-217 |
| MCP result preview | All result blocks share one 3-row preview with `+N lines (…transcript)`; full text in transcript | Completed call | codex-rs/tui/src/history_cell/mcp.rs:1-4,235-301; codex-rs/tui/src/tool_output.rs:19 |
| MCP errors | `Error: <message>` dim; interrupted calls get error `interrupted` | Failed / interrupted | codex-rs/tui/src/history_cell/mcp.rs:127-130,280-293 |
| MCP non-text content | Image → `Returned image`, audio → `<audio content>`, resource → `embedded resource: uri`, link → `link: uri` (text summaries, no inline pixels in the cell) | Result content blocks | codex-rs/tui/src/history_cell/mcp_result.rs:1-4,77-93 |
| MCP compact row | `Called` / `Failed` / `Calling` + tool name (or node-repl `title` argument) | Owned transcript | codex-rs/tui/src/history_cell/mcp_preview.rs:20-60 |
| `/mcp` inventory | `🔌  MCP Tools` list with per-server status, auth, tools, resources; `Use /mcp verbose …` hint; `Loading MCP inventory` spinner | `/mcp`, `/mcp verbose` | codex-rs/tui/src/history_cell/mcp.rs:445-482,647-707,784,812-830 |
| Dynamic tool cell | `• Calling/Called/Failed/Interrupted <ns.tool>` + ` · Nms`; output tail of 3 lines with `… N earlier lines hidden`; `(no output)` / `(output unavailable)` | Dynamic tool calls | codex-rs/tui/src/history_cell/dynamic.rs:139-172,205-241 |
| Computer-use activity | Adjacent computer calls grouped: `Using computer` / `Used computer · N actions · N failed`, `Captured screenshot · title` | `cua_repl` MCP server | codex-rs/tui/src/history_cell/computer_activity.rs:1-5,181-193,229-237; codex-rs/tui/src/history_cell/mcp.rs:70-71 |
| Web search cell | One truncated line: `Searching the web` / `Searched the web for q`, `Opening` / `Opened url`, `Searching for 'p' in url`, `Browsing the web`; dim bullet when done, animated while active; transcript wraps instead of truncating | Web search tool | codex-rs/tui/src/history_cell/search.rs:83-124,132-162 |
| Viewed image cell | `• Viewed image <filename>` (truncated), path is a hyperlink | view_image tool | codex-rs/tui/src/history_cell/patches.rs:189-233 |
| Image generation cell | `• Generated Image:` + prompt + `Saved to: file://…`, or `✗ Image generation failed` | Feature `image_generation` (Stable, default on) | codex-rs/tui/src/history_cell/patches.rs:277-304; codex-rs/features/src/lib.rs:2084-2087 |
| Request-user-input result | `• Questions n/m answered` (+ ` (interrupted)`), per-question bullets, `answer:` / `note:` rows, secrets masked `••••••` | request_user_input tool | codex-rs/tui/src/history_cell/request_user_input.rs:33-36,50-55,81-124 |
| Approval decision cells | `✔ You approved codex to run … this time` / `✗ … did not approve …` style lines | After an approval prompt | codex-rs/tui/src/history_cell/approvals.rs:46-76,149-152,190 |

## 9. Plans

| Feature | What it does | How invoked / when shown (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Plan update cell | `• Updated Plan`, optional note, steps under `  └ `: `✔ ` completed (struck through, dim), `□ ` in progress (accent bold), `□ ` pending (dim); `(no steps provided)` | `update_plan` tool | codex-rs/tui/src/history_cell/plans.rs:317-375 |
| Compact plan row | `• Updated Plan · c/t complete`, steps sorted in-progress, pending, completed | Owned transcript | codex-rs/tui/src/history_cell/plans.rs:264-312 |
| Proposed plan block | `• Proposed Plan` header, then Markdown body indented 2, padded top/bottom, on the same shaded fill as user messages; `(empty)` when blank | Plan mode proposed plan | codex-rs/tui/src/history_cell/plans.rs:145-176; codex-rs/tui/src/style.rs:129,319,375 |
| Proposed plan streaming | Dedicated controller streams the plan with header/padding/background; consolidated to a source-backed cell at the end | Plan deltas | codex-rs/tui/src/streaming/controller.rs:745-748,862-911; codex-rs/tui/src/history_cell/plans.rs:94-119 |
| Plan fill contrast | Foregrounds re-resolved for readability on the plan background | Automatic | codex-rs/tui/src/history_cell/plans.rs:8-34 |

## 10. Hooks, notices, warnings, session header

| Feature | What it does | How invoked / when shown (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Quiet hooks | Hook runs hidden for the first 300 ms; successful runs without output leave no transcript row; running hooks only feed the activity summary (`Running hook` / `Running hooks` / custom status message) | Feature `hooks` (Stable, default on) | codex-rs/tui/src/history_cell/hook_cell.rs:1-12,31-40,147-159; codex-rs/features/src/lib.rs:1578-1581 |
| Hook completion output | `↳ Hook · <system message>` on success with a message; otherwise `• Hook completed / Hook failed / Blocked by hook / Hook stopped` (green or red bullet) with entries under `  └ ` | Hook with output or non-success | codex-rs/tui/src/history_cell/hook_cell.rs:271-342,390-402,526-532 |
| Info notice | `• message` + optional dark-grey hint | Info events | codex-rs/tui/src/history_cell/notices.rs:337-345 |
| Error notice | `■ message` in red | Error events | codex-rs/tui/src/history_cell/notices.rs:363-368 |
| Warning notice | `⚠ message` in attention style, wrapped with 2-space continuation; by default hidden in the live view and kept for transcript and footer count | Warning events | codex-rs/tui/src/history_cell/notices.rs:96-109; codex-rs/tui/src/history_cell/warnings.rs:1-3,49-78 |
| Startup warnings | Startup and MCP startup diagnostics retained in the transcript and counted in the footer | Startup | codex-rs/tui/src/history_cell/startup_warnings.rs:1-2 |
| Deprecation notice | `⚠ summary` in red bold/red | Deprecation events | codex-rs/tui/src/history_cell/notices.rs:316 |
| Update notice | `✨ Update available!` + `current -> latest` + release-notes URL | Newer version found | codex-rs/tui/src/history_cell/notices.rs:51-59 |
| Recap cell | `↳ Recap:` italic block, optional `Next:` line; `Generating conversation recap` spinner | `/recap`; config `tui.auto_recap` | codex-rs/tui/src/history_cell/notices.rs:397,454-464 |
| Session header | Unboxed lines: `>_ OpenAI Codex (vX)` (accent prompt glyph, bold name, dim version), dim directory (centre-truncated), optional `permissions: YOLO mode` | Session start / clear | codex-rs/tui/src/history_cell/session.rs:43-50,381-405; codex-rs/tui/src/history_cell/snapshots/codex_tui__history_cell__tests__session_header_indicates_yolo_mode.snap:1-9 |
| Bordered card helper | `╭─╮ │ │ ╰─╯` dim rounded border helper still exists (used by other cards) | Other cards | codex-rs/tui/src/history_cell/session.rs:14-41 |
| First-run help | `To get started, describe a task or try one of these commands:` with `/init`, `/status`, `/permissions`, `/model`, `/review` | New session info | codex-rs/tui/src/history_cell/session.rs:219-246 |
| Model-changed notice | `model changed:` (magenta bold) + requested/used lines | Model differs from requested | codex-rs/tui/src/history_cell/session.rs:261-263 |

## 11. Subagents, goals, images

| Feature | What it does | How invoked / when shown (key / command / flag / config key) | Evidence |
|---|---|---|---|
| Collab tool-call rows | `• Spawned <agent> [role] (model effort)`, `Sent input to`, `Waiting for …`, `Finished waiting`, `Closed`, `Resuming` / `Resumed`, failures; details under `  └ ` | Multi-agent tools; feature `multi_agent` (Deprecated, default on), `multi_agent_v2` (Stable, default off) | codex-rs/tui/src/multi_agents.rs:356-490; codex-rs/features/src/lib.rs:1712-1721 |
| Agent label | Nickname bold in accent (or thread id), ` [role]`; label carries an in-TUI agent hyperlink | Collab rows | codex-rs/tui/src/multi_agents.rs:347-353,522-536 |
| Agent status summary | `Pending init`, `Running`, `Interrupted`, `Completed - <preview>`, `Error - <preview>`, `Shutdown`, `Not found` | Wait results | codex-rs/tui/src/multi_agents.rs:626-673 |
| Collab preview limits | Prompt 160, error 160, response 240 graphemes | Collab rows | codex-rs/tui/src/multi_agents.rs:33-35,557-566 |
| Subagent activity rows | `Started` / `Interacted with` / `Interrupted` / `Completed` + `` `agent_path` `` | Subagent activity items | codex-rs/tui/src/multi_agents.rs:320-342 |
| Delegated message | `• Sent by Codex from task <thread id>` then Markdown body indented 2 | Incoming thread messages | codex-rs/tui/src/history_cell/delegated_message.rs:13-46 |
| Goal text helpers | Status labels (`active`, `paused`, `stalled`, `usage limited`, `limited by budget`, `complete`); elapsed `59s` / `30m` / `1h 30m` / `2d 23h 42m`; `Objective: … Time: … Tokens: used/budget.` | `/goal`; feature `goals` (Stable, default on) | codex-rs/tui/src/goal_display.rs:5-60; codex-rs/features/src/lib.rs:2318-2321 |
| Terminal image previews | Decoded local images drawn via Kitty graphics, Kitty local-file transport (iTerm2), or Sixel | Owned fullscreen transcript, for viewed/generated image cells | codex-rs/tui/src/transcript_image.rs:1-5,114-166; codex-rs/tui/src/transcript_view/layout.rs:89-105; codex-rs/tui/src/pets/image_protocol.rs:31-35 |
| Image protocol detection | tmux and Zellij unsupported; Kitty/WezTerm/Ghostty/Rex → Kitty; recent iTerm2 → Kitty local file; Windows Terminal / `sixel` / `mlterm` / `foot` → Sixel | Environment and terminal detection | codex-rs/tui/src/pets/image_protocol.rs:119-202 |
| Image preview bounds | File <= 32 MiB and decode allocation <= 32 MiB; inspected images max 48 cols / 6 rows / 384 px; generated images 400-768 px wide, 400 px tall | Automatic | codex-rs/tui/src/transcript_image.rs:98-112,125-157 |
| Composer thumbnails | Draft image strip tiles 6 x 3 cells | Composer with attachments | codex-rs/tui/src/transcript_image/composer.rs:1-2,26-27 |

## Constants and timings

- `LIVE_PREFIX_COLS` = 2 — codex-rs/tui/src/ui_consts.rs:10
- `COMMIT_ANIMATION_TICK` = `TARGET_FRAME_INTERVAL` = `MIN_FRAME_INTERVAL` = 8_333_334 ns — codex-rs/tui/src/app.rs:489; codex-rs/tui/src/tui.rs:106; codex-rs/tui/src/tui/frame_rate_limiter.rs:13
- `ENTER_QUEUE_DEPTH_LINES` = 8 — codex-rs/tui/src/streaming/chunking.rs:85
- `ENTER_OLDEST_AGE` = 120 ms — codex-rs/tui/src/streaming/chunking.rs:90
- `EXIT_QUEUE_DEPTH_LINES` = 2 — codex-rs/tui/src/streaming/chunking.rs:95
- `EXIT_OLDEST_AGE` = 40 ms — codex-rs/tui/src/streaming/chunking.rs:100
- `EXIT_HOLD` = 250 ms — codex-rs/tui/src/streaming/chunking.rs:103
- `REENTER_CATCH_UP_HOLD` = 250 ms — codex-rs/tui/src/streaming/chunking.rs:108
- `SEVERE_QUEUE_DEPTH_LINES` = 64 — codex-rs/tui/src/streaming/chunking.rs:113
- `SEVERE_OLDEST_AGE` = 300 ms — codex-rs/tui/src/streaming/chunking.rs:116
- `MAX_PREVIEW_BYTES` (prose preview) = 8192 — codex-rs/tui/src/streaming/prose_preview.rs:17
- `TOOL_CALL_MAX_LINES` = 5 — codex-rs/tui/src/exec_cell/render.rs:43
- `USER_SHELL_TOOL_CALL_MAX_LINES` = 50 — codex-rs/tui/src/exec_cell/render.rs:44
- `MAX_INTERACTION_PREVIEW_CHARS` = 80 — codex-rs/tui/src/exec_cell/render.rs:45
- Command continuation max lines = 2 — codex-rs/tui/src/exec_cell/render.rs:881-885
- `PREVIEW_LINES` (tool output) = 3 — codex-rs/tui/src/tool_output.rs:19
- `MAX_PREVIEW_LINE_BYTES` = 16 KiB — codex-rs/tui/src/tool_output.rs:20
- `DETAIL_PREVIEW_LINES` = 3 — codex-rs/tui/src/history_cell/activity_preview.rs:7
- `LIVE_COMMAND_OUTPUT_MAX_BYTES` = 1 MiB; `LIVE_COMMAND_OUTPUT_MAX_LINES` = 50 — codex-rs/tui/src/exec_cell/live_output.rs:5-6
- `/ps` max processes = 16; snippet = 80 graphemes — codex-rs/tui/src/history_cell/exec.rs:154,175
- `MAX_HIGHLIGHT_BYTES` = 512 KiB; `MAX_HIGHLIGHT_LINES` = 10 000; `MAX_HIGHLIGHT_LINE_BYTES` = 4 KiB — codex-rs/tui/src/render/highlight.rs:652-658
- `TAB_REPLACEMENT` = 4 spaces — codex-rs/tui/src/diff_render.rs:53
- `RAW_DIFF_SUMMARY_WIDTH` = 10 000 — codex-rs/tui/src/history_cell/mod.rs:102
- `DIFF_COMMAND_TIMEOUT` = 30 s — codex-rs/tui/src/get_git_diff.rs:18
- `TABLE_COLUMN_GAP` = 2; `TABLE_CELL_PADDING` = 1; separators `━` / `─` — codex-rs/tui/src/markdown_render.rs:137-140
- Table min column width = 3; soft floor = 16 — codex-rs/tui/src/markdown_render.rs:1686,1798
- `TABLE_SEPARATOR_FG_ALPHA` = 0.20 — codex-rs/tui/src/style.rs:82
- Key/value table: `MIN_VALUE_WIDTH` 3, `MIN_ALIGNED_COMPACT_VALUE_WIDTH` 12, `MIN_ALIGNED_EXPANSIVE_VALUE_WIDTH` 24, `CRAMPED_EXPANSIVE_CELL_LINES` 4, `CATASTROPHIC_NARRATIVE_CELL_LINES` 7 — codex-rs/tui/src/markdown_render/table_key_value.rs:18-27
- `MAX_MATH_BYTES` = 4096 — codex-rs/tui/src/markdown_render/math.rs:18
- Math layout `MAX_ROWS` = 16, `MAX_COLUMNS` = 256 — codex-rs/tui/src/markdown_render/math/render.rs:10-11
- Mermaid default width when unconstrained = 120 — codex-rs/tui/src/markdown_render/mermaid.rs:40
- Mermaid limits: `MAX_SOURCE` 16 KiB, `MAX_NODES` 16, `MAX_EDGES` 24, `MAX_LABEL` 40, `MAX_CELLS` 64 KiB — codex-rs/mermaid/src/lib.rs:20-24
- `MAX_HYPERLINK_DESTINATION_BYTES` = 8 KiB — codex-rs/tui/src/terminal_hyperlinks.rs:44
- Inline visualization `MAX_FRAGMENT_BYTES` = 2 MiB — codex-rs/tui/src/inline_visualization.rs:32
- Summary shimmer: `START_DELAY` 600 ms, `SWEEP_SECONDS` 1.0, `INTERVAL_SECONDS` 4.0 — codex-rs/tui/src/summary_shimmer.rs:26-28
- Activity marker blink period = 600 ms — codex-rs/tui/src/motion.rs:112
- `HOOK_RUN_REVEAL_DELAY` = 300 ms; `QUIET_HOOK_MIN_VISIBLE` = 600 ms — codex-rs/tui/src/history_cell/hook_cell.rs:34,40
- Collab previews: prompt 160, error 160, response 240 graphemes — codex-rs/tui/src/multi_agents.rs:33-35
- Transcript image first id `FIRST_IMAGE_ID` = 0xC100 — codex-rs/tui/src/transcript_image.rs:26
- Diff fills: dark add (33,58,43), dark delete (74,34,29), light add (218,251,225), light delete (255,235,233) — codex-rs/tui/src/diff_render.rs:64-67
- User prompt fill alpha: 0.16 white (dark), 0.02 black (light) — codex-rs/tui/src/style.rs:103-113
- Resize reflow row caps: VS Code 1 000, Windows Terminal 9 001, WezTerm 3 500, Alacritty 10 000 — codex-rs/tui/src/resize_reflow_cap.rs:19-22

## Notes / surprises

- Reasoning never appears in the main scrollback: it drives the status header and is stored as a transcript-only cell (messages.rs:485-498).
- `hide_agent_reasoning` is defined in config but no reference was found under `codex-rs/tui/src`.
- Streaming is not purely newline-gated on screen: a bounded "prose preview" shows the unterminated last line in the live tail (prose_preview.rs:1-5).
- Commit tick is 8.33 ms (120 FPS) and Smooth mode releases one line per tick; catch-up dumps the whole queue.
- Agent command output preview is the first 3 screen rows only (not head+tail); the 5-line head/tail helper is used by the patch-failure cell; user shell commands get 50 rows.
- Command duration and the `✓` / `✗` glyphs appear only in the Ctrl+T transcript; the main view signals status by bullet colour.
- Tables are borderless with `━` / `─` rules, and fall back to key/value records. A doc comment still says "box-drawing borders" (messages.rs:595-597).
- Session header is plain text lines, not a bordered card (session.rs:381-405).
- Heading markers (`#`) are kept in the rendered output; horizontal rule renders as `———`.
- Web link URLs are hidden on terminals presumed OSC 8 capable; only the styled label is shown.
- Warnings are hidden in the live view by default and surfaced through the transcript and a footer count.
- Hooks are deliberately quiet: no row for successful silent hooks, 300 ms reveal delay.
- Built-in Unicode math renderer and an in-tree bounded Mermaid renderer (`codex-rs/mermaid`, self-described "prototype") exist; both are on by default.
- MCP image results are text summaries (`Returned image`); pixel previews exist only for viewed/generated image cells in the owned fullscreen transcript.
- `/diff` shells out to `git diff --color` and shows the ANSI output in a pager; it does not use the patch diff renderer.
- No `Feature::` gate was found inside the rendering/streaming/exec/history-cell files themselves; gating is by config (`tui.rendering.*`, `tui.animations`, `tui.raw_output_mode`).

## NOT COVERED

Stopped on handoff before these were read. Nothing below is verified.

- `wrapping.rs` rules in detail (only the module header at codex-rs/tui/src/wrapping.rs:1-26 was read): URL-detection heuristics, mixed URL/prose wrapping, any global max-width.
- `live_wrap.rs`, `line_truncation.rs` (function list only), `table_detect.rs` (function list only), `markdown_text_merge.rs`.
- `command_output.rs` purpose (only constants seen: `POLL_INTERVAL` 10 ms, `MAX_OUTPUT_BYTES` 4096 at codex-rs/tui/src/command_output.rs:9-10).
- `codex-rs/ansi-escape` crate internals (which SGR sequences are honoured).
- `chatwidget/rendering.rs` (not opened).
- `sidebar_image.rs` beyond its header; iTerm2 inline-image (OSC 1337) support not confirmed either way.
- `async_questions.rs`, `spoken_artifacts.rs` body, `computer_activity.rs` body, `approvals.rs` full string set, session tooltip cell.
- Blank-line spacing between history cells and scrollback insertion (`insert_history.rs`).
- How compact activity rows are expanded in place (key binding / mouse) and how `tui.collapse_turn_details` groups a turn.
- Background-terminal footer/status display; `/stop` behaviour.
- Streaming of apply_patch progress (feature `apply_patch_streaming_events`, UnderDevelopment, default off — codex-rs/features/src/lib.rs:1554-1557; TUI rendering not inspected).
- Where the `runtime_metrics` feature is checked in the TUI.
- Mermaid drawing internals and math symbol table coverage.
- Exact rendered label of the Ctrl+T key hint, and exact fate of Markdown image alt text.
