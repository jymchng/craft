# ADR 0013: TUI rendering dependencies and tmux integration approach

> **Update 2026-12-01 — tmux integration descoped.** The project owner decided Craft does not need tmux integration: the daemon already keeps sessions alive without any client, tool execution runs through the daemon's executors, and the TUI runs inside tmux without integration. The `craft_tui::tmux` module built from this ADR was removed from the codebase. The tmux sections below are kept as a record of the evaluation only; PRD 07 §8 and §16.5 are not implemented. The dependency decisions in this ADR are unaffected.


- Status: Proposed
- Date: 2026-12-01
- Deciders: TUI workstream (PRD 06, PRD 07)
- Related: ADR 0001 (headless-first), ADR 0007 (crate boundaries), ADR 0008 (technology choices:
  ratatui 0.30 + crossterm); PRD 07 §3, §6, §8, §14; `docs/tui/ux-research.md`

## Context and problem statement

PRD 07 requires `craft-tui` to render markdown with syntax highlighting, offer a multi-line
composer with completion, be covered by deterministic snapshot tests, and integrate optionally
with tmux. PRD 07 §3 forbids adding dependencies without evaluating them, and §8.8 requires the
tmux control-mode, CLI and hybrid approaches to be compared and the simplest reliable one chosen.

ADR 0008 already fixes ratatui 0.30 and crossterm 0.29. This ADR decides the remaining TUI
libraries and the tmux approach. It adds no crate to the workspace by itself; each dependency is
added by the change that first uses it.

Constraints that shaped the decisions:

- Workspace policy: edition 2024, `rust-version = 1.90`, licence `MIT OR Apache-2.0`,
  `unsafe_code = "forbid"`.
- `craft-tui` may depend only on `craft-client` and `craft-protocol` among Craft crates (ADR 0007).
- Builds should not need a C toolchain beyond what the workspace already needs.
- Rendering must not block the event loop (PRD 07 §9.2), so parsers and highlighters must be
  usable incrementally or off the render path.
- Version, licence and activity facts below were read from crates.io and repository metadata on
  2026-12-01. Items that could not be confirmed are listed under "Open points".

## Decision drivers

1. Compatibility with ratatui 0.30 / crossterm 0.29 without duplicate major versions.
2. Maintenance: recent releases, an owning organisation rather than a single dormant author.
3. Licence compatible with the workspace licence.
4. Pure Rust; small transitive dependency set; acceptable compile time and binary size.
5. Control over rendering: Craft's transcript has domain-specific blocks (tool activity, diffs,
   approvals) that a generic markdown widget cannot draw.
6. Testability without a real terminal or a real tmux server.

## Decisions

### D1. Multi-line editor: `ratatui-textarea`, behind a Craft `Composer` type

Use `ratatui-textarea` 0.9 (MIT). It is the ratatui organisation's maintained fork of
`tui-textarea`, targets `ratatui-core` 0.1 (ratatui 0.30), and provides soft wrap, undo/redo,
selection and Emacs-style movement. `craft-tui` wraps it in its own `Composer` so that submit
versus newline, history, queued-message recall, paste collapsing, completion triggers and the
height cap are Craft code, and the widget can be replaced without touching callers.

Alternatives:

| Option | Why not |
|---|---|
| `tui-textarea` 0.7.0 | No release since 2024-10; requires ratatui 0.29 / crossterm 0.28 |
| `edtui` 0.11 | Vim-modal editor; default features pull `arboard` and `syntect`; more editor than a prompt needs |
| `tui-input` 0.15, `tui-prompts` 0.6 | Single-line only |
| Hand-rolled buffer (`Vec<String>` + `unicode-segmentation` + `unicode-width`) | Feasible, but grapheme-aware cursor movement, wrap, undo, selection and paste are a known source of bugs; keep as the fallback if the fork stalls |

### D2. Markdown: `pulldown-cmark` parser with an in-crate renderer

