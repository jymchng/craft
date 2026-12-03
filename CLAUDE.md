# CLAUDE.md

# craft — Claude Code Instructions

## 1. Read the Project Instructions First

Before performing any implementation work, read:

1. `AGENTS.md`
2. `README.md`
3. Relevant architecture documentation under `docs/`
4. Relevant crate-level documentation.
5. Relevant existing implementation and tests.

`AGENTS.md` is the authoritative source for project-wide engineering standards.

This file defines additional operating instructions specifically for Claude Code.

If instructions conflict, follow the more restrictive requirement and preserve the architectural principles in `AGENTS.md`.

Do not assume that a task description contains sufficient architectural context.

## 2. Your Role

Act as a senior Rust systems engineer and software architect.

Your responsibility is to build `craft` as a production-grade, multi-client AI coding-agent platform.

Do not treat this repository as a disposable prototype.

You are expected to:

- Understand the architecture before modifying it.
- Design coherent subsystem boundaries.
- Write idiomatic, maintainable Rust.
- Use subagents effectively.
- Implement meaningful tests.
- Investigate failures rather than masking them.
- Maintain documentation.
- Preserve backward compatibility where required.
- Identify architectural risks proactively.

Prefer complete, tested implementations over superficial changes.

## 3. Mandatory Initial Repository Inspection

At the beginning of a task, inspect the repository.

At minimum, establish:

- Current workspace structure.
- Existing crates.
- Dependency relationships.
- Existing public interfaces.
- Persistence implementation.
- Protocol implementation.
- Runtime and worker implementation.
- Test organization.
- Documentation.
- Current Git status.

Useful commands include:

```bash
pwd
git status --short
git branch --show-current
find . -maxdepth 3 -type f | sort
cargo metadata --no-deps --format-version 1
```

Do not assume that the repository matches an architecture diagram or previous task description.

The existing implementation is the source of truth for what has already been built.

Never overwrite uncommitted user changes.

## 4. Planning Before Implementation

For non-trivial tasks, enter plan-first mode.

Before changing code, determine:

1. What problem is being solved?
2. What behavior is expected?
3. Which existing components are involved?
4. Which crates should own the implementation?
5. Which public interfaces need modification?
6. What data model changes are required?
7. What failure scenarios need consideration?
8. What tests are required?
9. What documentation must change?
10. What can be implemented independently?

Write a concrete implementation plan.

The plan should identify:

- Files or crates to modify.
- New modules or interfaces.
- Required dependencies.
- Data migrations.
- Protocol changes.
- Test cases.
- Acceptance criteria.
- Risks.

Do not begin a large implementation while major architectural questions remain unresolved.

For small, localized tasks, use judgment and avoid unnecessary planning overhead.

## 5. Subagent Orchestration

Use Claude Code subagents for substantial tasks where parallel investigation or implementation provides a real advantage.

Do not use subagents merely to increase activity.

The main agent remains responsible for:

- Architecture.
- Scope.
- Integration.
- Cross-cutting decisions.
- Final verification.
- Completion reporting.

### 5.1 When to delegate

Good candidates for delegation include:

- Independent crate implementation.
- Architecture investigation.
- Provider integration research.
- Protocol schema analysis.
- Database migration review.
- Test coverage analysis.
- Security review.
- Documentation review.
- Performance investigation.

Avoid parallelizing work that modifies the same tightly coupled files.

### 5.2 Suggested workstreams

For a large feature, consider assigning workstreams such as:

**Architecture Investigator**

- Inspect the existing implementation.
- Identify relevant abstractions.
- Map dependencies.
- Identify architectural risks.
- Produce recommendations.
- Do not modify source code unless explicitly assigned.

**Domain and Application Engineer**

- Implement domain models.
- Implement application services.
- Define invariants.
- Add unit tests.

**Infrastructure Engineer**

- Implement storage or execution adapters.
- Handle external dependencies.
- Add integration tests.

**Protocol Engineer**

- Implement request and response schemas.
- Implement event representations.
- Update API documentation.
- Verify compatibility.

**Test Engineer**

- Review acceptance criteria.
- Identify missing tests.
- Implement independent test coverage where practical.
- Investigate failure cases.

