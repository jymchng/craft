# Craft TUI — Complete Implementation Prompt

## 1. Mission

Transform the existing `craft-tui` crate in the `jymchng/craft` repository into a polished, production-grade terminal user interface for Craft.

The desired experience should be strongly inspired by Claude Code's terminal interface, interaction patterns, keyboard ergonomics, conversation presentation, tool execution display, permission prompts, and overall usability.

You MUST investigate Claude Code hands-on using the locally configured Claude-compatible endpoint and `tmux` before beginning implementation.

This is an implementation task, not merely a design exercise.

You are expected to:

1. Investigate the existing repository and architecture.
2. Launch Claude Code using the exact command specified below.
3. Use Claude Code and tmux to study its TUI components and interactions.
4. Document your research and findings.
5. Design the Craft TUI architecture.
6. Implement the complete TUI.
7. Integrate tmux as an optional first-class capability.
8. Write comprehensive tests and documentation.
9. Verify the implementation against explicit acceptance criteria.

Do not replace existing functionality unnecessarily. Preserve Craft's architectural boundaries and existing application behavior.

---

# 2. Mandatory Claude Code Investigation

## 2.1 Launch Claude Code Using the Configured Endpoint

You MUST launch Claude Code using the following exact environment configuration:

```bash
ANTHROPIC_BASE_URL=http://127.0.0.1:18765 \
ANTHROPIC_AUTH_TOKEN=unused \
ANTHROPIC_SMALL_FAST_MODEL=gpt-6-luna \
CLAUDE_CODE_AUTO_COMPACT_WINDOW=1050000 \
CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 \
CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK=1 \
claude --model gpt-6-luna
```

Do not substitute another model or endpoint.

Do not silently omit any environment variable.

The purpose is to study the actual Claude Code terminal experience, not to rely exclusively on screenshots, documentation, or assumptions.

If the endpoint is unavailable, investigate the failure, report it in the research document, and retry when appropriate. Do not silently switch to another endpoint.

## 2.2 Study Claude Code Through tmux

Use `tmux` to create a dedicated research environment.

Launch Claude Code inside the tmux session using the exact command above.

Use tmux windows and panes to investigate the interface systematically.

You MUST inspect the actual rendered terminal interface and exercise its interactions.

Do not merely read the Claude Code documentation.

Do not assume that a feature exists because it appears in a screenshot or documentation. Verify it interactively where possible.

### Required investigation

#### A. Overall Layout

Investigate:

- Initial launch screen.
- Conversation screen.
- Header and branding.
- Conversation history.
- Message alignment and formatting.
- User message presentation.
- Assistant message presentation.
- System messages.
- Tool execution messages.
- Bottom input composer.
- Status line.
- Context and token indicators.
- Model indicators.
- Permission mode indicators.
- Error and warning presentation.
- Terminal resizing behavior.
- Small terminal behavior.
- Full-screen behavior.

Record relative spacing, alignment, visual hierarchy, and use of terminal colors.

#### B. Input Composer

Investigate:

- Single-line input.
- Multiline input.
- Newline insertion.
- Submission.
- Cursor movement.
- Word navigation.
- Home and End.
- Backspace and Delete.
- History navigation.
- Input while the assistant is generating.
- Queued input.
- Input suggestions.
- Autocomplete.
- Slash-command completion.
- File and path references.
- Paste behavior.
- Large input behavior.

Determine how the composer behaves when the conversation grows.

#### C. Conversation Rendering

Investigate:

- Markdown rendering.
- Headings.
- Bold and italic text.
- Inline code.
- Fenced code blocks.
- Syntax highlighting.
- Tables.
- Lists.
- Blockquotes.
- Links.
- Long messages.
- Message truncation.
- Streaming output.
- Scroll behavior.
- Auto-scroll.
- Manual scrolling.
- Historical message navigation.

#### D. Tool Execution Interface

Study how Claude Code presents:

- File reads.
- File writes.
- File edits.
- Shell commands.
- Search operations.
- Git operations.
- Tool output.
- Tool errors.
- Long-running operations.
- Background tasks.
- Multiple tool calls.
- Tool execution progress.
- Collapsible output.
- Tool summaries.

Investigate how much detail is visible by default and how additional details can be expanded.

#### E. Permission and Approval Interface

Study:

- Permission prompts.
- Allow and deny actions.
- Always-allow options.
- Permission explanations.
- Keyboard navigation.
- Default selections.
- Destructive operation warnings.
- Permission mode changes.

#### F. Commands and Navigation

Investigate:

- Slash commands.
- Command suggestions.
- Command descriptions.
- Command execution.
- Command history.
- Session management.
- Conversation resumption.
- Model switching.
- Configuration interfaces.
- Help interfaces.
- Keyboard shortcuts.

#### G. Agent and Task Interaction

Investigate where supported:

- Subagent activity.
- Parallel operations.
- Background tasks.
- Task progress.
- Agent descriptions.
- Delegation visibility.
- Agent output.
- Task completion notifications.

#### H. Status and Context

Investigate:

- Model name.
- Current working directory.
- Git branch.
- Context window usage.
- Token usage.
- Compaction.
- Execution status.
- Permission mode.
- Background activity.

#### I. tmux Interaction

Investigate how Claude Code behaves inside tmux.

Study:

- Startup inside an existing tmux session.
- Terminal dimensions.
- Pane resizing.
- Window switching.
- Interactive shell execution.
- Command execution.
- Terminal rendering.
- Keyboard input.
- Mouse behavior.
- Nested terminal behavior.
- Session persistence.
- Detaching and reattaching.
- Multiple concurrent sessions.

Do not assume Claude Code owns or manages the tmux session. Distinguish between Claude Code's own functionality and tmux's functionality.

## 2.3 Use tmux to Organize the Investigation

Create separate tmux windows for different investigation areas.

Suggested arrangement:

- Claude Code interactive session.
- Shell for testing commands.
- Terminal dimensions and rendering experiments.
- Research notes.

Use additional panes when useful.

Record useful observations, keyboard shortcuts, visual behavior, and terminal screenshots where the environment supports capturing them.

Do not terminate or modify unrelated user-owned tmux sessions.

## 2.4 Research Deliverable

Create:

`docs/tui/ux-research.md`

The document MUST include:

1. Research environment and exact launch command.
2. Claude Code version, if discoverable.
3. Terminal emulator and terminal dimensions.
4. tmux version.
5. Screens and components investigated.
6. Observed interaction patterns.
7. Keyboard shortcuts.
8. Conversation rendering behavior.
9. Tool execution presentation.
10. Permission interaction patterns.
11. Input composer behavior.
12. Status-line behavior.
13. Session and tmux behavior.
14. Recommended Craft implementation.
15. Features that should deliberately differ from Claude Code.
16. Technical limitations and observations that could not be verified.

Clearly distinguish:

- Directly observed behavior.
- Behavior inferred from documentation.
- Implementation recommendations.

Do not fabricate observations.

---

# 3. Official Documentation Research

In addition to hands-on investigation, study the official documentation.

Claude Code:

- https://code.claude.com/docs/en/overview
- https://code.claude.com/docs/en/how-claude-code-works

tmux:

- https://github.com/tmux/tmux/wiki/Getting-Started

Investigate the following Rust ecosystem:

- Ratatui.
- Crossterm.
- Tokio.
- Terminal input and event handling.
- Markdown rendering.
- Syntax highlighting.
- Text editing and multiline input.
- Terminal capability detection.
- Snapshot testing.

Prefer established, actively maintained Rust libraries.

Do not add dependencies without evaluating their suitability.

Document important dependency decisions and trade-offs.

---

# 4. Repository Investigation

Before implementation, inspect the entire relevant repository.

Read:

- `AGENTS.md`.
- Workspace `Cargo.toml`.
- Existing architecture documentation.
- Existing ADRs.
- Existing PRDs.
- Existing `craft-tui` implementation.
- `craft-client`.
- `craft-protocol`.
- `craft-domain`.
- `craft-application`.
- `craft-runtime`.
- Existing tool execution and streaming implementations.

Understand how Craft currently handles:

- Conversations.
- Sessions.
- Messages.
- Agent execution.
- Tool invocation.
- Tool results.
- Permissions.
- Streaming.
- Background execution.
- Cancellation.
- Persistence.
- Configuration.
- Events.

The TUI MUST integrate with existing Craft abstractions.

Do not introduce a second implementation of application-level agent orchestration inside `craft-tui`.