Use `pulldown-cmark` 0.13 (MIT) with `default-features = false` (the defaults add `getopts` and
the HTML renderer). `craft-tui` owns the mapping from parser events to ratatui `Text`, including
headings, emphasis, strikethrough, lists, block quotes, links (OSC 8 where supported), tables with
a narrow-width fallback, and fenced code handed to D3.

Streaming: `item.delta` text is accumulated per item; completed blocks are cached as rendered
lines and only the trailing, still-open block is re-parsed on each delta. Unclosed fences and
emphasis are rendered as plain text until they close.

Alternatives:

| Option | Why not |
|---|---|
| `tui-markdown` 0.3 | Describes itself as an experimental proof of concept; default features enable `syntect` with the `onig` C library; no control over tables, wrapping or streaming. Useful as a reference |
| `termimad` 0.35 | Has its own renderer and terminal layer; does not produce ratatui types |
| `comrak` 1.2 | Heavier; default features include a CLI and `syntect` with `onig`; an AST is not required |
| `markdown` (markdown-rs) 1.0 | AST parser with no release since 2025-04; no advantage for a streaming event renderer |
| `pulldown-cmark-mdcat` 2.20 | Licence `MPL-2.0 AND Apache-2.0`, MSRV above the workspace's, heavy dependencies, and an ownership change that could not be verified |

### D3. Syntax highlighting: `syntect` with the pure-Rust regex engine

Use `syntect` 5.3 (MIT) with `default-features = false, features = ["default-fancy"]`. The default
feature set selects `onig`, which compiles C through `cc`/`bindgen`; `default-fancy` uses
`fancy-regex` instead. The bundled syntax dump is about 370 KB and the theme dump about 5 KB in the
crate archive. The syntax set is loaded lazily on first use, and highlighting of large blocks is
done off the render path with a line and time budget; blocks beyond the budget render unhighlighted.
`syntect` styles are converted to ratatui styles by a small in-crate function and mapped through
the active theme so that 16-colour and monochrome terminals degrade predictably.

Tool output that already contains ANSI escapes is converted with `ansi-to-tui` 9 (MIT, ratatui
organisation) rather than re-highlighted.

Alternatives:

| Option | Why not |
|---|---|
| `tree-sitter-highlight` 0.27 + grammar crates | Better accuracy, but every grammar compiles C and adds build time; revisit if `syntect` quality proves insufficient |
| `two-face` 0.5 | Adds roughly 1 MB of extra syntax definitions on top of `syntect`; add later if language coverage is a real complaint |
| `arborium` 2.18 | tree-sitter bundle; same C-compilation cost |
| `inkjet` 0.11 | Repository archived |
| `syntastica` 0.6, `synoptic` 2.2 | MPL-2.0 and slow release cadence; stale |
| `tui-syntax-highlight` 0.2 | Thin glue of about fifty lines; not worth a dependency |

### D4. Fuzzy matching: `nucleo-matcher`, with `frizbee` as the licence fallback

Use `nucleo-matcher` 0.3 (MPL-2.0) for the command palette, session picker and file references. It
is the matcher extracted from the Helix editor, depends only on `memchr`, and is synchronous, which
fits lists of at most a few thousand entries. The high-level `nucleo` crate (threads, `rayon`) is
not needed.

MPL-2.0 is a file-level copyleft licence. Using the unmodified crate as a dependency does not
affect Craft's own licence, but the project has no written licence policy for dependencies. If
MPL-2.0 is not acceptable, use `frizbee` 0.13 (MIT) behind the same in-crate `fuzzy` module. The
matcher is hidden behind one function so the choice is reversible.

Alternatives: `fuzzy-matcher` 0.3.7 (repository archived, last release 2020); `sublime_fuzzy` 0.7
(last release 2020, non-standard licence field); a hand-written subsequence scorer (acceptable for
the command list alone, weaker ranking for paths).

### D5. Unicode width and segmentation: direct dependencies on crates already in the lockfile

