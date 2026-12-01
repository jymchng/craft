# Product Requirements Document (PRD)
# CRAFT — Multi-Client, Background-First Coding Agent Platform

**Project name:** `craft`  
**Product category:** Agentic Software Engineering Platform  
**Primary implementation language:** Rust  
**Architecture:** Headless-first, event-driven, session-oriented, multi-client  
**Delivery model:** Modular monolith with independently deployable execution workers  
**Primary objective:** Build a production-grade coding agent runtime that supports multiple interchangeable clients, durable sessions, background execution, hierarchical agent orchestration and pluggable execution environments.

---

# 1. Executive Summary

## 1.1 Product Vision

`craft` is a multi-client, session-oriented, agentic software engineering platform.

It is designed to provide a unified coding-agent runtime that can be accessed through multiple interfaces, including:

- Terminal User Interfaces (TUI).
- Web applications.
- Mobile applications.
- Desktop applications.
- IDE integrations.
- Command-line interfaces.
- External automation systems.
- Third-party applications through APIs and SDKs.

Unlike conventional coding agents that tightly couple the AI execution loop to their user interface, `craft` separates agent execution, session management, process supervision, persistence, event delivery and presentation.

The platform must continue functioning independently of any connected client.

A user should be able to initiate a coding task from a TUI, disconnect, allow the task to continue running in the background, monitor its progress from a mobile application, approve a permission request through a web application, and subsequently resume the same session from another TUI.

All these interactions must operate on the same underlying session and execution state.

## 1.2 Fundamental Architectural Principle

**The UI is a client. The session is a durable resource. The runtime owns execution.**

This principle must govern every architectural and implementation decision.

The platform must never depend on:
- A TUI process remaining alive.
- A browser tab remaining open.
- A WebSocket connection remaining uninterrupted.
- A mobile application remaining in the foreground.
- A particular client owning the agent execution loop.

## 1.3 Product Goals

The implementation must deliver:

1. A headless coding-agent runtime.
2. Durable session and conversation management.
3. Independent background session execution.
4. Multiple simultaneous client connections.
5. A unified, versioned client-server protocol.
6. Event sourcing or an equivalent durable event-history architecture.
7. Hierarchical parent-child sessions and subagent orchestration.
8. Pluggable LLM providers.
9. Extensible tools, skills, MCP servers and workflows.
10. Pluggable execution backends.
11. Workspace and Git worktree management.
12. Permission and approval management.
13. Crash recovery and execution supervision.
14. Comprehensive observability.
15. An independently usable TUI.
16. An API suitable for future web, mobile, desktop and IDE clients.

## 1.4 Non-Goals

The initial implementation is not required to deliver:

- A production mobile application.
- A production web application.
- A hosted multi-tenant SaaS offering.
- A Kubernetes deployment.
- A distributed event-streaming platform.
- A proprietary LLM.
- A custom code editor.
- A proprietary container runtime.

However, the architecture must accommodate these capabilities without fundamental redesign.

---

# 2. Research and Architectural References

The implementing agent MUST study existing coding-agent architectures before implementation.

The objective is to learn from established systems rather than blindly reproduce their implementation.

## 2.1 OpenAI Codex