Do not bypass the existing application and client layers to access internal domain state.

Follow the existing crate dependency rules.

---

# 5. Product Vision

Craft should feel like a polished AI coding environment that happens to run in a terminal.

The primary interaction should be a conversation between the user and an AI coding agent.

The interface should be:

- Minimal.
- Elegant.
- Conversation-first.
- Keyboard-first.
- Responsive.
- Fast.
- Information-dense without feeling cluttered.
- Friendly to both beginners and experienced developers.

Claude Code is the primary UX reference.

However, do not copy its branding, proprietary implementation, or distinctive visual assets.

Craft should have its own visual identity.

Avoid building a traditional monitoring dashboard.

Avoid permanently occupying a large portion of the terminal with a sidebar.

Avoid excessive borders and boxes.

Avoid displaying information that does not help the current task.

**Do not use predefined conceptual UI mockups or ASCII interface examples as implementation specifications.** Derive the actual visual design from the hands-on Claude Code investigation, repository requirements, and usability considerations. Document design decisions rather than prescribing arbitrary screen layouts in advance.

---

# 6. Core TUI Components

Implement the following components as reusable UI modules.

## 6.1 Application Header

Responsibilities:

- Display Craft identity.
- Display current model.
- Display current working directory or workspace.
- Display relevant session information when useful.

The header must remain compact.

Do not allow it to consume excessive vertical space.

## 6.2 Conversation View

The conversation view is the primary component.

It must support:

- User messages.
- Assistant messages.
- System messages.
- Tool activity.
- Tool results.
- Permission prompts.
- Errors.
- Warnings.
- Agent activity.
- Streaming messages.

Messages must have clear visual differentiation.

Support Markdown rendering and syntax highlighting.

Long messages must not freeze the interface.

## 6.3 Tool Activity

Tool activity must be visually distinct from normal assistant messages.

Support:

- Tool name.
- Short activity description.
- Execution status.
- Start and completion indicators.
- Duration when available.
- Output preview.
- Expandable detailed output.
- Error presentation.

Support the following execution states:

- Pending.
- Running.
- Completed.
- Failed.
- Cancelled.

Use terminal-compatible symbols and provide fallbacks where necessary.

Do not dump enormous tool outputs into the conversation by default.

Provide a compact summary with an option to expand.

## 6.4 Input Composer

The composer must be permanently accessible at the bottom of the interface.

Requirements:

- Multiline editing.
- Cursor movement.
- Word navigation.
- Backspace and Delete.
- History navigation.
- Paste support.
- Newline insertion.
- Submission.
- Queued input.
- Input while generating.
- Slash-command completion.
- File reference completion.
- Input validation.
- Empty-input handling.

The composer must resize dynamically based on its content.

It must preserve input when the user navigates other parts of the application.

Do not implement the composer as a simple one-line prompt.

## 6.5 Status Line

Display relevant information, such as:

- Current model.
- Context usage.
- Current branch.
- Permission mode.
- Execution state.
- Background task count.

The status line must be configurable.

Do not display unavailable metrics or fabricate token counts.

## 6.6 Permission Prompt

Permission requests must be integrated into the conversation interface.

Support:

- Allow once.
- Always allow, where supported.
- Deny.
- Detailed explanation.
- Keyboard navigation.
- Safe default selection.
- Destructive action warnings.

The TUI must use Craft's existing permission system.

Do not implement a separate authorization mechanism.

## 6.7 Command Palette

Implement a command system supporting slash commands.

At minimum, support:

- `/help`
- `/model`
- `/permissions`
- `/plan`
- `/compact`
- `/clear`
- `/resume`
- `/sessions`
- `/agents`
- `/tasks`
- `/tmux`
- `/config`
- `/theme`
- `/status`
- `/exit`

Commands must be registered through an extensible registry.

Do not hardcode command handling throughout the rendering code.

Each command should define:

- Name.
- Description.
- Arguments.
- Completion behavior.
- Execution handler.
- Availability conditions.

Unknown commands must produce helpful errors.

---

# 7. Agent Execution Experience

Craft's TUI must expose the actual agent execution lifecycle.

Support:

- Thinking or processing state when available.
- Streaming responses.
- Tool invocation.
- Tool completion.
- Tool failures.
- Permission requests.
- Agent delegation.
- Background tasks.
- Task cancellation.
- Execution summaries.
- Recoverable errors.

