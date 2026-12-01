# Craft TUI Architecture and Enhancement PRD

**Status:** Proposed
**Project:** Craft
**Target:** `craft-tui`
**Scope:** Architectural refactoring and functional enhancement
**Language:** Rust
**Edition:** Rust 2024
**License:** MIT OR Apache-2.0

---

# 1. Overview

## 1.1 Objective

Transform Craft's existing TUI into a modular, extensible, event-driven terminal interface that provides a first-class experience for interacting with Craft's agent execution platform.

The TUI must be architecturally independent of domain implementation details and must interact with Craft through explicitly defined client-facing interfaces.

The implementation must support:

- Multiple workspaces and sessions.
- Interactive agent conversations.
- Incremental streaming responses.
- Tool execution visibility.
- Agent delegation and monitoring.
- Approval workflows.
- Execution management.
- Artifact and file inspection.
- Extensible navigation and commands.
- Reusable terminal components.
- Multiple terminal capabilities.
- Deterministic testing without requiring an actual terminal.

## 1.2 Architectural Principle

**The TUI is a client of Craft, not the owner of Craft's application logic.**

It must not directly manipulate domain entities, access persistence implementations, invoke provider SDKs or bypass application authorization.

The TUI owns presentation and interaction concerns. Craft's application and domain layers own business behavior.

## 1.3 Goals

1. Establish strict architectural boundaries.
2. Introduce predictable state management.
3. Implement an action-driven interaction model.
4. Provide non-blocking event-driven rendering.
5. Support real-time streaming and execution updates.
6. Build reusable UI components.
7. Make navigation and commands extensible.
8. Support plugin-based UI extensions.
9. Establish comprehensive testing infrastructure.
10. Preserve compatibility with existing Craft functionality.

## 1.4 Non-goals

This PRD does not require:

- Rewriting Craft's domain architecture.
- Reimplementing application services inside the TUI.
- Introducing a separate backend exclusively for the TUI.
- Replacing Craft's existing protocol.
- Immediately splitting every TUI module into a separate Cargo crate.
- Implementing a graphical desktop interface.
- Introducing arbitrary third-party native code execution through plugins.

---

# 2. Architectural Boundaries

## 2.1 Target Architecture

```text
                    User
                     |
                     v
              Terminal Interface
                     |
                     v
                craft-tui
                     |
          +----------+----------+
          |                     |
          v                     v
     TUI Core              UI Components
          |                     |
          +----------+----------+
                     |
                     v
                craft-client
                     |
                     v
              craft-protocol
                     |
                     v
             Craft Application
                     |
          +----------+----------+
          |                     |
          v                     v
       Domains             Infrastructure
```

The TUI must communicate with Craft through `craft-client` or explicitly defined client-facing contracts.

It must not directly depend on:

- Domain implementation crates.
- Storage implementations.
- Database models.
- Provider SDKs.
- Execution backend implementations.
- Runtime internals.

## 2.2 Crate Organization

The initial implementation should retain `craft-tui` as the primary crate.

Organize functionality into well-defined modules:

```text
craft-tui/
├── src/
│   ├── app/
│   ├── state/
│   ├── actions/
│   ├── events/
│   ├── dispatch/
│   ├── navigation/
│   ├── commands/
│   ├── components/
│   ├── screens/
│   ├── layouts/
│   ├── themes/
│   ├── terminal/
│   ├── client/
│   ├── extensions/
│   ├── testing/
│   └── main.rs
├── tests/
├── benches/
├── examples/
├── Cargo.toml
└── README.md
```

Extract independent crates only when there is a demonstrated need for reuse, dependency isolation or independent testing.

Potential future crates:

- `craft-tui-core`
- `craft-tui-components`
- `craft-tui-theme`
- `craft-tui-testing`
- `craft-tui-extensions`

## 2.3 Dependency Rules

The following rules are mandatory:

1. TUI components must not invoke domain operations directly.
2. UI state must not become a substitute for domain state.
3. Rendering must not perform I/O.
4. Event handlers must not block the rendering loop.
5. Client communication must go through defined interfaces.
6. Infrastructure implementations must remain outside the TUI.
7. Application authorization must not be bypassed by UI actions.
8. UI components must not depend on specific screens.
9. Navigation must not depend on internal widget implementation.
10. Extensions must not receive unrestricted application access.

Architecture tests must enforce these restrictions.

---

# 3. State Management

## 3.1 State Separation

