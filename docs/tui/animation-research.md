# Craft TUI — animation and motion research

- Status: research complete; input to the TUI animation design
- Date: 2026-12-01
- Scope: how the Claude Code terminal UI (2.1.333, classic renderer) animates, measured from timed
  recordings of its terminal byte stream, and a proposed animation system for Craft
- Related: `docs/tui/ux-research.md` (static UX study), `prds/07-tui-implementation.md` §7,
  `prds/06-tui-architecture.md` §6, `docs/adr/0013-tui-ux-dependencies-and-tmux.md`

Labels, as in the UX study:

| Label | Meaning |
|---|---|
| **[Observed]** | Measured from a recording made in this study |
| **[Documented]** | From official documentation only (URL given) |
| **[Inferred]** | A conclusion drawn from observations; not directly visible |
| **[Recommendation]** | A proposal for Craft |

---

## 1. Environment and method

### 1.1 Environment

Identical to `ux-research.md` §1: the exact PRD 07 §2.1 launch command (all six variables, model
`gpt-6-luna`, endpoint `http://127.0.0.1:18765`, no extra flags), typed into a shell in a pane of a
dedicated tmux 3.6 server (`tmux -L craft-ux`), working directory
`/root/.cache/craft-ux-research/sandbox`, parent-harness `CLAUDE*` variables removed from the
server's environment. Onboarding was already complete, so there was no first-run flow. The server
was destroyed with `tmux -L craft-ux kill-server` at the end.

| Property | Value |
|---|---|
| Claude Code | 2.1.333, classic (inline) renderer, dark theme |
| tmux | 3.6; `TERM=tmux-256color`; `extended-keys off`; `focus-events` off except in §4.14 |
| Pane sizes | 120x40 (all measurements unless stated), 80x24 and 40x12 for size checks |
| Host | Linux, 8 cores, shared with other workloads: load average about 50, 2.8 % idle CPU during the study |

### 1.2 Recording tools

| Tool | Purpose |
|---|---|
| `tmux pipe-pane` into a small Python reader | The primary instrument. Every chunk of pane output is stored as `<CLOCK_MONOTONIC ns> <hex bytes>`. This is the byte stream the application wrote to its terminal. |
| Mark files on the same clock | A driver script sends keys with `tmux send-keys` and writes a mark just before spawning the command and another when it returns, so the application's reaction is bracketed. |
| Stream replay emulator | A minimal terminal emulator (relative cursor moves, erase-in-line, SGR, 256-colour) replays a recording into a virtual grid and prints one chosen line, with colours, after every frame. This is what turns a byte stream into "what the status line looked like at t". |
| Calibration emitter | A script that writes its own monotonic timestamp every 50 ms into another pane of the same server, recorded through the same path, to measure what the pipeline adds. |
| `capture-pane -e -p` sampling | Tried at a 30 Hz target; rejected (see §1.3). |
| `script` (util-linux 2.41.3, `-T`/`-O`) | Available, not used: `pipe-pane` records the same stream without wrapping the process in another pseudo-terminal. |

Raw recordings (about 0.8 MB) stay in the scratch directory `/root/.cache/craft-ux-research/anim/`
and are not in the repository. Two small excerpts are committed:
`research-captures/60-animation-spinner-frames.txt` (emulator trace of the status line, frame by
frame) and `research-captures/61-animation-raw-frames.txt` (annotated raw frames).

### 1.3 Limits of measurement

- **[Observed]** *Pipeline accuracy.* For the 50 ms calibration emitter the added latency was
  0.85 ms at the median, 74 ms at the 90th percentile and 110 ms at the 99th; 31 of 200 reader
  chunks contained more than one emitted frame. A plain `sleep(10 ms)` on the host returned after
  81 ms at the 90th percentile. Individual frame times are therefore good to a few milliseconds
  most of the time, with occasional errors of up to about 100 ms. Loop periods and medians over
  many cycles are robust; single intervals are not.
- **[Observed]** *The 30 Hz screen sampler disturbed the system.* Each `capture-pane` took 20 to
  520 ms on the loaded host, the loop achieved 2.8 Hz, and frames in the recorded stream started to
  merge. It was dropped. All per-frame results below come from the byte stream, replayed through
  the emulator, with no sampler running.
- *Priority.* To reduce jitter the tmux server, the pane's shell and the Claude Code process were
  raised to nice −10 with `renice` after launch. The launch command was not changed.