The UI must react to application events rather than infer execution state from rendered text.

Do not fabricate activity indicators or pretend that an agent is working when no corresponding execution is happening.

## 7.1 Streaming

Streaming must be smooth and non-blocking.

Requirements:

- Incremental content rendering.
- Correct handling of partial Markdown.
- No unnecessary full-screen redraws.
- Stable scroll behavior.
- Composer remains responsive.
- Cancellation support.
- Correct completion and failure states.

## 7.2 Queued Input

Users must be able to enter additional messages while the agent is working.

Support:

- Queueing new messages.
- Viewing queued messages.
- Editing queued messages where feasible.
- Removing queued messages.
- Sending immediately when supported by the application lifecycle.

The UI must accurately communicate whether a message is queued, submitted, or currently executing.

## 7.3 Plan and Execution Modes

Implement a genuine plan mode and execution mode if supported by Craft's application architecture.

Plan mode must not be a cosmetic interface toggle.

It must enforce the appropriate application-level behavior and permission restrictions.

Clearly communicate the active mode.

---

# 8. tmux Integration

tmux must be a first-class but optional capability.

Craft must remain fully usable without tmux.

Do not make tmux a mandatory runtime dependency.

## 8.1 Operating Modes

Support three operating modes:

### Standalone

Craft runs directly in the user's terminal.

No tmux dependency is required.

### Existing tmux Session

Craft runs inside a tmux session created by the user.

Craft may inspect the current environment and interact with tmux when explicitly requested.

It must not assume ownership of the existing session.

### Managed tmux

Craft can create and manage a dedicated tmux workspace when the user explicitly enables this functionality.

## 8.2 Workspace Model

Define a clear relationship between Craft workspaces and tmux resources.

Recommended mapping:

- A Craft workspace may own one managed tmux session.
- A managed tmux session may contain multiple windows.
- Windows may contain multiple panes.
- The primary Craft TUI should remain independently identifiable.
- Development shells, logs, and interactive processes may occupy separate windows or panes.
- Agent terminal processes may use dedicated panes when appropriate.

A Craft conversation session is NOT the same thing as a tmux session.

Do not conflate their identifiers, persistence, lifecycle, or ownership.

## 8.3 tmux Capabilities

Implement support for:

- Detecting tmux availability.
- Detecting tmux version.
- Inspecting current session.
- Listing sessions.
- Creating sessions.
- Attaching to managed sessions.
- Detaching.
- Listing windows.
- Creating windows.
- Switching windows.
- Renaming windows.
- Listing panes.
- Creating panes.
- Splitting panes.
- Resizing panes.
- Selecting panes.
- Sending commands.
- Capturing pane output.
- Closing resources owned by Craft.

Handle unsupported versions and missing capabilities gracefully.

## 8.4 tmux Architecture

Keep tmux integration isolated from rendering and application logic.

Initially, implement it inside a clearly defined module in `craft-tui`.

Suggested module responsibilities:

- Detection.
- Capability discovery.
- Client abstraction.
- Command construction.
- Session management.
- Window management.
- Pane management.
- Layout management.
- Resource metadata.
- Lifecycle management.
- Error handling.

Evaluate whether a separate `craft-tmux` crate is justified. Do not extract it prematurely.

## 8.5 Process Execution

All tmux interactions must use a controlled process execution abstraction.

Requirements:

- Avoid shell string interpolation.
- Pass arguments safely.
- Apply timeouts.
- Capture standard output and standard error.
- Handle non-zero exit codes.
- Handle missing executables.
- Handle unexpected output.
- Support cancellation.
- Avoid blocking the TUI event loop.

Do not assume that successfully spawning a process means the tmux operation succeeded.

## 8.6 Resource Ownership and Safety

This is mandatory.

Craft MUST distinguish between:

- User-owned tmux sessions.
- Craft-managed tmux sessions.
- User-created windows and panes.
- Craft-created windows and panes.

Rules:

1. Never terminate a user-owned tmux session automatically.
2. Never terminate user-created panes automatically.
3. Never silently overwrite the user's tmux configuration.
4. Never silently change the user's active window or pane.
5. Do not delete resources whose ownership cannot be established.
6. Require explicit confirmation for destructive operations.
7. Track Craft-managed resource identifiers.
8. Clean up only resources that Craft can prove it owns.
9. Recover gracefully when a managed session disappears unexpectedly.