Implement three distinct state layers.

### Application State

Represents authoritative business information obtained from Craft.

Examples:

- Sessions.
- Conversations.
- Executions.
- Agents.
- Approvals.
- Artifacts.
- Workers.
- Runtime status.

The TUI must not own or independently mutate this information.

### Client State

Represents information maintained by the client integration layer.

Examples:

- Cached application data.
- Active subscriptions.
- Pending requests.
- Connection status.
- Reconnection state.
- Request correlation identifiers.
- Unacknowledged messages.

### UI State

Represents transient presentation and interaction information.

Examples:

- Selected workspace.
- Selected session.
- Active screen.
- Focused component.
- Scroll positions.
- Modal visibility.
- Input buffers.
- Search queries.
- Expanded tree nodes.
- Selected list items.
- Command palette state.

## 3.2 AppState

Introduce a central `AppState` that coordinates presentation state.

Illustrative structure:

```rust
pub struct AppState {
    pub navigation: NavigationState,
    pub workspace: WorkspaceUiState,
    pub session: SessionUiState,
    pub conversation: ConversationUiState,
    pub overlays: OverlayState,
    pub notifications: NotificationState,
    pub connection: ConnectionState,
}
```

The structure should be divided into focused sub-states rather than becoming an enormous structure containing every screen's internal state.

## 3.3 State Ownership

Every state field must have an explicit owner.

Components may own local transient state, but shared application presentation state must be managed through the central state architecture.

Avoid global mutable state and unrestricted access to `AppState`.

## 3.4 State Transitions

All significant UI state changes must happen through explicit actions and deterministic state transitions.

The same action applied to the same state should produce the same resulting state unless an explicitly documented external effect is involved.

---

# 4. Action-Driven Architecture

## 4.1 TuiAction

Introduce a typed action system.

Illustrative actions:

```rust
pub enum TuiAction {
    Navigate(NavigationTarget),
    GoBack,

    SelectWorkspace(WorkspaceId),
    SelectSession(SessionId),

    SendMessage(String),
    CancelExecution(ExecutionId),

    ApproveRequest(ApprovalId),
    RejectRequest(ApprovalId),

    OpenArtifact(ArtifactId),
    Search(String),

    OpenCommandPalette,
    CloseOverlay,

    ChangeTheme(ThemeId),
}
```

The actual implementation should use the existing Craft identifiers and protocol contracts.

## 4.2 Action Dispatcher

Introduce a central dispatcher responsible for routing actions.

Responsibilities:

- Validate UI-level preconditions.
- Resolve action handlers.
- Invoke client operations.
- Update pending-operation state.
- Handle failures.
- Produce notifications.
- Trigger appropriate UI transitions.

The dispatcher must not reimplement domain business rules.

## 4.3 Action Categories

Distinguish between:

- Navigation actions.
- Presentation actions.
- Client request actions.
- Application command actions.
- Extension actions.
- System actions.

This classification must support independent testing and authorization handling.

## 4.4 Asynchronous Actions

Long-running operations must be executed asynchronously.

The UI must remain responsive while operations are pending.

Actions must support:

- Loading indicators.
- Cancellation where supported.
- Failure handling.
- Retry where appropriate.
- Completion notifications.
- Request correlation.

---

# 5. Event-Driven Architecture

## 5.1 Event Categories

The TUI must handle:

1. User input events.
2. Application events.
3. Client connection events.
4. Background task events.
5. Terminal events.
6. Timer events.
7. Extension events.

## 5.2 Central Event Loop

Implement a central event loop that coordinates:

- Terminal input.
- Application event subscriptions.
- Asynchronous client responses.
- Background operations.
- Rendering.
- Terminal resize events.

The event loop must not perform blocking network or filesystem operations.

## 5.3 Background Workers

Long-running operations must run independently of rendering.

Examples:

- Provider streaming.
- Tool execution monitoring.
- Git operations.
- Artifact loading.
- Filesystem operations.
- Session synchronization.
- Search operations.

Workers must communicate results through typed events or messages.

## 5.4 Error Handling

Errors must be represented as typed events or results.

The TUI must distinguish:

- Recoverable errors.
- Non-recoverable errors.
- Connection failures.
- Authorization failures.
- Invalid user input.
- Application errors.
- Extension errors.

Unexpected errors must not silently disappear.

---

# 6. Streaming and Agent Activity Presentation

## 6.1 Structured Activity Model

