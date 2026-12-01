# AGENTS.md

# craft — AI Coding Agent Platform

## 1. Project Overview

`craft` is a multi-client, session-oriented AI coding-agent platform.

It provides a persistent agent runtime that can be controlled through multiple independent clients, including:

- Terminal UI (TUI).
- Web applications.
- Mobile applications.
- IDE integrations.
- CLI clients.
- External applications through a public API.
- Other AI agents through MCP and programmatic interfaces.

The core principle is that **the agent runtime must be independent of its user interface**.

A session must not belong to a particular terminal, browser tab, mobile application, or IDE window. Clients connect to a persistent runtime managed by the `craft` daemon.

Users must be able to:

1. Start an AI coding session.
2. Disconnect their client without terminating the session.
3. Reconnect from another client.
4. Inspect the session's complete history.
5. Observe live execution events.
6. Approve or reject pending operations.
7. Run multiple sessions concurrently.
8. Delegate work to child agents.
9. Execute tasks locally or through remote execution backends.
10. Recover sessions after daemon or worker failures wherever recovery is technically possible.

The system should be designed as a production-grade platform rather than a single-purpose coding TUI.

## 2. Mandatory Engineering Principles

All implementation decisions MUST follow these principles.

### 2.1 Architecture before implementation

Understand the existing architecture before changing it.

Never introduce a new abstraction, subsystem, dependency, or architectural pattern without first examining whether an existing implementation already provides the required capability.

Before implementing a feature:

1. Inspect the relevant source code.
2. Identify existing abstractions and interfaces.
3. Identify affected packages and dependencies.
4. Understand the lifecycle of the relevant components.
5. Identify compatibility implications.
6. Determine the appropriate architectural boundary.
7. Implement the smallest coherent change.

Do not blindly follow assumptions made in an issue or task description if the existing architecture indicates otherwise.

### 2.2 Modular monolith first

`craft` MUST initially be implemented as a modular monolith.

Do not introduce microservices merely to achieve separation of concerns.

The system should have clear internal boundaries so that components can eventually be extracted into separate processes or services without requiring a fundamental redesign.

Process boundaries should be introduced where they provide concrete benefits, particularly for:

- Worker isolation.
- Execution isolation.
- Resource management.
- Remote execution.
- Security boundaries.
- Fault containment.

### 2.3 Durable state over in-memory state

In-memory state is an optimization, not the source of truth.

Persist all information necessary to reconstruct the logical state of the system, including:

- Projects.
- Workspaces.
- Sessions.
- Turns.
- Conversation items.
- Execution events.
- Runtime state.
- Approval requests.
- Child-agent relationships.
- Checkpoints.
- Snapshots.
- Artifacts.
- Relevant execution metadata.

A daemon restart must not silently erase session history or logical session state.

Do not assume that a running goroutine, Tokio task, thread, or subprocess is itself durable.

### 2.4 Protocol-first design

The public protocol is a first-class product surface.

The TUI MUST NOT have privileged access to internal application services that other clients cannot access.

All clients must interact with the system through the same documented protocol.

The protocol must support:

- Session creation and management.
- Turn submission.
- Event streaming.
- Event replay.
- Approval handling.
- Runtime inspection.
- Workspace operations.
- Agent orchestration.
- Artifact access.
- Client attachment and detachment.

Internal implementation details must not leak into public protocol contracts.

### 2.5 Explicit lifecycle management

Every long-running resource must have an explicit lifecycle.

This includes:

- Daemon.
- Server.
- Worker.
- Session runtime.
- Agent turn.
- Child agent.
- Execution process.
- WebSocket connection.
- Event subscription.
- Background task.
- Scheduler.
- External execution backend.

Every resource must define:

- Creation.
- Initialization.
- Ownership.
- State transitions.
- Cancellation.
- Graceful shutdown.
- Failure handling.
- Cleanup.
- Recovery behavior, where applicable.

Avoid detached background tasks without explicit ownership.

### 2.6 Security by default

Assume that prompts, tools, external integrations, repositories, shell commands, and execution environments may be untrusted.

Never silently bypass permission checks.

Never treat model-generated tool arguments as trusted input.