## 8.7 tmux Configuration

Provide optional Craft-managed tmux configuration.

Requirements:

- Explicit opt-in.
- Inspect existing configuration before changes.
- Avoid overwriting existing settings.
- Provide a way to disable Craft-managed configuration.
- Provide a way to revert Craft-managed changes.
- Document all configuration changes.

## 8.8 tmux and Agent Execution

Evaluate whether tmux should host:

- Interactive development shells.
- Long-running processes.
- Logs.
- Agent terminal processes.
- Parallel agent workspaces.

Do not use tmux as a replacement for Craft's runtime, orchestration, or task lifecycle management.

Craft's application layer remains responsible for agent execution.

tmux is an optional terminal and process workspace integration.

Evaluate tmux control mode, CLI-based interaction, and a hybrid approach. Choose the simplest reliable approach and document the decision.

---

# 9. Architecture and State Management

Keep application state, client state, TUI state, and tmux state separate.

The TUI must not become the owner of business logic.

## 9.1 Action-Driven Architecture

Use typed actions to represent user interactions.

Examples of action categories:

- Submit message.
- Cancel execution.
- Scroll conversation.
- Expand tool output.
- Collapse tool output.
- Approve permission.
- Deny permission.
- Execute slash command.
- Switch session.
- Switch workspace.
- Open command palette.
- Manage tmux resources.

Actions must be handled through a well-defined application boundary.

## 9.2 Event-Driven Rendering

Use a central event loop.

The event loop must coordinate:

- Terminal input.
- Application events.
- Streaming events.
- Tool execution updates.
- Permission requests.
- tmux events.
- Timers.
- Background task notifications.
- Terminal resize events.

Rendering must not block event processing.

Do not perform synchronous network, filesystem, or process operations inside the rendering path.

## 9.3 State Separation

Maintain distinct state for:

- Application and conversation state.
- Current client connection.
- TUI navigation state.
- Composer state.
- Rendering state.
- tmux integration state.

Do not duplicate application-owned data unnecessarily.

Avoid global mutable state.

Make state transitions explicit and testable.

## 9.4 Terminal Abstraction

Keep terminal-specific operations behind an abstraction where practical.

Support:

- Terminal initialization.
- Terminal restoration.
- Raw mode.
- Alternate screen where appropriate.
- Mouse support.
- Resize detection.
- Capability detection.
- Graceful shutdown.

Terminal restoration MUST occur even when the application exits with an error or receives an interrupt signal.

---

# 10. Navigation and Session Management

Provide a coherent navigation model.

Support:

- Current conversation.
- Previous conversations.
- Session resumption.
- Workspace switching.
- Session creation.
- Session deletion where supported.
- Agent and task inspection.
- Background task inspection.
- Configuration access.

Do not force a permanent sidebar.

Prefer contextual navigation and temporary overlays where appropriate.

The user should be able to return to the active conversation without losing composer content or scroll position unnecessarily.

---

# 11. Component and Theme Architecture

Build reusable components rather than implementing every UI element directly in the main rendering function.

Separate:

- Application shell.
- Header.
- Conversation renderer.
- Message renderer.
- Tool activity renderer.
- Input composer.
- Status line.
- Permission interface.
- Command interface.
- Navigation overlays.
- Dialogs.
- tmux-related views.

Provide a theme abstraction.

Support:

- Default theme.
- Dark theme.
- Light theme where terminal capabilities permit.
- User-configurable colors.
- Unicode and ASCII fallbacks.

Do not hardcode colors throughout the codebase.

---

# 12. Responsive Terminal Behavior

The TUI must adapt to terminal dimensions.

Test at minimum:

- 60 × 20.
- 80 × 24.
- 120 × 40.
- 160 × 50.

Requirements:

- No rendering panics.
- No overlapping components.
- No inaccessible composer.
- No permanently hidden permission prompts.
- No excessive horizontal scrolling.
- Graceful truncation of nonessential status information.
- Appropriate handling of long messages.
- Correct resizing of conversation and composer regions.

Do not assume a fixed terminal size.

---

# 13. Configuration

Expose configuration for:

- Theme.
- Model display.
- Status line.
- Keyboard shortcuts.
- Mouse support.
- Markdown rendering.
- Syntax highlighting.
- Tool output expansion.
- Conversation display.
- Composer behavior.
- tmux integration.
- tmux workspace management.
- Terminal behavior.

Use Craft's existing configuration architecture wherever possible.

Provide sensible defaults.

Validate configuration and provide useful error messages.

---

# 14. Testing Requirements

Testing is mandatory.

Do not consider the implementation complete merely because it compiles.

## 14.1 Unit Tests

Test:

- Component rendering.
- Layout calculations.
- Message formatting.
- Markdown rendering.
- Input editing.
- Keyboard handling.
- Command registration.
- Command completion.
- State transitions.
- Event handling.
- Permission interactions.
- tmux command construction.
- tmux output parsing.
- Resource ownership checks.
- Configuration parsing.

## 14.2 Integration Tests

Test:

- Application initialization.
- Conversation lifecycle.
- Streaming responses.
- Tool execution events.
- Permission requests.
- Cancellation.
- Session switching.
- Command execution.
- tmux detection.
- tmux session management.
- Window and pane management.
- Managed-resource cleanup.

Use fake processes or a fake tmux executable where appropriate.

## 14.3 Snapshot Tests

Create snapshots for:

- Initial screen.
- Conversation view.
- User messages.
- Assistant messages.
- Markdown.
- Code blocks.
- Tool activity.
- Permission prompts.
- Errors.
- Command palette.
- Status line.
- Different terminal dimensions.
- Narrow terminal rendering.

Snapshots should be deterministic.

Avoid relying on actual terminal colors or environment-specific output where this would make tests unstable.

## 14.4 tmux Tests

Where tmux is available, run integration tests against a real temporary tmux server or isolated test environment.

Verify:

- Detection.
- Session creation.
- Window creation.
- Pane creation.
- Pane splitting.
- Pane resizing.
- Command execution.
- Output capture.
- Cleanup.

Never destroy developer-owned sessions during tests.

## 14.5 Regression Tests

Ensure existing Craft functionality continues to work.

Run the full relevant workspace test suite.

Run formatting, linting, and compilation checks.

Fix regressions rather than documenting them as acceptable limitations.

---

# 15. Implementation Phases

Implement in the following order.

## Phase 1: Repository and UX Research

- Inspect the repository.
- Read architecture documents and ADRs.
- Launch Claude Code using the required command.
- Use tmux to study the interface.
- Investigate the Rust TUI ecosystem.
- Write `docs/tui/ux-research.md`.
- Document architectural decisions.

Do not begin substantial UI implementation before completing this phase.

## Phase 2: TUI Foundation

- Establish terminal lifecycle management.
- Establish the event loop.
- Implement application state.
- Implement typed actions.
- Implement event handling.
- Establish component boundaries.
- Implement terminal resizing.
- Add headless rendering tests.

## Phase 3: Visual Interface

- Implement the application shell.
- Implement the conversation view.
- Implement message rendering.
- Implement Markdown rendering.
- Implement syntax highlighting.
- Implement tool activity presentation.
- Implement the input composer.
- Implement the status line.
- Implement themes.

Use the observations documented during Phase 1 to guide the design.

## Phase 4: Interactive Features

- Implement keyboard navigation.
- Implement slash commands.
- Implement command completion.
- Implement permission prompts.
- Implement plan and execution modes.
- Implement queued input.
- Implement session navigation.
- Implement background task visibility.

## Phase 5: tmux Integration

- Implement tmux detection.
- Implement capability discovery.
- Implement process execution abstraction.
- Implement session management.
- Implement window management.
- Implement pane management.
- Implement resource ownership tracking.
- Implement managed workspace lifecycle.
- Implement `/tmux` commands.
- Add isolated integration tests.

## Phase 6: Quality and Documentation

- Add unit tests.
- Add integration tests.
- Add snapshot tests.
- Add tmux integration tests.
- Add keyboard shortcut documentation.
- Add configuration documentation.
- Add tmux setup documentation.
- Update project documentation.
- Run all required checks.

---

# 16. Acceptance Criteria

The implementation is complete only when all applicable criteria are satisfied.

## 16.1 Research