Do not represent all agent activity as plain text.

Introduce a structured presentation model capable of representing:

- Assistant text.
- User messages.
- Tool invocations.
- Tool execution status.
- Tool results.
- Agent delegation.
- Agent responses.
- Approval requests.
- Execution errors.
- Execution completion.
- System notifications.

## 6.2 Streaming Requirements

The TUI must support:

- Incremental assistant text rendering.
- Streaming tool output where supported.
- Tool status updates.
- Agent delegation updates.
- Multiple concurrent activities.
- Cancellation.
- Reconnection.
- Recovery of partially streamed responses.
- Final response rendering.

The implementation must preserve event ordering and use protocol-provided identifiers and sequence information where available.

## 6.3 Activity Timeline

Each activity should support appropriate visual states:

- Pending.
- Running.
- Completed.
- Failed.
- Cancelled.
- Awaiting approval.

## 6.4 Concurrent Activities

The TUI must not assume that only one agent or tool operation is active.

Support multiple concurrent activities while retaining readable chronological ordering.

Users must be able to inspect individual activity details without losing the conversation context.

---

# 7. Navigation Architecture

## 7.1 Navigation Registry

Introduce an extensible navigation registry.

Each route should define:

- Unique route identifier.
- Display name.
- Description.
- Required context.
- Navigation guards.
- Breadcrumb metadata.
- Keyboard shortcuts.
- Associated screen.
- Optional extension ownership.

## 7.2 Navigation Features

Support:

- Forward navigation.
- Back navigation.
- Nested navigation.
- Context-aware navigation.
- Breadcrumbs.
- Direct route activation.
- Recent destinations.
- Route restoration.

Avoid a monolithic navigation implementation that requires editing a large central match statement whenever a new screen is introduced.

## 7.3 Initial Screens

The following screens should be supported:

1. Home.
2. Workspace selector.
3. Session browser.
4. Conversation.
5. Execution monitor.
6. Agent hierarchy.
7. Pending approvals.
8. Artifact browser.
9. Settings.
10. Help and keyboard shortcuts.

Additional screens should be registerable through the extension system.

---

# 8. Command Palette

## 8.1 Requirements

Implement a command palette supporting:

- Fuzzy search.
- Keyboard navigation.
- Command descriptions.
- Keyboard shortcut display.
- Context-aware availability.
- Recent commands.
- Command registration.
- Permission-aware visibility.
- Extension-provided commands.

## 8.2 Command Definition

Illustrative interface:

```rust
pub struct CommandDefinition {
    pub id: CommandId,
    pub title: String,
    pub description: Option<String>,
    pub shortcut: Option<KeyBinding>,
    pub category: CommandCategory,
}
```

Command execution must produce typed actions rather than directly manipulating screens.

## 8.3 Initial Commands

Include commands for:

- Creating a session.
- Switching sessions.
- Searching conversations.
- Viewing executions.
- Opening agent hierarchy.
- Viewing pending approvals.
- Opening artifacts.
- Changing themes.
- Opening settings.
- Displaying keyboard shortcuts.

---

# 9. Reusable Component System

## 9.1 Component Categories

Implement reusable components across the following categories.

### Layout

- Split panes.
- Panels.
- Tabs.
- Containers.
- Resizable regions.

### Navigation

- Sidebar.
- Breadcrumbs.
- Navigation lists.
- Command palette.

### Input

- Single-line input.
- Multiline editor.
- Search input.
- Selectors.
- Form controls.

### Feedback

- Toasts.
- Notifications.
- Progress indicators.
- Loading indicators.
- Error banners.

### Dialogs

- Confirmation dialogs.
- Selection dialogs.
- Approval dialogs.
- Information dialogs.

### Data Presentation

- Tables.
- Lists.
- Trees.
- Timelines.
- Status indicators.

### Agent Interfaces

- Conversation view.
- Message composer.
- Tool activity.
- Agent hierarchy.
- Execution output.

### Developer Interfaces

- File browser.
- Diff viewer.
- Code viewer.
- Terminal output.
- Logs viewer.

## 9.2 Component Contracts

Every reusable component must define:

- Inputs and configuration.
- Local state ownership.
- Supported actions.
- Focus behavior.
- Keyboard behavior.
- Rendering behavior.
- Empty states.
- Error states.
- Accessibility considerations.

Components must not directly invoke application operations.

---

# 10. Workspace and Session Management

## 10.1 Workspace Management