- *Chunks are not always frames.* A reader chunk may hold several application writes. Where it
  mattered, chunks were split at the application's recognisable frame prefix.
- *Through tmux, not a real emulator.* Output is what the application sends when it believes it is
  inside tmux 3.6. Behaviour that depends on terminal capabilities (synchronized output, truecolour,
  progress sequences) may differ elsewhere (§6).
- *Upstream pacing.* Token arrival is controlled by the model gateway. Anything paced by the model
  (how fast text appears, how the token counter moves) is reported as seen, without attributing it
  to the renderer.

---

## 2. Inventory

Intervals are medians unless stated. "Frame" means one write to the terminal.

| # | Animation or transition | Trigger | Timing | Glyph / colour sequence | Redraw per frame | Start / stop | Evidence |
|---|---|---|---|---|---|---|---|
| 1 | Working-indicator glyph | Turn running; compaction | Loop 2.0 s (n=66); 10 glyph changes per loop | Six glyphs, ping-pong, end glyphs held about twice as long; accent colour | 55 bytes: one cell | First frame about 0.5 s after the prompt is echoed; row removed in the frame that prints the turn summary | Observed |
| 2 | Shimmer on the activity word | Same | One cell per about 200 ms, right to left; sweep restarts every 6.0 s | Three-cell highlight, lighter tint of the accent | 72–77 bytes: two cells | Enters cell by cell at the right edge, leaves at the left | Observed |
| 3 | Fast shimmer at operation start | First 0.5–1 s of an operation (seen on compaction) | About two cells per 100 ms, left to right, then reverses to #2 | Same three-cell highlight | Two to four cells | Becomes #2 | Observed |
| 4 | Pulse on the trailing status phrase | Extended thinking | Triangle wave, period about 2.0 s, step about 250 ms | Five grey levels up and down | 83 bytes: the phrase | Starts with the phrase; stops when the ramp (#5) completes | Observed |
| 5 | Extended-thinking escalation | Continuous thinking for 10 s and more | Wording changes at +10, +20, +30, +45 s; colour ramp from +10.8 s to +18.6 s | Accent → orange → yellow, then bold | 64 bytes per glyph step | Reverts to the accent colour in one frame when thinking ends | Observed |
| 6 | Elapsed-time ticker | Turn running; running command; agent row | 1 s | Digits only | Only the digits that changed | — | Observed |
| 7 | Token counter | Usage updates | As counts change; steps about 100 ms apart while a stream flows | `↓ N tokens`, `1.8k` style above 1000 | Changed digits | Appears with the first count | Observed |
| 8 | Running bullet blink | Tool or thinking group in progress | 600 ms on, 600 ms off (n=190) | Bullet ↔ blank, dim grey | 57 bytes: one cell | Steady while waiting for approval; blink starts within 90 ms of approval; ends steady green or red | Observed |
| 9 | Live command output | Foreground command running | Tail updates as output arrives; `(Ns)` every second | Last lines, `… +N lines (Ns)` | Changed lines | Collapses to a three-line preview on completion | Observed |
| 10 | Streaming assistant text | Model output | One wrapped line per frame; frames 100–490 ms apart, set by the stream | No caret, no colour change on new text | About 1.2 kB at 120 columns: the new line plus the rows below it | First paragraph may arrive as a burst; summary line closes the turn | Observed |
| 11 | Permission prompt | Approval needed / decided | Single frame each way | — | 2.3 kB to open, 233 bytes per selection move, 1.3 kB to close | No transition | Observed |
| 12 | `/` and `@` popups | Typing the trigger | Single frame; `@` list follows its echo by about 290 ms | — | 2.2–3.2 kB open or filter, 330 bytes per selection move, 390 bytes close | No transition | Observed |
| 13 | Mode indicator | Shift+Tab | Single frame | Glyph, text and colour change together | 85–122 bytes | No transition | Observed |
| 14 | Double-press hints | First Esc / Ctrl-C | Visible 0.7–0.8 s | Plain dim or default text | 33–82 bytes | Appears and vanishes in one frame each | Observed |
| 15 | Informational hints | Kill, stash | 5.0 s (`ctrl+y to paste deleted text`); until the next key (`draft stashed`) | — | 32–117 bytes | Same | Observed |
| 16 | Idle footer hint rotation | Idle | First change 17.7 s after start-up, next 10.0 s later | One hint replaced by another | 82–223 bytes | — | Observed |
| 17 | Agent row | Subagent running | About 1 s (elapsed counter) | Static ring glyph | Changed digits | Row removed when the agent finishes | Observed |
| 18 | Start-up | Launch | Three paints over 3.2 s | No splash animation after onboarding | 1374, 305, 374 bytes | Then silence | Observed |
| 19 | Resize | Pane size change | One repaint about 310 ms later | — | 3.6–4.0 kB: clear each row, repaint | — | Observed |
| 20 | Composer cursor | Always | Does not blink | Reverse-video cell; real cursor hidden | — | Erased on focus loss, redrawn on focus | Observed |
| 21 | Reduced motion | Setting | — | Static bullet replaces #1; #2–#4, #8 off; #6 no longer ticks | 16 frames in 89 s | — | Observed |

---

## 3. Global cadence

- **[Observed]** While anything animates, writes arrive on a grid of about 100 ms. In a 138 s
  thinking turn the interval histogram between writes peaked at 100 ms, 200 ms, 300 ms and 400 ms
  and nowhere between; in steady stretches consecutive frames were 98–110 ms apart. The calibration
  emitter, recorded the same way, showed no such grid, so the grid belongs to the application.
- **[Inferred]** The renderer paints at most about ten times per second, and each animation
  advances on its own schedule and is drawn at the next paint. This also explains the uneven glyph
  durations in §4.1.
- **[Observed]** Average output during that turn: 5.1 writes per second and 557 bytes per second.
  CPU use of the process was 1.2 % of one core idle and 3.5 % while the indicator animated
  (8 s windows on the loaded host).
- **[Observed]** Idle means silent. After start-up no byte was written for 17.7 s; the only idle
  writes were the footer hint changes (#16). There is no idle timer redraw and no cursor blink.
- **[Observed]** At one tick, content and decoration can be separate writes 10–20 ms apart (a
  1.25 kB text frame and a 53-byte glyph frame).

---

## 4. Per-animation detail

### 4.1 Working-indicator glyph

- **[Observed]** Glyph set, in order: `·` `✢` `*` `✶` `✻` `✽`, then back down
  (`✻` `✶` `*` `✢`), continuously. Transition counts over 585 glyph frames confirm the ping-pong:
  each neighbour pair occurred 45–55 times; one-glyph skips (dropped frames) occurred about 50
  times.
- **[Observed]** Loop period (time between successive `·`): median 2000 ms, 10th–90th percentile
  1893–2191 ms, n=66. The same 2.0 s loop was measured at 40x12 (n=5) and during compaction
  (n=7).
- **[Observed]** Time on screen per glyph: the two end glyphs about 400 ms, the inner glyphs
  100–200 ms (medians 126–206 ms).
- **[Inferred]** Twelve equal steps of about 167 ms (the end glyphs counted twice), sampled by the
  100 ms paint grid.
- **[Observed]** Colour: the accent colour (256-colour index 174), plain weight. One frame is
  55 bytes and rewrites exactly one cell (raw frame 2 in capture 61).
- **[Observed]** The glyph is the first cell of a status row: glyph, activity word with ellipsis,
  then a dim parenthetical `(elapsed · ↓ tokens · phrase)`. The parenthetical is absent for the
  first seconds, absent at 40 columns, and may carry hook status text (user customisation).

### 4.2 Shimmer on the activity word

- **[Observed]** A highlight three cells wide, in a lighter tint (index 216 over 174), moves from
  the right end of the word to the left, one cell per step. It enters one cell at a time (first
  only the ellipsis is lit) and leaves the same way. Capture 60 shows a complete sweep.
- **[Observed]** A ten-letter word was crossed in 2.0–2.4 s (two sweeps measured:
  20.81 s → 22.80 s and 2.82 s → 5.19 s after submit), about 200 ms per cell. Sweeps started
  5.9–6.0 s apart.
- **[Observed]** Each step rewrites only the cell entering the highlight and the cell leaving it
  (72–77 bytes).
- **[Observed]** During compaction the colours were different (147 with highlight 153) and the
  first sweep ran left to right at about two cells per 100 ms for roughly 0.4 s, then turned and
  continued right to left at the slow rate.
- **[Inferred]** Two shimmer modes exist, a fast forward sweep for "request being sent" and a slow
  backward sweep for "waiting or receiving". The trigger for the switch was not isolated.

### 4.3 Pulse and escalation during extended thinking

- **[Observed]** While the parenthetical ends in a thinking phrase, that phrase is recoloured
  through grey levels 246, 247, 248, 249, 250 and back: a triangle wave. Brightest points were
  2.0 s apart (five consecutive peaks), so one step is about 250 ms. The whole phrase is rewritten
  each step (83 bytes).
- **[Observed]** With thinking still running, the wording escalates at fixed offsets from its
  start: after 10 s a "still …" form, after 20 s, 30 s and 45 s three further forms. On completion
  it becomes a past-tense summary with the duration.
- **[Observed]** From 10.8 s the glyph and word leave the accent colour and step through
  180, 179, 215, then 215 bold, reaching 220 bold at 18.6 s. They stay there until thinking ends
  and return to 174 in a single frame. The same onset (10.9 s) was seen in a second turn, which
  ended early and snapped back.
- **[Observed]** No shimmer frames were recorded after the ramp began, and the grey pulse turned
  into the same colour ramp and then stopped being rewritten.
- **[Inferred]** The ramp is a colour interpolation between two theme colours, quantised to the
  256-colour palette. On a truecolour terminal it is probably smooth.
- **[Observed]** Once, before the first token of a turn, the glyph turned 210 for 1.5 s (12 s after
  submit) and returned to 174 when tokens arrived. Not reproduced.

### 4.4 Counters

- **[Observed]** Elapsed time changes once per second; only the changed digits are written (frames
  of 56–62 bytes containing one or two characters). It switches from `Ns` to `Nm Ns` at one minute.
- **[Observed]** The token counter appears with the first count. In thinking turns it jumped in
  large steps every 5–10 s (for example 8 → 1.8k → 3.6k). During compaction it rose in small
  steps on consecutive 100 ms frames (54, 61, 66, 67, 79, 88, 95 …). Whether the small steps are
  real stream deltas or an eased count-up could not be determined.
- **[Observed]** With reduced motion the elapsed time is not refreshed on its own: it showed `14s`
  and next `1m 27s`, updating only when another change caused a paint.

### 4.5 Tool lifecycle

| Phase | Bullet | Result line |
|---|---|---|
| Waiting for approval | Steady, dim grey (246) | `Waiting…` |
| Running | Blinks: visible 600 ms, blank 600 ms | `Running…`, then live tail, `… +N lines (Ns)`, background hint |
| Completed | Steady green (114) | Three-line preview and `… +N lines` |
| Failed | Steady red (211) | Error line and output in the error colour |
| Thinking / reading group | Blinks while active | Latest item; becomes a dim one-line summary |
| Subagent launched in background | Steady green at once | `Backgrounded agent` |

- **[Observed]** Blink statistics: median 603 ms between toggles, 10th–90th percentile
  489–794 ms, n=190. A toggle is a 57-byte frame.
- **[Observed]** After approval one 1.3 kB frame removed the prompt and restored the composer and
  status row; the first blink toggle followed 89 ms later.
- **[Observed]** There is no flash or fade when a tool finishes: the bullet simply stops blinking
  in its final colour.

### 4.6 Streaming assistant text

- **[Observed]** Text is appended one complete wrapped line per frame. At 120 columns each frame
  was about 1.2 kB: the new line, then the blank line, composer rules, composer and footer rows
  below it, which move down by one.
- **[Observed]** Frame spacing followed the stream: about 400 ms per line in one turn, 100–300 ms
  in another. A first paragraph arrived as three or four frames within 400 ms.
- **[Observed]** No caret, no trailing block, and no colour or weight difference between new and
  old text.
- **[Observed]** In one turn the status row kept animating between text frames; in another it was
  already gone when text started. With reduced motion a 120-word answer arrived in a single
  2.2 kB frame.
- **[Inferred]** The renderer commits only completed lines of the open message and holds back the
  partial last line.

### 4.7 Prompts, popups, mode indicator

- **[Observed]** Every discrete change is exactly one frame. Nothing slides, fades or grows.

| Transition | Frames | Bytes |
|---|---|---|
| Permission prompt appears | 1 | 2279 |
| Selection moves one option | 1 | 233–244 |
| Tab turns an option into a comment field, and back | 1 | 109, 74 |
| Prompt approved | 1 | 1326 |
| `/` list opens (19 rows) | 1 | 2210 |
| Filter by one more character | 1 | 2503–3216 |
| Selection moves one row | 1 | 328 |
| List closes | 1 | 386 |
| `@` typed | 2 | 52, then 1387 after about 290 ms |
| Mode indicator changes | 1 | 85–122 |
| One character typed in the composer | 1 | 43–54 |
| Shortcut panel opens / closes | 1 | 744 / 185 |

- **[Observed]** Reaction time from the key being handed to the pane to the first frame was either
  0–20 ms or 75–115 ms, with a few around 200 ms, on the loaded host.

### 4.8 Hints and notices

| Hint | Lifetime | How it ends |
|---|---|---|
| `esc again to clear` | 0.71 s | One frame |
| `Press Ctrl-C again to exit` | 0.81 s | One frame; the normal footer returns |
| `ctrl+y to paste deleted text` | 5.0 s | One frame |
| `draft stashed` | Still visible after 6 s | Replaced on the next key |
| Idle hint in the second footer row | Changed after 17.7 s, then after 10.0 s | Replaced by the next hint |

- **[Inferred]** The double-press hints live exactly as long as the second press is accepted.
  **[Documented]** The window is 800 ms for Ctrl+D
  (<https://code.claude.com/docs/en/interactive-mode>).

### 4.9 Start-up, resize, focus, cursor, small sizes

- **[Observed]** Start-up after onboarding: a 13-byte reset, then 2.1 s later the full first paint
  in one 1374-byte write, a footer update 2.3 s after that, and the custom status row 0.9 s later.
  No animation. The onboarding welcome art seen in the first study was not shown again.
- **[Observed]** Resize: about 310 ms after `resize-window`, one write of 3.6–4.0 kB that homes the
  cursor, clears every row with erase-line, homes again and repaints.
- **[Observed]** Focus, with tmux `focus-events on` and a client attached: on focus loss the
  reverse-video cursor cell in the composer was erased (35-byte frame) and on focus gain redrawn
  (42 bytes). The working indicator kept animating at the same cadence for the 7 s it was observed
  unfocused.
- **[Observed]** Cursor: the real cursor is hidden once at start-up; the visible cursor is a
  reverse-video cell; no cursor-shape sequence and no periodic redraw, so it does not blink.
- **[Observed]** At 40x12 the glyph loop was unchanged (2.0 s); the parenthetical statistics and
  the tip line were dropped and the footer was cut with an ellipsis.

---

## 5. Rendering techniques

- **[Observed]** *Cell-level differential updates.* A frame rewrites only cells whose character
  or style changed, reached with relative cursor moves (CUU, CUD, CUF, CUB), column-absolute moves
  (CHA) and erase-to-end-of-line. Words separated by unchanged spaces are written with a CHA
  between them instead of the spaces.
- **[Observed]** *Relative addressing from the composer cursor.* Every frame starts by moving from
  the composer cursor to a fixed origin, goes up to the target row, writes, walks back down with
  CR LF and restores the composer cursor. Absolute positioning (CUP) appeared only in the resize
  repaint.
- **[Observed]** *No synchronized output under tmux 3.6.* The application queried mode 2026 at
  start-up (`CSI ? 2026 $ p`) and never emitted the begin/end pair. **[Documented]** tmux through
  the 3.6 series lacks synchronized output (<https://code.claude.com/docs/en/fullscreen>).
- **[Observed]** *No alternate screen, no scroll regions in use, no cursor shape changes, no mouse
  modes, no truecolour.* Across 297 kB of recorded output there was no `?1049h`, no DECSTBM with
  parameters, no DECSCUSR, no `38;2`/`48;2`, no erase-display.
- **[Observed]** *Modes set at start-up:* cursor hidden, bracketed paste, focus reporting,
  colour-scheme change reporting (mode 2031), keyboard protocol flags and modifyOtherKeys. A
  28-byte sequence re-asserting input modes follows focus changes and many key presses.
- **[Observed]** *Colour depth.* All colour was 256-colour indexed even though `COLORTERM`
  announced truecolour; shimmer and ramps are therefore palette steps here.
- **[Observed]** *No progress or title animation.* The title was set once; no progress OSC was
  sent, although the "Terminal progress bar" setting was on.
- **[Inferred]** A component tree is re-rendered on a throttled clock of about 100 ms, and a
  line-and-cell diff against the previous frame produces the bytes. Animated components derive
  their appearance from elapsed time, which is why a late paint skips a glyph instead of playing
  it late.

---

## 6. Motion-related settings

| Setting (in `/config`) | Default seen | Effect |
|---|---|---|
| Reduce motion | off | **[Observed]** When on: the animated glyph becomes a static bullet in the accent colour; no shimmer, pulse or blink; the elapsed counter is not refreshed on its own; a 89 s turn produced 16 frames instead of about 450. Stored as `prefersReducedMotion` in the user settings file |
| Show tips | on | **[Observed]** A dim tip line hangs under the status row while a turn runs. Not toggled |
| Terminal progress bar | on | **[Observed]** No progress sequence was emitted under tmux. Not toggled |
| Show turn duration | on | **[Observed]** The summary line after each turn. Not toggled |
| Custom status line | user-defined | **[Documented]** Re-run on each assistant message with a 300 ms debounce and an optional refresh interval of at least 1 s (<https://code.claude.com/docs/en/statusline>). Not measured |

**Setting toggled and restored.** "Reduce motion" was switched on through `/config` for one turn
and switched off again through `/config`. Before the study the key `prefersReducedMotion` was
absent from `~/.claude/settings.json`; after restoring it is present with the value `false`, which
is the default behaviour. No other setting was changed.

---

## 7. What could not be measured

| Topic | Reason |
|---|---|
| Exact animation step durations | Paints fall on a 100 ms grid and the host added jitter; loop periods are reliable, single steps are inferred |
| Fullscreen (alternate-screen) renderer, its scrolling and "jump to bottom" behaviour | Not the active renderer; enabling it needs a setting or an extra environment variable |
| Truecolour gradients, synchronized output, progress sequences | The application sent none of them under `tmux-256color` on tmux 3.6 |
| What the eye sees: tearing, flicker | Only the byte stream was recorded; no real emulator or display |
| Per-token reveal speed of the renderer alone | Pacing came from the gateway |
| Whether the token counter is eased | Small steps could be real deltas |
| Long unfocused periods (pause after minutes, recap line) | Observed for 7 s only; the turn ended |
| Trigger for the shimmer direction change and for the single 210-colour episode | Not isolated |
| Completion or error flash, bell, notifications | None seen; notifications cannot leave tmux without passthrough |
| Animated first-run welcome art | Onboarding was already complete; only its static last frame was seen in the first study |
| Effect of "Show tips" and "Terminal progress bar" toggles; custom status-line refresh | Not toggled, to keep configuration changes to one |
| Mouse-driven effects | The classic renderer requested no mouse reporting |

---

## 8. Recommended Craft animation system

Everything in this section is **[Recommendation]**. It targets Ratatui 0.30, Crossterm 0.29 and
Tokio, and follows PRD 07 §7: an indicator moves only while a real, event-backed state says
something is happening.

### 8.1 Principles

1. **State first.** An animation is a pure function of `(state, elapsed)`. State comes from
   protocol events. No event, no motion.
2. **One clock.** A single animation clock inside the central event loop. It is armed only while
   the set of active animations is non-empty. Idle means zero timers and zero redraws.
3. **Time-based, never frame-counted.** A late frame shows the correct later phase. Nothing
   queues.
4. **Motion is optional.** Every animation has a static equivalent that carries the same
   information.
5. **Own identity.** Craft's glyphs, wording and colours are its own (§8.5). No whimsical verbs;
   the activity label states what the event stream says.

### 8.2 Clock, frame cap and coalescing

| Parameter | Value | Reason |
|---|---|---|
| Animation tick | 80 ms (12.5 fps) | Slightly finer than the 100 ms grid measured in Claude Code, enough for one-cell motion, cheap |
| Content redraw cap | 33 ms (30 fps) | Streaming, typing and scrolling must feel immediate |
| Input-to-paint | Next loop turn, not the tick | Key echo is never delayed to a tick |
| Streaming coalescing | Deltas arriving within one 33 ms window are applied together and painted once | Bounded cost under fast streams |
| Tick skipping | If a content paint happened within the last 40 ms, the tick marks the frame dirty instead of painting | One paint per window |
| Tick source | `tokio::time::interval` with `MissedTickBehavior::Skip`, created when the first animation starts and dropped when the last ends | No idle wake-ups |
| Second-aligned tickers | Scheduled at the next whole second of the tracked start time, not on the 80 ms tick | An idle-but-running turn costs one paint per second |

The loop keeps a `dirty` flag and paints at most once per turn of the loop. Ratatui's buffer diff
already limits output to changed cells, matching the technique in §5. Where the terminal supports
synchronized output (query mode 2026 at start-up), wrap each paint in begin/end; otherwise paint
as is.

### 8.3 Primitives

| Primitive | Behaviour | Parameters |
|---|---|---|
| `Spinner` | Cycles a glyph list by elapsed time | Frame 80 ms; ten-frame loop of 800 ms |
| `Sweep` | A soft highlight travels across a label in reading direction (left to right), then rests | Width 4 cells; 40 ms per cell in truecolour, 80 ms in 256-colour; one sweep every 3 s; off in 16-colour and monochrome |
| `ElapsedTicker` | `12s`, `1m 05s`, `1h 02m` from a server timestamp | 1 Hz, second-aligned; no ticks above one hour, then minute-aligned |
| `Counter` | Shows a value from an event, optionally eased | No easing by default; if eased, at most 300 ms and never past the real value |
| `Blink` | Two-state alternation for "in progress" markers | 500 ms / 500 ms |
| `Flash` | Brief emphasis on a state transition | Bold plus bright variant for 240 ms on success, 400 ms on failure, then steady |
| `Popup` | Opens and closes in one frame | No slide or fade; optional 1-frame border highlight on open |
| `Toast` | Transient line in the status area | 800 ms for double-press hints (equal to the acceptance window), 4 s information, 6 s warning, errors until dismissed; removed in one frame |
| `Caret` | Marks the end of an open streaming item | `▍`, 530 ms on / 530 ms off, steady while deltas arrive faster than 530 ms |

All primitives implement one small trait: `fn frame(&self, elapsed: Duration, caps: &Caps) ->
Span/Style` plus `fn next_deadline(&self, elapsed) -> Option<Duration>` so the clock can sleep until
the next visible change (a blink needs two wake-ups per second, not twelve).

### 8.4 Mapping onto Craft events

| Craft state (source) | Presentation | Stops when |
|---|---|---|
| Turn queued (`turn.queued`) | Static "queued" marker, no motion | `turn.started` or cancel |
| Turn running, no item yet (`turn.started`) | `Spinner` + label "waiting for model" + `ElapsedTicker` from `Turn.started_at` + `Sweep` | First `item.created` / `item.delta` |
| Assistant text streaming (`item.delta` on an assistant message) | Text appended; `Caret` at the end; spinner label "responding" | `item.completed` / `item.failed` / `item.cancelled` |
| Reasoning in progress (reasoning item open) | Spinner label "reasoning" + its own `ElapsedTicker`; no wording escalation | Item completes |
| Tool pending (`item.created` for a tool call) | Steady dim marker | `tool.execution.started` |
| Waiting for approval (`permission.requested`, session `waiting_for_approval`) | Steady attention marker in the warning colour, no blink; spinner hidden because nothing is executing | `permission.approved` / `rejected` / `expired` |
| Tool running (`tool.execution.started`) | `Blink` marker, `ElapsedTicker`, live tail from `tool.execution.output` | `tool.execution.completed` / `failed` / `cancelled` |
| Tool finished | `Flash`, then steady success or failure marker | — |
| Process running (`process.started`) | Count in the status line; row with `ElapsedTicker` in `/tasks` | `process.exited` / `failed` / `terminated` |
| Child agent (`agent.started`, `agent.progress`) | Row with static marker and `ElapsedTicker`; latest progress text | `agent.completed` / `failed` |
| Runtime recovering (`runtime.recovering`, session `recovering`) | `Spinner` in the warning colour, label "recovering runtime" | `runtime.restarted` / `runtime.started` / `runtime.failed`, or the session status leaving `recovering` |
| Runtime stalled (`runtime.stalled`) | Turn animations freeze; steady attention marker, label "runtime stalled" | `runtime.heartbeat` resumes, or recovery starts |
| Connection lost / replaying (client state) | `Spinner`, label "reconnecting" or "replaying N events"; turn animations frozen | Live again |
| Turn finished (`turn.completed` / `failed` / `interrupted`) | All turn animations stop in the same frame; one dim summary line | — |
| Pending approval elsewhere (count > 0) | Steady highlighted count in the status line | Count returns to 0 |
| Token usage (`Turn.token_usage`) | Static numbers after the turn. No live counter, because the protocol reports usage per turn, not per delta | — |

Two rules follow from Craft's durability model. While the client is replaying history after an
attach or reconnect, nothing animates and `Flash` is suppressed, so old transitions do not replay
as motion. And elapsed times always come from server timestamps (`started_at`), never from when
the client first saw the event, so two clients show the same number.

### 8.5 Glyphs, wording and colour

These are deliberately not Claude Code's glyphs or verbs.

| Role | Unicode | ASCII fallback | Reduced motion |
|---|---|---|---|
| Spinner | `⠋ ⠙ ⠹ ⠸ ⠼ ⠴ ⠦ ⠧ ⠇ ⠏` (80 ms each) | `-` `\` `\|` `/` (120 ms each) | `•` / `*`, static |
| In-progress marker (blink) | `◆` ↔ `◇` | `*` ↔ `o` | `◆` static |
| Pending | `◇` dim | `o` | same |
| Waiting for approval | `▲` warning colour | `!` | same |
| Success / failure | `✔` / `✘` | `ok` / `x` | same |
| Caret | `▍` | `_` | static `▍` |
| Sweep | Colour only | Not shown | Not shown |

Activity labels are literal and lower-case: "waiting for model", "responding", "reasoning",
"running `<tool>`", "waiting for approval", "recovering runtime", "reconnecting". They change only
when the state changes.

| Colour depth | Spinner and label | Sweep | Flash |
|---|---|---|---|
| Truecolour | Theme accent | Four cells blended from accent to accent-light and back (two intermediate colours each side) | Accent-light for the flash duration |
| 256-colour | Nearest palette entry | Three cells: light, lighter, light | Lighter palette entry |
| 16-colour | Cyan (or theme mapping) | Off | Bold |
| Monochrome / `NO_COLOR` | Default foreground | Off | Bold or reverse |

Themes define `accent`, `accent_light`, `attention`, `success`, `failure` and `muted`; animations
refer to those names only.

### 8.6 Reduced-motion, non-interactive, unfocused and detached

| Mode | Behaviour |
|---|---|
| Reduced motion (TUI configuration, or a `CRAFT_REDUCED_MOTION` environment variable) | Spinner, sweep, blink, flash and caret blink are static. `ElapsedTicker` still updates, at most once per second, because it is information rather than decoration (this differs from Claude Code, whose counter stopped) |
| Not a terminal (output piped) | No TUI: plain line-oriented output, no animation, no cursor control |
| `TERM=dumb` | As reduced motion, ASCII glyphs |
| Unfocused (focus-out reported) | After 2 s without focus: sweep, blink and caret blink freeze in their visible state; spinner slows to 320 ms per frame; tickers continue at 1 Hz. On focus-in everything resumes from elapsed time and one full paint is issued |
| Terminal too small | Spinner and ticker only; no sweep |
| Detached (client exited, or tmux client detached with no focus) | The TUI process, if still running in a detached tmux pane, behaves as unfocused. The session itself is unaffected; on re-attach the client replays events without animating them |
| SSH or slow link (heuristic: paint took longer than the tick three times running) | Tick widens to 160 ms; sweep off |

### 8.7 CPU and output budget

| Situation | Budget at 120x40 |
|---|---|
| Idle | 0 paints, 0 timers |
| Turn running, nothing streaming | At most 12.5 paints per second; each paint changes fewer than 10 cells; under 1.5 kB/s written; under 2 % of one core |
| Streaming | At most 30 paints per second; markdown re-parse limited to the open block |
| Unfocused | At most 4 paints per second |

A benchmark in `craft-tui` should render 1000 animation frames into a `TestBackend` and assert the
changed-cell count per frame; a test with Tokio's paused clock should assert that no timer is
armed when no animation is active and that one is armed within one tick of the first
`turn.started`.

### 8.8 Testing

- Primitives are pure functions of elapsed time: unit-test exact frames at chosen instants
  (`t = 0`, `79 ms`, `80 ms`, loop boundary).
- Snapshot tests use a fixed clock. No snapshot depends on wall time.
- Event-sequence tests drive a recorded event list through the reducer with a paused Tokio clock
  and assert which animations are active after each event, including the replay rule in §8.4.
- A reduced-motion snapshot exists for every animated state.

### 8.9 Differences from Claude Code, deliberately

1. Left-to-right sweep, braille spinner and literal labels instead of the observed glyph set,
   right-to-left shimmer and playful verbs.
2. A streaming caret and a brief completion flash; Claude Code has neither.
3. No colour escalation for long reasoning. The elapsed ticker already says how long it has been;
   colour is reserved for states that need attention (approval, recovery, failure).
4. Waiting for approval is not shown as activity: nothing spins while the session is blocked on a
   person.
5. Animations freeze when unfocused; Claude Code's continued for the period observed.
6. Reduced motion keeps the elapsed counter updating.
7. Nothing animates during event replay.