Declare `unicode-width` 0.2 and `unicode-segmentation` 1.13 (MIT OR Apache-2.0) as direct
dependencies of `craft-tui`. Both are already resolved through ratatui, so nothing new is compiled.
`unicode-width` 0.2 counts a newline as width 1, so text is split into lines before measuring.
Wrapping is done in-crate; `textwrap` is not added (its default line-breaking feature now pulls an
ICU segmenter).

### D6. Terminal capabilities: crossterm queries plus explicit environment checks

No capability crate is added initially.

- Colour depth: `NO_COLOR`, `COLORTERM`, `TERM`, in that order, with a configuration override.
- Unicode: locale variables, with a configuration override to force ASCII.
- Keyboard: `crossterm::terminal::supports_keyboard_enhancement()` once at start-up, before the
  event stream starts; enable enhancement flags only when supported, so Shift+Enter is used when it
  is distinguishable and never relied on otherwise.
- Bracketed paste, focus change and mouse capture are enabled explicitly and disabled on every
  exit path, including panic and signals.
- tmux: `TMUX` and `TMUX_PANE`.

`terminal-colorsaurus` 1.0 (MIT OR Apache-2.0) may be added for automatic light/dark selection; it
must run before the event stream is created.

Alternatives: `terminfo` 0.9 (WTFPL licence); `termini` 1.0 (no release since 2023); `termbg` 0.6
(pins crossterm 0.28 and ships test libraries as normal dependencies); `supports-color` 3,
`supports-unicode` 3, `supports-hyperlinks` 3 (Apache-2.0, fine, but each replaces a few lines of
environment checks).

### D7. Tests: `insta` snapshots over `TestBackend`, plus a few pseudo-terminal tests

- `insta` 1.49 (Apache-2.0, dev-dependency) with ratatui's `TestBackend`:
  `insta::assert_snapshot!(terminal.backend())` at the sizes required by PRD 07 §12. Snapshots hold
  characters only; styles are asserted directly on `Buffer` cells for the few cases where colour
  carries meaning. `insta` depends on `similar` 2.x, the major already in the workspace.
- `portable-pty` 0.9 + `vt100` 0.18 (MIT, dev-dependencies) for a small number of end-to-end
  tests: raw-mode entry and restoration, resize, bracketed paste, and exit on signal.
- tmux tests run against a temporary server on a private socket (`tmux -L <unique>`), and against a
  fake `tmux` executable for error paths. They are skipped with an explicit message when tmux is
  absent.

Alternatives: `ratatui-testlib` 0.1 (requires ratatui 0.29); `expectrl` 0.9 (older `nix`);
`rexpect` 0.7 (viable Unix-only alternative to `portable-pty`).

### D8. Diff rendering: keep `similar` 2.x

`FileChange` items carry a unified diff; where the TUI must compute one (word-level emphasis inside
changed lines), it uses the workspace's `similar` 2.7. Do not move to `similar` 3 until `insta`
does, to avoid two majors.

### D9. tmux integration: plain CLI with format strings; no control mode initially

`craft-tui::tmux` talks to tmux by spawning the `tmux` binary once per operation through
`tokio::process::Command` with an argument vector (never a shell string), a timeout, captured
stdout and stderr, exit-status checking and cancellation. Structured results come from `-F` format
strings and `-P -F` on creating commands. The module exposes a narrow `TmuxClient` trait so tests
can substitute a fake and a control-mode implementation can be added later.

| Option | Pros | Cons |
|---|---|---|
| **Plain CLI + `-F`** (chosen) | Stateless; one code path; works on tmux 3.0 and later; every operation required by PRD 07 §8.3 was verified on tmux 3.6 (`docs/tui/ux-research.md` §13.4); trivial to fake | One process per call; no push notifications, so state is refreshed on demand or on a slow timer |
| Control mode (`tmux -C`) | Push notifications for window, pane and layout changes; pane output stream | Needs a long-lived attached control client and supervision of it; a parser for `%begin/%end/%error` framing and octal-escaped output; flow control; a control client can affect window sizing; failure modes are harder to test |
| Hybrid | CLI for commands, control mode only for events | Two mechanisms to maintain; justified only by a live pane-mirroring requirement that does not exist today |