Support multiple workspaces.

Users must be able to:

- View available workspaces.
- Select a workspace.
- Switch workspaces.
- Inspect workspace metadata.
- Configure workspace-specific settings.

## 10.2 Session Management

Support:

- Session creation.
- Session switching.
- Session search.
- Session history.
- Session pinning.
- Session archiving.
- Session restoration.
- Session metadata inspection.

Session lifecycle operations must be delegated to Craft's application interfaces.

## 10.3 Context Preservation

When navigating between screens, preserve relevant presentation context.

Examples:

- Conversation scroll position.
- Selected execution.
- Expanded agent hierarchy.
- Search query.
- Selected workspace.
- Input buffer where appropriate.

---

# 11. Terminal Capability Abstraction

## 11.1 Capability Detection

Introduce a terminal capability abstraction.

Detect and expose support for:

- Unicode.
- True color.
- Mouse input.
- Alternate screen.
- Image protocols.
- Hyperlinks.
- Clipboard access.
- Cursor positioning.
- Terminal resizing.

## 11.2 Graceful Degradation

The TUI must remain usable when advanced terminal features are unavailable.

Examples:

- Fall back to basic colors.
- Avoid unsupported image protocols.
- Provide keyboard alternatives to mouse interactions.
- Render accessible textual indicators.
- Avoid requiring Unicode box-drawing characters.

## 11.3 Terminal Lifecycle

Terminal initialization and cleanup must be reliable.

The application must restore terminal state after:

- Normal shutdown.
- Runtime errors.
- User cancellation.
- Panic handling where feasible.

---

# 12. Themes and Visual System

## 12.1 Theme Architecture

Introduce a centralized theme system.

Themes should define:

- Foreground and background colors.
- Semantic status colors.
- Border styles.
- Text emphasis.
- Selection styles.
- Focus styles.
- Component-specific tokens.

## 12.2 Built-in Themes

Provide:

- Default dark theme.
- Light theme.
- High-contrast theme.
- Minimal monochrome theme.

## 12.3 Custom Themes

Support user-defined themes through configuration.

Theme definitions must be validated and invalid themes must fall back safely.

---

# 13. Extension Architecture

## 13.1 Extension Points

Provide controlled extension points for:

- Commands.
- Screens.
- Widgets.
- Keybindings.
- Themes.
- Event handlers.
- Status indicators.
- Navigation entries.

## 13.2 Extension Interface

Illustrative interface:

```rust
pub trait TuiExtension {
    fn id(&self) -> &str;

    fn register_commands(
        &self,
        registry: &mut CommandRegistry,
    );

    fn register_keybindings(
        &self,
        registry: &mut KeybindingRegistry,
    );

    fn register_screens(
        &self,
        registry: &mut ScreenRegistry,
    );
}
```

The actual interface must accommodate the chosen Rust ownership and lifecycle model.

## 13.3 Extension Isolation

Extensions must receive explicitly scoped capabilities.

They must not automatically receive:

- Unrestricted filesystem access.
- Arbitrary shell execution.
- Provider credentials.
- Direct database access.
- Internal application state.
- Unrestricted network access.

Extension failures must not crash the entire TUI where isolation is practical.

## 13.4 Extension Discovery

Support a documented extension registration mechanism.

Dynamic loading, external processes and third-party distribution are not required in the initial milestone.

---

# 14. Keyboard and Interaction Model

## 14.1 Keybinding Registry

Introduce a centralized keybinding registry.

Support:

- Global shortcuts.
- Screen-specific shortcuts.
- Component-specific shortcuts.
- Context-aware shortcuts.
- User customization.
- Conflict detection.

## 14.2 Interaction Consistency

All components must follow consistent conventions for:

- Focus.
- Selection.
- Confirmation.
- Cancellation.
- Navigation.
- Scrolling.
- Search.
- Editing.

## 14.3 Help Interface

Provide a discoverable keyboard shortcut reference.

The help interface must reflect the actual active keybindings rather than maintaining a separate hardcoded list.

---

# 15. Accessibility and Usability

Implement:

- Configurable keybindings.
- Clear focus indicators.
- Textual alternatives to color-only status indicators.
- High-contrast themes.
- Configurable text density.
- Reduced animation mode.
- Clear error messages.
- Screen-reader-friendly output where supported.
- Non-interactive output mode.

The TUI must remain functional without mouse support.

---

# 16. Testing Architecture

## 16.1 Headless Core Testing