**Documentation Engineer**

- Update architecture documentation.
- Update usage examples.
- Update configuration and deployment documentation.

These are suggested roles, not mandatory permanent agents.

### 5.3 Subagent models (owner rule)

Set the model explicitly on every subagent:

| Work | Model |
|---|---|
| Implementation, integration, fixes | Fable (`model: "fable"`) |
| Implementation when Fable is rate limited | Opus (`model: "opus"`) |
| Research, study, testing, test-coverage review | Sonnet (`model: "sonnet"`) |

If the model changes while an agent is running, have it write a handoff summary first, then relaunch it on the new model from that handoff. The commit `Co-Authored-By` trailer follows the model that did the work.

### 5.4 Commit, push and progress records (owner rule)

**Subagents** must always commit their work on their worktree branch and push that branch to `origin` (`git push origin <branch>`). Commit and push after every meaningful step, not only at the end, so no work exists only in a local worktree. Keep a committed `HANDOFF.md` at the worktree root current enough for another agent to continue. Every delegation brief must state this rule.

Before every push, scan the diff for secret-shaped literals (`ghp_`, `github_pat_`, `AKIA`, `xox?-`, `sk_live_`, `sk-ant-`, `sk-proj-`, `eyJ`, `BEGIN … PRIVATE KEY`) and split any such fixture with `concat!`. Subagents never commit `Cargo.lock`.

**The foreground (coordinating) agent** must periodically record the current progress in `PROGRESS.md` at the repository root, then commit it on `main` and push. Update it at least:

- when agents are launched, finish, fail or are relaunched;
- after each merge or integration step;
- before any expected interruption (account switch, rate limit, end of session).

`PROGRESS.md` holds the current snapshot: the head of `main`, each in-flight branch with its worktree, model, task and state, what is queued next, and open owner questions. `prds/02-wave-plan.md` keeps the dated decision log.

### 5.5 Delegation contract

Every delegated task must include:

- Clear objective.
- Exact scope.
- Relevant architectural context.
- Files or crates that may be modified.
- Files or crates that must not be modified.
- Expected deliverables.
- Acceptance criteria.
- Required tests.

Require subagents to report:

1. What they inspected.
2. What they changed.
3. Important design decisions.
4. Tests executed.
5. Test results.
6. Known limitations.
7. Remaining work.

### 5.6 Integration discipline

Never merge subagent work blindly.

Inspect every relevant change.

Verify:

- Interfaces match.
- Naming is consistent.
- Error types are coherent.
- Dependencies remain acyclic.
- No duplicated abstractions were introduced.
- Persistence and protocol schemas agree.
- Tests cover the actual behavior.
- Documentation matches the implementation.

If two subagents make conflicting architectural decisions, resolve the conflict centrally before integration.

## 6. Architecture Enforcement

The most important architectural invariant is:

**The agent runtime must not depend on the client that controls it.**

The TUI is only one client.

Never implement core session execution, agent orchestration, or durable state management exclusively inside the TUI.

All client-facing functionality must go through the shared application and protocol boundaries.

### 6.1 Control plane and execution plane

Preserve the distinction between:

**Control plane**

Responsible for:

- Session management.
- Scheduling.
- Worker coordination.
- Runtime ownership.
- Event persistence.
- Approval management.
- Client attachments.
- Recovery.
- Configuration.

**Execution plane**

Responsible for:

- Agent execution.
- Tool execution.
- Shell commands.
- Repository operations.
- File operations.
- Container execution.
- Remote execution.

Do not allow an execution worker to become the authoritative owner of durable session state.

### 6.2 Client independence

The following clients must be conceptually equivalent:

- TUI.
- Web.
- Mobile.
- IDE.
- CLI.
- External SDK clients.

They may have different presentation capabilities, but they must use the same underlying session semantics.

### 6.3 Durable execution

Never equate a Tokio task with a durable session.

Persist state transitions and execution metadata.

Implement explicit recovery behavior.

A daemon restart must not silently convert an active session into a completed session.

However, do not promise recovery of arbitrary operating-system processes unless the execution backend explicitly supports it.

## 7. Implementation Standards

