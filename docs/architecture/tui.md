# TUI architecture (`craft-tui`)

Status: the foundation (PRD 07 Phase 2 on the structure of PRD 06) plus the
visual interface and the interactive features (PRD 07 Phases 3 and 4). The
tmux integration (Phase 5) was descoped: there is no tmux module, command or
setting.

This document describes the structure: the loop, the state layers, the
contracts between modules and the rules that are enforced mechanically. What
the interface looks like and why is in [`docs/tui/design.md`](../tui/design.md);
keys are in [`docs/tui/keybindings.md`](../tui/keybindings.md), settings in
[`docs/tui/configuration.md`](../tui/configuration.md).

Sources: PRD 01 §17 and §27, PRD 06 (architecture), PRD 07 §5 to §15,
ADR 0001 (headless first), ADR 0005 (protocol), ADR 0007 (crate boundaries),
ADR 0013 (rendering dependencies).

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
    sources -->|"TuiEvent (typed, 7 categories)"| loop["event loop<br/>app::App::run<br/>paint cap, animation clock"]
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
   at most one frame per 33 ms, and only when something visible changed
   (`UiState::redraw`).
5. While `animation::demand` reports motion bound to real state the loop
   also schedules animation frames (`TuiEvent::Frame`); otherwise it arms no
   animation timer.
6. The runner performs the protocol calls on owned tasks and answers with a
   background event carrying the same request id.
7. Syntax highlighting queued by a render runs on a blocking worker owned by
   the app's task set; when it is done it asks for a redraw.

## Modules

| Module | Responsibility | May use |
|---|---|---|
| `events` | `TuiEvent`, `EventCategory`, typed failures (`TuiFailure`, `ErrorClass`) | protocol DTOs |
| `actions` | `TuiAction` (six categories), `Effect` | protocol DTOs |
| `dispatch` | the one dispatcher: events and actions to state and effects | state, registries |
| `state` | `AppState` and its three layers; `SessionView` projection; activity model | protocol DTOs |
| `client` | `ClientRequest`/`ClientResponse` vocabulary, the `ClientRunner`, the stream intake adapter (`client::intake`) | **`craft-client`** |
| `animation` | the animation clock, the spec table, pure primitives, `demand` | state (read-only) |
| `navigation` | `NavigationRegistry`, `RouteDefinition`, guards, `NavigationState` | nothing UI |
| `commands` | `CommandRegistry` (keys and slash commands), `KeybindingRegistry` | state (read-only) |
| `screens` | the `Screen` contract, `ScreenRegistry`, plain built-in screens | state (read-only), components |
| `components` | reusable models and renderers: composer `Editor`, styled text layout (`rich`), `markdown`, `highlight`, `diff`, `ansi`, the block cache (`transcript`), lists, panels | themes |
| `layouts` | shell geometry, header, notifications, status line (`layouts::status`), the single render entry point | screens, components |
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
* nothing prints to stdout/stderr; there is no storage dependency.

## State: three layers

`state::AppState { app, client, ui, now, should_quit }`

| Layer | Type | Owner | Content |
|---|---|---|---|
| Application state | `ApplicationCache` | the server; the TUI projects it | session list, pending approvals, the open session's `SessionView` |
| Client state | `ClientState` | client integration | capabilities (`Caps`), connection, `SubscriptionState` (link, resync and reconnect counters, attachment), pending requests with correlation ids, last failure, counters |
| UI state | `UiState` | the TUI | `NavigationState`, `ConversationUi` (composer, input queue, scroll, drafts), `SessionBrowserUi`, list states, `OverlayState` (dialog), `NotificationState`, theme id, `TerminalUi`, `UiPrefs`, per-extension stores |

Only the dispatcher mutates `AppState`. Screens receive `&mut UiState` plus the
other two layers read-only; render code receives `&AppState`.

Two things in the UI state are not state in the strict sense and are
documented as such:

* `UiState::render` is a **memo** (`components::transcript::RenderCache`):
  the wrapped lines of the transcript and the highlighting results. It
  compares equal to any other cache, a clone shares it, and losing it costs
  a re-render. It is the only thing a render writes.
* `UiState::animation` is the **animation clock**: it advances only through
  `TuiEvent::Frame`, so rendering stays a pure function of the state.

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
| output looked at per item / lines of an expanded item | 256 KiB / 400 |
| highlighted block / queue / cache | 64 KiB, 3 000 lines / 64 jobs / 256 results, 4 MiB |
| expansion toggles / collapsed pastes / session back stack | 256 / 16 / 16 |
| sessions listed / approvals | 500 / 256 |
| pending requests | 64 |
| back stack / recent routes | 32 / 8 |
| event channel / input channel / events per frame | 1 024 / 256 / 512 |