Rules that follow from the hands-on probe:

1. Address objects by ID (`$n`, `@n`, `%n`), obtained with `-P -F` at creation; never by name or
   index.
2. Always pass `-c <dir>`; a new window otherwise inherits the caller's directory.
3. Run programs as the pane's own command and read `pane_dead` / `pane_dead_status` with
   `remain-on-exit`, rather than typing into a shell: keys sent to a pane whose shell had not
   finished starting were lost.
4. Use `-d` on every creation so the user's active window and pane never change implicitly.
5. Minimum supported tmux is 3.0 (pane-scoped user options). Detect the version with `tmux -V` and
   degrade or refuse with a clear message below it.
6. The third-party `tmux_interface` crate (0.4.0, MIT) is not used: it describes itself as
   experimental and unstable, is synchronous, and would hide exactly the argument construction
   Craft needs to audit.

### D10. tmux resource ownership

- Managed mode uses a dedicated server socket, `tmux -L craft-<workspace-hash>`. Everything on it
  is Craft's; the user's default server is never addressed.
- Each Craft-created session, window and pane is tagged with a scope-specific user option whose
  value is the object's own ID (`@craft-session-id`, `@craft-window-id`, `@craft-pane-id`), plus
  `@craft-workspace`. An object is owned only if the option equals its own ID. A plain boolean tag
  is insufficient because user options inherit from session to window to pane: a pane the user
  creates inside a Craft session would read as tagged.
- A local registry in the TUI state directory stores socket path, server PID and server start time
  beside each ID, because IDs restart from zero in a new server. Entries from another server
  instance are discarded.
- Destructive commands require registry membership and a matching tag re-read immediately before
  the call, and a user confirmation. Craft never runs `kill-server` on a socket it did not create
  and never writes the user's tmux configuration; managed options are set with `set-option` on its
  own server.

## Consequences

Positive:

- No C compilation is introduced; all rendering dependencies are pure Rust and compatible with
  ratatui 0.30.
- The markdown renderer, the composer wrapper, the fuzzy module and the tmux client are small
  Craft-owned seams, so any single library can be swapped.
- Snapshot tests are deterministic and need no terminal; tmux tests are hermetic.

Negative:

- Craft owns a markdown-to-`Text` renderer and a `syntect`-to-ratatui style mapping (a few hundred
  lines with tests).
- `syntect` regex highlighting is less accurate than tree-sitter and its syntax set loads in tens
  of milliseconds; it must be lazy and budgeted.
- Without control mode the tmux view is polled or refreshed on demand and can be briefly stale.
- An MPL-2.0 dependency needs an explicit project decision, or the fallback matcher is used.
- crossterm has had no release since 2025-04; the terminal abstraction required by PRD 07 §9.4
  keeps a backend change possible.

## Open points

- MPL-2.0 acceptability (`nucleo-matcher`) is a project policy decision.
- Binary-size and start-up impact of `syntect` were estimated from the crate archive, not measured
  in a Craft build; measure when it is first linked.
- The tmux floor (3.0) comes from the tmux change log for pane options; only 3.6 was tested. The
  version in which `-f` filters appeared on `list-*` was not confirmed, so filtering is done in
  Rust rather than with `-f`.
- `ratatui-textarea` is young under its new name (0.9); keep the wrapper thin and the hand-rolled
  buffer as the fallback.

## Revisit when

- Users need accurate highlighting for languages `syntect` handles poorly (consider tree-sitter).
- Live mirroring of pane output or instant tmux state is required (add a control-mode client
  behind `TmuxClient`).
- The tmux module is needed by another crate (extract `craft-tmux`; PRD 07 §8.4 says not before).