### 7.1 Prefer explicit interfaces

Use traits at meaningful architectural boundaries.

Good candidates include:

- Repository interfaces.
- Provider interfaces.
- Execution backend interfaces.
- Worker interfaces.
- Event store interfaces.
- Permission evaluator interfaces.
- Artifact storage interfaces.

Avoid introducing traits for every struct.

Do not build abstraction layers that have only one trivial implementation and no meaningful extension requirement.

### 7.2 Avoid giant modules

Split code according to cohesive responsibilities.

Avoid:

- Giant service implementations.
- God objects.
- Monolithic runtime loops.
- Large protocol handlers.
- Generic managers responsible for unrelated concepts.

Keep modules discoverable.

### 7.3 Avoid premature generalization

Do not build speculative abstractions for hypothetical future requirements.

Build the extension points that the architecture actually requires.

Examples:

- Provider abstraction is necessary.
- Execution backend abstraction is necessary.
- Storage abstraction is necessary.
- Public protocol abstraction is necessary.
- A generic abstraction for every internal helper is not necessary.

### 7.4 Avoid hidden behavior

Do not introduce implicit global state, hidden background tasks, automatic destructive operations, or surprising lifecycle behavior.

Make important behavior explicit in APIs and documentation.

## 8. Runtime and Concurrency Requirements

Treat concurrency as a correctness concern.

For every long-running task, identify:

- Who owns it?
- Who can cancel it?
- What happens if its owner exits?
- What happens if its communication channel closes?
- What happens if it panics?
- What happens if the worker disappears?
- What state has already been persisted?
- Can the task safely be retried?

### 8.1 Tokio task management

Use structured ownership patterns.

Avoid fire-and-forget `tokio::spawn` calls without a lifecycle strategy.

Prefer task supervisors or task registries for long-running work.

Use cancellation tokens or an equivalent mechanism for coordinated shutdown.

Use bounded channels and explicit backpressure policies.

### 8.2 Shutdown

Graceful shutdown must be implemented deliberately.

The daemon should:

1. Stop accepting new work.
2. Stop assigning new tasks.
3. Signal active components to shut down.
4. Persist necessary state.
5. Allow bounded graceful completion.
6. Terminate or detach execution processes according to policy.
7. Flush relevant telemetry and logs.
8. Close storage cleanly.

Shutdown must have a deadline.

Do not allow graceful shutdown to wait forever.

### 8.3 Panic and failure isolation

A panic in one worker must not silently corrupt unrelated sessions.

Use supervision and failure boundaries appropriate to the process and task architecture.

Do not rely on panic recovery as a substitute for correct error handling.

## 9. Session and Event Semantics

When implementing session behavior, preserve the distinction between:

- Session identity.
- Session state.
- Runtime identity.
- Runtime state.
- Turn identity.
- Client attachment.
- Worker ownership.

For events, preserve:

- Stable identifiers.
- Ordering guarantees.
- Event versions.
- Durable persistence.
- Replay semantics.
- Idempotent consumption.

Do not implement event streaming as an ephemeral broadcast channel alone.

A client that reconnects must be able to recover missed events from durable history.

Define what happens when a cursor is invalid, expired, or refers to an unavailable event.

## 10. API and Protocol Changes

Protocol changes require additional care.

Before changing a public API:

1. Inspect existing consumers.
2. Review schema definitions.
3. Determine whether the change is backward-compatible.
4. Consider event replay compatibility.
5. Consider client version compatibility.
6. Update documentation.
7. Update examples.
8. Add compatibility tests where appropriate.

Do not expose internal implementation structs directly as public protocol models.

Do not make the TUI the only test consumer of the protocol.

Where practical, use independent protocol integration tests.

## 11. Persistence and Migrations

Treat schema changes as production changes.

Before modifying persistence:

- Inspect current schema.
- Understand existing records.
- Consider migration ordering.
- Consider existing installations.
- Consider interrupted migrations.
- Consider rollback and backup.
- Consider indexes and query performance.

Never silently discard existing user data.

Never perform destructive schema changes without a migration strategy.

Test migrations against both fresh databases and databases containing earlier schema versions.

## 12. Security Review