Never expose credentials, API keys, tokens, or secrets in logs or persisted conversation content.

## 3. Technology Stack

Use Rust throughout the initial implementation.

Prefer stable Rust and well-maintained crates.

### 3.1 Core language and tooling

- Rust stable.
- Cargo workspaces.
- Tokio for asynchronous execution.
- `async-trait` only where genuinely needed.
- `serde` and `serde_json` for serialization.
- `thiserror` for typed library errors.
- `anyhow` for application-level error propagation where appropriate.
- `tracing` for structured instrumentation.
- `tracing-subscriber` for logging configuration.
- `clap` for CLI argument parsing.
- `config` or an equivalent well-maintained configuration library.

### 3.2 HTTP and communication

Use appropriate, well-maintained Rust libraries for:

- HTTP server.
- WebSocket.
- Server-Sent Events.
- JSON-RPC.
- HTTP clients.
- Authentication and authorization.
- OpenAPI generation or validation.

The HTTP and RPC layers must remain independent of the domain and application layers.

### 3.3 Persistence

Design persistence behind repository and storage abstractions.

Support:

- SQLite for local and single-user deployments.
- PostgreSQL for multi-user and server deployments.

Use migrations from the beginning.

Prefer explicit SQL and typed query boundaries over unnecessarily generic ORM abstractions.

Persistence must support transactions and concurrent access safely.

### 3.4 TUI

Use Ratatui for the terminal interface.

Use Crossterm or another suitable backend for terminal input and rendering.

The TUI must be a protocol client, not the owner of the agent runtime.

### 3.5 Testing

Use:

- `cargo test`.
- `cargo fmt`.
- `cargo clippy`.
- Integration tests.
- Property-based tests where useful.
- Tokio test utilities.
- Criterion for meaningful benchmarks.

All asynchronous code must be tested for cancellation, concurrency, and shutdown behavior where relevant.

## 4. Repository Architecture

Follow the existing workspace structure where established.

The initial target architecture should resemble:

```text
craft/
├── Cargo.toml
├── Cargo.lock
├── rust-toolchain.toml
├── rustfmt.toml
├── clippy.toml
├── AGENTS.md
├── CLAUDE.md
├── README.md
├── CHANGELOG.md
├── LICENSE
├── Makefile
│
├── crates/
│   ├── craft-core/
│   ├── craft-domain/
│   ├── craft-application/
│   ├── craft-protocol/
│   ├── craft-server/
│   ├── craft-daemon/
│   ├── craft-cli/
│   ├── craft-tui/
│   ├── craft-runtime/
│   ├── craft-worker/
│   ├── craft-agent/
│   ├── craft-provider/
│   ├── craft-tools/
│   ├── craft-skills/
│   ├── craft-workflows/
│   ├── craft-mcp/
│   ├── craft-permissions/
│   ├── craft-execution/
│   ├── craft-workspace/
│   ├── craft-git/
│   ├── craft-storage/
│   ├── craft-events/
│   ├── craft-artifacts/
│   ├── craft-auth/
│   └── craft-observability/
│
├── migrations/
├── api/
│   ├── openapi/
│   ├── jsonrpc/
│   └── schemas/
│
├── docs/
├── examples/
├── tests/
└── scripts/
```

This is a target structure, not a requirement to create every crate immediately.

Do not create empty crates simply to match this diagram.

Create a crate when it represents a meaningful architectural boundary with a clear responsibility.

Avoid circular dependencies.

### 4.1 Dependency direction

Prefer the following dependency direction:

```text
Clients
  │
  ▼
Protocol / Transport
  │
  ▼
Application Services
  │
  ▼
Domain
  ▲
  │
Infrastructure Adapters
```

Domain logic must not depend on:

- HTTP frameworks.
- WebSocket implementations.
- TUI libraries.
- Database drivers.
- Specific LLM providers.
- Concrete execution backends.

Application services coordinate domain operations and infrastructure interfaces.

Infrastructure adapters implement the interfaces required by the application layer.

## 5. Domain Model

Maintain explicit domain entities.

The architecture should account for the following concepts:

- Project
- Workspace
- Session
- SessionAttachment
- Turn
- ConversationItem
- Runtime
- RuntimeLease
- Worker
- Agent
- ChildSession
- Execution
- ExecutionBackend
- Tool
- ToolCall
- Approval
- PermissionPolicy
- Event
- EventCursor
- Snapshot
- Checkpoint
- Artifact
- Attachment
- Provider
- Model
- Workflow
- Skill
- MCPServer

Do not collapse these concepts into a single generic structure.

For example:

- A session is not a runtime.
- A session is not a client connection.
- A turn is not a worker.
- A worker is not an agent.
- A tool call is not necessarily an operating-system process.
- A child agent is not simply another message in the parent conversation.

Maintain clear relationships and ownership.

## 6. Session and Runtime Architecture

### 6.1 Session lifecycle

A session represents a durable logical conversation and work context.

Its lifecycle must be independent of the lifetime of any connected client.

Possible states include:

- Created.
- Idle.
- Running.
- WaitingForApproval.
- WaitingForInput.
- Paused.
- Completed.
- Failed.
- Cancelled.
- Archived.

Define valid state transitions explicitly.

Reject invalid transitions instead of silently accepting them.

### 6.2 Runtime lifecycle

A runtime represents the active execution machinery associated with a session.

Runtime state must be modelled separately from session state.

A session may remain valid when:

- Its runtime is stopped.
- Its worker is unavailable.
- Its client disconnects.
- Its daemon restarts.
- Its execution backend becomes unavailable.

The system must distinguish recoverable logical state from non-recoverable operating-system state.

Do not claim that arbitrary shell processes survive a daemon or machine restart.

If a process is terminated, recovery must use explicit checkpointing, replay, re-execution, or another supported recovery strategy.

### 6.3 Client attachment

A client attachment represents a connected user interface.

Multiple clients may attach to the same session.

Support:

- Multiple simultaneous observers.
- Reconnection.
- Event replay.
- Client-specific subscriptions.
- Client detachment.
- Optional attachment permissions.

Disconnecting a client must not implicitly cancel the session.

## 7. Event Architecture

The event system is fundamental to `craft`.

Use a durable event log for reconstructing session history and delivering events to clients.

Events should be:

- Identifiable.
- Ordered within their defined scope.
- Timestamped.
- Versioned.
- Serializable.
- Persisted where required.
- Replayable.
- Associated with relevant session and turn identifiers.

Use explicit event schemas.

Avoid exposing internal Rust types directly as permanent protocol contracts.

### 7.1 Event delivery

Support:

- Live event delivery.
- Historical replay.
- Cursor-based pagination.
- Reconnection from the last acknowledged event.
- Duplicate-tolerant consumption.
- Event filtering.
- Backpressure.

Do not assume exactly-once delivery across distributed boundaries.

Design for at-least-once delivery where appropriate and make consumers idempotent.

### 7.2 Snapshots and checkpoints

Snapshots should reduce replay cost.

Checkpoints should represent explicit recovery boundaries.

Do not confuse snapshots with checkpoints:

- A snapshot reconstructs logical state efficiently.
- A checkpoint records sufficient execution state to support a defined recovery strategy.

## 8. Agent Runtime

The agent runtime must be independent of the TUI.

Implement the agent loop as an application/runtime capability.

It should support:

- Model invocation.
- Conversation context.
- Tool selection.
- Tool execution.
- Tool result handling.
- Streaming output.
- Permission checks.
- Approval requests.
- Cancellation.
- Retry policies.
- Context compaction.
- Usage tracking.
- Error handling.

Do not tightly couple the agent loop to a specific provider.

### 8.1 Provider abstraction

Provider implementations must follow a shared abstraction.

Support provider-specific capabilities without forcing all providers into an artificially identical feature set.

Represent capabilities explicitly.

Examples include:

- Streaming.
- Tool calling.
- Structured output.
- Image input.
- Reasoning controls.
- Token usage.
- Prompt caching.

Do not silently discard provider-specific information that may be important to the runtime.

### 8.2 Tool execution

Tools must have explicit definitions and execution contracts.

A tool should define:

- Stable identifier.
- Name.
- Description.
- Input schema.
- Output representation.
- Permission requirements.
- Execution context.
- Timeout policy.
- Cancellation behavior.
- Error behavior.