The TUI core must be testable without initializing a terminal.

Test:

- State transitions.
- Action dispatch.
- Navigation.
- Focus management.
- Keyboard shortcuts.
- Modal interactions.
- Error handling.
- Extension registration.

## 16.2 Component Testing

Test components independently.

Include:

- Empty states.
- Populated states.
- Long content.
- Unicode content.
- Narrow terminal dimensions.
- Large terminal dimensions.
- Focus transitions.
- Error states.

## 16.3 Snapshot Testing

Introduce snapshot testing for rendered output.

Snapshots must cover:

- Main screens.
- Dialogs.
- Navigation.
- Conversation timelines.
- Streaming states.
- Execution states.
- Theme variations.

Avoid brittle snapshots that depend on terminal-specific nondeterministic behavior.

## 16.4 Event Sequence Testing

Test complete interaction sequences.

Examples:

1. Create a session.
2. Select the session.
3. Send a message.
4. Receive streaming events.
5. Observe tool execution.
6. Receive completion.
7. Navigate away.
8. Return and verify preserved presentation state.

## 16.5 Integration Testing

Test integration with `craft-client` using deterministic test doubles.

Include:

- Successful requests.
- Failed requests.
- Connection interruption.
- Reconnection.
- Cancellation.
- Out-of-order or duplicate event handling where the protocol permits them.
- Partial streaming responses.

---

# 17. Performance Requirements

The TUI must remain responsive during concurrent agent activity.

Requirements:

1. Rendering must not perform blocking I/O.
2. Long-running operations must execute asynchronously.
3. Unnecessary full-screen redraws should be avoided.
4. Large conversation histories must support efficient rendering.
5. Large tool outputs must not cause unbounded memory growth.
6. Streaming updates must be batched or coalesced where appropriate.
7. Background workers must have controlled lifecycles.
8. Cancelled operations must release associated resources.

Introduce benchmarks for large conversation rendering and high-volume event processing.

---

# 18. Configuration

Support configuration for:

- Theme.
- Keybindings.
- Default workspace.
- Default screen.
- Layout preferences.
- Terminal behavior.
- Notification preferences.
- Animation preferences.
- Extension configuration.

Configuration must be validated.

Invalid configuration must produce actionable errors and safe defaults.

Avoid duplicating configuration ownership already established by `craft-config`.

---

# 19. Observability and Diagnostics

Provide optional diagnostics for:

- Event processing.
- Rendering performance.
- Client connection state.
- Background task failures.
- Extension failures.
- Input handling.
- Reconnection attempts.

Diagnostics must not expose secrets, credentials or sensitive conversation content by default.

Provide a diagnostic mode that helps users investigate TUI problems.

---

# 20. Migration Strategy

Implement incrementally.

## Phase 1: Architectural Assessment

- Inspect the existing `craft-tui`.
- Identify existing screens and components.
- Identify application and client dependencies.
- Map existing state ownership.
- Identify blocking operations.
- Document existing keyboard behavior.
- Preserve existing functionality.

Deliverable: Existing-to-target architecture mapping.

## Phase 2: State and Action Architecture

- Introduce separated state layers.
- Introduce `AppState`.
- Implement typed actions.
- Implement action dispatching.
- Add headless state tests.

Deliverable: Deterministic TUI core.

## Phase 3: Event Loop and Streaming

- Introduce centralized event handling.
- Move blocking operations to asynchronous workers.
- Implement structured activity presentation.
- Support incremental streaming.
- Implement cancellation and reconnection behavior.

Deliverable: Responsive event-driven interface.

## Phase 4: Navigation and Components

- Introduce navigation registry.
- Implement reusable components.
- Implement command palette.
- Centralize keybindings.
- Introduce consistent focus management.

Deliverable: Extensible navigation and component architecture.

## Phase 5: Workspace and Agent Experience

- Improve workspace management.
- Improve session management.
- Introduce structured conversation timelines.
- Implement execution monitoring.
- Implement agent hierarchy.
- Implement approval workflows.
- Implement artifact browsing.

Deliverable: Complete primary Craft TUI workflows.

## Phase 6: Themes and Extensions

- Implement theme system.
- Implement terminal capability detection.
- Introduce extension registration.
- Implement extension-provided commands and screens.
- Add configuration support.

Deliverable: Customizable and extensible TUI.

## Phase 7: Quality and Architecture Enforcement