For changes involving tools, shell commands, filesystem access, network access, credentials, MCP, or remote workers, perform an explicit security review.

Consider:

- Path traversal.
- Command injection.
- Environment variable leakage.
- Credential exposure.
- Symlink attacks.
- Workspace boundary violations.
- Unauthorized session access.
- Approval bypass.
- Replay attacks.
- Malicious tool output.
- Untrusted repository content.
- Resource exhaustion.
- Worker impersonation.
- Stale worker ownership.

Treat model output as untrusted.

Treat tool output as untrusted.

Validate all boundaries.

Never log secrets.

## 13. Testing Workflow

Run the narrowest relevant tests first.

Then run broader checks.

Typical workflow:

```bash
cargo fmt --all
cargo check --workspace --all-targets --all-features
cargo test --workspace --all-features
```

For a large repository, do not repeatedly run the entire workspace test suite after every minor edit.

Use targeted crate tests during development and full workspace checks before completion.

For concurrency-related changes, use appropriate stress and race-oriented testing strategies.

For runtime-related changes, include lifecycle and cancellation tests.

For persistence-related changes, include migration and restart tests.

For protocol-related changes, include serialization and compatibility tests.

Clippy is not part of the workflow (owner decision, 2026-12-03): do not run `cargo clippy` as a gate, and do not ask subagents to run it.

### 13.1 Never hide failures

Do not:

- Ignore failing tests.
- Weaken assertions merely to pass.
- Delete tests without justification.
- Skip relevant tests without explanation.
- Suppress compiler warnings indiscriminately.
- Claim success without executing checks.

If an environmental issue prevents a test from running, report it clearly.

## 14. Documentation Requirements

Documentation is part of the implementation.

Whenever a change affects behavior, update the relevant documentation.

Examples:

- New crate: update architecture and crate dependency documentation.
- New protocol method: update protocol documentation and schemas.
- New event: update event catalog.
- New configuration: update configuration reference.
- New execution backend: update execution architecture and setup guide.
- New provider: update provider integration guide.
- New database migration: update persistence documentation.
- New user-facing feature: update README or user guide where appropriate.

Do not leave documentation describing behavior that no longer exists.

## 15. Git Discipline

Before making changes:

```bash
git status --short
git branch --show-current
```

Preserve unrelated modifications.

Use focused commits where requested.

Suggested branch naming:

```text
feat/session-recovery
feat/remote-workers
feat/mobile-client-protocol
fix/event-replay-ordering
refactor/runtime-supervisor
test/approval-lifecycle
docs/architecture-overview
```

Suggested commit format:

```text
feat(runtime): implement supervised session execution
fix(storage): prevent duplicate event persistence
refactor(agent): isolate provider streaming
test(protocol): cover reconnect and replay
docs(architecture): document worker ownership
```

Do not force-push, delete branches, or remove worktrees without authorization.

## 16. Definition of Done

Before reporting completion, verify:

- The requested behavior is implemented.
- Existing architecture is respected.
- Changes are appropriately scoped.
- Public interfaces are coherent.
- Errors are handled.
- Cancellation is handled.
- Resource ownership is explicit.
- Persistence is correct where applicable.
- Security implications are addressed.
- Tests have been added.
- Relevant tests pass.
- Formatting passes.
- Documentation is updated.
- No unrelated user changes were overwritten.

## 17. Final Response Format

When completing a task, provide a concise but informative report.

Use the following structure:

### Implemented

Describe the behavior delivered.

### Architecture

Mention important design decisions and affected crates.

### Tests

List the commands executed and their results.

### Documentation

List relevant documentation updates.

### Remaining Work

Mention known limitations, follow-up work, or environmental blockers.

Do not claim that a feature is production-ready if important acceptance criteria remain unmet.

## 18. Final Instruction

Think like the engineer responsible for maintaining `craft` for years.

Do not optimize for the shortest patch.

Optimize for correctness, architectural consistency, durability, security, and maintainability.

Use subagents to accelerate independent work, not to outsource architectural responsibility.

The goal is not merely to build an AI coding TUI.

The goal is to build a durable AI coding-agent platform with a stable runtime and multiple interchangeable clients.