Validate tool inputs before execution.

Persist relevant tool-call lifecycle events.

### 8.3 Permissions and approvals

Permission checks must happen before executing protected operations.

Support policies for:

- Shell execution.
- File modification.
- File deletion.
- Network access.
- Git operations.
- External integrations.
- MCP tools.
- Remote execution.

Approval requests must be durable.

A client must be able to disconnect while an approval remains pending.

Another client must be able to reconnect and resolve that approval.

## 9. Agent Orchestration

Support hierarchical agent execution.

A parent agent may create child sessions to delegate work.

Child sessions must have:

- Independent identity.
- Independent execution lifecycle.
- Independent event history.
- Explicit parent relationship.
- Explicit delegation context.
- Defined permissions.
- Resource limits.
- Cancellation semantics.

The parent must be able to inspect child progress.

Define how child results are returned to the parent.

Prevent uncontrolled recursive delegation and unbounded resource consumption.

## 10. Execution Architecture

Execution backends must be abstracted.

Initial backends may include:

- Local process execution.
- Container execution.
- Remote worker execution.

Do not allow the agent runtime to depend directly on a specific backend implementation.

### 10.1 Process supervision

Subprocess management must include:

- Process creation.
- Standard input handling.
- Standard output streaming.
- Standard error streaming.
- Exit status.
- Timeout.
- Cancellation.
- Process-tree termination where supported.
- Environment configuration.
- Working-directory management.
- Resource limits where supported.

PTY support must be treated as a distinct execution capability.

Do not assume ordinary pipes and PTYs are interchangeable.

### 10.2 Worker supervision

Workers must have explicit identities and leases.

Support:

- Worker registration.
- Heartbeats.
- Lease expiration.
- Task assignment.
- Worker shutdown.
- Worker failure detection.
- Task recovery.
- Duplicate execution prevention where required.

Use fencing tokens or equivalent mechanisms when stale workers could otherwise mutate state after losing ownership.

## 11. Public Protocol

The protocol is the official boundary for external clients.

Design stable request, response, and event schemas.

Support appropriate transports, including:

- HTTP.
- WebSocket.
- Server-Sent Events.
- JSON-RPC.

Keep transport-specific details out of application services.

Document:

- Authentication.
- Authorization.
- Versioning.
- Error codes.
- Pagination.
- Event cursors.
- Reconnection.
- Idempotency.
- Rate limiting.
- Compatibility guarantees.

Every feature exposed in the TUI should be evaluated for whether it belongs in the public protocol.

## 12. Storage

Persist data using explicit schemas and migrations.

Requirements include:

- Transactional updates.
- Referential integrity.
- Indexes for common queries.
- Safe concurrent access.
- Migration rollback strategy where feasible.
- Backup and restore documentation.
- Data retention policies.
- Schema versioning.

Do not store unbounded event history in a single JSON document.

Do not use in-memory caches as the only source of important state.

## 13. Rust Coding Standards

### 13.1 General

- Use Rust stable.
- Follow idiomatic Rust.
- Keep functions focused.
- Prefer explicit types.
- Avoid unnecessary cloning.
- Avoid unnecessary allocations.
- Avoid deeply nested control flow.
- Avoid excessive generic abstractions.
- Avoid premature optimization.
- Prefer composition over inheritance-like designs.
- Use meaningful names.
- Keep public APIs deliberate and minimal.

### 13.2 Error handling

Use typed errors for meaningful subsystem boundaries.

Use `thiserror` for reusable library errors.

Use `anyhow` where application-level error propagation is more appropriate.

Never silently swallow errors.

Do not use `unwrap()` or `expect()` in production paths unless the invariant is genuinely guaranteed and clearly documented.

Provide contextual error information.

### 13.3 Async Rust

Use Tokio for asynchronous operations.

Important rules:

- Do not block Tokio executor threads with blocking operations.
- Use `spawn_blocking` for suitable blocking work.
- Do not create unbounded task spawning.
- Ensure spawned tasks have explicit ownership.
- Propagate cancellation.
- Use timeouts for external operations.
- Avoid holding synchronous mutex guards across `.await`.
- Avoid holding locks while performing network or filesystem operations.
- Ensure graceful shutdown signals reach all owned tasks.

