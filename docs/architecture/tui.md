# TUI architecture (`craft-tui`): the foundation

Status: **foundation** (PRD 07 Phase 2 on the structure of PRD 06). The
architecture, state model, client integration, registries and test harness are
in place. The presentation is deliberately plain. The visual design, the
richer interactive features and the tmux integration are later phases; the
section [What the next phases fill in](#what-the-next-phases-fill-in) lists
exactly what is missing and where it plugs in.

Sources: PRD 01 §17 and §27, PRD 06 (architecture), PRD 07 §5 to §12 and §15,
ADR 0001 (headless first), ADR 0005 (protocol), ADR 0007 (crate boundaries).

## Principle

The TUI is a **client of Craft, not the owner of Craft's application logic**.

* It depends on `craft-client` and `craft-protocol` and on no other craft
  crate. `tests/architecture.rs` fails the build otherwise.
* It contains no agent loop, no persistence and no permission evaluation.
  Local state is presentation state, or a *projection* of what the server
  said (snapshot plus events).
* Quitting or crashing the TUI never touches a session: on a clean exit it
  unsubscribes and says `client.bye`; it never cancels, interrupts, detaches
  or terminates anything on its own (asserted in `tests/flows.rs`).
* It never assumes a capability the server did not negotiate.

## The loop

```mermaid
flowchart LR
    subgraph sources["event sources (owned tasks)"]
        input["terminal input task"]
        runner["client runner tasks"]
        timer["timer"]
        signal["signals"]
    end
    sources -->|"TuiEvent (typed, 7 categories)"| loop["event loop<br/>app::App::run"]
    loop --> dispatch["dispatch::handle_event<br/>keys -> commands -> TuiAction<br/>one central router"]
    dispatch -->|"state transitions"| state["AppState<br/>application cache / client state / UI state"]
    dispatch -->|"Effect::Request {id, ClientRequest}"| runner
    runner -->|"craft-client (the only SDK user)"| server[("craft server")]
    state --> render["layouts::render(&AppState, &Registries, &mut Frame)<br/>pure, no I/O"]
```

1. Everything that happens is a `TuiEvent` (`events`): user input,
   application events, connection changes, background results, terminal
   events, timer ticks, extension events.
2. `dispatch::handle_event` reduces the event. Keys are resolved through the
   keybinding registry to a command and through the command registry to
   typed `TuiAction`s. Server data is reduced into the application and client
   state layers.
3. `dispatch::dispatch` routes every `TuiAction` by category to its handler.
   Handlers mutate state and return `Effect`s. They are synchronous and do no
   I/O, so input can never block event processing.
4. The loop hands `Effect::Request` to the client runner without waiting,
   drains whatever else is already queued (bounded, input first), and renders
   one frame.
5. The runner performs the protocol calls on owned tasks and answers with a
   background event carrying the same request id.

## Modules

| Module | Responsibility | May use |
|---|---|---|
| `events` | `TuiEvent`, `EventCategory`, typed failures (`TuiFailure`, `ErrorClass`) | protocol DTOs |
| `actions` | `TuiAction` (six categories), `Effect` | protocol DTOs |
| `dispatch` | the one dispatcher: events and actions to state and effects | state, registries |
| `state` | `AppState` and its three layers; `SessionView` projection; activity model | protocol DTOs |
| `client` | `ClientRequest`/`ClientResponse` vocabulary and the `ClientRunner` | **`craft-client`** |
| `navigation` | `NavigationRegistry`, `RouteDefinition`, guards, `NavigationState` | nothing UI |
| `commands` | `CommandRegistry` (keys and slash commands), `KeybindingRegistry` | state (read-only) |
| `screens` | the `Screen` contract, `ScreenRegistry`, plain built-in screens | state (read-only), components |
| `components` | reusable models and widgets (composer `Editor`, text, lists, panels) | themes |
| `layouts` | shell geometry and the single render entry point | screens, components |
| `themes` | `Theme` tokens, built-in themes, validated custom themes, `Glyphs` | - |
| `terminal` | `TerminalGuard`, `TerminalCapabilities`, input conversion, signals | crossterm, tokio |
| `extensions` | `TuiExtension`, scoped registrars, grants, isolation | registries |
| `app` | `App` (wiring), `TuiConfig`, `Registries`, the event loop | everything |
| `testing` | headless helpers (`render_to_string`, key builders) | - |

Mechanically enforced rules (`tests/architecture.rs`):

* only `client/` (and the wiring in `app/mod.rs`, `lib.rs`) names the SDK;
* `components`, `screens`, `layouts`, `themes` use no filesystem, network,
  process, clock or async API (rendering does no I/O);
* `state`, `dispatch`, `actions`, `events`, `navigation`, `commands` use no
  async runtime and no I/O (state transitions are pure);
* `components` do not depend on `screens`; `navigation` does not depend on
  widgets; `screens`/`layouts` never reach the runner or the dispatcher;
* `extensions` never see `AppState` or the client;
* nothing prints to stdout/stderr; there is no storage dependency; there is
  no `tmux` module yet.

## State: three layers

`state::AppState { app, client, ui, now, should_quit }`

| Layer | Type | Owner | Content |
|---|---|---|---|
| Application state | `ApplicationCache` | the server; the TUI projects it | session list, pending approvals, the open session's `SessionView` |
| Client state | `ClientState` | client integration | capabilities (`Caps`), connection, `SubscriptionState` (link, resync and reconnect counters, attachment), pending requests with correlation ids, last failure, counters |
| UI state | `UiState` | the TUI | `NavigationState`, `ConversationUi` (composer, input queue, scroll, drafts), `SessionBrowserUi`, list states, `OverlayState` (dialog), `NotificationState`, theme id, `TerminalUi`, `UiPrefs`, per-extension stores |

Only the dispatcher mutates `AppState`. Screens receive `&mut UiState` plus the
other two layers read-only; render code receives `&AppState`.

### The session projection

`SessionView` is built from a `SessionSnapshot` and advanced by
`apply_event`. It never invents state.

* **Idempotent**: an event at or below `last_sequence` is ignored, so
  at-least-once delivery is safe.
* **Convergent**: a property test (`state/tests.rs`) drives a small server
  model and checks that replaying every event, starting from a snapshot at an
  arbitrary point, receiving every event twice, and loading the final
  snapshot all give the same `Projection`.
* **Tolerant**: unknown event types and unknown item kinds are kept under
  their raw type name with the fallback text; undecodable payloads are
  counted, never fatal.
* **Streaming**: `item.delta` is applied through the protocol's
  `TextAccumulator` (the same accumulator the SDK's `ItemTextTracker` wraps;
  the view seeds it from snapshot text, which the tracker cannot do). A lost
  delta marks the activity `partial` until `item.completed` delivers the
  final text.

### Structured activity model

`SessionView::activities()` turns items into `Activity { kind, state, title,
body, streaming, partial }`:

* `ActivityKind`: user message, assistant text, reasoning, tool call, tool
  result, command, file read, file change, approval request/response,
  delegation, agent result, error, system, other(raw kind).
* `ActivityState`: pending, running, completed, failed, cancelled, awaiting
  approval (derived from the pending approvals, not from text).
* Any number of activities may be active at once; order is item sequence.

The renderer consumes activities; it never parses rendered text.

### Bounds

| What | Cap |
|---|---|
| items per session | 2 000 (`MAX_ITEMS`; older ones via `/history`) |
| older transcript entries | 2 000 |
| turns | 1 000 |
| event log entries (activity timeline) | 500 |
| output streams / lines per stream / chars per line | 32 / 2 000 / 4 096 |
| streamed text per item | 1 MiB |
| composer text / history | 256 KiB / 200 entries |
| queued inputs / drafts | 32 / 16 |
| toasts / notification log | 4 / 200 |
| sessions listed / approvals | 500 / 256 |
| pending requests | 64 |
| back stack / recent routes | 32 / 8 |
| event channel / input channel / events per frame | 1 024 / 256 / 512 |

## Actions and the dispatcher

`TuiAction` has six categories (`ActionCategory`):

| Category | Type | Examples |
|---|---|---|
| Navigation | `NavAction` | `To(NavTarget)`, `Back` |
| Presentation | `UiAction` | `Move`, `Page`, `Activate`, `Cancel`, `Input`, `Paste`, `Composer(..)`, `Confirm`, `ShowApproval`, `Notify`, `SetTheme` |
| Client request | `ClientAction` | `Refresh`, `OpenSession`, `ReloadSession`, `LoadHistory`, `CancelPending`, `RetryLast` |
| Application command | `AppCommand` | `SendMessage`, `Steer`, `Interrupt`, `CancelTurns`, `Archive`, `Fork`, `SetMode`, `Attach`, `Detach`, `CreateSession`, `Approve`, `Reject` |
| Extension | `ExtensionAction` | addressed to one extension's handler |
| System | `SystemAction` | `Quit`, `ForceQuit`, `Bell` |

The dispatcher validates UI-level preconditions only ("is a session open?",
"was the capability negotiated?"). Authorization and lifecycle rules stay on
the server; its refusal comes back as a typed failure.

Asynchronous requests:

* **Pending state**: every request is registered in `ClientState::pending`
  with a `RequestId`; the status line shows `loading <what>`.
* **Deduplication**: an identical read already in flight is not issued again.
* **Cancellation**: `ClientAction::CancelPending` (`/stop`) removes the entry
  and emits `Effect::Cancel`; the runner aborts the task and the SDK sends
  `$/cancelRequest`. A late answer finds no pending entry and is ignored.
* **Failure**: `TuiFailure { class, kind, message }`. Classes: recoverable,
  non-recoverable, connection, authorization, invalid input, application,
  extension. Every failure reaches the notification log; `unsupported`
  becomes "not available on this server".
* **Retry**: the last failed request is kept; `ClientAction::RetryLast`
  (`/retry`) issues it again. A rejected message is handed back to the
  composer instead.

After every event two invariants are re-established (`Cx::settle`): the
approval dialog follows the pending approvals of the open session, and the
local input queue drains when no turn is active.

## Client integration

`client::runner::ClientRunner` is the only code that calls `craft-client`.

* Each request runs on a task in the runner's `JoinSet` under one
  `CancellationToken`; results are sent into the bounded event channel with
  `send().await`.
* Opening a session is one task: attach (if negotiated), `event.snapshot`,
  answer the request, then `subscribe_session(after = snapshot sequence)` and
  forward the stream. The dispatcher therefore always sees "snapshot, then
  events after it".
* At most one subscription exists; opening another session replaces it.
* Backpressure: a slow UI slows the forwarder, which stops polling the
  subscription, which lets the SDK's slow-consumer policy apply. Nothing is
  dropped silently; the stream ending is reported (`StreamLink::Ended`).
* Reconnection and gap repair are the SDK's job. The TUI shows
  `Reconnecting`, counts `Reconnected`, and rebuilds the projection on
  `Resynced`; UI state (draft, scroll) survives.
* Shutdown (`App::shutdown(deadline)`): cancel, let the subscription close
  (final ack plus `session.unsubscribe`), join under the deadline, abort
  stragglers, `Client::close_within`. `ShutdownReport` exposes leftover
  tasks; tests assert zero.

Approvals use the durable path: `permission.requested` events and
`permission.approve`/`permission.reject` calls. The TUI installs no
`ServerRequestHandler` and does not declare `interactive_approval`, so an
approval is never tied to one client: any attached TUI can decide it and all
of them see the result.

## Navigation

A route (`RouteDefinition`) has an id, title, description, required context
(`RouteContext::Session`), guards, a breadcrumb parent, an optional default
shortcut and an optional owning extension. Routes live in the
`NavigationRegistry`, their screens in the `ScreenRegistry`.
`Registries::register_screen` adds both, creates a `nav.<route>` command and
binds the shortcut. **No central `match` lists screens**: the dispatcher and
the shell only look routes up.

`NavigationState` keeps the current route, a bounded back stack and recent
destinations. `AppState::navigation_snapshot()` returns the restorable
essence (route and session id); a host passes it back through
`TuiOptions::with_restore`.

Presentation is conversation-first: the conversation is the one
`Presentation::Primary` screen; every other route is a temporary overlay
panel. There is no sidebar.

| Route | Screen | Presentation |
|---|---|---|
| `conversation` | timeline, queued inputs, composer | primary |
| `sessions` | session browser with search | overlay |
| `approvals` | pending approvals of every session | overlay |
| `help` | keys and commands, generated from the registries | overlay |

Route ids reserved for later screens: `home`, `workspaces`, `new-session`,
`executions`, `agents`, `artifacts`, `settings` (`navigation::routes`).

### The screen contract

```rust
pub trait Screen: Send + Sync {
    fn route(&self) -> RouteDefinition;
    fn presentation(&self) -> Presentation;                       // default: Overlay
    fn key_scopes(&self, state: &AppState) -> Vec<KeyScope>;      // default: [Screen(id), Component("list")]
    fn on_enter(&self, state: &AppState) -> Vec<TuiAction>;       // default: none
    fn update(&self, ui: &mut UiState, ctx: &UpdateContext<'_>, action: &UiAction) -> Vec<TuiAction>;
    fn render(&self, ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect);
}
```

A screen is stateless; its state is a sub-state of `UiState`, so context
(selection, scroll, search text, composer draft) survives navigation. `update`
is deterministic and returns typed follow-up actions; a screen cannot reach
the client. `render` does no I/O and must not panic for any `Rect`.

### The component contract

Documented in `components/mod.rs`: a component is a model plus pure render
functions; inputs are passed in; local state is stored in `UiState` by the
user of the component; keys arrive through model methods and bindings live in
the central registry; effects are returned as actions; empty states are
explicit; status is text as well as colour; every glyph has an ASCII fallback.

Available now: `editor::Editor` (the composer model: multiline buffer, cursor
and word movement, word and line deletion, bounded history with draft stash,
paste normalisation), `text` (cell-width aware wrap, truncate, sanitize),
`widgets` (panel, selectable list, empty state, geometry helpers).

## Commands and keybindings

A command (`CommandDefinition`) has an id, title, description, category,
optional slash name and aliases, argument synopsis, completer, availability
condition and a handler `Fn(&CommandContext) -> Result<Vec<TuiAction>, String>`.
Keys and slash commands resolve through the same registry; the palette of the
interactive phase will use `CommandRegistry::search` (fuzzy, context-aware,
unavailable commands listed last with the reason).

### Slash commands

| Command | Effect |
|---|---|
| `/help` | help overlay |
| `/sessions` | session browser |
| `/resume [session id]`, `/open` | open a session (no argument: browser) |
| `/new [title]` | create a session and open it |
| `/interrupt` | interrupt the active turn |
| `/cancel` | cancel active and queued turns (confirmation) |
| `/steer <text>` | send guidance to the running turn |
| `/archive` | archive the session (confirmation) |
| `/fork [title]` | fork the session |
| `/mode <foreground\|background>` | change execution mode |
| `/attach`, `/detach` | attachment (detach also closes the session locally) |
| `/history` | load older history (`transcript.read`) |
| `/unqueue` | drop queued inputs |
| `/approvals` | pending approvals overlay |
| `/theme [id]` | switch theme (no argument: next) |
| `/status` | connection, session and pending work |
| `/refresh`, `/stop`, `/retry` | reload; cancel the pending request; retry the last failure |
| `/exit`, `/quit`, `/q` | leave the TUI |
| `/model`, `/permissions`, `/plan`, `/compact`, `/clear`, `/agents`, `/tasks`, `/config`, `/tmux` | **reserved**: registered so the names are taken; they answer "arrives with the interactive/tmux phase" |

Unknown commands suggest similar names. A single line starting with `/` and a
letter is a command and is executed by Enter; anything else is a message.

### Default keys

Scopes are resolved most specific first: `component:<name>` of the focused
component, `screen:<route>`, then `global`. The help overlay is generated
from the live registry and therefore always shows the bindings in effect,
including user overrides and recorded conflicts.

| Scope | Key | Command |
|---|---|---|
| global | Ctrl+Q | exit |
| global | F1 | help |
| global | Ctrl+O | session browser |
| global | Ctrl+A | pending approvals |
| global | Ctrl+L | refresh |
| composer | Enter | new line (executes a slash command line) |
| composer | Ctrl+Enter, Alt+Enter, Ctrl+S | submit |
| composer | Tab | complete slash command or argument |
| composer | Ctrl+P / Ctrl+N | history previous / next (also Up/Down at the first/last line) |
| composer | Alt+Up | move the newest queued input back into the composer |
| composer | Alt+S | send the text to the running turn (steer) |
| composer | Esc | clear the input, then return to the newest content |
| composer | Ctrl+C | interrupt the active turn (never quits) |
| composer | PageUp / PageDown, Ctrl+Home / Ctrl+End | scroll the timeline |
| composer (text) | arrows, Home/End, Ctrl+Left/Right, Alt+B/F, Backspace, Delete, Ctrl+W, Ctrl+K, Ctrl+U | editing (`Editor::handle_key`) |
| list | j/k, Up/Down, PageUp/PageDown, g/G, Home/End | move |
| list | Enter / Esc, q | activate / close |
| screen:sessions | `/`, n, x | search, new session, archive selected |
| search | Enter / Esc | keep filter / clear filter |
| dialog | y / n, Esc | confirm / cancel (Enter does nothing: the safe default is "no") |
| dialog (approval) | a / s / r / Esc | approve once / allow for session (only when offered) / reject / decide later |

Ctrl+Enter is indistinguishable from Enter on terminals without the kitty
keyboard protocol; Alt+Enter and Ctrl+S always work.

Conflict detection: registering a second command on the same `(scope, chord)`
is a `KeyConflict`. Defaults and extensions are refused; a user binding wins
and the override is recorded. `KeybindingRegistry::conflicts()` lists both.

### Input queue and steering

While a turn is active (or a submission is in flight), submitted text is
queued locally, shown above the composer and sent one at a time when the turn
ends. Alt+Up edits the newest queued input, `/unqueue` drops the queue. Each
input gets its own idempotency key (`<instance>-<n>`), sent as
`meta.idempotency_key` of `turn.start`. Steering is explicit (`/steer`,
Alt+S): nothing is silently redirected into a running turn. The queue is
presentation state: it is not shared between clients and is discarded (with
a confirmation on quit, a warning on session switch) if it was not sent.

## Themes and terminal capabilities

* `Theme` is a struct of semantic tokens (`base`, `dim`, `accent`, `ok`,
  `warn`, `error`, `selection`, `focus`, `border`, `user`, `assistant`,
  `tool`, `diff_add`, `diff_del`, `diff_hunk`). Render code uses tokens only.
* Built in: `dark` (default), `light`, `high-contrast`, `monochrome`.
* Custom themes are `ThemeSpec`s (`id`, `base`, `tokens`) validated by
  `Theme::from_spec`; an invalid spec is rejected with one issue per problem
  and nothing is applied.
* `Glyphs::UNICODE` / `Glyphs::ASCII` hold every symbol and the border set.
* `TerminalCapabilities` (unicode, color, true color, mouse, alternate
  screen, images, hyperlinks, clipboard, cursor positioning, resize) is
  detected from `TERM`, `COLORTERM`, `NO_COLOR`, locale variables and known
  terminal markers by a pure function. No colour selects the monochrome
  theme; no Unicode selects ASCII glyphs; configuration can force either.

## Extensions

```rust
pub trait TuiExtension: Send + Sync {
    fn id(&self) -> &str;
    fn register_commands(&self, registrar: &mut CommandRegistrar<'_>) {}
    fn register_keybindings(&self, registrar: &mut KeybindingRegistrar<'_>) {}
    fn register_screens(&self, registrar: &mut ScreenRegistrar<'_>) {}
    fn register_themes(&self, registrar: &mut ThemeRegistrar<'_>) {}
    fn handle_action(&self, store: &mut Value, action: &ExtensionAction, view: &ExtensionView) -> Vec<TuiAction> { .. }
    fn handle_event(&self, store: &mut Value, event: &ExtensionEvent, view: &ExtensionView) -> Vec<TuiAction> { .. }
}
```

Registered in process through `TuiOptions::with_extension(ext, grant)`. No
dynamic loading.

* Registrars stamp everything with the extension id and refuse to replace
  built-in commands, routes, bindings or themes.
* `ExtensionGrant` decides, per action category, what the extension's actions
  may do: navigation, presentation and its own actions always; application
  commands and client requests only when granted; system actions never.
* A handler sees its own JSON store and a small read-only `ExtensionView`.
* Every call into extension code goes through `extensions::isolate`: a panic
  disables the extension and raises an error notification; the TUI keeps
  running and the terminal panic hook does not fire for it.

## Configuration

`TuiConfig` is a plain struct passed through `TuiOptions::with_config`. The
TUI reads no files and does not depend on `craft-config`; the CLI maps its
configuration into it.

| Field | Meaning | Validation |
|---|---|---|
| `theme` | theme id | must be registered, else default |
| `custom_themes` | `ThemeSpec`s | each validated, invalid ones ignored |
| `keybindings` | `{scope, chord, command}`; `command: "none"` unbinds | scope, chord and command id checked |
| `default_screen` | start route when no session is opened | must exist and need no session |
| `ascii`, `color` | force glyph set / colour | - |
| `mouse`, `bell`, `reduced_motion` | terminal behaviour, notifications, animation | - |
| `toast_secs`, `refresh_secs` | 1..=60, 1..=3600 | out of range: default |
| `extensions` | initial store per extension id | unknown id reported |

Every problem is a `ConfigIssue { field, problem }` with an actionable
message; start-up never fails because of configuration, and the issues are
shown as notifications.

## Terminal safety

* `TerminalGuard<O: TerminalOps>` enters raw mode, the alternate screen and
  bracketed paste, and restores them on drop, exactly once. If entering fails
  half way, what was switched is restored.
* `install_panic_hook` restores the terminal before the panic message is
  printed (skipped for isolated extension panics).
* `shutdown_signal` resolves on SIGINT, SIGTERM and SIGHUP; the loop then
  quits through the normal path, so the guard restores the terminal.
* Resize events update `TerminalUi::size`; layout is recomputed every frame.
* Nothing writes to stdout or stderr while the UI is active (architecture
  test). Diagnostics go through `tracing` to wherever the host configured.
* Pasted and server-provided text is sanitized: control characters never
  reach the terminal and a paste never triggers a command.

## Responsive behaviour

`layouts::shell`, `overlay_area`, `dialog_area` and
`screens::conversation::regions` are pure and total. Tests render every
screen and dialog at 60x20, 80x24, 120x40 and 160x50 and assert: header on the
first row, status on the last, composer visible, approval decisions visible,
and no panic at tiny or degenerate sizes (1x1, 10x3, 300x2). The status line
drops nonessential parts from the end until it fits. A dialog shorter than
its content keeps its *end* (the decisions) visible.

## Multi-client behaviour

Two TUIs attached to one session converge because both hold the same
projection of the same ordered stream (`tests/flows.rs`,
`two_tuis_converge_and_share_approvals`): an approval decided in one closes
the dialog in the other. Execution state and attachment are shown as separate
facts (`running | background / attached`). Presence (`presence.notify`) is not
consumed yet: the `AppEvent::Presence` event exists so that the interactive
phase can feed it from `Client::presence()` without a new event category.

## Testing

| Kind | Where |
|---|---|
| dispatcher, every action and event category | `src/dispatch/tests.rs` (server-less `Harness`) |
| projection: bounds, idempotence, replay == snapshot + tail (model-based property) | `src/state/tests.rs` |
| composer, keybindings, commands, navigation, themes, text, terminal guard | unit tests next to each module |
| properties: arbitrary input never panics dispatcher or renderer, determinism, bounded collections | `src/dispatch/tests.rs` |
| rendering at the required sizes, tiny sizes, ASCII fallback | `src/dispatch/tests.rs` |
| event sequences against a fake server over `memory_pair()` | `tests/flows.rs`, `tests/support` |
| reconnect, resync, missing capabilities, failures, cancellation, event loop on `TestBackend`, shutdown deadline, no leaked tasks | `tests/flows.rs` |
| dependency and layering rules | `tests/architecture.rs` |

Assertions look for substrings in rendered text (`testing::render_to_string`)
instead of comparing whole screens, so restyling does not break behaviour
tests.

## What the next phases fill in

**Visual phase** (PRD 07 Phase 3; waits for `docs/tui/ux-research.md`):

* `screens::conversation::timeline_lines` is the single seam for message
  rendering: Markdown, syntax highlighting, tool activity presentation with
  expand/collapse, diff rendering (the model already carries diffs and
  `Caps::rich_diff`), streaming cursor, incremental/cached layout for long
  histories (today the timeline is rebuilt per frame).
* `layouts::render`: header content, status line content and configuration,
  toast and dialog styling, spinner (`Glyphs::spinner`, `UiPrefs::reduced_motion`).
* Themes: the token set is expected to grow; `Theme::TOKENS` and `ThemeSpec`
  extend without API change. True-colour palettes can key off
  `TerminalCapabilities::true_color`.
* Mouse: capability and mode switch exist; no mouse events are mapped.

**Interactive phase** (PRD 07 Phase 4):

* Command palette overlay on `CommandRegistry::search` (plus recents).
* Screens for the reserved routes: home, workspaces, new-session form,
  execution monitor (processes, logs, runtime), agent hierarchy
  (`session.tree`), artifacts and file changes, settings; debug views
  (timeline, provider and tool inspectors, traces, replay). Each needs
  `ClientRequest`/`ResponseData` variants, a runner arm, a sub-state and a
  `Screen`; none needs a dispatcher change.
* The reserved slash commands (`/model`, `/permissions`, `/plan`, `/compact`,
  `/clear`, `/agents`, `/tasks`, `/config`), file reference completion,
  presence display, session pinning.
* Plan mode needs application support first (see gaps).

**tmux phase** (PRD 07 Phase 5): everything; `/tmux` is only reserved.

**Quality**: benches for large conversation rendering and high-volume event
processing (PRD 06 §17), per-component docs, an extension authoring guide.

## Protocol and SDK gaps found

* No server-wide notification stream: the session list and approvals of other
  sessions are polled (`refresh_secs`).
* `ApprovalRequest` has no field for the scopes a server offers. The TUI
  shows "allow for session" only when `request_payload_summary.offered_scopes`
  contains `"session"`; a dedicated field would be better.
* The SDK exposes `connection_state()` but no way to await a change; the loop
  samples it on every tick.
* `ItemTextTracker` cannot be seeded with the text of a snapshot item, so the
  view uses the underlying `TextAccumulator` directly.
* How a client should answer `waiting_for_input` without an `input.request`
  handler is not specified; the TUI offers explicit steering only.
* There is no catalog of agent profiles, and no protocol notion of plan mode
  or permission mode yet (`/plan`, `/permissions` stay reserved).