- Add snapshot tests.
- Add integration tests.
- Add performance benchmarks.
- Add architecture dependency tests.
- Update documentation.
- Remove obsolete implementations.

Deliverable: Production-ready TUI architecture.

---

# 21. Acceptance Criteria

The implementation is considered complete only when all mandatory criteria are satisfied.

## Architecture

- [ ] TUI does not directly depend on domain implementation crates.
- [ ] TUI does not directly access storage implementations.
- [ ] TUI does not invoke provider SDKs.
- [ ] Client communication uses defined interfaces.
- [ ] UI state is separated from client and application state.
- [ ] Components do not directly execute application operations.
- [ ] Architecture dependency rules are automatically tested.

## State and Actions

- [ ] A central `AppState` exists.
- [ ] State is divided into focused sub-states.
- [ ] Typed actions are implemented.
- [ ] Action dispatching is centralized.
- [ ] Long-running actions are asynchronous.
- [ ] UI state transitions can be tested without a terminal.

## Events and Streaming

- [ ] Central event loop is implemented.
- [ ] Rendering is non-blocking.
- [ ] Streaming responses update incrementally.
- [ ] Tool activities are structured.
- [ ] Agent delegation is represented.
- [ ] Multiple concurrent activities are supported.
- [ ] Cancellation is supported where the underlying operation allows it.
- [ ] Connection interruption and recovery are handled.

## Navigation and Components

- [ ] Navigation registry is implemented.
- [ ] Command palette is implemented.
- [ ] Keybindings are centrally managed.
- [ ] Focus management is consistent.
- [ ] Reusable components are documented.
- [ ] New screens can be registered without rewriting the central navigation implementation.

## Workflows

- [ ] Workspace management works.
- [ ] Session management works.
- [ ] Conversation interface works.
- [ ] Execution monitoring works.
- [ ] Agent hierarchy is inspectable.
- [ ] Approval workflows are accessible.
- [ ] Artifact browsing is supported.

## Terminal and Themes

- [ ] Terminal capabilities are detected.
- [ ] Unsupported capabilities degrade gracefully.
- [ ] Terminal state is restored on shutdown.
- [ ] Built-in themes are available.
- [ ] Custom themes can be configured.

## Testing

- [ ] Core state tests run without terminal initialization.
- [ ] Component tests cover representative states.
- [ ] Snapshot tests cover primary screens.
- [ ] Integration tests cover client interactions.
- [ ] Streaming behavior is tested.
- [ ] Event sequence tests are implemented.
- [ ] Performance benchmarks cover large conversations.

## Documentation

- [ ] Architecture documentation exists.
- [ ] Component development documentation exists.
- [ ] Extension development documentation exists.
- [ ] Keybinding documentation exists.
- [ ] Configuration documentation exists.
- [ ] Testing documentation exists.
- [ ] Crate dependency rules are documented.

---

# 22. Engineering Standards

The implementation must follow Craft's existing workspace conventions.

Additional requirements:

1. Use Rust 2024.
2. Follow the repository's pinned Rust toolchain.
3. Preserve `unsafe_code = "forbid"`.
4. Use typed errors.
5. Avoid unnecessary dependencies.
6. Keep public APIs deliberate and documented.
7. Include unit and integration tests.
8. Include benchmarks for performance-sensitive functionality.
9. Run formatting, linting and all relevant tests.
10. Update changelogs and documentation.
11. Do not introduce unnecessary abstractions.
12. Do not create separate crates merely to satisfy an organizational diagram.
13. Preserve existing user-facing functionality unless an intentional replacement is documented.
14. Do not introduce breaking protocol changes as part of the TUI refactor.

---

# 23. Final Architectural Direction

The intended result is a TUI that is:

- **Client-oriented:** It consumes Craft through explicit client interfaces.
- **Event-driven:** It responds to application and terminal events.
- **Action-driven:** User interactions produce typed actions.
- **State-separated:** Application, client and UI state have clear ownership.
- **Composable:** Screens and components can be developed independently.
- **Extensible:** Commands, screens, widgets and themes can be registered.
- **Testable:** Core behavior does not require a running terminal.
- **Responsive:** Streaming and background operations never block rendering.
- **Portable:** It gracefully handles different terminal capabilities.

The implementation must prioritize architectural correctness and preserve existing functionality over introducing unnecessary abstractions or creating an excessive number of crates.

The ultimate objective is to make `craft-tui` a maintainable, independently evolvable client of the Craft platform.