Use bounded channels by default.

Use unbounded channels only when their safety and memory characteristics are justified.

### 13.4 Concurrency

Shared mutable state must have clear ownership.

Choose synchronization primitives based on actual access patterns.

Prefer message passing when it simplifies ownership.

Test concurrent state transitions.

Do not rely on timing-based tests where deterministic synchronization is possible.

### 13.5 Unsafe Rust

Avoid `unsafe` unless absolutely necessary.

Every unsafe block must have:

- A clear justification.
- A documented safety invariant.
- A minimal scope.
- Appropriate tests.

Do not introduce unsafe code merely for marginal performance gains.

## 14. Dependency Management

Before adding a dependency:

1. Check whether an existing dependency already provides the capability.
2. Evaluate maintenance status.
3. Evaluate licensing.
4. Evaluate security posture.
5. Evaluate platform support.
6. Evaluate compilation cost.
7. Evaluate transitive dependencies.
8. Determine whether the dependency belongs in the relevant crate.

Avoid dependency duplication.

Avoid large dependencies for trivial functionality.

Pin or constrain versions appropriately and commit `Cargo.lock` for application binaries.

## 15. Testing Requirements

Every meaningful feature must include appropriate tests.

### 15.1 Unit tests

Test:

- Domain invariants.
- State transitions.
- Validation.
- Error handling.
- Serialization.
- Permission decisions.
- Retry policies.
- Event transformations.

### 15.2 Integration tests

Test subsystem interactions.

Examples:

- Session creation and persistence.
- Turn submission and execution.
- Event persistence and replay.
- Approval creation and resolution.
- Worker registration and task assignment.
- Runtime cancellation.
- Client reconnection.
- Database migration.
- Parent-child agent orchestration.

### 15.3 Failure tests

Explicitly test:

- Daemon shutdown during execution.
- Worker crash.
- Database interruption.
- Provider timeout.
- Client disconnect.
- Duplicate event delivery.
- Expired worker lease.
- Failed approval resolution.
- Interrupted tool execution.
- Corrupted or incompatible persisted state.

### 15.4 Concurrency tests

Test simultaneous:

- Session attachments.
- Event subscriptions.
- Session updates.
- Approval requests.
- Worker claims.
- Cancellation requests.

Use the Rust concurrency tools and test strategies appropriate to the subsystem.

### 15.5 Acceptance tests

Every major feature must have observable acceptance criteria.

Do not consider a feature complete merely because its primary happy path works.

## 16. Documentation

Keep documentation synchronized with implementation.

Required documentation includes:

- README.
- Architecture overview.
- Component responsibilities.
- Crate dependency graph.
- Domain model.
- Session lifecycle.
- Runtime lifecycle.
- Event model.
- Protocol specification.
- Database schema.
- Configuration reference.
- Installation guide.
- Development guide.
- Testing guide.
- Deployment guide.
- Security model.
- Troubleshooting guide.
- Extension guide.

Public APIs must have useful Rust documentation comments.

Use examples where they improve understanding.

Update documentation whenever behavior or architecture changes.

## 17. AI Agent Implementation Workflow

Before starting a substantial task:

1. Read this file.
2. Read `CLAUDE.md` when operating under Claude Code.
3. Inspect the repository.
4. Read relevant architecture documentation.
5. Identify affected crates.
6. Identify relevant tests.
7. Produce an implementation plan.
8. Identify risks and compatibility implications.

For large tasks, divide work into independent workstreams.

Each workstream must have:

- Defined scope.
- Explicit deliverables.
- File ownership where practical.
- Dependencies.
- Acceptance criteria.
- Test requirements.

Do not delegate tightly coupled changes to multiple agents without coordinating ownership.

Before integrating subagent work:

- Inspect the changes.
- Check architectural consistency.
- Check public API consistency.
- Run formatting.
- Run linting.
- Run relevant tests.
- Resolve integration conflicts.

Never assume another agent's implementation is correct merely because it reports completion.

## 18. Git and Change Management

Use focused commits.

Prefer conventional commit messages.

Examples:

- `feat(runtime): add durable session execution`
- `fix(events): prevent duplicate replay delivery`
- `refactor(protocol): separate transport from application services`
- `test(worker): cover lease expiration`
- `docs(architecture): document runtime recovery`

Avoid unrelated changes in the same commit.

Do not overwrite user changes.

Do not force-push unless explicitly authorized.

Do not delete branches, worktrees, or user data without explicit authorization.

## 19. Required Quality Gates

Before declaring a change complete, run the applicable checks:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

Also run:

```bash
cargo check --workspace --all-targets --all-features
```

For changes involving concurrency or unsafe code, add the appropriate specialized checks.

For meaningful performance-sensitive changes, add benchmarks.

If a check cannot be run, state exactly why.

Never claim tests passed when they were not executed.

## 20. Definition of Done

A task is complete only when:

- The implementation meets the requested behavior.
- Existing architecture has been respected.
- Public interfaces are consistent.
- Error handling is implemented.
- Cancellation and lifecycle behavior are addressed.
- Tests cover important behavior.
- Relevant quality gates pass.
- Documentation is updated.
- No unrelated changes are introduced.
- Known limitations are documented.

A feature is not complete merely because it compiles.

## 21. Final Instruction

Build `craft` as a durable, extensible, protocol-first AI coding-agent platform.

Prioritize:

1. Correctness.
2. Clear architecture.
3. Durable state.
4. Reliable execution.
5. Security.
6. Observability.
7. Extensibility.
8. Performance.

Do not compromise the system's fundamental architecture for short-term implementation convenience.

When uncertain, inspect the code, identify the trade-offs, and choose the simplest design that preserves the long-term architecture.

## 22. Extensive Subagent Orchestration and Git Worktrees

Subagents and Git worktrees are first-class development tools in this project.

For substantial implementation tasks, use subagents extensively to parallelize investigation, design, implementation, testing, documentation, and review.

The objective is to maximize useful parallelism while maintaining architectural consistency, isolated changes, and reliable integration.

### 22.1 Default to Parallel Decomposition

For every substantial task, first determine whether it can be divided into independent workstreams.

Prefer parallel execution over having one agent sequentially implement every component when the work can be safely separated.

Potential workstreams include:

- Architecture and codebase investigation.
- Domain model design.
- Application-layer implementation.
- Infrastructure and persistence.
- Protocol and API implementation.
- Runtime and worker implementation.
- Provider integrations.
- Tool and MCP integrations.
- TUI implementation.
- Unit and integration tests.
- Security review.
- Documentation.
- Performance analysis.

Use multiple subagents when doing so meaningfully reduces implementation time or improves coverage.

Do not artificially parallelize trivial tasks.

### 22.2 Main Agent Responsibilities

The main agent is the technical lead and integration owner.

It MUST:

1. Understand the overall task.
2. Inspect the existing architecture.
3. Decompose the task into independent workstreams.
4. Define shared interfaces and contracts before parallel implementation.
5. Assign clear ownership to each subagent.
6. Create isolated Git worktrees for parallel implementation.
7. Monitor progress and resolve dependencies.
8. Review all subagent changes.
9. Integrate the completed work.
10. Run cross-component tests.
11. Resolve architectural inconsistencies.
12. Ensure documentation is updated.
13. Verify the final implementation against acceptance criteria.

Delegating implementation does not delegate architectural responsibility.

The main agent MUST NOT blindly trust subagent reports or merge their work without inspection.

### 22.3 Mandatory Git Worktrees for Parallel Implementation

When multiple agents are implementing changes concurrently, use separate Git worktrees.

Each implementation subagent MUST work in its own worktree and on its own branch.

Do not allow multiple implementation agents to modify the same working directory concurrently.

Do not rely on agents merely agreeing to edit different files in the same checkout when worktree isolation is available.

Recommended layout:

\`\`\`text
repository/
repository-wt/
    feature-domain/
    feature-storage/
    feature-protocol/
    feature-runtime/
    feature-tests/
\`\`\`

Use descriptive branch names:

\`\`\`text
feat/domain-model
feat/session-storage
feat/protocol-events
feat/runtime-supervision
test/session-recovery
docs/architecture
\`\`\`

Example setup:

\`\`\`bash
git worktree add ../craft-wt/feature-domain -b feat/domain-model
git worktree add ../craft-wt/feature-storage -b feat/session-storage
git worktree add ../craft-wt/feature-protocol -b feat/protocol-events
git worktree add ../craft-wt/feature-runtime -b feat/runtime-supervision
\`\`\`

Run each subagent with its assigned worktree as its working directory.

Every implementation subagent must:

- Inspect the assigned worktree before modifying it.
- Stay within its assigned scope.
- Commit its changes to its assigned branch.
- Avoid modifying files owned by another workstream.
- Avoid rebasing or force-pushing shared branches.
- Report its commit hashes.
- Report tests executed and their results.
- Identify any changes required from other workstreams.

### 22.4 Workstream Ownership

Before launching parallel implementation, establish an explicit ownership matrix.

For example:

| Workstream | Ownership | Deliverable |
|---|---|---|
| Domain | Domain crate | Entities, value objects, invariants |
| Storage | Storage crate | Repositories, migrations, persistence |
| Protocol | Protocol crate | Requests, responses, events, schemas |
| Runtime | Runtime crate | Lifecycle, supervision, scheduling |
| Testing | Test modules | Integration and regression tests |
| Documentation | docs/ | Architecture and usage documentation |

Avoid overlapping file ownership.

If two workstreams require changes to the same interface or file, the main agent must resolve the shared contract first.

When unavoidable overlap exists, designate one owner and require other agents to provide recommendations or patches rather than independently editing the same files.

### 22.5 Interface-First Parallel Development

Parallel implementation must not result in incompatible components.

Before delegating dependent workstreams, define the interfaces they will share.

Examples include:

- Domain entity definitions.
- Repository traits.
- Application service contracts.
- Protocol request and response types.
- Event schemas.
- Execution backend interfaces.
- Worker lifecycle contracts.
- Error types.

Where interfaces are not yet finalized, delegate investigation and design first.

Do not let multiple agents independently invent competing representations of the same concept.

The main agent is responsible for approving shared contracts.

### 22.6 Dependency-Aware Scheduling

Not all workstreams can begin simultaneously.

Construct a dependency graph before implementation.

For example:

\`\`\`text
Domain Model
    |
    +------> Storage
    |
    +------> Application Services
                 |
                 +------> Protocol
                 |
                 +------> Runtime
                              |
                              +------> TUI
                              |
                              +------> Integration Tests
\`\`\`

Use the following strategy:

1. Run independent investigations in parallel.
2. Finalize shared contracts.
3. Implement independent components concurrently.
4. Integrate foundational components.
5. Start dependent implementation workstreams.
6. Run cross-component integration tests.
7. Perform independent review.

Do not block independent investigation while waiting for unrelated implementation.

### 22.7 Subagent Task Specifications

Every delegated implementation task must include:

- Task objective.
- Relevant project context.
- Assigned worktree path.
- Assigned Git branch.
- Files and crates owned.
- Files and crates outside its scope.
- Required interfaces.
- Dependencies on other workstreams.
- Explicit acceptance criteria.
- Required tests.
- Documentation requirements.
- Expected commit strategy.

Subagents must not expand their scope without informing the main agent.

If a subagent discovers an architectural issue outside its scope, it should report the finding rather than independently changing unrelated components.

### 22.8 Continuous Integration of Workstreams

Do not wait until every subagent has completed before discovering integration problems.

As workstreams complete:

1. Inspect their changes.
2. Review their commits.
3. Check interface compatibility.
4. Run targeted tests.
5. Integrate independent completed work.
6. Identify conflicts early.
7. Notify dependent workstreams of interface changes.

Prefer integrating small, coherent changes over accumulating large, unreviewed branches.

The main agent should maintain a clear record of:

- Active workstreams.
- Assigned agents.
- Worktree paths.
- Branch names.
- Dependencies.
- Completion status.
- Commit hashes.
- Integration status.

### 22.9 Git Integration Rules

Before integrating a worktree branch:

\`\`\`bash
git status --short
git log --oneline -5
git diff <base-branch>...<feature-branch> --stat
\`\`\`

Inspect the actual diff, not just the commit message.

After integration:

- Verify the expected files changed.
- Resolve conflicts deliberately.
- Run relevant tests.
- Run formatting and linting.
- Confirm no unrelated changes were introduced.

Use merge commits or cherry-picks according to the project's integration strategy.

Never overwrite another workstream's changes to resolve a conflict without understanding the intended behavior.

### 22.10 Shared Repository and Cargo Workspace Considerations

Git worktrees have separate working directories but share the underlying Git object database.

Be careful with shared Cargo build artifacts.

When multiple agents compile concurrently, use a shared or explicitly configured Cargo target directory only if concurrent access is supported by the environment.

Otherwise, assign separate target directories:

\`\`\`bash
CARGO_TARGET_DIR=/tmp/craft-target-domain cargo test
\`\`\`

Avoid concurrent modifications to:

- Cargo.lock.
- Workspace Cargo.toml.
- Shared protocol schemas.
- Database migration ordering.
- Generated source files.
- Shared configuration files.

Assign a single owner for these files whenever practical.

Dependency changes must be communicated to the main agent.

The main agent is responsible for reconciling workspace-level dependency changes and validating the final Cargo.lock.

### 22.11 Independent Review Subagents

For substantial features, use independent review subagents after implementation.

Review workstreams should examine:

**Architecture Review**
- Dependency direction.
- Separation of concerns.
- Domain boundaries.
- Public interface design.
- Duplication and unnecessary abstractions.

**Correctness Review**
- State transitions.
- Error handling.
- Concurrency.
- Cancellation.
- Recovery behavior.
- Data consistency.

**Security Review**
- Permission enforcement.
- Filesystem boundaries.
- Command execution.
- Credential handling.
- Authentication and authorization.
- Untrusted input handling.

**Testing Review**
- Missing acceptance criteria.
- Missing edge cases.
- Failure injection.
- Concurrency scenarios.
- Integration coverage.

Review agents should report findings with file paths, relevant code references, severity, and recommended fixes.

Review agents should not independently rewrite the implementation unless explicitly assigned.

### 22.12 Worktree Cleanup

Do not remove a worktree while its agent is still working.

After successful integration:

1. Confirm all required commits are integrated.
2. Confirm no uncommitted changes remain.
3. Confirm no valuable unmerged work remains.
4. Notify the relevant agent that its worktree can be retired.
5. Remove the worktree.
6. Delete the feature branch only when safe and appropriate.

Example:

\`\`\`bash
git worktree list
git worktree remove ../craft-wt/feature-domain
\`\`\`

Never use forced worktree removal to bypass uncommitted changes without explicit authorization.

Do not remove worktrees belonging to unrelated user work.

### 22.13 Failure and Recovery

If a subagent fails, becomes unavailable, or produces incomplete work:

1. Inspect its worktree.
2. Inspect its Git status.
3. Inspect its commits and uncommitted changes.
4. Preserve useful work.
5. Identify the incomplete requirements.
6. Reassign the remaining work to another agent or the main agent.

Do not delete a failed agent's worktree before inspecting it.

If an implementation branch becomes incompatible with the current architecture, stop dependent work and resolve the incompatibility before proceeding.

### 22.14 Final Integration Gate

A task involving multiple workstreams is not complete until the main agent has:

- Integrated all required changes.
- Reviewed all relevant commits.
- Verified shared interfaces.
- Checked dependency direction.
- Checked for duplicate implementations.
- Checked database migrations.
- Checked protocol compatibility.
- Run workspace formatting.
- Run workspace linting.
- Run workspace tests.
- Reviewed security implications.
- Updated documentation.
- Verified every acceptance criterion.

A subagent reporting completion does not constitute task completion.

Only the main agent may declare the overall task complete.

### 22.15 Operating Principle

Use subagents aggressively for independent work.

Use Git worktrees to isolate parallel implementation.

Use explicit contracts to coordinate components.

Use continuous integration to detect incompatibilities early.

Use independent reviewers to challenge implementation quality.

The goal is to achieve the development throughput of a coordinated engineering team without sacrificing the architectural integrity, correctness, and maintainability of craft.