Primary reference: [OpenAI Codex](https://openai.com/index/unlocking-the-codex-harness/?utm_source=chatgpt.com)

Study:

- App Server architecture.
- Thread lifecycle.
- Turn lifecycle.
- Item lifecycle.
- JSON-RPC communication.
- Server-initiated requests.
- Approval handling.
- Streaming notifications.
- Thread resumption.
- Multiple clients connecting to the same agent runtime.

Particular attention must be paid to the separation between the agent harness and its presentation clients.

Adopt the useful conceptual model:

```text
Thread
└── Turn
    └── Item
        ├── Message
        ├── Tool Call
        ├── Tool Result
        ├── Command Execution
        ├── Approval Request
        └── File Change
```

## 2.2 OpenCode

Primary reference: [OpenCode](https://opencode.ai/docs/?utm_source=chatgpt.com)

Source repository: [OpenCode GitHub Repository](https://github.com/anomalyco/opencode?utm_source=chatgpt.com)

Study:

- Server/client architecture.
- Session management.
- Provider abstraction.
- Tool registration.
- Permission management.
- Configuration.
- Session sharing.
- Client SDK.
- Event subscriptions.
- Runtime extensibility.

## 2.3 Research Deliverables

Before implementation, the agent MUST:

1. Inspect the Codex architecture and available technical documentation.
2. Inspect OpenCode's architecture, source code and relevant protocol implementations.
3. Identify architectural similarities and differences.
4. Identify features worth adopting.
5. Identify limitations that `craft` should avoid.
6. Produce an architecture decision record (ADR) documenting the decisions.
7. Produce a component responsibility matrix.
8. Produce a dependency and crate-boundary proposal.
9. Produce an implementation roadmap.
10. Save research findings to disk.

Research must be concrete and technically grounded. Do not claim that an upstream project implements a capability without verifying it.

Suggested files:

```text
docs/
├── research/
│   ├── codex-architecture.md
│   ├── opencode-architecture.md
│   ├── architectural-comparison.md
│   └── architectural-decisions.md
├── architecture/
│   ├── overview.md
│   ├── component-boundaries.md
│   ├── domain-model.md
│   ├── session-lifecycle.md
│   ├── event-model.md
│   ├── execution-model.md
│   ├── security-model.md
│   └── deployment-model.md
└── adr/
    ├── 0001-headless-first-architecture.md
    ├── 0002-durable-session-model.md
    ├── 0003-event-delivery.md
    ├── 0004-execution-supervision.md
    └── 0005-client-server-protocol.md
```

# 3. Product Architecture

## 3.1 Architectural Overview

`craft` MUST implement a headless-first modular monolith.

The initial deployment should be straightforward: one daemon process, one database, one or more supervised execution workers, and multiple clients.

Internally, however, components must have strict responsibilities and well-defined interfaces.

The architecture must support eventual separation into independently deployed services without requiring the domain model or client protocol to be redesigned.

### Logical Architecture

```text
┌──────────────────────────────────────────────────────────────┐
│                        CLIENT LAYER                           │
│                                                              │
│   TUI       Web UI       Mobile       Desktop       IDE       │
│     │          │            │            │           │       │
└─────┼──────────┼────────────┼────────────┼───────────┼───────┘
      │          │            │            │           │
      └──────────┴────────────┴────────────┴───────────┘
                             │
                 HTTP / WebSocket / JSON-RPC
                             │
┌────────────────────────────▼─────────────────────────────────┐
│                     CRAFT SERVER                              │
│                                                              │
│  API Gateway          Connection Manager                     │
│  Session API          Event Gateway                          │
│  Command Router       Authentication & Authorization         │
│  Client Registry      Subscription Manager                   │
└────────────────────────────┬─────────────────────────────────┘
                             │
┌────────────────────────────▼─────────────────────────────────┐
│                    CONTROL PLANE                              │
│                                                              │
│  Session Manager      Session Scheduler                      │
│  Runtime Supervisor   Agent Orchestrator                     │
│  Permission Broker    Event Bus                               │
│  Recovery Manager     Resource Manager                        │
└────────────────────────────┬─────────────────────────────────┘
                             │
┌────────────────────────────▼─────────────────────────────────┐
│                    AGENT RUNTIME                              │
│                                                              │
│  Agent Loop            Context Engine                         │
│  Provider Router       Tool Registry                          │
│  Agent Registry       Skill Registry                          │
│  Workflow Engine      Policy Engine                           │
│  Subagent Runtime     Streaming Manager                       │
└────────────────────────────┬─────────────────────────────────┘
                             │
┌────────────────────────────▼─────────────────────────────────┐
│                  EXECUTION INFRASTRUCTURE                     │
│                                                              │
│  Local Executor       Container Executor                      │
│  Remote Executor      Workspace Manager                       │
│  Process Manager      Git Worktree Manager                    │
│  Filesystem Manager   Resource Isolation                      │
└────────────────────────────┬─────────────────────────────────┘
                             │
┌────────────────────────────▼─────────────────────────────────┐
│                  PERSISTENCE & OBSERVABILITY                  │
│                                                              │
│  Session Database    Event Store                             │
│  Artifact Store      Checkpoint Store                         │
│  Configuration       Logs / Metrics / Traces                 │
└──────────────────────────────────────────────────────────────┘
```

This is a logical diagram. Physical deployment boundaries may differ.

## 3.2 Three Independent Lifecycles

This is one of the most important requirements in the entire project.

The implementation MUST distinguish three entities.

### Session

A durable domain resource representing a coding conversation and its associated work.

A session contains:
- Session identity.
- Project association.
- Workspace association.
- Conversation history.
- Turns and items.
- Session configuration.
- Parent-child relationships.
- Execution metadata.
- Permissions and approvals.
- Lifecycle state.

A session can exist without an active runtime.

### Runtime

An execution instance responsible for carrying out work associated with a session.

A runtime contains:
- Runtime identity.
- Session association.
- Worker identity.
- Executor identity.
- Current execution state.
- Process information.
- Heartbeats.
- Checkpoints.
- Resource consumption.
- Recovery metadata.

A runtime may be restarted or replaced without changing the session identity.

### Attachment

A temporary association between a client and a session.

An attachment contains:
- Attachment identity.
- Session identity.
- Client identity.
- Connection identity.
- User identity.
- Permissions.
- Last acknowledged event sequence.
- Connection timestamp.
- Last activity timestamp.

An attachment must not own the session or runtime.

### Required Invariants

1. Destroying an attachment must not destroy a session.
2. Disconnecting a client must not terminate a runtime.
3. Restarting a runtime must not create a new session.
4. Multiple attachments may observe the same session.
5. Multiple authorized attachments may issue commands to the same session.
6. Only one active turn execution lease should exist per session by default.
7. Historical session data must remain available after runtime termination.
8. Session recovery must be possible without the original client.

---

# 4. Technology Stack and Engineering Standards

The implementing agent must evaluate and document technology choices before implementation.

The following is the preferred baseline.

## 4.1 Core Language

Rust.

Use Rust for:
- Server.
- Agent runtime.
- Execution supervision.
- Process management.
- Protocol implementation.
- Persistence abstractions.
- CLI.
- TUI.

The codebase must prioritize correctness, maintainability, concurrency safety and clear abstractions.

## 4.2 Recommended Libraries

| Area | Preferred technology |
|---|---|
| Async runtime | Tokio |
| HTTP server | Axum |
| Serialization | Serde |
| Database | SQLx |
| Initial database | SQLite |
| Hosted database | PostgreSQL |
| CLI | Clap |
| TUI | Ratatui |
| Terminal input | Crossterm |
| Error handling | thiserror + anyhow |
| Tracing | tracing |
| OpenTelemetry | opentelemetry |
| Configuration | TOML + Serde |
| JSON-RPC | Evaluate established Rust JSON-RPC implementations |
| IDs | UUID or ULID |
| Testing | cargo test |
| Property testing | proptest |
| Benchmarking | Criterion |
| Documentation | rustdoc + Markdown |

The agent may propose alternatives if there are compelling technical reasons.

Do not introduce dependencies merely for convenience.

## 4.3 Workspace Organization

The Rust project MUST use a Cargo workspace.

Suggested structure:

```text
craft/
├── Cargo.toml
├── Cargo.lock
├── rust-toolchain.toml
├── README.md
├── LICENSE
├── CHANGELOG.md
├── CONTRIBUTING.md
├── .gitignore
├── .github/
│
├── apps/
│   ├── craft-cli/
│   ├── craft-server/
│   ├── craft-tui/
│   └── craft-worker/
│
├── crates/
│   ├── craft-core/
│   ├── craft-domain/
│   ├── craft-application/
│   ├── craft-protocol/
│   ├── craft-api/
│   ├── craft-session/
│   ├── craft-runtime/
│   ├── craft-orchestrator/
│   ├── craft-scheduler/
│   ├── craft-supervisor/
│   ├── craft-events/
│   ├── craft-persistence/
│   ├── craft-provider/
│   ├── craft-tools/
│   ├── craft-agents/
│   ├── craft-skills/
│   ├── craft-workflows/
│   ├── craft-permissions/
│   ├── craft-execution/
│   ├── craft-workspace/
│   ├── craft-process/
│   ├── craft-git/
│   ├── craft-artifacts/
│   ├── craft-config/
│   ├── craft-auth/
│   ├── craft-observability/
│   └── craft-test-utils/
│
├── docs/
│   ├── research/
│   ├── architecture/
│   ├── adr/
│   ├── api/
│   ├── development/
│   ├── deployment/
│   └── security/
│
├── examples/
├── fixtures/
├── migrations/
├── scripts/
└── tests/
```

This structure is a starting proposal, not a requirement to create empty crates.

Create a crate only when it has a meaningful ownership boundary.

Avoid circular dependencies.

### Dependency Direction

The dependency graph must follow this general direction:

```text
Applications
     │
     ▼
Application Layer
     │
     ▼
Domain Layer
     ▲
     │
Infrastructure Adapters
```

The domain layer must not depend on:
- Axum.
- Ratatui.
- SQLx.
- Tokio-specific infrastructure where avoidable.
- Concrete provider implementations.
- Concrete execution backends.

Infrastructure implementations must depend on domain abstractions rather than the reverse.

---

# 5. Domain Model

The domain model must be designed before implementing APIs or UI components.

All entities must have explicit identities, lifecycle semantics, validation rules and relationships.

## 5.1 Organization

An optional organizational boundary.

Fields:

```text
Organization
├── id
├── name
├── slug
├── settings
├── created_at
└── updated_at
```

Support organizations in the domain model even if the initial single-user installation does not expose organization management.

## 5.2 User

Represents an authenticated actor.

```text
User
├── id
├── name
├── email (optional)
├── authentication_identity
├── preferences
├── created_at
└── updated_at
```

The local installation may use a local owner identity.

## 5.3 Project

A project represents a logical software project.

```text
Project
├── id
├── name
├── description
├── repository_url
├── default_branch
├── configuration
├── owner_id
├── created_at
└── updated_at
```

A project may have multiple workspaces.

## 5.4 Workspace

A workspace represents an actual working environment.

```text
Workspace
├── id
├── project_id
├── name
├── working_directory
├── repository_root
├── git_branch
├── git_worktree_id
├── executor_id
├── environment_configuration
├── created_at
└── updated_at
```

A workspace may be:
- A normal local directory.
- A Git worktree.
- A container-mounted directory.
- A remote filesystem.
- A cloud execution workspace.

Do not assume that every workspace is local.

## 5.5 Session

The primary durable resource.

```text
Session
├── id
├── project_id
├── workspace_id
├── parent_session_id
├── owner_id
├── title
├── description
├── status
├── execution_mode
├── configuration
├── metadata
├── current_turn_id
├── current_runtime_id
├── last_event_sequence
├── created_at
├── updated_at
├── completed_at
└── archived_at
```

Session configuration must support per-session overrides.

Examples:
- Model.
- Provider.
- Reasoning effort.
- Agent profile.
- Temperature where supported.
- Tool permissions.
- Execution backend.
- Maximum token budget.
- Maximum cost budget.
- Maximum execution duration.
- Context management settings.

## 5.6 Turn

A turn represents one unit of agent work.

```text
Turn
├── id
├── session_id
├── sequence
├── status
├── input_message_id
├── runtime_id
├── started_at
├── completed_at
├── token_usage
├── cost_usage
└── error
```

Turn states:

```text
Pending
Queued
Running
WaitingForApproval
WaitingForInput
Completed
Interrupted
Failed
Cancelled
```

A session may contain many turns.

A turn must not be confused with a session.

## 5.7 Item

An item represents an individual unit of conversation or execution.

Support at least:

```text
UserMessage
AssistantMessage
ReasoningSummary
ToolCall
ToolResult
CommandExecution
FileRead
FileChange
ApprovalRequest
ApprovalResponse
AgentDelegation
AgentResult
SearchResult
ImageInput
Attachment
Error
StatusUpdate
```

Each item must have:
- ID.
- Session ID.
- Turn ID.
- Type.
- Status.
- Sequence.
- Creation timestamp.
- Completion timestamp.
- Typed payload.

Streaming messages must support incremental updates without generating an unbounded number of database records.

The implementation should use a defined streaming persistence strategy, such as periodic snapshots or delta batches.

Private model reasoning must not be exposed as a general-purpose client event. Only explicitly supported, safe summaries or status information may be presented.

## 5.8 Runtime

```text
Runtime
├── id
├── session_id
├── worker_id
├── executor_id
├── status
├── generation
├── heartbeat_at
├── started_at
├── terminated_at
├── recovery_state
├── checkpoint_id
└── metadata
```

The `generation` field should increment when a runtime is replaced.

This helps prevent stale workers from publishing events or modifying session state after losing ownership.

## 5.9 Attachment

```text
Attachment
├── id
├── session_id
├── client_id
├── user_id
├── connection_id
├── access_level
├── last_acknowledged_sequence
├── connected_at
└── last_seen_at
```

Access levels:

```text
Owner
Editor
Observer
Approver
```

## 5.10 Additional Domain Entities

The implementation must also model:

- Agent.
- AgentExecution.
- AgentDelegation.
- Provider.
- Model.
- Tool.
- ToolExecution.
- Skill.
- Workflow.
- PermissionPolicy.
- ApprovalRequest.
- ApprovalDecision.
- Executor.
- Process.
- WorkspaceSnapshot.
- Checkpoint.
- Artifact.
- Event.
- Subscription.
- Client.
- CredentialReference.
- UsageRecord.

The agent may introduce additional entities where required.

---

# 6. Session Management

Session management is a core product capability, not a secondary feature.

## 6.1 Session Creation

Support:

```text
craft session create
```

Session creation must allow:

- Selecting a project.
- Selecting a workspace.
- Selecting an agent.
- Selecting a model.
- Selecting an execution backend.
- Setting session-level permissions.
- Configuring background execution.
- Specifying a parent session.
- Providing initial instructions.

A session must be persisted before its first turn starts.

## 6.2 Session Operations

Required operations:

```text
session.create
session.get
session.list
session.update
session.delete
session.archive
session.unarchive
session.fork
session.clone
session.attach
session.detach
session.resume
session.interrupt
session.cancel
session.terminate
session.subscribe
session.unsubscribe
session.set_execution_mode
```

Define the semantics of each operation.

In particular, distinguish:

- Interrupt: stop the current turn.
- Cancel: cancel queued or active work.
- Terminate: stop the associated runtime.
- Archive: remove from active listings without deleting history.
- Delete: perform an explicitly authorized destructive operation.

## 6.3 Session Listing

Support filtering by:

- Project.
- Workspace.
- Status.
- Execution mode.
- Agent.
- Parent session.
- Creation date.
- Last activity.
- Owner.
- Tags.
- Archived status.

Support sorting by:
- Last activity.
- Creation time.
- Name.
- Status.

Pagination is required.

## 6.4 Session Forking

A fork creates a new session based on an existing session.

Support configurable fork points:

- Entire conversation.
- Specific turn.
- Specific item.
- Explicit checkpoint.

Forking must preserve the original session.

The new session may use:
- The same workspace.
- A new Git worktree.
- A different branch.
- A different model.
- Different agent instructions.
- Different permissions.

Forking must not duplicate live processes or silently reuse an active runtime.

## 6.5 Session Background Execution

Execution modes:

```text
Foreground
Background
Scheduled
```

Foreground and background are execution policies, not different session types.

A foreground session may become background at any point.

A background session may be attached to by any authorized client.

Required behavior:

1. Start a session.
2. Start a turn.
3. Disconnect the client.
4. Keep the runtime alive.
5. Persist incoming events.
6. Allow another client to subscribe.
7. Allow commands and approvals through that client.
8. Resume the original conversation.

The server must not terminate sessions merely because they have zero attachments.

## 6.6 Session Concurrency

By default, only one active turn may execute per session.

The implementation must prevent:
- Concurrent duplicate turn creation.
- Conflicting writes from multiple clients.
- Stale worker mutations.
- Duplicate command submission.
- Duplicate approval processing.

Use:
- Execution leases.
- Optimistic concurrency.
- Idempotency keys.
- Transactional state transitions.
- Runtime generations.

The concurrency policy must be extensible.

Do not assume multiple simultaneous agent turns in one session are safe.

---

# 7. Background Execution and Runtime Supervision

This subsystem is critical.

It must be designed independently of the TUI.

## 7.1 Runtime Supervisor

The supervisor owns execution lifecycle management.

Responsibilities:

- Starting workers.
- Stopping workers.
- Restarting workers.
- Monitoring health.
- Tracking runtime generations.
- Detecting orphaned processes.
- Enforcing resource limits.
- Handling graceful shutdown.
- Recovering interrupted sessions.
- Recording failures.

## 7.2 Worker Architecture

A worker executes one or more assigned runtime tasks.

The implementation must define:
- Worker registration.
- Worker identity.
- Worker heartbeat.
- Worker capacity.
- Worker health.
- Worker assignment.
- Worker termination.
- Worker recovery.

Workers must not have unrestricted authority to modify arbitrary sessions.

Every assignment must have a verifiable execution lease.

## 7.3 Heartbeats

Workers must periodically publish heartbeats.

Heartbeat data:

```text
worker_id
runtime_id
session_id
runtime_generation
timestamp
resource_usage
current_operation
```

The supervisor must detect:
- Missed heartbeats.
- Worker termination.
- Worker unresponsiveness.
- Runtime lease expiration.

Thresholds must be configurable.

## 7.4 Crash Recovery

Recovery must distinguish between:

1. Server crash.
2. Worker crash.
3. Provider request failure.
4. Network interruption.
5. Tool execution failure.
6. Operating-system process termination.
7. Database interruption.
8. Host restart.

Recovery strategy must depend on the operation.

For example:

- A provider request may be retried under a bounded retry policy.
- A shell command must not automatically be re-executed if it may have produced side effects.
- A completed tool call must not be executed twice merely because its result was not delivered to the client.
- An interrupted streaming response may require a new model request.
- A pending approval must remain pending after restart.

## 7.5 Checkpointing

Create checkpoints at meaningful boundaries:

- Before executing a turn.
- After receiving a model response.
- Before executing a tool.
- After completing a tool.
- After permission resolution.
- After completing a turn.

Checkpoint data must include sufficient information to reconstruct runtime state.

A checkpoint is not a replacement for the event log.

## 7.6 Long-Running Processes

The platform must support commands that run for extended periods.

Examples:
- Development servers.
- Build watchers.
- Test runners.
- Database processes.
- Package managers.
- Custom user-defined commands.

Process records must track:

```text
process_id
runtime_id
session_id
command
arguments
working_directory
environment_reference
pid
executor_id
started_at
status
exit_code
```

Support:
- Start.
- Stop.
- Restart.
- Signal.
- Output streaming.
- Log retrieval.
- Process inspection.

A disconnected client must not kill a managed long-running process.

## 7.7 Daemon Management

Provide:

```text
craft daemon start
craft daemon stop
craft daemon restart
craft daemon status
craft daemon logs
craft daemon install
craft daemon uninstall
```

Support:
- Foreground mode.
- Background mode.
- PID tracking.
- Graceful shutdown.
- Socket management.
- Lock files.
- Stale daemon detection.
- Startup recovery.

Do not implement daemon ownership through fragile assumptions about the current user's home directory or process UID.

Validate ownership and permissions explicitly.

---

# 8. Event-Driven Architecture

The event architecture is the foundation of multi-client consistency.

## 8.1 Event Store

All meaningful domain transitions must produce durable events.

The event store must support:
- Append.
- Query by session.
- Query by turn.
- Query by event type.
- Query after sequence number.
- Replay.
- Retention.
- Archival.

For the initial implementation, a relational append-only event table is acceptable.

Do not introduce Kafka, NATS or another distributed event broker without demonstrating a real requirement.

## 8.2 Event Envelope

Every event must follow a versioned schema.

Example:

```json
{
  "event_id": "01J...",
  "event_type": "turn.started",
  "schema_version": 1,
  "sequence": 104,
  "session_id": "01J...",
  "turn_id": "01J...",
  "runtime_id": "01J...",
  "runtime_generation": 2,
  "timestamp": "2026-12-01T10:00:00Z",
  "correlation_id": "01J...",
  "causation_id": "01J...",
  "payload": {}
}
```

Required metadata:

- Event ID.
- Event type.
- Schema version.
- Sequence number.
- Session ID.
- Timestamp.
- Correlation ID.
- Causation ID.
- Typed payload.

## 8.3 Event Categories

### Session Events

```text
session.created
session.updated
session.archived
session.deleted
session.forked
session.status.changed
session.execution_mode.changed
session.attached
session.detached
```

### Turn Events

```text
turn.created
turn.queued
turn.started
turn.completed
turn.failed
turn.interrupted
turn.cancelled
```

### Item Events

```text
item.created
item.started
item.updated
item.completed
item.failed
item.cancelled
item.delta
```

### Runtime Events

```text
runtime.created
runtime.started
runtime.heartbeat
runtime.stalled
runtime.recovering
runtime.restarted
runtime.terminated
runtime.failed
```

### Tool Events

```text
tool.execution.started
tool.execution.output
tool.execution.completed
tool.execution.failed
```

### Permission Events

```text
permission.requested
permission.approved
permission.rejected
permission.expired
```

### Agent Events

```text
agent.spawned
agent.delegated
agent.started
agent.progress
agent.completed
agent.failed
```

### Process Events

```text
process.started
process.output
process.exited
process.terminated
process.failed
```

## 8.4 Event Delivery

Implement at-least-once delivery with deduplication.

Do not promise exactly-once delivery across network boundaries.

Clients must be able to recover using event sequence numbers.

Required protocol:

```text
Client connects
    ↓
Authenticates
    ↓
Subscribes to session
    ↓
Provides last acknowledged sequence
    ↓
Server replays missed events
    ↓
Server switches to live event delivery
    ↓
Client acknowledges received events
```

The replay-to-live transition must avoid missing events.

Use a consistent high-watermark or equivalent transactional subscription strategy.

## 8.5 Event Ordering

Guarantee ordering within a session.

Global ordering across unrelated sessions is not required.

Sequence numbers must be monotonically increasing per session.

Clients must detect gaps.

If a gap is detected, the client must request replay or a fresh snapshot.

## 8.6 Snapshots

Provide session snapshots to avoid replaying an unbounded event history.

A snapshot should contain:

- Session metadata.
- Current status.
- Turns.
- Relevant items.
- Active runtime metadata.
- Pending approvals.
- Active agents.
- Active processes.
- Last event sequence.

Support snapshot creation and restoration.

---

# 9. Client-Server Protocol

The protocol must be independent of any particular UI.

## 9.1 Protocol Requirements

It must support:

- Requests.
- Responses.
- Notifications.
- Server-initiated requests.
- Streaming events.
- Authentication.
- Authorization.
- Reconnection.
- Event replay.
- Cancellation.
- Protocol version negotiation.

## 9.2 Transport

Implement:

| Transport | Purpose |
|---|---|
| HTTP | Standard request/response operations |
| WebSocket | Streaming and bidirectional communication |
| Local Unix socket | Local client communication |
| Named pipe | Windows local communication |
| JSON-RPC | Structured client-server messaging |

The protocol should not require WebSocket for every operation.

The domain command model must be independent of the transport.

## 9.3 Protocol Namespaces

Use consistent namespacing.

```text
system.*
auth.*
client.*
project.*
workspace.*
session.*
turn.*
item.*
runtime.*
agent.*
tool.*
process.*
permission.*
provider.*
model.*
skill.*
workflow.*
artifact.*
event.*
```

## 9.4 Required API Operations

### System

```text
system.health
system.info
system.version
system.capabilities
system.shutdown
```

### Projects

```text
project.create
project.get
project.list
project.update
project.delete
```

### Workspaces

```text
workspace.create
workspace.get
workspace.list
workspace.update
workspace.delete
workspace.snapshot
workspace.restore
```

### Sessions

```text
session.create
session.get
session.list
session.update
session.archive
session.unarchive
session.fork
session.attach
session.detach
session.resume
session.interrupt
session.cancel
session.terminate
session.subscribe
session.unsubscribe
```

### Turns

```text
turn.start
turn.get
turn.list
turn.interrupt
turn.cancel
turn.steer
```

### Permissions

```text
permission.list
permission.get
permission.approve
permission.reject
permission.update_policy
```

### Runtime

```text
runtime.get
runtime.list
runtime.restart
runtime.stop
runtime.inspect
```

### Agents

```text
agent.list
agent.get
agent.spawn
agent.delegate
agent.cancel
agent.inspect
```

### Processes

```text
process.list
process.get
process.start
process.stop
process.restart
process.signal
process.logs
```

## 9.5 JSON-RPC

JSON-RPC is the preferred external protocol for the unified interactive API.

The implementation must define:
- Request envelope.
- Response envelope.
- Notification envelope.
- Error codes.
- Request IDs.
- Correlation IDs.
- Protocol version.
- Capability negotiation.

Server-initiated requests are necessary for approval flows and other interactive operations.

## 9.6 API Versioning

Protocol evolution must not break existing clients unnecessarily.

Support:
- Explicit protocol version.
- Schema version.
- Capability negotiation.
- Deprecation policy.
- Backward-compatible additions.

Document all public protocol types.

## 9.7 SDK

Eventually expose an official Rust SDK.

It must provide:
- Connection management.
- Authentication.
- Typed requests.
- Typed events.
- Session subscriptions.
- Automatic reconnection.
- Event replay.
- Cancellation.
- Error handling.

The protocol should also be suitable for generating TypeScript and other language clients.

---

# 10. Multi-Client Architecture

## 10.1 Client Independence

Every client must be a presentation layer.

No client may contain an independent implementation of:
- The agent loop.
- Provider orchestration.
- Session persistence.
- Permission evaluation.
- Runtime supervision.
- Tool execution lifecycle.

Clients may contain local presentation state.

They must not become authoritative sources of domain state.

## 10.2 Client Registry

Maintain a registry of connected clients.

Client metadata:

```text
Client
├── id
├── user_id
├── client_type
├── client_version
├── protocol_version
├── capabilities
├── connection_id
├── connected_at
└── last_seen_at
```

Client types:

```text
TUI
Web
Mobile
Desktop
IDE
CLI
SDK
Automation
```

## 10.3 Multiple Clients Per Session

The same session must support:

- Multiple TUI clients.
- Multiple browser tabs.
- A TUI and web client simultaneously.
- A mobile client and desktop client simultaneously.
- Read-only observers.
- Authorized approvers.

## 10.4 Mutation Conflicts

Implement explicit mutation semantics.

Examples:

- Two observers may read simultaneously.
- Multiple clients may send user messages.
- Only one turn starts unless concurrency is explicitly enabled.
- Permission decisions must be atomic.
- Interrupt requests must be idempotent.
- Client disconnection must not invalidate another attachment.

## 10.5 Presence

Presence information should be available to clients.

For example:

```text
Connected clients:
- Terminal UI — active
- Web application — active
- Mobile application — disconnected
```

Presence is informational.

It must not control execution lifecycle.

## 10.6 Future Client Capabilities

Design the capability system to support:

- Streaming display.
- Rich diffs.
- Image rendering.
- Audio input.
- File uploads.
- Interactive approval.
- Notifications.
- Terminal rendering.
- Editor integration.

A client must declare capabilities during connection negotiation.

The server must not assume every client can display every item type.

---

# 11. Agent Runtime

The agent runtime is responsible for actual coding-agent execution.

## 11.1 Agent Loop

Implement a reusable agent execution loop.

Conceptually:

```text
Receive User Input
       │
       ▼
Load Session Context
       │
       ▼
Construct Model Request
       │
       ▼
Invoke Provider
       │
       ▼
Process Model Response
       │
       ├── Text Response
       │       │
       │       ▼
       │   Publish Events
       │
       ├── Tool Call
       │       │
       │       ▼
       │   Permission Evaluation
       │       │
       │       ▼
       │   Tool Execution
       │       │
       │       ▼
       │   Append Tool Result
       │       │
       │       └───────────────┐
       │                       │
       └───────────────────────┘
                               │
                               ▼
                       Continue Model Loop
                               │
                               ▼
                       Complete Turn
```

The loop must be:
- Independent of the TUI.
- Independently testable.
- Provider-agnostic.
- Tool-agnostic.
- Cancellation-aware.
- Event-producing.
- Checkpoint-aware.

## 11.2 Agent Execution Context

Define an explicit execution context.

```text
AgentExecutionContext
├── session
├── turn
├── runtime
├── workspace
├── provider
├── model
├── conversation_context
├── tool_registry
├── agent_registry
├── skill_registry
├── permission_context
├── execution_context
├── cancellation_token
├── budget
└── event_publisher
```

Do not use global mutable state.

## 11.3 Streaming

Support:
- Text deltas.
- Tool-call deltas.
- Tool execution status.
- Usage information.
- Provider errors.
- Turn status.

Streaming must be incremental.

The event model must distinguish partial content from finalized content.

## 11.4 Cancellation

Every execution operation must support cancellation where technically possible.

Cancellation must propagate through:

```text
Client
  ↓
Server
  ↓
Session Manager
  ↓
Runtime Supervisor
  ↓
Agent Loop
  ↓
Provider / Tool / Process
```

Do not assume every provider or external process can be cancelled instantly.

Define timeout and forced-termination behavior.

## 11.5 Context Management

Implement a context engine supporting:

- Conversation history.
- Token counting.
- Context-window limits.
- Message truncation.
- Summarization.
- Compaction.
- Tool-result pruning.
- Relevant file inclusion.
- Project instructions.
- Agent instructions.
- Skills.
- Persistent session summaries.

Compaction must preserve important execution facts.

The original durable conversation history must not be silently destroyed when creating a compacted model context.

---

# 12. Provider Architecture

## 12.1 Provider Abstraction

Create a provider interface independent of the agent loop.

It must support:

```text
Provider
├── list_models
├── model_metadata
├── complete
├── stream
├── cancel (where supported)
└── usage_information
```

Support provider-specific capability discovery.

## 12.2 Initial Providers

Implement at least:

1. OpenAI-compatible API.
2. Anthropic API.
3. Local OpenAI-compatible endpoints.

Design the system to accommodate additional providers.

## 12.3 Model Capabilities

A model must have metadata describing:

- Context window.
- Maximum output tokens.
- Tool-calling support.
- Streaming support.
- Image input support.
- Reasoning support.
- Structured output support.
- Provider-specific capabilities.

Do not assume every model supports every feature.

## 12.4 Provider Router

The router must support:
- Default provider.
- Per-project provider.
- Per-session provider.
- Per-agent provider.
- Model overrides.
- Fallback providers.
- Retry policies.
- Usage tracking.

## 12.5 Credential Management

Credentials must never be persisted in plaintext unnecessarily.

Support:
- Environment variables.
- OS credential stores where available.
- Encrypted local credential storage.
- External secret references.

Do not expose credentials through events or client APIs.

---

# 13. Tools, Skills, MCP and Workflows

These must be first-class extensibility mechanisms.

## 13.1 Tool Registry

Every tool must have:
- Stable identity.
- Name.
- Description.
- Input schema.
- Output schema.
- Version.
- Permission requirements.
- Execution mode.
- Timeout.
- Metadata.

Tool categories should include:

```text
Filesystem
Shell
Git
Search
Browser
HTTP
MCP
Agent
Custom
```

## 13.2 Tool Lifecycle

```text
Tool Requested
      ↓
Validate Input
      ↓
Evaluate Permissions
      ↓
Create Tool Execution Record
      ↓
Execute Tool
      ↓
Capture Output
      ↓
Persist Result
      ↓
Publish Events
      ↓
Return Result to Agent
```

Tool execution must be observable and independently inspectable.

## 13.3 Skills

Support reusable skill definitions.

A skill may contain:
- Name.
- Description.
- Instructions.
- Files.
- Scripts.
- References.
- Required tools.
- Required permissions.
- Activation conditions.

Support project-level and user-level skills.

Skill loading must be deterministic and documented.

## 13.4 MCP

Implement an MCP client integration.

Support:
- Server registration.
- Server configuration.
- Connection lifecycle.
- Tool discovery.
- Tool invocation.
- Resource discovery where supported.
- Prompt discovery where supported.
- Authentication.
- Timeouts.
- Failure handling.

MCP tools must go through the same permission and execution lifecycle as native tools.

## 13.5 Workflows

A workflow represents a predefined sequence or graph of agent tasks.

Support:
- Sequential tasks.
- Parallel tasks.
- Conditional branches.
- Agent delegation.
- Approval gates.
- Retry policies.
- Failure handling.
- Output aggregation.

Workflows must be persistable and inspectable.

---

# 14. Hierarchical Agent Orchestration

## 14.1 Parent-Child Sessions

Every child session must be a genuine durable session.

```text
Parent Session
│
├── Researcher Session
│   ├── Research Turn
│   └── Research Results
│
├── Implementer Session
│   ├── Implementation Turn
│   └── Code Changes
│
└── Reviewer Session
    ├── Review Turn
    └── Review Findings
```

## 14.2 Delegation

An agent must be able to delegate tasks to child sessions.

Delegation metadata:

```text
delegation_id
parent_session_id
child_session_id
assigned_agent_id
task_description
input_context
output_contract
status
created_at
completed_at
```

## 14.3 Child Session Isolation

A child session must have configurable:

- Workspace.
- Branch.
- Model.
- Provider.
- Tool permissions.
- Budget.
- Execution backend.
- Context.

Child sessions should be able to execute independently.

## 14.4 Parent Coordination

The parent must be able to:

- Spawn children.
- Inspect child status.
- Subscribe to child events.
- Send additional instructions.
- Interrupt children.
- Cancel children.
- Collect results.
- Retry failed delegations.

The parent should not need to remain actively executing while children work.

## 14.5 Hierarchy Visualization

The protocol must expose enough information for clients to render session trees.

The TUI must provide at least basic navigation between parent and child sessions.

---

# 15. Execution Infrastructure

## 15.1 Executor Abstraction

Execution must be backend-agnostic.

Define an executor interface.

Conceptually:

```text
Executor
├── create_workspace
├── destroy_workspace
├── inspect_workspace
├── execute_command
├── start_process
├── terminate_process
├── read_file
├── write_file
├── list_files
├── inspect_process
├── capture_output
└── snapshot_workspace
```

Use capability-based interfaces where not all backends support every operation.

## 15.2 Initial Executors

Implement:

### Local Executor

Runs commands and file operations on the local host.

Must support:
- Working directories.
- Environment variables.
- Process lifecycle.
- Output capture.
- Cancellation.
- Timeouts.

### Container Executor

Design an abstraction for container execution.

A concrete Docker-compatible implementation is preferred if practical.

Must support:
- Container creation.
- Workspace mounting.
- Environment configuration.
- Resource limits.
- Process execution.
- Container cleanup.

### Remote Executor

Define a remote execution interface.

The initial implementation may provide an SSH-based adapter or a documented extension point.

Do not pretend remote execution is supported merely because the interface exists.

## 15.3 Workspace Manager

The workspace manager must coordinate:
- Workspace creation.
- Directory initialization.
- Git cloning.
- Branch creation.
- Worktree creation.
- Workspace cleanup.
- Snapshot creation.
- Snapshot restoration.

## 15.4 Git Integration

Implement:
- Repository detection.
- Status inspection.
- Diff inspection.
- Branch creation.
- Worktree creation.
- Worktree removal.
- Commit inspection.
- Commit creation where authorized.
- Changed-file tracking.

Avoid destructive Git operations without explicit authorization.

## 15.5 Execution Security

The local executor must not be considered a security sandbox.

The system must define security boundaries explicitly.

Implement:
- Permission policies.
- Working-directory restrictions.
- Environment-variable filtering.
- Process limits.
- Timeouts.
- Output limits.
- Sensitive-file protections.
- Configurable sandboxing.
- Audit records.

The container executor should support stronger isolation where available.

---

# 16. Permissions and Approval System

## 16.1 Central Permission Broker

All tools and execution backends must use a centralized permission system.

No tool may independently bypass authorization.

## 16.2 Permission Categories

At minimum:

```text
FilesystemRead
FilesystemWrite
ShellExecution
NetworkAccess
GitMutation
PackageInstallation
ProcessManagement
ContainerManagement
RemoteExecution
CredentialAccess
AgentDelegation
```

## 16.3 Permission Policies

Support:

- Always allow.
- Always deny.
- Ask every time.
- Allow for session.
- Allow for project.
- Allow for workspace.
- Allow for a specific command or tool.
- Time-limited approval.

Policy matching must be explicit and auditable.

## 16.4 Approval Requests

An approval request must contain:

```text
approval_id
session_id
turn_id
runtime_id
tool_execution_id
requesting_agent
action_description
risk_level
requested_permissions
request_payload_summary
expires_at
status
```

## 16.5 Approval Lifecycle

```text
Tool Requests Permission
          ↓
Permission Broker
          ↓
Approval Request Created
          ↓
Event Published
          ↓
All Authorized Clients Notified
          ↓
User Approves / Rejects
          ↓
Decision Persisted Atomically
          ↓
Runtime Resumes or Fails
```

## 16.6 Multiple Approvers

Support configurable approval rules.

Examples:
- Any authorized approver.
- Session owner only.
- Designated approver.
- Multiple required approvers.

Prevent conflicting decisions from being applied twice.

## 16.7 Approval Expiration

Pending approvals must survive:
- Client disconnection.
- Server restart.
- Worker restart.

Expired approvals must never silently become approved.

---

# 17. TUI Client

The TUI is the first complete client.

It must be built on top of the public client protocol.

It must not directly invoke the internal agent loop.

## 17.1 Technology

Preferred:
- Ratatui.
- Crossterm.
- Tokio.

## 17.2 TUI Features

Implement:

### Session Dashboard

Display:
- Recent sessions.
- Active sessions.
- Background sessions.
- Failed sessions.
- Completed sessions.
- Pending approvals.
- Active child agents.

### Session View

Display:
- Conversation history.
- Streaming assistant responses.
- Tool calls.
- Tool results.
- Command output.
- File changes.
- Permission requests.
- Agent delegation.
- Runtime status.

### Session Controls

Support:
- Create session.
- Resume session.
- Attach to session.
- Detach.
- Interrupt.
- Cancel.
- Fork.
- Archive.
- Change execution mode.

### Background Sessions

The TUI must distinguish between:
- Sessions currently attached.
- Sessions running in the background.
- Sessions waiting for approval.
- Sessions waiting for user input.
- Sessions queued for execution.

### Child Agent View

Provide a hierarchical session browser.

Users must be able to inspect child sessions and navigate between them.

### Multiple TUI Instances

Two TUI instances must be able to attach to the same session.

Both must receive consistent event updates.

## 17.3 Input Handling

Support:
- Multiline input.
- Message submission.
- Input cancellation.
- Queued input.
- Steering active tasks.
- Slash commands.
- Keyboard shortcuts.

Input handling must not block event processing.

## 17.4 Terminal Safety

Implement:
- Proper terminal initialization.
- Restoration on exit.
- Signal handling.
- Resize handling.
- Panic-safe cleanup where feasible.

Crashing the TUI must not terminate background sessions.

---

# 18. CLI

The CLI must be independently useful.

Suggested commands:

```text
craft
craft version
craft doctor

craft daemon start
craft daemon stop
craft daemon status
craft daemon logs

craft project create
craft project list
craft project inspect

craft workspace create
craft workspace list
craft workspace inspect

craft session create
craft session list
craft session inspect
craft session attach
craft session resume
craft session fork
craft session archive
craft session interrupt
craft session cancel

craft agent list
craft agent inspect

craft process list
craft process inspect
craft process logs

craft permission list
craft permission approve
craft permission reject

craft provider list
craft model list

craft config show
craft config validate
```

The CLI must communicate with the daemon using the same public protocol as other clients.

A limited direct mode may be provided for diagnostics or daemon bootstrapping, but it must not become a second independent execution implementation.

---

# 19. Web and Mobile Readiness

The initial milestone does not require complete web or mobile applications.

However, the protocol and domain model must support them.

## 19.1 Web Application Requirements

The API must support:
- Authentication.
- Project browsing.
- Session listing.
- Session creation.
- Session attachment.
- Real-time event streaming.
- Session history.
- Approval handling.
- Child-agent navigation.
- Runtime inspection.
- Process inspection.
- File-change inspection.

## 19.2 Mobile Application Requirements

The API must support:
- Session notifications.
- Background session monitoring.
- Approval decisions.
- Text input.
- Session interruption.
- Session history.
- Child-agent status.

Mobile clients must not need a permanently open WebSocket to receive notifications.

Push notification integration can be added later.

## 19.3 Client Capability Negotiation

Clients must declare supported features.

For example:

```json
{
  "client_type": "mobile",
  "protocol_version": 1,
  "capabilities": [
    "session.attach",
    "session.subscribe",
    "permission.approve",
    "message.input",
    "notifications"
  ]
}
```

The server must use these capabilities to avoid sending unsupported rich content or interaction requests.

---

# 20. Persistence Architecture

## 20.1 Database

Start with SQLite.

Use PostgreSQL as the target for hosted and multi-worker deployments.

Database access must be abstracted behind repository interfaces where doing so provides a meaningful architectural boundary.

Do not create unnecessary generic repository layers that obscure SQL semantics.

## 20.2 Required Tables

At minimum:

```text
organizations
users
projects
workspaces

sessions
turns
items

runtimes
workers
attachments
clients

events
snapshots
checkpoints

agents
agent_executions
agent_delegations

providers
models
tools
skills
workflows

tool_executions
processes

permission_policies
approval_requests
approval_decisions

artifacts
usage_records

configuration
schema_migrations
```

The final schema may differ if a documented architectural decision justifies it.

## 20.3 Transactional Requirements

The following operations must be transactional:

- Session creation.
- Turn creation.
- Turn lease acquisition.
- Event append and sequence allocation.
- Permission decision.
- Session archival.
- Session fork metadata creation.
- Runtime generation changes.
- Tool execution state transitions.

Avoid updating session state and publishing an event in separate uncoordinated operations.

Use a transactional outbox or equivalent strategy where needed.

## 20.4 Data Retention

Support configurable retention for:
- Events.
- Logs.
- Artifacts.
- Process output.
- Checkpoints.
- Archived sessions.

Do not silently delete session history.

---

# 21. Security Requirements

Security must be considered from the beginning.

## 21.1 Authentication

Support:
- Local owner authentication.
- API tokens.
- Session credentials where appropriate.
- Future OAuth/OIDC integration.

## 21.2 Authorization

Implement role-based and resource-based authorization.

Every operation must verify:
- User identity.
- Resource ownership.
- Organization membership where applicable.
- Session access level.
- Operation permission.

## 21.3 Network Security

The local daemon must bind to loopback or a protected local socket by default.

Remote access must require explicit configuration.

Never expose an unauthenticated agent-control API to the public internet.

## 21.4 Sensitive Information

Protect:
- API keys.
- Environment variables.
- SSH credentials.
- Repository credentials.
- Secrets in tool outputs.
- Sensitive files.

Add redaction mechanisms for logs and event payloads.

## 21.5 Auditability

Record:
- Authentication events.
- Session mutations.
- Permission decisions.
- Tool executions.
- Runtime changes.
- Credential access.
- Destructive operations.

---

# 22. Observability and Diagnostics

A production coding-agent platform must be observable without attaching a client.

## 22.1 Structured Logging

Use structured logging throughout the platform.

Every relevant log should include:

```text
timestamp
level
component
session_id
turn_id
runtime_id
worker_id
correlation_id
operation
message
```

Sensitive information must be redacted.

## 22.2 Metrics

Expose metrics for:

### Sessions
- Total sessions.
- Active sessions.
- Background sessions.
- Queued sessions.
- Failed sessions.
- Completed sessions.

### Runtime
- Active workers.
- Worker restarts.
- Runtime recovery count.
- Runtime execution duration.
- Heartbeat failures.
- Queue latency.

### Providers
- Request count.
- Request latency.
- Token consumption.
- Provider failures.
- Retry count.
- Estimated cost.

### Tools
- Tool invocation count.
- Execution duration.
- Tool failures.
- Permission denials.
- Approval latency.

### Processes
- Active processes.
- Process failures.
- CPU consumption.
- Memory consumption.

## 22.3 Tracing

Implement distributed-tracing-compatible instrumentation.

A single operation should be traceable across:

```text
Client Command
    ↓
API Handler
    ↓
Session Manager
    ↓
Scheduler
    ↓
Runtime Supervisor
    ↓
Agent Loop
    ↓
Provider
    ↓
Tool
    ↓
Executor
    ↓
Event Store
    ↓
Client Notification
```

## 22.4 Diagnostic Commands

Provide:

```text
craft doctor
craft diagnostics
craft diagnostics sessions
craft diagnostics workers
craft diagnostics database
craft diagnostics events
craft diagnostics processes
```

The diagnostic subsystem must identify common operational problems.

Examples:
- Stale worker.
- Missing runtime.
- Expired lease.
- Database migration failure.
- Unacknowledged event backlog.
- Orphaned process.
- Invalid provider configuration.
- Unreachable MCP server.
- Inconsistent session state.

---

# 23. Configuration System

The configuration system must be hierarchical and extensible.

## 23.1 Configuration Sources

Support:

1. Built-in defaults.
2. System-level configuration.
3. User-level configuration.
4. Project-level configuration.
5. Workspace-level configuration.
6. Session-level overrides.
7. Environment variables.
8. Command-line overrides.

Define and document precedence.

## 23.2 Configuration File

Suggested location:

```text
~/.config/craft/config.toml
```

Example:

```toml
[server]
host = "127.0.0.1"
port = 8787

[server.background]
enabled = true
heartbeat_interval_seconds = 10
worker_shutdown_timeout_seconds = 30

[database]
backend = "sqlite"
path = "~/.local/share/craft/craft.db"

[session]
default_execution_mode = "foreground"
allow_multiple_attachments = true
max_concurrent_turns_per_session = 1

[agent]
default_provider = "anthropic"
default_model = "configured-model"

[execution]
default_executor = "local"
command_timeout_seconds = 3600

[events]
retention_days = 90
snapshot_interval = 100

[permissions]
default_policy = "ask"

[observability]
log_level = "info"
tracing_enabled = true
```

This is illustrative.

Do not hardcode assumptions about a particular provider or model.

## 23.3 Configuration Validation

Provide:

```text
craft config validate
```

Validation must:
- Detect unknown keys.
- Detect invalid values.
- Validate cross-field constraints.
- Identify deprecated settings.
- Explain configuration errors.
- Support migration between configuration versions.

---

# 24. Error Handling and Resilience

## 24.1 Error Taxonomy

Define typed errors for:

- Authentication.
- Authorization.
- Validation.
- Session conflicts.
- Runtime failures.
- Provider failures.
- Tool failures.
- Execution failures.
- Database failures.
- Protocol failures.
- Recovery failures.
- Configuration failures.

Errors exposed to clients must be structured.

## 24.2 Retry Policies

Retries must be explicit.

Support:
- Maximum attempts.
- Exponential backoff.
- Jitter.
- Retryable error classification.
- Operation idempotency.
- Retry budgets.

Never blindly retry potentially destructive shell commands.

## 24.3 Circuit Breakers

Where useful, implement provider and remote-executor circuit breakers.

A failing provider must not cause unbounded request accumulation.

## 24.4 Graceful Degradation

Examples:

- If a mobile client disconnects, the runtime continues.
- If an event subscriber disconnects, events remain available for replay.
- If a provider fails, the runtime may use a configured fallback.
- If a worker crashes, the supervisor attempts recovery.
- If a TUI crashes, the daemon remains operational.
- If a web client cannot render a rich item, it can still retrieve its serialized representation.

---

# 25. Testing Requirements

Testing is mandatory throughout development.

A feature is not complete merely because it compiles.

## 25.1 Unit Tests

Every domain component must have unit tests.

Required coverage includes:

- Session lifecycle.
- Turn lifecycle.
- Item lifecycle.
- Runtime lifecycle.
- Attachment lifecycle.
- Event sequencing.
- Event validation.
- Permission evaluation.
- Approval transitions.
- Scheduler behavior.
- Provider routing.
- Tool registration.
- Agent delegation.
- Configuration resolution.
- Workspace management.

## 25.2 Integration Tests

Test complete interactions between components.

Examples:

1. Create a session and start a turn.
2. Disconnect the TUI while the turn is running.
3. Verify that execution continues.
4. Reconnect from another client.
5. Verify that all missed events are replayed.
6. Approve a tool execution from the second client.
7. Verify that the original runtime continues.
8. Verify that the turn completes successfully.

## 25.3 Multi-Client Tests

These are especially important.

Test:

- Two TUIs attached to the same session.
- TUI and web-compatible clients attached simultaneously.
- Multiple observers.
- Multiple authorized approvers.
- Client disconnection during streaming.
- Client reconnection after server restart.
- Concurrent message submissions.
- Duplicate commands.
- Out-of-order acknowledgements.
- Event replay after a sequence gap.

## 25.4 Background Execution Tests

Test:

- Session continues after client termination.
- Session continues after all clients disconnect.
- Runtime survives daemon-managed client disconnection.
- Background session can be inspected.
- Background session can be interrupted remotely.
- Background session can receive approvals remotely.
- Daemon restart triggers recovery.
- Worker restart does not create duplicate tool executions.

## 25.5 Fault Injection

Simulate:

- Worker crash.
- Server crash.
- Database connection loss.
- Provider timeout.
- Network interruption.
- Event delivery interruption.
- Process termination.
- Disk-full conditions.
- Invalid checkpoints.
- Expired execution leases.

Verify that the system enters a consistent, recoverable state.

## 25.6 Property-Based Testing

Use property-based testing for:
- State transitions.
- Event sequence monotonicity.
- Session invariants.
- Idempotency.
- Permission evaluation.
- Serialization and deserialization.
- Protocol compatibility.

## 25.7 Performance Testing

Benchmark:

- Session creation.
- Event append.
- Event replay.
- Session snapshot retrieval.
- Concurrent session execution.
- WebSocket fan-out.
- Tool dispatch.
- Runtime startup.
- Database throughput.

Establish baselines before optimization.

---

# 26. Non-Functional Requirements

## 26.1 Reliability

- A client disconnection must not affect session execution.
- A server restart must not destroy persisted sessions.
- A worker restart must not corrupt session history.
- Event delivery must support replay.
- Runtime ownership must be protected by leases and generations.

## 26.2 Performance

The initial implementation should target:

| Operation | Initial target |
|---|---:|
| Local session metadata retrieval | < 100 ms |
| Session creation | < 200 ms |
| Local event persistence | < 50 ms |
| Event delivery to connected client | < 200 ms |
| Session attachment | < 300 ms |
| Daemon health check | < 100 ms |

These are engineering targets under reasonable local test conditions, not unconditional guarantees.

LLM response latency is excluded.

## 26.3 Scalability

Design for:

- Thousands of persisted sessions.
- Hundreds of concurrent sessions.
- Multiple workers.
- Multiple clients per session.
- High-volume command output.
- Large event histories.

The initial implementation need not achieve these limits, but must avoid fundamental architectural blockers.

## 26.4 Portability

Target:
- Linux.
- macOS.
- Windows.

Document any platform-specific execution limitations.

## 26.5 Maintainability

- Strong crate boundaries.
- Typed domain models.
- Explicit interfaces.
- Public documentation.
- Minimal global state.
- No unnecessary abstraction.
- Consistent error handling.
- Reproducible builds.

---

# 27. User Experience Requirements

Although the first deliverable is primarily the backend and TUI, the architecture must provide a consistent product experience.

## 27.1 Session Identity

A session must have a stable, human-readable identity.

Support:
- Generated titles.
- User-defined titles.
- Session descriptions.
- Tags.
- Project association.

## 27.2 Session Status

The user must be able to immediately understand what a session is doing.

Suggested statuses:

| Status | Meaning |
|---|---|
| Created | Session exists |
| Queued | Waiting for execution |
| Running | Agent is working |
| Background | Running without an attached foreground interaction |
| Waiting for approval | Requires authorization |
| Waiting for input | Requires user input |
| Interrupted | Execution was interrupted |
| Recovering | Runtime recovery in progress |
| Completed | Work completed |
| Failed | Execution failed |
| Archived | Removed from active listings |

Important: execution state and attachment state must be represented separately. A session can be running and attached, or running and detached. Avoid treating `Background` as an execution state that replaces `Running`.

## 27.3 Activity Timeline

Expose a chronological activity timeline.

Examples:

```text
10:00:00 Session created
10:00:02 Turn started
10:00:04 Agent planning
10:00:08 Reading src/main.rs
10:00:15 Running cargo test
10:00:18 Approval requested
10:01:02 Approval granted from web client
10:01:04 Applying changes
10:02:30 Tests completed
10:02:31 Turn completed
```

## 27.4 Notifications

The server must expose notification events for:
- Session completion.
- Session failure.
- Approval requests.
- Child-agent completion.
- Long-running task updates.
- Runtime recovery.

Notification delivery must be decoupled from the execution runtime.

---

# 28. Implementation Phases

The AI implementation agent MUST follow a staged development approach.

Do not attempt to implement every subsystem simultaneously.

Each phase must result in working, tested and documented functionality.

## Phase 0 — Repository and Architecture Research

Objectives:
- Inspect Codex.
- Inspect OpenCode.
- Establish architectural decisions.
- Define crate boundaries.
- Define domain entities.
- Define session lifecycle.
- Define protocol.
- Define execution model.
- Define event model.
- Define security model.

Deliverables:

```text
docs/research/
docs/architecture/
docs/adr/
```

Exit criteria:
- Architecture documented.
- Domain model reviewed.
- Protocol contract documented.
- Dependency graph documented.
- Implementation roadmap approved.

## Phase 1 — Core Domain and Persistence

Implement:
- Workspace.
- Project.
- Session.
- Turn.
- Item.
- Runtime.
- Attachment.
- Event.
- Snapshot.
- Checkpoint.

Implement:
- SQLite persistence.
- Database migrations.
- Domain validation.
- State transitions.
- Repository interfaces.
- Event sequencing.

Exit criteria:
- Domain tests pass.
- Persistence integration tests pass.
- Session lifecycle is fully functional without an LLM.

## Phase 2 — Headless Server and Protocol

Implement:
- Daemon.
- HTTP API.
- WebSocket.
- JSON-RPC.
- Authentication.
- Client registration.
- Session API.
- Event subscription.
- Event replay.
- Command routing.

Exit criteria:
- A standalone program can create and inspect sessions.
- Multiple clients can connect.
- Clients can subscribe to session events.
- Events can be replayed after reconnection.
- No TUI dependency exists.

## Phase 3 — Agent Runtime

Implement:
- Agent loop.
- Provider abstraction.
- Provider router.
- Streaming.
- Context engine.
- Tool registry.
- Tool execution lifecycle.
- Cancellation.
- Usage tracking.

Start with one real provider integration.

Exit criteria:
- A client can send a message.
- The server executes a coding-agent turn.
- The client receives streamed events.
- The conversation is persisted.
- The runtime operates independently of the client.

## Phase 4 — Background Execution and Supervision

Implement:
- Worker process.
- Runtime supervisor.
- Execution leases.
- Heartbeats.
- Background session mode.
- Process management.
- Checkpointing.
- Recovery.
- Graceful daemon shutdown.

Exit criteria:

The following scenario MUST pass:

```text
1. Start daemon.
2. Start TUI.
3. Create session.
4. Start a long-running coding task.
5. Close TUI process completely.
6. Verify runtime continues.
7. Reopen TUI.
8. Reattach to session.
9. Replay missed events.
10. Inspect final results.
```

The test must terminate the actual client process, not merely disconnect a simulated WebSocket.

## Phase 5 — Permission and Approval System

Implement:
- Permission broker.
- Policy engine.
- Approval requests.
- Approval decisions.
- Multiple approvers.
- Approval expiration.
- Persistent approval state.

Exit criteria:
- A tool requiring approval pauses execution.
- Approval request is persisted.
- Client disconnection does not lose approval.
- A different client can approve.
- Runtime resumes correctly.

## Phase 6 — Hierarchical Agent Orchestration

Implement:
- Agent registry.
- Child sessions.
- Delegation.
- Parent-child relationships.
- Independent child execution.
- Child event subscriptions.
- Result aggregation.
- Agent budgets.

Exit criteria:
- Parent session can spawn multiple child sessions.
- Child sessions execute independently.
- Parent can inspect child progress.
- Parent can collect results.
- Child failures do not corrupt parent state.

## Phase 7 — Execution Backends and Git Integration

Implement:
- Local executor.
- Workspace manager.
- Git integration.
- Git worktrees.
- Process manager.
- Container executor.

Add remote executor integration if feasible.

Exit criteria:
- Agent can inspect and modify a repository.
- Agent can execute commands.
- Process output is streamed.
- Worktrees isolate concurrent coding tasks.
- Session recovery preserves workspace identity.

## Phase 8 — TUI

Implement the complete TUI client.

Features:
- Session dashboard.
- Session creation.
- Session attachment.
- Session history.
- Streaming.
- Background sessions.
- Approval handling.
- Child-agent navigation.
- Process inspection.
- Diff inspection.
- Runtime inspection.

Exit criteria:
- TUI is fully usable.
- TUI communicates through the public protocol.
- TUI contains no independent agent loop.
- TUI can reconnect and recover session state.

## Phase 9 — Extensibility

Implement:
- MCP integration.
- Skills.
- Workflows.
- Custom tool registration.
- Additional providers.
- Additional execution backends.

Exit criteria:
- Extensions use stable interfaces.
- Permissions apply consistently.
- Extension failures are isolated.
- Documentation and examples exist.

## Phase 10 — Hardening and Release

Implement:
- Security audit.
- Performance benchmarks.
- Fault injection.
- Recovery tests.
- Database migration testing.
- Installation.
- Packaging.
- Release automation.
- Documentation.
- CI.

Exit criteria:
- All acceptance criteria pass.
- Release builds are reproducible.
- Installation instructions are verified.
- Operational behavior is documented.

---

# 29. Acceptance Criteria

The following acceptance criteria are mandatory.

They are objective requirements, not aspirational goals.

## AC-001: Headless Operation

Given that the daemon is running,

When no TUI, web application or other client is connected,

Then the daemon must remain operational and capable of managing sessions.

## AC-002: Client Disconnection

Given a session executing an agent turn,

When the connected client disconnects,

Then the session and runtime must continue according to their execution policy.

## AC-003: Multi-Client Attachment

Given an existing session,

When two authorized clients attach simultaneously,

Then both clients must observe consistent session state and events.

## AC-004: Event Replay

Given a client that disconnects after acknowledging event sequence 100,

When it reconnects,

Then the server must replay all applicable events after sequence 100 without silently omitting persisted events.

## AC-005: Event Ordering

Given a session producing multiple events,

When clients receive the events,

Then session sequence numbers must remain monotonically increasing and gaps must be detectable.

## AC-006: Background Execution

Given a background session,

When every client disconnects,

Then execution must continue without relying on an attachment.

## AC-007: Runtime Recovery

Given an executing session whose worker terminates unexpectedly,

When the supervisor detects the failure,

Then it must attempt a safe recovery or mark the session as requiring intervention.

It must not blindly repeat non-idempotent operations.

## AC-008: Server Restart

Given persisted sessions and background work,

When the daemon restarts,

Then it must restore session metadata, recover eligible runtimes and preserve historical events.

## AC-009: Approval Persistence

Given a pending approval request,

When the daemon restarts,

Then the approval must remain pending unless its policy or expiry dictates otherwise.

## AC-010: Remote Approval

Given a session waiting for approval,

When an authorized client approves the request,

Then the runtime must resume without requiring the original client.

## AC-011: Session Fork

Given an existing session,

When a user forks it,

Then a new independent session must be created without modifying the original.

## AC-012: Child Sessions

Given a parent session,

When it delegates work to child sessions,

Then each child must have its own durable identity and execution lifecycle.

## AC-013: Runtime Independence

Given a session,

When its runtime is replaced,

Then its session identity and historical data must remain unchanged.

## AC-014: Client Protocol Independence

Given a new client implementation,

When it implements the published protocol,

Then it must be able to manage sessions without linking against internal runtime crates.

## AC-015: Provider Independence

Given a compatible provider implementation,

When it is registered,

Then the agent loop must be able to use it without requiring changes to session management.

## AC-016: Executor Independence

Given a compatible executor,

When it is registered,

Then agent tools must be able to use it through the execution abstraction.

## AC-017: TUI Independence

Given the TUI process,

When it is terminated unexpectedly,

Then the daemon must remain functional and background sessions must not be terminated as a side effect.

## AC-018: Permission Enforcement

Given a tool requiring authorization,

When the permission broker denies execution,

Then the tool must not execute.

## AC-019: Duplicate Command Protection

Given a client submitting the same idempotent command multiple times,

When the server processes the requests,

Then the command must not create duplicate side effects.

## AC-020: Workspace Isolation

Given two sessions assigned separate Git worktrees,

When both sessions modify their respective workspaces,

Then their uncommitted changes must remain isolated.

## AC-021: Diagnostics

Given an unhealthy runtime or worker,

When the user runs diagnostics,

Then the system must provide actionable information about the problem.

## AC-022: Persistence Integrity

Given an event append or critical state transition,

When the operation fails,

Then the system must not leave the database in a partially committed logical state.

## AC-023: Protocol Compatibility

Given a client using a supported protocol version,

When a compatible server receives its requests,

Then the interaction must remain valid under the documented compatibility policy.

## AC-024: Independent Session Inspection

Given a running background session,

When a user queries it through the CLI or API,

Then its status, active turn, runtime, child agents, pending approvals and recent events must be inspectable without attaching a TUI.

---

# 30. Definition of Done

A feature is complete only when all applicable conditions are satisfied.

1. Implementation is complete.
2. Public interfaces are documented.
3. Unit tests are written.
4. Integration tests are written.
5. Failure cases are considered.
6. Error handling is implemented.
7. Logging and tracing are included where appropriate.
8. Security implications are reviewed.
9. Acceptance criteria are verified.
10. Documentation is updated.
11. Examples are provided where appropriate.
12. Formatting and linting pass.
13. No unrelated functionality is broken.

A passing compilation is not a definition of done.

---

# 31. CI/CD and Development Workflow

The repository must have a professional development workflow.

## 31.1 Required Commands

Use Cargo and Nox or equivalent reproducible automation.

Provide:

```text
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cargo build --workspace
```

Provide a Nox development automation layer where practical:

```text
uv run nox -s lint
uv run nox -s test
uv run nox -s build
uv run nox -s docs
uv run nox -s ci
```

If Nox introduces unnecessary complexity for a Rust-only project, document the decision and provide equivalent reproducible commands.

## 31.2 CI Pipeline

CI must include:

- Formatting.
- Clippy.
- Unit tests.
- Integration tests.
- Documentation checks.
- Dependency checks.
- Build checks.
- Migration tests.
- Cross-platform compilation where practical.

## 31.3 Branch Naming

Use:

```text
feat/<description>
fix/<description>
chore/<description>
refactor/<description>
docs/<description>
test/<description>
```

## 31.4 Changelog

Maintain a changelog following Keep a Changelog conventions.

---

# 32. Documentation Requirements

Documentation is a first-class deliverable.

The implementing agent must create documentation suitable for both human developers and AI coding agents.

## 32.1 Required Documentation

```text
README.md
CHANGELOG.md
CONTRIBUTING.md
LICENSE

AGENTS.md

docs/
├── getting-started/
│   ├── installation.md
│   ├── quickstart.md
│   └── configuration.md
│
├── architecture/
│   ├── overview.md
│   ├── domain-model.md
│   ├── session-lifecycle.md
│   ├── runtime-lifecycle.md
│   ├── event-architecture.md
│   ├── protocol-architecture.md
│   ├── multi-client-architecture.md
│   ├── execution-architecture.md
│   ├── orchestration.md
│   └── security.md
│
├── development/
│   ├── setup.md
│   ├── testing.md
│   ├── debugging.md
│   ├── contributing.md
│   └── adding-a-crate.md
│
├── api/
│   ├── protocol.md
│   ├── requests.md
│   ├── events.md
│   ├── errors.md
│   └── compatibility.md
│
├── extensions/
│   ├── providers.md
│   ├── tools.md
│   ├── skills.md
│   ├── mcp.md
│   ├── agents.md
│   └── executors.md
│
├── deployment/
│   ├── local.md
│   ├── daemon.md
│   ├── workers.md
│   ├── containers.md
│   └── remote.md
│
└── operations/
    ├── monitoring.md
    ├── recovery.md
    ├── backups.md
    └── troubleshooting.md
```

## 32.2 AI Agent Documentation

`AGENTS.md` must explain:

- Overall architecture.
- Crate responsibilities.
- Dependency boundaries.
- Coding conventions.
- Testing requirements.
- Architectural invariants.
- How to add providers.
- How to add tools.
- How to add execution backends.
- How to modify the protocol.
- How to run tests.

Keep instructions actionable.

Do not duplicate entire technical documents into `AGENTS.md`. Reference the relevant documentation.

## 32.3 Architecture Diagrams

Include Mermaid diagrams for:

1. Overall architecture.
2. Session lifecycle.
3. Runtime lifecycle.
4. Event delivery.
5. Background execution.
6. Approval flow.
7. Agent delegation.
8. Client attachment.
9. Crash recovery.
10. Deployment architecture.

All diagrams must reflect the actual implementation.

---

# 33. Packaging and Distribution

The application must be distributable as a standalone Rust application.

Required executables:

```text
craft
craft-server
craft-worker
```

The CLI may launch or manage the daemon.

The implementation may combine binaries where doing so simplifies local deployment, provided the architectural responsibilities remain separate.

Support:

- Linux binaries.
- macOS binaries.
- Windows binaries.
- Version information.
- Release artifacts.
- Installation instructions.
- Upgrade instructions.
- Database migration during upgrades.
- Graceful shutdown.
- Configuration migration.

The initial installation experience should be straightforward:

```bash
craft init
craft daemon start
craft
```

The exact installation mechanism is an implementation decision.

---

# 34. Important Architectural Constraints

These requirements override convenience-driven implementation decisions.

## 34.1 Never Couple Execution to Presentation

The agent runtime must never depend on Ratatui or terminal input.

The TUI is just another protocol client.

## 34.2 Never Couple Session Lifetime to Connection Lifetime

A session must not be owned by a WebSocket connection, terminal process or browser tab.

## 34.3 Never Make the Event Bus the Source of Truth

The durable event store is authoritative.

In-memory event broadcasting is only a delivery mechanism.

## 34.4 Never Treat an Event as an Arbitrary UI Instruction

Events must represent domain facts or explicitly defined protocol notifications.

A client must be able to reconstruct meaningful state from snapshots and events.

## 34.5 Never Let Tools Bypass the Permission System

All tool executions must pass through the permission broker.

## 34.6 Never Let a Child Agent Become an Untracked Background Process

Every child agent must be represented by a durable session or another explicitly modelled execution entity.

## 34.7 Never Assume Execution Is Local

All filesystem, process and command operations must go through the executor abstraction.

## 34.8 Never Assume a Command Is Safe to Retry

Side-effecting operations require idempotency or explicit recovery policies.

## 34.9 Never Trust the Client's View of Session State

The server is authoritative.

Client state is a projection of server state.

## 34.10 Never Introduce Distributed Infrastructure Prematurely

Start with a modular monolith.

Introduce separate services, message brokers and distributed coordination only when there is a demonstrated requirement.

---

# 35. Additional Features to Design for

The following capabilities are not necessarily part of the initial release, but their architectural implications must be considered.

### 35.1 Session Scheduling

Allow users to schedule coding tasks.

Examples:

- Run tests every night.
- Review a repository every morning.
- Execute a scheduled dependency audit.
- Resume an interrupted workflow.
- Run an agent at a specific time.

Scheduled execution should create or resume durable sessions.

### 35.2 Session Sharing

Allow authorized users to share sessions.

Support:
- Private sessions.
- Organization sessions.
- Read-only sharing.
- Collaborative sessions.
- Explicit access revocation.

### 35.3 Session Templates

Allow reusable session configurations.

Examples:
- Code review.
- Bug investigation.
- Feature implementation.
- Documentation generation.
- Security audit.
- Refactoring.

### 35.4 Agent Marketplace

Allow importing and installing agent profiles and extensions.

Support:
- Versioning.
- Dependency declarations.
- Permission declarations.
- Installation.
- Uninstallation.
- Compatibility validation.

### 35.5 Notifications

Support external notification adapters.

Potential integrations:
- Telegram.
- Email.
- Mobile push notifications.
- Slack.
- Webhooks.

Notifications must never be responsible for session execution.

### 35.6 Collaborative Coding

Allow multiple authorized users to interact with the same session.

The domain model and protocol should accommodate:
- User attribution.
- Message attribution.
- Approval attribution.
- Session ownership.
- Concurrent input.
- Activity history.

### 35.7 Remote Session Migration

Eventually allow moving a session between execution workers.

This requires:
- Workspace portability.
- Process-state handling.
- Checkpoint portability.
- Runtime lease transfer.
- Event sequence preservation.

Do not claim that arbitrary running operating-system processes can be transparently migrated.

---

# 36. Final Architectural Acceptance Scenario

This is the most important end-to-end demonstration.

The implementation agent MUST demonstrate the following scenario before declaring the project complete.

### Scenario: A coding session that survives everything

**Initial setup**

```text
craft daemon start
craft
```

Create a project and start a coding session.

```text
Project: craft-demo
Session: Implement authentication
Execution: Background
```

The agent begins working.

It:
1. Inspects the repository.
2. Creates a plan.
3. Spawns a researcher child session.
4. Spawns an implementer child session.
5. Creates a Git worktree.
6. Implements the requested feature.
7. Runs tests.

**Step 1 — Disconnect the TUI**

Terminate the TUI process completely.

Expected result:

- Daemon remains running.
- Parent session remains active.
- Child sessions remain active.
- Git worktree remains available.
- Managed processes remain alive.

**Step 2 — Connect another client**

Use a second independent client, preferably a separate CLI process implementing the public protocol.

Attach to the original session.

Expected result:

- Session metadata is retrieved.
- Missed events are replayed.
- Current execution state is reconstructed.
- Child sessions are visible.
- Existing process information is accessible.

**Step 3 — Trigger an approval**

The agent requests permission to execute a command.

Expected result:

- Approval request is persisted.
- Parent session enters the appropriate waiting state.
- The client receives the approval request.

Approve it through the second client.

Expected result:

- Approval decision is persisted.
- Runtime resumes.
- The original execution continues.

**Step 4 — Restart the daemon**

Perform a controlled daemon restart while the session has pending or recoverable work.

Expected result:

- Session identity is unchanged.
- Historical events remain available.
- Pending approvals remain intact.
- Eligible workers recover.
- Non-recoverable operations are marked for intervention.
- No side-effecting command is blindly repeated.

**Step 5 — Connect a third client**

Connect a third client and inspect the same session.

Expected result:

- Consistent session state.
- Consistent event history.
- Consistent child-session hierarchy.
- Consistent approval status.
- Consistent runtime information.

**Step 6 — Complete the task**

The agent finishes implementation.

Expected result:

- Parent session completes.
- Child sessions have their own final states.
- Tool execution history is available.
- Git changes are inspectable.
- Test results are persisted.
- Session can be resumed for another turn.

This demonstration must be automated as far as practical and included in integration testing.

---

# 37. Instructions to the AI Implementation Agent

You are responsible for architecting, implementing, testing and documenting `craft`.

This is a substantial software engineering project. Treat it as a production-grade platform rather than a prototype.

Follow these instructions.

## 37.1 First: Investigate

Do not immediately start writing code.

First:
1. Study Codex.
2. Study OpenCode.
3. Review their architectural patterns.
4. Produce the research documents.
5. Define the domain model.
6. Define crate boundaries.
7. Define protocol contracts.
8. Identify architectural risks.
9. Produce an implementation roadmap.

## 37.2 Second: Establish Architectural Foundations

Implement the most important foundations first:

- Domain model.
- Session lifecycle.
- Runtime lifecycle.
- Event persistence.
- Event sequencing.
- Persistence.
- Protocol.
- Application server.

Do not start with the TUI.

The TUI must be built on top of an already-functional server.

## 37.3 Third: Use Subagents Intelligently

You are encouraged to use subagents to parallelize implementation.

However, parallelization must respect architectural boundaries.

Suggested workstreams:

| Subagent | Responsibility |
|---|---|
| Architecture researcher | Codex/OpenCode research and ADRs |
| Domain engineer | Domain model and lifecycle |
| Persistence engineer | Database and event store |
| Protocol engineer | JSON-RPC and WebSocket |
| Runtime engineer | Agent loop and providers |
| Supervisor engineer | Background execution and recovery |
| Execution engineer | Executors and Git worktrees |
| Permission engineer | Policies and approval workflows |
| TUI engineer | Terminal client |
| QA engineer | Integration and fault-injection tests |
| Documentation engineer | Technical documentation |

Do not allow multiple subagents to independently redefine the same domain models or protocol contracts.

Establish shared interfaces first.

## 37.4 Fourth: Maintain Integration Quality

The main agent is responsible for integration.

You must:
- Review subagent changes.
- Resolve interface mismatches.
- Maintain consistent naming.
- Run workspace-wide tests.
- Check dependency boundaries.
- Prevent duplicated implementations.
- Keep documentation synchronized.

Do not merge subagent work simply because it compiles independently.

## 37.5 Fifth: Validate Every Milestone

Each implementation phase must have:

1. A clearly defined scope.
2. Acceptance criteria.
3. Implementation.
4. Unit tests.
5. Integration tests.
6. Documentation.
7. Verification results.

Do not declare a milestone complete based on partial functionality.

## 37.6 Sixth: Prioritize Correctness Over Feature Count

In particular, spend additional engineering effort on:

- Session durability.
- Runtime ownership.
- Event ordering.
- Event replay.
- Execution leases.
- Crash recovery.
- Approval persistence.
- Idempotency.
- Multi-client consistency.
- Workspace isolation.

These are the architectural foundations of `craft`.

A coding agent with hundreds of tools but unreliable session management is not a successful implementation.

---

# 38. Final Definition of the Product

`craft` is not a TUI that happens to run an AI coding agent.

It is a **headless, durable, event-driven coding-agent platform** with independently managed sessions, runtimes and client attachments.

Its central abstraction is the session.

Its execution engine is independent of its interfaces.

Its server provides a consistent, versioned protocol.

Its event store makes execution observable and recoverable.

Its supervisor enables long-running background work.

Its orchestration engine enables hierarchical agents.

Its execution abstraction allows local, containerized and remote development.

Its clients are interchangeable.

The first client happens to be a TUI. Future clients can be web applications, mobile applications, desktop applications, IDE integrations or external automation systems.

**The ultimate test of `craft` is simple:**

You should be able to start a coding task, close every client, restart the machine or daemon where recovery is supported, connect from an entirely different device, and continue managing the same durable session without losing its history or integrity.

That is what this architecture must deliver.

**Build `craft` around this principle.**