## Actions and the dispatcher

`TuiAction` has six categories (`ActionCategory`):

| Category | Type | Examples |
|---|---|---|
| Navigation | `NavAction` | `To(NavTarget)`, `Back` |
| Presentation | `UiAction` | `Move`, `Page`, `Activate`, `Cancel`, `Input`, `Paste`, `Composer(..)`, `Prompt(..)`, `RunCommand`, `ClearOrQuit`, `Confirm`, `ShowApproval`, `Notify`, `SetTheme` |
| Client request | `ClientAction` | `Refresh`, `OpenSession`, `OpenChild`, `Back`, `LoadTasks`, `LoadWorkspaces`, `ReloadSession`, `LoadHistory`, `CancelPending`, `RetryLast` |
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

After every event the invariants are re-established (`Cx::settle`): the
approval prompt follows the pending approvals of the open session, its
selection belongs to the approval it shows (the focus starts on the safe
default for the request's risk), and the local input queue drains when no
turn is active.

## Client integration

`client::runner::ClientRunner` is the only code that calls `craft-client`.

* Each request runs on a task in the runner's `JoinSet` under one
  `CancellationToken`; results are sent into the bounded event channel with
  `send().await`.
* Every item of the session stream passes through one function,
  `client::intake::stream_event`. Text deltas arrive today as durable
  `item.delta` events; the unsequenced live channel the SDK is gaining maps
  to `StreamEvent::Delta` there, which `SessionView::apply_live_delta`
  already reduces.
* Opening a session is one task: attach (if negotiated), `event.snapshot`,
  answer the request, then `subscribe_session(after = snapshot sequence)` and
  forward the stream. The dispatcher therefore always sees "snapshot, then
  events after it".
* At most one subscription exists; opening another session replaces it.
* Backpressure: a slow UI slows the forwarder, which stops polling the
  subscription, which lets the SDK's slow-consumer policy apply. Nothing is
  dropped silently; the stream ending is reported (`StreamLink::Ended`).
* A durable event of a known type whose payload this version cannot decode
  (`SessionView::undecodable_events` grows) means the projection fell
  behind the server. The dispatcher then asks for `event.snapshot`
  (`ClientRequest::RefreshSnapshot`, at most one in flight, one more queued)
  and `SessionView::refresh` reloads the durable state while keeping text
  streamed live, so `stream.notify` deltas continue. A snapshot older than
  the stream is not applied; a newer one is asked for. The daemon maps every
  durable event to the payload type `docs/api/events.md` documents
  (`crates/craft-server/tests/event_conformance.rs`), so this is a safety
  net for a server newer than the TUI (a payload shape this version does not
  know), not the normal path.
* Live text may arrive before the durable `item.created` of its item (the
  daemon records an assistant message when the model's reply is complete).
  `SessionView::apply_live_delta` then shows it in a provisional in-progress
  assistant item, which a refresh keeps and the recorded item replaces.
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

Presentation is conversation-first: the conversation and the agent hub are
the two `Presentation::Primary` screens; every other route is a temporary
overlay panel, drawn over the primary screen it was opened from
(`layouts::base_route`: the current route when it is primary, else the most
recent primary route on the back stack). There is no sidebar.

| Route | Screen | Presentation |
|---|---|---|
| `conversation` | transcript, queued inputs, composer or approval prompt | primary |
| `agents` | the agent hub: every session grouped by what it needs, peek, dispatch input (`docs/tui/design.md` §15) | primary |
| `sessions` | session browser: filters, search, archive | overlay |
| `new-session` | form: title, workspace, project, mode, first message | overlay |
| `executions` | tasks: processes and child agents of the open session | overlay |
| `approvals` | pending approvals of every session | overlay |
| `palette` | command palette | overlay |
| `settings` | status and the configuration in effect | overlay |
| `help` | keys and commands, generated from the registries | overlay |

Route ids still reserved: `home`, `workspaces`, `artifacts`
(`navigation::routes`).

`Left` twice on an empty composer (`ClientAction::LeaveToHub`) detaches from
the open session (`session.detach`, the subscription closes with its final
acknowledgement), parks its presentation state and shows the hub; opening a
row from the hub is the ordinary open path, so the parked state comes back.
The hub polls (`session.list`, then `permission.list` per waiting session,
then the peeked transcript) only while it is visible (`dispatch::hub`); its
rows are a pure function of the cache and the hub's UI state
(`state::hub::rows`). `TuiOptions::with_entry(Entry::Agents)` starts on the
hub (`craft agents`).

A child session opened from a delegation or from the tasks overlay pushes
its parent on `ConversationUi::session_stack`; `/back` returns. A child
viewed from the agent panel (`SubagentCommand::View`) is also remembered in
`SubagentsUi::viewing`: the panel keeps listing the parent's children
(`SubagentsCache` stays on the parent) and the composer's text goes to the
child through `SubagentCommand::Message` (`turn.steer`, `turn.start` or
`agent.delegate` by the child's state) instead of a plain turn. The child
surfaces are `state::subagents`, `dispatch::subagents`, `client::subagents`
and `screens::subagents` (design §16). The parked
state of a session that is not open (draft, cursor, scroll, expansions,
collapsed pastes) is restored when it is opened again.

### The screen contract

```rust
pub trait Screen: Send + Sync {
    fn route(&self) -> RouteDefinition;
    fn presentation(&self) -> Presentation;                       // default: Overlay
    fn key_scopes(&self, state: &AppState) -> Vec<KeyScope>;      // default: [Screen(id), Component("list")]
    fn on_enter(&self, state: &AppState) -> Vec<TuiAction>;       // default: none
    fn update(&self, ui: &mut UiState, ctx: &UpdateContext<'_>, action: &UiAction) -> Vec<TuiAction>;   // ctx carries the theme and glyphs so that layout shares the render cache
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

Available: `editor::Editor` (the composer model: multiline buffer, readline
keys, kill and yank, undo, bounded history, paste normalisation), `rich`
(wrapping, truncating and padding styled spans by cell width and grapheme),
`markdown` (CommonMark plus tables to lines, with an incremental mode for
streaming text), `highlight` (bounded, off the render path), `diff`
(numbered unified diffs), `ansi` (tool output to styled lines, sanitised),
`transcript` (the block cache), `text` and `widgets` (plain text helpers,
panel, list, empty state).

## Commands and keybindings

A command (`CommandDefinition`) has an id, title, description, category,
optional slash name and aliases, argument synopsis, completer, availability
condition and a handler `Fn(&CommandContext) -> Result<Vec<TuiAction>, String>`.
Keys and slash commands resolve through the same registry; the palette of the
interactive phase will use `CommandRegistry::search` (fuzzy, context-aware,
unavailable commands listed last with the reason).

The command table (with what is available and what waits for a Craft
capability) is generated into
[`docs/tui/design.md`](../tui/design.md#7-commands); the key table into
[`docs/tui/keybindings.md`](../tui/keybindings.md). Both are produced from
`Registries::builtin()` by `tests/docs.rs`, which fails when they drift.

A command that needs a capability Craft does not have is registered with
`CommandDefinition::unavailable(slash, title, description, missing)`: it is
listed everywhere, dimmed, and names the missing capability; it has no
behaviour to fake.

Scopes are resolved most specific first: `component:<name>` of the focused
component, `screen:<route>`, then `global`. Conflict detection: registering a
second command on the same `(scope, chord)` is a `KeyConflict`. Defaults and
extensions are refused; a user binding wins and the override is recorded.

The text-editing keys of the composer (`Editor::handle_key`,
`EDITING_KEYS`) are the editor's contract, not commands; the help overlay
lists them next to the registry's bindings.

### Input queue and steering

While a turn is active (or a submission is in flight), submitted text is
queued locally, shown above the composer and sent one at a time when the turn
ends. Alt+Up edits the newest queued input, `/unqueue` drops the queue. Each
input gets its own idempotency key (`<instance>-<n>`), sent as
`meta.idempotency_key` of `turn.start`. Steering is explicit (`/steer`,
Alt+S, Ctrl+Enter): nothing is silently redirected into a running turn. The
queue is presentation state: it is not shared between clients and is
discarded (with a confirmation on quit, a warning on session switch) if it
was not sent.

## Themes and terminal capabilities

* `Theme` is a struct of semantic tokens (text, status, messages, diff,
  Markdown, syntax classes, header, status line, focus). Render code uses
  tokens only; the token list is in `docs/tui/configuration.md`.
* Built in: `dark` (default), `light`, `high-contrast`, `monochrome`.
* Custom themes are `ThemeSpec`s (`id`, `base`, `tokens`) validated by
  `Theme::from_spec`; an invalid spec is rejected with one issue per problem
  and nothing is applied.
* `Theme::adapted(ColorDepth)` degrades a theme: 24-bit to 256 colours, to
  16 colours (subtle backgrounds dropped), to none (monochrome).
* `Glyphs::UNICODE` / `Glyphs::ASCII` hold every symbol and the border set.
* `TerminalCapabilities` (unicode, colour, 24-bit and 256 colours, mouse,
  alternate screen, synchronized output, keyboard enhancement, ...) is
  detected from `TERM`, `COLORTERM`, `NO_COLOR`, locale variables and known
  terminal markers by a pure function; the keyboard protocol is asked from
  the terminal at start-up. Configuration can force glyphs and colour.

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

The fields, their defaults and their validation are listed in
[`docs/tui/configuration.md`](../tui/configuration.md).

Every problem is a `ConfigIssue { field, problem }` with an actionable
message; start-up never fails because of configuration, and the issues are
shown as notifications.

## Terminal safety

* `TerminalGuard<O: TerminalOps>` enters raw mode, the alternate screen,
  bracketed paste and focus reporting (plus the keyboard protocol and mouse
  reporting when enabled), and restores them on drop, exactly once. If
  entering fails half way, what was switched is restored.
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
screen and the approval prompt at 60x20, 80x24, 120x40 and 160x50 and assert:
header on the first row, status on the last, composer visible, approval
options visible, and no panic at tiny or degenerate sizes. Below 40x10 a
notice replaces the interface (keys keep working). The status line drops
segments from the right until it fits. The approval prompt keeps its title,
options and key hints and cuts its subject.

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
| Markdown (every element, partial input, streaming equals full render, never panics, never wider than the viewport), highlighter bounds, diff, ANSI, styled wrapping | unit and property tests next to each component |
| animation primitives at exact instants, demand bound to state, "no animation, no tick" property | `src/animation/tests.rs` |
| snapshots (`insta`, plain text, fixed clocks) of every screen at two or more sizes, animation frames, reduced motion, the per-frame budget | `src/testing/snapshot_tests.rs` |
| composer, keybindings, commands, navigation, themes, terminal guard | unit tests next to each module |
| properties: arbitrary input never panics dispatcher or renderer, determinism, bounded collections | `src/dispatch/tests.rs` |
| event sequences against a fake server over `memory_pair()`: conversation, reconnect, resync, capabilities, failures, shutdown | `tests/flows.rs`, `tests/support` |
| streaming with partial Markdown, queue and steering, interrupt, approvals decided elsewhere, tasks and child sessions, unavailable commands, the form, frame scheduling with a paused clock | `tests/interactive.rs` |
| documentation tables generated from the registries | `tests/docs.rs` |
| dependency and layering rules | `tests/architecture.rs` |
| benchmarks: 5 000-item conversation, 10 000-event intake | `benches/render.rs` |

Behaviour tests look for substrings in rendered text
(`testing::render_to_string`); only the snapshot tests compare whole screens.

## What is not done

* Screens for `home`, `workspaces`, `artifacts`; debug views (timeline,
  provider and tool inspectors, traces, replay).
* Fetching the complete output of a truncated tool result, presence display,
  session pinning.
* The capabilities listed in `docs/tui/design.md` §14 (`/model`,
  `/permissions`, `/plan`, `/compact`).

## Protocol and SDK gaps found

* Resolved: event payloads. The e2e work found the server passing domain
  payloads through; the server now maps every durable event to its
  documented wire payload on every delivery path (`docs/api/events.md`,
  appendix; `crates/craft-server/tests/event_conformance.rs`). The
  snapshot-refresh fallback above stays as a safety net.
* Resolved: `permission.requested` is delivered to every subscriber
  (durable events are session history), also to clients that do not declare
  `interactive_approval`.

* No server-wide notification stream: the session list and approvals of other
  sessions are polled (`refresh_secs`).
* `ApprovalRequest.offered_scopes` now lists the grant scopes a server
  offers; the TUI still reads the deprecated
  `request_payload_summary.offered_scopes` convention (which the server keeps
  sending for one release) and should move to the field.
* The SDK exposes `connection_state()` but no way to await a change; the loop
  samples it on every tick.
* `ItemTextTracker` cannot be seeded with the text of a snapshot item, so the
  view uses the underlying `TextAccumulator` directly.
* How a client should answer `waiting_for_input` without an `input.request`
  handler is not specified; the TUI offers explicit steering only.
* There is no catalog of agent profiles, and no protocol notion of plan mode
  or permission mode yet (`/plan`, `/permissions` are listed as unavailable).
* A tool result item carries a `ToolExecutionId`, `tool_invocation.get` takes
  a `ToolInvocationId`: there is no direct way to fetch the full output of a
  truncated result.
* `PermissionDecisionResult` does not say whether a wider grant was created.
* No method lists the files of a workspace (`@` completion uses paths seen in
  the session).
* crossterm cannot query synchronized-output support; it is inferred from the
  terminal's identity.