- [ ] Claude Code was launched using the exact specified command.
- [ ] The configured local endpoint was used.
- [ ] The specified model was used.
- [ ] Claude Code was investigated interactively.
- [ ] tmux was used to organize the investigation.
- [ ] The major TUI components were investigated.
- [ ] Observations were documented in `docs/tui/ux-research.md`.
- [ ] Observations and assumptions are clearly distinguished.

## 16.2 Visual Experience

- [ ] The TUI has a polished, conversation-first design.
- [ ] The visual hierarchy is informed by hands-on research.
- [ ] User and assistant messages are clearly distinguishable.
- [ ] Markdown renders correctly.
- [ ] Code blocks support syntax highlighting.
- [ ] Tool activity is visually distinct.
- [ ] Long tool output can be collapsed.
- [ ] The input composer is multiline and remains accessible.
- [ ] The status line displays accurate information.
- [ ] Permission prompts are integrated into the interface.
- [ ] The interface adapts to terminal resizing.
- [ ] The interface remains usable without tmux.

## 16.3 Interaction

- [ ] Keyboard navigation works consistently.
- [ ] Slash commands are extensible.
- [ ] Command completion works.
- [ ] Queued input works correctly.
- [ ] Streaming does not block input.
- [ ] Cancellation works.
- [ ] Session navigation works.
- [ ] Errors are presented clearly.
- [ ] Permission decisions are passed to the application layer.

## 16.4 Architecture

- [ ] Existing Craft application abstractions are reused.
- [ ] TUI state is separated from domain and application state.
- [ ] Typed actions are used.
- [ ] Event-driven rendering is implemented.
- [ ] Rendering does not perform blocking operations.
- [ ] tmux integration is isolated.
- [ ] No duplicate agent orchestration is introduced.
- [ ] Existing crate dependency rules are respected.

## 16.5 tmux

- [ ] tmux is optional.
- [ ] Standalone operation works.
- [ ] Existing tmux sessions are not assumed to be Craft-owned.
- [ ] Managed sessions can be created.
- [ ] Windows can be managed.
- [ ] Panes can be managed.
- [ ] Ownership is tracked.
- [ ] Destructive operations require appropriate confirmation.
- [ ] User-owned resources are protected.
- [ ] Missing tmux is handled gracefully.
- [ ] tmux integration has automated tests.

## 16.6 Quality

- [ ] Unit tests pass.
- [ ] Integration tests pass.
- [ ] Snapshot tests pass.
- [ ] Relevant workspace tests pass.
- [ ] Formatting passes.
- [ ] Clippy passes.
- [ ] No new unsafe code is introduced.
- [ ] Documentation is complete.
- [ ] Existing functionality has no regressions.

---

# 17. Engineering Standards

Follow the repository's existing engineering standards.

In particular:

- Use Rust stable and the existing workspace toolchain.
- Respect Rust edition 2024.
- Respect existing crate boundaries.
- Avoid unnecessary dependencies.
- Use Tokio appropriately for asynchronous work.
- Do not block the rendering loop.
- Do not introduce unsafe code.
- Provide meaningful error types.
- Use structured tracing where appropriate.
- Keep public APIs documented.
- Keep modules cohesive.
- Avoid unnecessary abstractions.
- Prefer explicit ownership and lifecycle management.
- Ensure deterministic tests.
- Preserve backwards compatibility where applicable.

Do not introduce speculative architecture simply to support hypothetical future requirements.

Implement the smallest architecture that supports the required functionality cleanly.

---

# 18. Final Deliverables

At completion, provide:

1. A fully implemented `craft-tui`.
2. A working Claude Code-inspired terminal experience.
3. Optional tmux integration.
4. `docs/tui/ux-research.md`.
5. Architecture documentation where necessary.
6. Updated keyboard shortcut documentation.
7. Updated configuration documentation.
8. tmux integration documentation.
9. Comprehensive automated tests.
10. A summary of implemented functionality.
11. A list of modified and added files.
12. Test and quality-check results.
13. Known limitations, if any.

Do not merely produce a plan or a set of recommendations.

Implement the functionality in the repository.

If a requirement cannot be implemented because an existing Craft capability is missing, identify the exact missing capability and implement the appropriate integration boundary where feasible. Do not silently fake the behavior.

The final result should feel like a mature, polished AI coding agent terminal application, with Claude Code as its primary UX reference and tmux as an optional workspace-management capability.
