# PRD 05: Durable Workflow Engine and Orchestration

**Target file:** `prds/05-workflows.md`  
**Project:** Craft  
**Language:** Rust  
**Priority:** Foundational  
**Status:** Proposed

---

# 1. Executive Summary

Craft must provide a first-class workflow engine that allows users and agents to orchestrate complex, multi-step coding tasks through structured, durable, resumable execution.

A workflow is a reusable orchestration definition composed of phases, transitions, execution policies, and completion conditions. Each phase delegates its actual work to Craft's existing agent runtime.

A workflow must not become a second agent runtime. It coordinates the existing runtime.

For example, a software implementation workflow might contain:

1. Understand the task.
2. Inspect the repository.
3. Produce an implementation plan.
4. Review the plan.
5. Wait for approval.
6. Implement the changes.
7. Run tests.
8. Review the implementation.
9. Address review findings.
10. Produce a final report.

Each phase has its own role, instructions, tool permissions, turn limits, and transition conditions.

The workflow engine must support:

- Declarative phase graphs.
- Custom workflow state machines.
- Typed workflow context.
- Phase-specific agent roles.
- Phase-specific tool sets and permission modes.
- Human approval and interaction.
- Conditional transitions.
- Retry and error policies.
- Nested workflows.
- Workflow invocation by users and agents.
- Durable workflow execution.
- Checkpointing and recovery.
- Multiple clients observing the same execution.
- Workflow inspection and debugging.
- Execution replay and branching.
- Extensible workflow registration.
- Built-in and user-defined workflows.

The implementation must learn from the mature workflow architecture in agenthicc, particularly its separation between workflow definitions, runners, phase lifecycle, execution handles, checkpoints, recovery coordination, and nested workflow stacks.

However, Craft must implement these concepts using Rust-native abstractions and its own durable session architecture.

The workflow engine must remain independent of the TUI. A workflow started through the TUI must be inspectable, controllable, and resumable through any other authorized Craft client.

---

# 2. Goals

## 2.1 Primary Goals

1. Provide a reusable workflow abstraction for complex agentic tasks.
2. Support declarative workflows without requiring custom Rust implementation.
3. Support custom workflows requiring specialized execution logic.
4. Execute phases through the existing agent runtime.
5. Persist workflow execution state independently of client connections.
6. Support pause, resume, cancellation, failure, and recovery.
7. Support nested workflows with structured result propagation.
8. Run every phase through Craft's central permission engine and approval flow.
9. Make every significant workflow transition observable.
10. Support deterministic workflow simulation using recorded agent and tool interactions.
11. Expose workflow operations through Craft's public protocol.
12. Allow built-in and user-defined workflow definitions.

## 2.2 Secondary Goals

- Support workflow templates and parameter validation.
- Support workflow versioning.
- Support workflow execution history.
- Support workflow comparison.
- Support workflow-level resource budgets.
- Support workflow scheduling through a separate automation subsystem.
- Support workflow composition with subagents and isolated worktrees.
- Provide a workflow authoring experience.

## 2.3 Non-Goals

The workflow engine is not intended to:

- Replace the agent runtime.
- Replace the subagent system.
- Replace the task scheduler.
- Replace the background worker supervisor.
- Become a general-purpose BPMN engine.
- Provide arbitrary Rust code execution through workflow definitions.
- Guarantee that arbitrary operating-system processes survive daemon restarts.
- Allow workflows to bypass session-level security policies.
- Require every workflow to use the same execution topology.
- Force every workflow into a simple linear phase sequence.

---

# 3. Lessons from agenthicc

The following architectural ideas from agenthicc should influence Craft's design.

## 3.1 A Workflow Is an Orchestration Layer

A workflow defines how an agent should progress through a task.

It does not independently implement:

- Provider communication.
- Agent turn execution.
- Tool invocation.
- Conversation management.
- Permission enforcement.
- Event persistence.
- Worker supervision.

These remain responsibilities of the corresponding Craft subsystems.

A workflow phase requests an agent turn using the existing runtime interfaces.

This ensures that direct turns and workflow turns share:

- Provider routing.
- Conversation history.
- Tool execution.
- Permission checks.
- Approval handling.
- Telemetry.
- Event persistence.
- Cancellation.
- Resource accounting.

## 3.2 Declarative and Custom Workflows

agenthicc supports two execution styles:

1. Declarative workflows whose phases are interpreted by a generic runner.
2. Custom workflows whose specialized runner implements a state machine.

Craft should preserve this flexibility.

A simple workflow should require only a definition.

A complicated workflow should be able to provide a custom Rust implementation without forcing the generic engine to understand its internal business logic.

## 3.3 Workflow Stack

A workflow may invoke another workflow.

The parent workflow suspends while the child executes. When the child returns, the parent receives a structured result and continues.

This is preferable to implementing workflow composition by manually copying messages between unrelated sessions.

## 3.4 Durable Checkpoints

Workflow state must survive:

- Client disconnection.
- TUI exit.
- Daemon restart.
- Worker restart.
- Provider failure.
- Tool failure.
- Explicit pause.

A checkpoint must preserve typed workflow state and its execution position.

The workflow must resume from its saved state rather than silently starting again.

## 3.5 Explicit Recovery and Ownership

A workflow execution must have a durable identity and a clear execution owner.

Two workers must not resume the same workflow execution concurrently.

A workflow checkpoint alone does not guarantee exclusive ownership.

Use the existing Craft worker supervision and lease architecture to enforce execution ownership.

## 3.6 Every Session Is Equivalent

Every session is equivalent to every other session. A workflow run, its phases and its child workflows are no exception.

A phase or child workflow inherits every setting it does not set (tool permissions, permission mode, budgets) and keeps what it sets itself. Its settings are never intersected with, narrowed by or clamped to its parent's.

Every phase turn goes through Craft's central permission engine and approval flow, like any other turn.

## 3.7 Workflow Is Not Subagent Orchestration

A workflow coordinates phases and state transitions.

A subagent pool delegates independent tasks to concurrent agents.

These concepts can be composed, but they must remain separate.

---

# 4. Terminology

Use these terms consistently throughout Craft.

| Term | Definition |
|---|---|
| Workflow | A reusable orchestration definition. |
| Workflow Definition | The immutable or versioned specification describing a workflow. |
| Workflow Version | A specific revision of a workflow definition. |
| Workflow Run | One execution of a workflow definition. |
| Workflow Frame | One workflow's position in a nested workflow stack. |
| Workflow Phase | A logical stage within a workflow. |
| Phase Attempt | One attempt to complete a phase. |
| Phase Turn | An agent turn executed on behalf of a phase. |
| Transition | A directed movement from one phase to another. |
| Workflow Context | Typed state shared between phases of a workflow run. |
| Checkpoint | A durable snapshot of workflow execution state. |
| Workflow Runner | The component responsible for executing a workflow. |
| Workflow Registry | The collection of available workflow definitions. |
| Workflow Invocation | A request to start or enter a workflow. |
| Workflow Return | A structured result returned by a child workflow to its parent. |
| Workflow Stack | The nested sequence of active workflow frames. |
| Workflow Recovery | Restoring a previously interrupted or paused workflow run. |
| Workflow Replay | Reconstructing or simulating a historical workflow execution. |

A workflow run is not the same as a session or execution.

A session may contain several workflow runs, direct agent turns, and child workflow invocations.

---

# 5. Architectural Overview

## 5.1 High-Level Architecture

The workflow subsystem should contain the following logical components:

```text
                         Craft Clients
                  TUI / Web / Mobile / IDE
                              |
                              v
                       Public Protocol
                              |
                              v
                       Session Manager
                              |
                              v
                       Workflow Service
                              |
               +--------------+--------------+
               |              |              |
               v              v              v
          Registry       Workflow Stack   Run Manager
               |              |              |
               v              v              v
          Definitions     Parent/Child    Run Handles
                              Frames           |
                                               v
                                         Workflow Runner
                                               |
                                     +---------+---------+
                                     |                   |
                                     v                   v
                               Phase Lifecycle      Checkpoints
                                     |
                                     v
                               Agent Runtime
                                     |
                         +-----------+-----------+
                         |           |           |
                         v           v           v
                      Provider     Tools      Subagents
                         |
                         v
                  Events / Transcript
                         |
                         v
                   Durable Storage
```

## 5.2 Component Responsibilities

| Component | Responsibility |
|---|---|
| Workflow Registry | Discovers and resolves workflow definitions. |
| Workflow Service | Public operations for workflow discovery and invocation. |
| Workflow Definition | Describes phases, transitions, parameters, and policies. |
| Workflow Stack | Tracks nested workflow execution. |
| Workflow Runner | Executes a workflow's orchestration logic. |
| Workflow Run Manager | Creates and manages durable workflow runs. |
| Workflow Run Handle | Owns one active run's lifecycle. |
| Phase Lifecycle | Enforces common phase execution and transition rules. |
| Workflow Context Store | Persists typed workflow context. |
| Checkpoint Store | Persists and restores workflow checkpoints. |
| Recovery Coordinator | Determines whether interrupted runs can safely resume. |
| Workflow Event Publisher | Publishes durable workflow lifecycle events. |
| Replay Engine | Reconstructs or simulates historical workflow runs. |

The exact crate boundaries must be determined after repository investigation.

Avoid creating a large number of tiny crates solely to mirror this conceptual diagram.

---

# 6. Workflow Domain Model

## 6.1 Workflow Definition

A workflow definition describes reusable orchestration behavior.

Conceptual Rust model:

```rust
pub struct WorkflowDefinition {
    pub id: WorkflowId,
    pub name: String,
    pub description: String,
    pub version: WorkflowVersion,
    pub parameters: Vec<WorkflowParameter>,
    pub execution: WorkflowExecutionSpec,
    pub metadata: WorkflowMetadata,
}
```

The definition must be independent of any particular session or execution.

It must be possible to inspect a workflow without starting it.

## 6.2 Workflow Identity

Each workflow must have a stable identifier.

Requirements:

- IDs must be unique within the relevant registry scope.
- Names must be human-readable.
- Names must not be used as the sole durable identity of a run.
- Definition versions must be explicit.
- A run must retain the exact definition version it started with.
- Updating a definition must not silently alter an already-running workflow.

## 6.3 Workflow Run

A workflow run represents one concrete execution.

Conceptual model:

```rust
pub struct WorkflowRun {
    pub id: WorkflowRunId,
    pub session_id: SessionId,
    pub workflow_id: WorkflowId,
    pub workflow_version: WorkflowVersion,
    pub parent_run_id: Option<WorkflowRunId>,
    pub status: WorkflowRunStatus,
    pub current_phase: Option<PhaseId>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}
```

A run must be durable and independently inspectable.

## 6.4 Workflow Run Status

At minimum:

```rust
pub enum WorkflowRunStatus {
    Created,
    Queued,
    Running,
    WaitingForApproval,
    WaitingForInput,
    Paused,
    Resuming,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
    Abandoned,
}
```

Define legal state transitions.

Do not allow arbitrary status mutation.

A workflow must not be reported as completed merely because its runner returned without an error. Completion must be explicitly established by the workflow lifecycle.

## 6.5 Workflow Context

Workflow context represents typed state accumulated during execution.

Examples:

- Original task.
- Repository analysis.
- Requirements.
- Implementation plan.
- Approval decision.
- Files changed.
- Test results.
- Review findings.
- Final summary.

Conceptual trait:

```rust
pub trait WorkflowContext:
    Send + Sync + Serialize + DeserializeOwned + 'static
{
    fn schema_version(&self) -> u32;
}
```

The actual trait design must account for object safety, async execution, and the need to serialize context.

The engine must not require every workflow to use one enormous generic context type.

Use typed, versioned context payloads with workflow-specific codecs.

Context requirements:

- Serializable.
- Versioned.
- Independently checkpointable.
- Validatable during restoration.
- Bounded by configurable size limits.
- Free from live process handles and unserializable runtime objects.

Avoid storing secrets in workflow context.

## 6.6 Workflow Phase

A phase represents one logical stage.

Conceptual model:

```rust
pub struct PhaseDefinition {
    pub id: PhaseId,
    pub name: String,
    pub description: Option<String>,
    pub agent_role: Option<AgentRole>,
    pub instructions: Option<String>,
    pub capability_policy: CapabilityPolicy,
    pub limits: PhaseLimits,
    pub output_schema: Option<SchemaReference>,
    pub transitions: Vec<PhaseTransition>,
}
```

A phase may consist of multiple agent turns and tool executions.

A phase is not necessarily one provider request.

## 6.7 Phase Attempt

A phase attempt records one effort to satisfy the phase's completion condition.

Conceptual model:

```rust
pub struct PhaseAttempt {
    pub id: PhaseAttemptId,
    pub workflow_run_id: WorkflowRunId,
    pub phase_id: PhaseId,
    pub attempt_number: u32,
    pub status: PhaseAttemptStatus,
    pub started_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    pub failure: Option<WorkflowFailure>,
}
```

Attempts must be durable and inspectable.

A retry must not overwrite the previous attempt.

## 6.8 Workflow Checkpoint

A checkpoint captures sufficient workflow state to restore execution safely.

Conceptual model:

```rust
pub struct WorkflowCheckpoint {
    pub id: CheckpointId,
    pub workflow_run_id: WorkflowRunId,
    pub workflow_id: WorkflowId,
    pub workflow_version: WorkflowVersion,
    pub context_schema_version: u32,
    pub phase_id: Option<PhaseId>,
    pub phase_attempt: u32,
    pub last_event_sequence: u64,
    pub context: SerializedWorkflowContext,
    pub status: WorkflowRunStatus,
    pub created_at: DateTime<Utc>,
    pub checksum: String,
}
```

The checkpoint must reference the durable event history from which subsequent state changes can be reconstructed.

---

# 7. Workflow Definition Styles

Craft must support two complementary workflow styles.

## 7.1 Declarative Workflow

A declarative workflow defines its phases and transitions as data.

Example:

```yaml
id: code-review
name: Code Review
version: 1

parameters:
  - name: target
    type: string
    required: true

phases:
  - id: inspect
    name: Inspect changes
    role: explorer
    instructions: Inspect the changes and identify risks.
    max_turns: 10
    transitions:
      - to: review
        when: phase_completed

  - id: review
    name: Review implementation
    role: reviewer
    instructions: Review the implementation and report findings.
    max_turns: 10
    transitions:
      - to: complete
        when: review_passed
      - to: fix
        when: review_failed

  - id: fix
    name: Address findings
    role: implementer
    instructions: Address the reported review findings.
    max_turns: 20
    transitions:
      - to: review
        when: phase_completed

  - id: complete
    terminal: true
```

The exact serialization format is a design decision.

YAML is illustrative, not a mandatory dependency.

Declarative workflows must support:

- Phase definitions.
- Phase instructions.
- Agent roles.
- Phase tool sets and permission modes.
- Phase limits.
- Transition rules.
- Conditional transitions.
- Terminal phases.
- Parameters.
- Approval gates.
- Retry policies.
- Error policies.

## 7.2 Generic Declarative Runner

The generic runner interprets a validated phase graph.

It is responsible for:

1. Loading the current phase.
2. Constructing the phase execution context.
3. Resolving the effective agent role.
4. Resolving the phase's permission settings (inherited unless the phase sets them).
5. Executing the phase turn.
6. Evaluating the completion condition.
7. Resolving the next transition.
8. Persisting the updated context.
9. Publishing lifecycle events.
10. Advancing or terminating the workflow.

The generic runner must not contain workflow-specific branches such as:

```rust
if workflow_name == "code_plan" {
    // Special behavior.
}
```

Workflow-specific behavior belongs in the workflow definition or custom runner.

## 7.3 Custom State-Machine Workflow

Some workflows need specialized logic that cannot be represented cleanly as a declarative phase graph.

Examples:

- Goal-oriented execution.
- Parallel implementation and integration.
- Workflow authoring.
- Complex browser-based research.
- Multi-stage artifact generation.
- Interactive workflows with domain-specific decisions.

Support custom Rust runners.

Conceptual interface:

```rust
#[async_trait]
pub trait WorkflowRunner: Send + Sync {
    async fn start(
        &mut self,
        context: &mut WorkflowExecutionContext,
    ) -> Result<WorkflowOutcome, WorkflowError>;

    async fn resume(
        &mut self,
        context: &mut WorkflowExecutionContext,
    ) -> Result<WorkflowOutcome, WorkflowError>;

    async fn cancel(
        &mut self,
        context: &mut WorkflowExecutionContext,
    ) -> Result<(), WorkflowError>;
}
```

This is illustrative. The implementation must establish a coherent async trait and context ownership model.

Custom runners must use the shared phase lifecycle and persistence contracts wherever possible.

A custom runner must not bypass:

- Event persistence.
- Checkpointing.
- Permission enforcement.
- Cancellation.
- Resource limits.
- Execution ownership.
- Error finalization.

## 7.4 Workflow Runner Construction

Workflow definitions must own their runner construction.

The session manager must not contain a switch statement for every built-in workflow.

Use a registry descriptor or factory abstraction.

The registry should be able to resolve:

- Workflow metadata.
- Definition version.
- Parameter schema.
- Execution style.
- Runner factory.
- Context codec.
- Invocation policy.
- Required capabilities.

Workflow discovery should not require constructing the runner or importing every workflow implementation.

---

# 8. Workflow Registry and Discovery

## 8.1 Registry

Provide a central registry for workflow definitions.

The registry must support:

- Registration.
- Lookup by ID.
- Lookup by name.
- Listing.
- Filtering.
- Version resolution.
- Provenance.
- Enable/disable status.
- Validation.
- Duplicate detection.

## 8.2 Registration Sources

Support the following conceptual sources:

1. Built-in workflows.
2. User-global workflows.
3. Project-local workflows.
4. Installed workflow packages.
5. Trusted extension providers.

The actual source-loading mechanism must follow Craft's plugin and configuration architecture.

## 8.3 Provenance

Every registered workflow must expose its origin.

For example:

```rust
pub enum WorkflowSource {
    BuiltIn,
    UserGlobal,
    ProjectLocal,
    InstalledPackage,
    ExternalProvider,
}
```

Provenance is important for trust, debugging, and conflict resolution.

## 8.4 Duplicate Resolution

Define deterministic precedence.

A project-local workflow must not silently replace a built-in workflow with the same identity unless the override mechanism explicitly permits it.

Display duplicate and shadowing information to users.

## 8.5 Lazy Discovery

Listing workflows must be cheap.

The registry should load lightweight descriptors first.

Only construct workflow-specific execution components when a workflow is actually invoked.

---

# 9. Phase Lifecycle

The phase lifecycle is one of the most important shared abstractions in the system.

Both declarative and custom workflows must use it.

## 9.1 Phase Entry

When entering a phase:

1. Validate that the transition is legal.
2. Update the workflow run's current phase.
3. Create a phase attempt.
4. Resolve the agent role.
5. Resolve phase instructions.
6. Resolve the phase's permission settings (inherited unless the phase sets them).
7. Resolve the phase's execution limits.
8. Persist the phase-entry event.
9. Persist a checkpoint.
10. Begin the agent turn.

A phase must not start provider execution before its initial durable state is recorded.

## 9.2 Phase Execution

A phase executes through the normal Craft agent runtime.

It must receive:

- The session conversation.
- The workflow context.
- The current phase.
- Phase-specific instructions.
- The phase's permission settings.
- Relevant workflow parameters.
- Relevant previous phase outputs.
- Remaining execution budget.
- Cancellation context.

Do not create a separate provider or tool execution implementation for workflows.

## 9.3 Phase Completion

A phase must have an explicit completion contract.

Possible completion mechanisms:

- Successful agent turn plus explicit completion signal.
- Required structured output.
- Workflow-specific transition tool.
- Custom validation function.
- Explicit human approval.
- Domain-specific artifact validation.

An assistant message saying "done" must not automatically mean the phase is complete.

Completion must be established by runtime-observed evidence or a validated completion signal.

## 9.4 Phase Transition

Transitions must be explicit.

A transition may be:

- Unconditional.
- Conditional.
- Based on structured phase output.
- Based on workflow context.
- Based on approval.
- Based on a custom transition evaluator.

Transition resolution must be deterministic for the same recorded inputs.

Persist the chosen transition and its reason.

## 9.5 Phase Exit

Before leaving a phase:

1. Validate its completion condition.
2. Validate required outputs.
3. Persist its final attempt state.
4. Persist context updates.
5. Persist the transition decision.
6. Publish the phase-completed event.
7. Create a checkpoint.
8. Enter the next phase or finish the workflow.

A phase must not be marked complete before its durable completion boundary succeeds.

## 9.6 Phase Lifecycle Hooks

Provide extension points for:

- Before phase entry.
- After phase entry.
- Before agent turn.
- After agent turn.
- Before transition.
- After transition.
- On phase retry.
- On phase failure.
- On phase completion.

Hooks must be:

- Bounded.
- Observable.
- Failure-isolated where appropriate.
- Unable to change permission settings or approve requests.
- Explicit about whether they may mutate workflow context.

A hook failure must have a documented effect on the workflow.

---

# 10. Retry, Error and Attempt Policies

## 10.1 Separate Provider Retries from Phase Retries

A provider transport failure is not automatically a failed phase.

For example:

- A provider returns HTTP 429.
- A network connection drops.
- A request times out.
- A tool invocation fails.
- An agent turn ends without producing the required phase completion signal.

These cases require different policies.

Provider retry policy belongs to the provider/runtime layer.

Phase retry policy belongs to the workflow layer.

## 10.2 Phase Retry Policy

Support configurable:

- Maximum attempts.
- Retryable failure categories.
- Backoff strategy.
- Maximum total phase duration.
- Maximum agent turns.
- Maximum tool invocations.
- Maximum token or cost budget.
- Retry instructions.
- User intervention policy.

Example:

```yaml
retry:
  max_attempts: 5
  backoff:
    strategy: exponential
    initial_delay: 1s
    max_delay: 30s
  retry_on:
    - missing_completion_signal
    - recoverable_validation_failure
```

## 10.3 Progress-Aware Retry

Learn from agenthicc's distinction between an agent that is not completing the phase because it is merely talking and one that is actively making progress.

A workflow may define different budgets for:

- No observable progress.
- Observable progress without phase completion.
- Recoverable execution failures.

Possible progress evidence:

- Tool invocation.
- File modification.
- Successful validation.
- Artifact creation.
- Explicit structured progress update.

Progress evidence must come from runtime observations, not merely the agent's claims.

A progress-aware policy must still have a hard upper bound.

It must never allow unlimited retries.

## 10.4 Failure Classification

Define stable failure categories.

At minimum:

```rust
pub enum WorkflowFailureKind {
    ProviderFailure,
    ToolFailure,
    PermissionDenied,
    ApprovalRejected,
    Timeout,
    Cancelled,
    MissingCompletionSignal,
    ValidationFailure,
    CheckpointFailure,
    ContextSerializationFailure,
    IncompatibleDefinition,
    ResourceLimitExceeded,
    WorkflowBug,
    Unknown,
}
```

The exact categories should be extensible.

## 10.5 Error Finalization

All workflow errors must pass through one shared finalization path.

The finalizer must:

1. Capture the error.
2. Capture the latest safe workflow context.
3. Identify the current phase and attempt.
4. Persist a structured failure record.
5. Persist a recoverable checkpoint when possible.
6. Update workflow run status.
7. Release execution ownership only after the durable state is safe.
8. Publish the failure event.
9. Make the failure inspectable by clients.

An exception must not silently destroy the workflow's last recoverable state.

## 10.6 Attempt Exhaustion

When a phase exhausts its budget:

- Mark the attempt as exhausted.
- Preserve the workflow context.
- Record why the phase stopped.
- Provide the current progress summary.
- Make the workflow resumable if its state remains valid.
- Allow the user to decide whether to retry, skip, or cancel when the workflow permits those actions.

Headless execution must use an explicit non-interactive policy rather than waiting indefinitely for user input.

---

# 11. Permissions and Security

## 11.1 Permission Inheritance

Every session is equivalent to every other session (§3.6).

A phase's permission settings are resolved by inheritance, not by intersection:

```text
phase_setting =
    the phase's own setting, if the phase or its agent role sets it
    otherwise the workflow run's setting
    otherwise the session's setting
```

A setting the phase sets is used as written. It is never intersected with, narrowed by or clamped to the session's or the parent workflow's setting.

Every tool call is still evaluated by the central permission engine: explicit deny rules, the active permission mode and the approval flow apply to phase turns exactly as they apply to any other turn.

## 11.2 Phase Permission Settings

A phase definition may set its own permission settings, using the same vocabulary as a session, for:

- Filesystem reads.
- Filesystem writes.
- Shell execution.
- Network access.
- Browser access.
- Git operations.
- Tool invocation.
- Subagent spawning.
- Workflow invocation.
- External integrations.

The exact capability vocabulary must reuse Craft's central permission model.

Do not introduce an independent workflow permission system.

## 11.3 Human Approval

A workflow may define approval gates.

Examples:

- Approve implementation plan.
- Approve destructive operation.
- Approve external deployment.
- Approve publication.
- Approve changes outside the workspace.

An approval gate must be a durable workflow state.

It must not be implemented as a blocking terminal prompt.

When approval is required:

1. Persist the approval request.
2. Set the workflow run to `WaitingForApproval`.
3. Publish the event.
4. Allow any authorized client to inspect the request.
5. Accept or reject the decision.
6. Persist the decision.
7. Resume the workflow according to its transition rules.

The approval must be bound to the relevant workflow run, phase, and proposed action.

## 11.4 User Input

Support phases that require user input.

Examples:

- Clarifying requirements.
- Selecting an implementation strategy.
- Choosing between alternatives.
- Providing missing configuration.

The workflow must persist its waiting state and resume when input arrives.

Do not assume the initiating client remains connected.

## 11.5 Trust Boundaries

Treat workflow definitions and outputs according to their provenance.

A project-local workflow must not automatically gain access to user-global secrets or unrestricted host capabilities.

External workflow packages must be reviewed and validated before execution.

---

# 12. Workflow Composition and Nested Execution

## 12.1 Nested Workflow Invocation

A workflow may invoke another workflow.

Example:

```text
software_delivery
  |
  +-- inspect_repository
  |
  +-- code_plan
  |     |
  |     +-- clarify
  |     +-- plan
  |     +-- review_plan
  |
  +-- implementation
  |     |
  |     +-- parallel_code_plan
  |
  +-- quality_review
  |
  +-- final_report
```

The parent workflow must suspend while a child workflow runs.

The child returns a structured result to the parent.

## 12.2 Workflow Stack

Implement a durable workflow stack.

Conceptual frame:

```rust
pub struct WorkflowFrame {
    pub frame_id: WorkflowFrameId,
    pub workflow_run_id: WorkflowRunId,
    pub workflow_id: WorkflowId,
    pub parent_frame_id: Option<WorkflowFrameId>,
    pub invocation_id: WorkflowInvocationId,
    pub status: WorkflowFrameStatus,
}
```

The stack must support:

- Push child workflow.
- Suspend parent.
- Execute child.
- Complete child.
- Return result.
- Resume parent.
- Abandon child.
- Cancel child.
- Recover nested execution after restart.

## 12.3 Structured Return Packet

A child workflow must return more than a free-form string.

Conceptual model:

```rust
pub struct WorkflowReturn {
    pub workflow_run_id: WorkflowRunId,
    pub status: WorkflowReturnStatus,
    pub summary: String,
    pub outputs: Vec<WorkflowOutput>,
    pub artifacts: Vec<ArtifactReference>,
    pub metrics: WorkflowMetricsSummary,
    pub failure: Option<WorkflowFailure>,
}
```

The parent receives:

- Child summary.
- Validated outputs.
- Artifact references.
- Completion status.
- Relevant warnings.
- Failure information.

The child must not directly mutate arbitrary parent context.

The parent explicitly consumes and validates the return packet.

## 12.4 Child Workflow Permissions

A child workflow inherits every permission setting it does not set from its parent and keeps the settings it sets itself.

Its settings are never intersected with, narrowed by or clamped to the parent's (§3.6).

The parent must be able to inspect the child's declared capability requirements before invocation.

## 12.5 Stack Limits

Prevent:

- Infinite recursive invocation.
- Workflow cycles.
- Excessive nesting.
- Unbounded child creation.

Provide configurable maximum nesting depth and resource limits.

Detect cycles where the invocation structure allows static detection.

For dynamic cycles, enforce runtime depth and recursion limits.

## 12.6 Invocation Modes

Support:

**Base selection**

Select a workflow as the default workflow for subsequent user requests in a session.

**One-shot invocation**

Run a workflow for a particular task and return its result to the caller.

**Agent-requested invocation**

Allow an agent to request another workflow through a controlled tool.

**Programmatic invocation**

Allow other Craft subsystems to invoke workflows through the workflow service.

The invocation mode must be persisted.

---

# 13. Workflow and Agent Interaction

## 13.1 Workflow Discovery Tools

Provide model-facing tools that allow an agent to discover available workflows.

Conceptual tools:

- `list_workflows`
- `get_workflow`
- `workflow_status`
- `enter_workflow`

These tools must return bounded, useful information.

The model should be able to discover:

- Workflow purpose.
- When to use it.
- Required parameters.
- Expected outputs.
- Required capabilities.
- Whether human interaction is required.
- Whether nested invocation is supported.

## 13.2 Agent-Requested Invocation

An eligible workflow may opt in to agent invocation.

The agent requests a child workflow.

The request must be validated after the current agent turn reaches a safe boundary.

Do not allow a workflow invocation to interrupt an active provider request or corrupt an open tool-call exchange.

## 13.3 Invocation Approval

Invocation policy must support:

- Automatic invocation for explicitly trusted workflows.
- User approval.
- Denial.
- Headless restrictions.

A workflow requiring interactive human input must not be silently admitted in a headless execution context.

## 13.4 Workflow Status Tool

The agent should be able to inspect its current workflow state.

Return:

- Current workflow.
- Current phase.
- Attempt number.
- Run status.
- Available transitions.
- Pending approval or input.
- Recent child workflow results.

Avoid exposing internal credentials or sensitive execution metadata.

---

# 14. Workflow Persistence and Recovery

## 14.1 Durable Run Identity

Every workflow run must have a stable identifier.

The identifier must survive:

- Client reconnect.
- Daemon restart.
- Worker reassignment.
- Phase retry.
- Workflow resume.

A new workflow run must not be created simply because the original client disconnected.

## 14.2 Checkpoint Boundaries

At minimum, checkpoint:

- Before the first phase turn.
- On phase entry.
- After phase completion.
- After transition selection.
- After important context mutation.
- Before waiting for approval.
- Before waiting for user input.
- During explicit pause.
- After recovery.
- At terminal completion.

Custom workflows must declare or use safe checkpoint boundaries.

## 14.3 Checkpoint Contents

Include:

- Workflow run identity.
- Definition identity and version.
- Current phase.
- Attempt number.
- Typed context payload.
- Context schema version.
- Workflow stack.
- Parent/child relationships.
- Last committed event sequence.
- Conversation reference.
- Relevant agent state references.
- Provider profile identity.
- Workspace identity.
- Runtime compatibility information.
- Pending approval or input references.
- Artifact references.

Do not serialize live provider clients, open sockets, Tokio tasks, process handles, or arbitrary in-memory objects.

## 14.4 Recovery Coordinator

Implement a dedicated recovery coordinator.

It must determine whether a workflow run can be safely restored.

Validation must include:

- Checkpoint integrity.
- Checkpoint schema compatibility.
- Workflow definition availability.
- Workflow version compatibility.
- Context decoding.
- Session identity.
- Conversation history consistency.
- Event cursor consistency.
- Provider profile compatibility.
- Workspace compatibility.
- Parent/child stack consistency.
- Execution ownership.

Recovery must fail closed when essential invariants cannot be established.

Do not silently start a fresh workflow when restoration fails.

## 14.5 Run Ownership and Leases

A workflow run must have one active execution owner.

Use the durable worker lease and supervision architecture.

The lease must prevent two workers from simultaneously advancing one workflow run.

Ownership acquisition must be atomic.

A worker must not begin provider or tool execution until ownership is confirmed.

On worker loss:

1. Detect lease expiry or confirmed worker failure.
2. Mark the execution interrupted.
3. Preserve the last committed checkpoint.
4. Identify unfinished operations.
5. Determine which operations are safe to retry.
6. Make the run recoverable where possible.
7. Publish a recovery event.

Do not use a simple timestamp timeout as proof that a local process is dead if stronger process identity checks are available.

## 14.6 Interrupted Operations

Classify unfinished work:

- Safe to retry.
- Safe to reconstruct from recorded output.
- Requires user intervention.
- Cannot be resumed automatically.

A workflow must never silently repeat an irreversible side effect.

Examples include:

- Publishing a release.
- Deploying to production.
- Sending a payment.
- Deleting external resources.
- Merging a pull request.

## 14.7 Definition Compatibility

A workflow definition may change while a run is paused.

The run must retain its original definition identity and version.

Support one of the following explicit strategies:

1. Resume using the exact original definition version.
2. Migrate the checkpoint through an explicit migration.
3. Reject automatic resume and require a user decision.

Never silently execute a saved checkpoint using a structurally different workflow definition.

---

# 15. Workflow Replay and Debugging

Workflow execution must integrate with Craft's telemetry and transcript architecture.

## 15.1 Workflow Timeline

Provide a unified timeline containing:

- Workflow creation.
- Workflow start.
- Phase entry.
- Phase attempts.
- Agent turns.
- Provider invocations.
- Tool invocations.
- Approval requests.
- Approval decisions.
- Phase transitions.
- Child workflow invocations.
- Checkpoints.
- Pauses.
- Resumes.
- Failures.
- Completion.

Each timeline entry must link to the relevant durable event.

## 15.2 Replay Modes

Support:

1. Inspection replay.
2. Deterministic simulation.
3. Provider re-execution.
4. Branch from checkpoint.
5. Comparative replay.

Inspection replay reconstructs what happened.

Deterministic simulation reuses recorded provider responses and tool outputs.

Provider re-execution creates a new execution and must never overwrite the original run.

## 15.3 Replay Safety

Side-effecting tools must not be automatically re-executed.

Replay must respect each tool's replay policy.

Require explicit approval where re-execution could modify external state.

## 15.4 Workflow Comparison

Allow comparison of:

- Original and replayed phase sequences.
- Phase durations.
- Number of attempts.
- Provider usage.
- Tool invocations.
- Outputs.
- Failure points.
- Final workflow results.

## 15.5 Diagnostic Export

Provide a sanitized workflow diagnostic bundle containing:

- Workflow definition reference.
- Workflow run metadata.
- Event history.
- Checkpoints.
- Phase attempts.
- Provider invocation metadata.
- Tool invocation metadata.
- Trace references.
- Recovery diagnostics.

Redact credentials and apply the configured content-capture policy.

---

# 16. Workflow Parameters and Outputs

## 16.1 Parameters

A workflow may declare typed input parameters.

Supported types should include:

- String.
- Boolean.
- Integer.
- Number.
- Enum.
- Array.
- Object.
- File reference.
- Workspace reference.
- Artifact reference.

Each parameter may define:

- Name.
- Description.
- Type.
- Required status.
- Default value.
- Validation constraints.
- Sensitive flag.
- User-facing display metadata.

Validate all parameters before creating a workflow run.

## 16.2 Parameter Provenance

Record where each parameter originated:

- User input.
- Parent workflow.
- Agent invocation.
- Configuration.
- Scheduled invocation.
- API request.

Parameter provenance is useful for auditing and replay.

## 16.3 Outputs

A workflow may declare structured outputs.

Outputs must be validated against the declared schema before publication.

Support:

- Scalar outputs.
- Structured objects.
- Artifact references.
- File references.
- Execution summaries.

Do not rely exclusively on natural-language final responses as machine-readable workflow output.

## 16.4 Output Publication

A workflow may produce artifacts that need to become visible to its caller or parent workflow.

Publication must be explicit.

A child workflow must not automatically publish arbitrary files into the parent's workspace.

Define artifact ownership, visibility, and publication policy.

---

# 17. Workflow Budgets and Resource Management

Provide workflow-level and phase-level resource limits.

At minimum:

- Maximum total duration.
- Maximum phase duration.
- Maximum agent turns.
- Maximum phase attempts.
- Maximum provider invocations.
- Maximum tool invocations.
- Maximum parallel agents.
- Maximum nested workflow depth.
- Maximum token usage.
- Maximum estimated cost.
- Maximum artifact size.
- Maximum checkpoint size.

A workflow's limits must be bounded by system resource limits (nesting depth, concurrency, fan-out).

A child workflow inherits every budget it does not set from its parent and keeps the budgets it sets itself. Its budgets are not clamped to the parent's remaining budget (§3.6).

Each run's budget consumption is accounted separately.

Budget consumption must be observable.

---

# 18. Built-In Workflows

Craft should initially ship with a small set of high-value built-in workflows.

The initial selection must demonstrate the engine's capabilities without turning the workflow subsystem into a collection of hard-coded special cases.

## 18.1 `code_plan`

Purpose: plan, review, and implement a coding task.

Suggested phases:

1. Understand.
2. Inspect.
3. Plan.
4. Review plan.
5. Wait for approval.
6. Implement.
7. Verify.
8. Review changes.
9. Finalize.

## 18.2 `parallel_code_plan`

Purpose: execute independent implementation tasks concurrently.

Suggested phases:

1. Inspect repository.
2. Decompose task.
3. Build dependency graph.
4. Create isolated worktrees.
5. Spawn worker sessions.
6. Monitor workers.
7. Collect results.
8. Integrate changes.
9. Run full verification.
10. Final review.

This workflow must use Craft's worktree and worker-supervision systems rather than implementing a separate worker lifecycle.

## 18.3 `goal_flow`

Purpose: translate a broad goal into smaller goals and achieve them systematically.

Suggested phases:

1. Clarify intent.
2. Define goals.
3. Prioritize.
4. Implement each goal.
5. Verify each goal.
6. Summarize progress.

Support:

- Goal status.
- Progress-aware retries.
- Skip and postpone.
- User intervention.
- Durable goal context.

## 18.4 `create_workflow`

Purpose: create a new workflow definition.

Suggested phases:

1. Understand the requested workflow.
2. Identify required phases.
3. Define transitions.
4. Define context and outputs.
5. Generate workflow definition or implementation.
6. Validate schema.
7. Validate graph.
8. Run sandbox tests.
9. Review security.
10. Publish the workflow.

The authoring process must stage changes before publication.

## 18.5 `create_skill`

Purpose: create a reusable agent skill.

This should demonstrate a workflow invoking a separate authoring subsystem.

## 18.6 Future Workflows

Potential future built-ins:

- `mobile_friendly`.
- `ui_ux_pro_max`.
- `reconstruct_site`.
- `site_imitate`.
- `make_book`.
- `release_management`.
- `security_audit`.
- `documentation_audit`.

Do not implement all of these as part of the initial workflow engine milestone.

---

# 19. Workflow Scheduling and Automation

Workflow scheduling must remain a separate subsystem.

A scheduled workflow is an invocation mechanism, not a workflow execution model.

The scheduler is responsible for:

- Recurrence.
- Due-time calculation.
- Schedule ownership.
- Occurrence identity.
- Admission policy.
- Dispatch.
- Duplicate prevention.

The workflow engine is responsible for executing the admitted workflow.

The integration should look like:

```text
Schedule
   |
   v
Scheduler
   |
   v
Workflow Invocation
   |
   v
Durable Workflow Run
   |
   v
Background Worker
   |
   v
Workflow Runner
```

Requirements:

- Scheduled executions must create durable workflow runs.
- Each occurrence must have a unique identity.
- Duplicate dispatch must not create duplicate workflow runs.
- The exact workflow definition version must be captured at admission.
- Schedule edits must not mutate already-admitted runs.
- Background execution must use the same workflow engine as interactive execution.

Do not implement cron parsing or recurrence scheduling inside the workflow runner.

---

# 20. Public Protocol and Client Experience

The workflow engine must be accessible through Craft's protocol.

The TUI is a client, not the owner of workflow state.

## 20.1 Workflow Discovery

Conceptual APIs:

```text
GET /workflows
GET /workflows/{workflow_id}
GET /workflows/{workflow_id}/versions
```

Support:

- Filtering.
- Pagination.
- Source/provenance.
- Version information.
- Parameter schemas.
- Capability requirements.

## 20.2 Workflow Invocation

```text
POST /sessions/{session_id}/workflows
POST /workflows/{workflow_id}/runs
```

Invocation must validate:

- Workflow availability.
- Definition version.
- Parameters.
- Session authorization.
- Capability requirements.
- Resource limits.
- Invocation policy.

## 20.3 Workflow Inspection

```text
GET /workflow-runs/{run_id}
GET /workflow-runs/{run_id}/phases
GET /workflow-runs/{run_id}/attempts
GET /workflow-runs/{run_id}/timeline
GET /workflow-runs/{run_id}/checkpoints
GET /workflow-runs/{run_id}/children
```

## 20.4 Workflow Control

```text
POST /workflow-runs/{run_id}/pause
POST /workflow-runs/{run_id}/resume
POST /workflow-runs/{run_id}/cancel
POST /workflow-runs/{run_id}/retry
POST /workflow-runs/{run_id}/skip
POST /workflow-runs/{run_id}/input
POST /workflow-runs/{run_id}/approval
```

Only expose operations supported by the workflow's declared transition policy.

## 20.5 Workflow Event Streaming

Publish workflow events through the existing session event transport.

Clients must be able to:

- Subscribe to workflow updates.
- Reconnect.
- Resume from the last observed sequence.
- Retrieve missed events.
- Inspect nested workflow activity.
- Observe approval and input requests.
- Observe recovery and failure events.

Event delivery must use the same durable event semantics as other Craft session events.

## 20.6 TUI Experience

The TUI should provide:

- Workflow selection.
- Workflow invocation.
- Current workflow indicator.
- Current phase indicator.
- Attempt count.
- Progress summary.
- Approval interaction.
- Input interaction.
- Pause/resume.
- Cancellation.
- Nested workflow navigation.
- Workflow inspection.

The TUI must not implement its own workflow state machine.

## 20.7 Web and Mobile Clients

The protocol must support:

- Workflow discovery.
- Workflow execution.
- Live progress.
- Approval.
- Input.
- Pause/resume.
- Child workflow navigation.
- Historical inspection.

A disconnected client must not stop the workflow.

---

# 21. Workflow Authoring and Validation

## 21.1 Definition Validation

Before registration, validate:

- Workflow identity.
- Version.
- Parameter schemas.
- Phase identifiers.
- Duplicate phase IDs.
- Transition targets.
- Terminal phases.
- Reachability.
- Cycles.
- Retry policies.
- Resource limits.
- Capability declarations.
- Output schemas.

Cycles may be valid when explicitly supported, but they must have bounded execution semantics.

Reject invalid definitions before execution.

## 21.2 Static Graph Analysis

Provide graph validation that detects:

- Unreachable phases.
- Missing terminal phases.
- Invalid transition targets.
- Unconditional transition ambiguity.
- Unbounded cycles.
- Missing error handling.
- Impossible phase policies.
- Incompatible nested invocation declarations.

Validation should produce actionable diagnostics.

## 21.3 Workflow Versioning

A workflow update creates a new definition version.

Support:

- Version history.
- Definition fingerprints.
- Compatibility checks.
- Explicit migration declarations.
- Rollback to previous versions.

Never mutate the definition snapshot associated with an existing run.

## 21.4 Sandboxed Validation

User-authored workflows must be validated before publication.

The validation environment must not automatically grant production capabilities.

Support:

- Schema validation.
- Graph validation.
- Context serialization tests.
- Checkpoint restoration tests.
- Transition tests.
- Simulated agent turns.
- Permission tests.
- Replay tests.

## 21.5 Publication

Publishing a workflow must be an explicit operation.

A workflow under development should remain staged until validation succeeds and the user or authorized process approves publication.

---

# 22. Rust Workspace and Module Design

The exact crate layout must be determined after inspecting Craft's existing workspace.

A possible logical structure:

```text
crates/
  craft-workflows/
    src/
      lib.rs
      definition/
        mod.rs
        model.rs
        validation.rs
        graph.rs
        version.rs
      registry/
        mod.rs
        registry.rs
        descriptor.rs
        provenance.rs
      execution/
        mod.rs
        service.rs
        runner.rs
        context.rs
        handle.rs
        lifecycle.rs
        transition.rs
        attempts.rs
        outcome.rs
      stack/
        mod.rs
        frame.rs
        stack.rs
        invocation.rs
        return_packet.rs
      checkpoint/
        mod.rs
        model.rs
        codec.rs
        store.rs
        recovery.rs
      policy/
        mod.rs
        resolver.rs
      replay/
        mod.rs
        manifest.rs
        engine.rs
      builtins/
        mod.rs
        code_plan/
        parallel_code_plan/
        goal_flow/
        create_workflow/
```

This is a logical proposal, not a mandate to create every module or directory.

## 22.1 Dependency Direction

The workflow subsystem may depend on:

- Domain types.
- Agent runtime interfaces.
- Provider abstractions.
- Tool execution interfaces.
- Permission interfaces.
- Event interfaces.
- Storage interfaces.
- Worker supervision interfaces.

Avoid circular dependencies.

The agent runtime must not depend on concrete built-in workflows.

The TUI must not own workflow execution logic.

## 22.2 Async Runtime

Use Tokio for asynchronous execution.

Requirements:

- Cancellation-safe operations.
- Bounded task creation.
- No blocking filesystem or database operations on async executor threads.
- No unbounded background tasks.
- Structured task ownership.
- Explicit shutdown behavior.

## 22.3 Serialization

Use the project's selected serialization conventions.

Workflow definitions and checkpoints must be versioned.

Do not use Rust's in-memory type layout as a persistence format.

## 22.4 Trait Design

Avoid overusing trait objects.

Use generic types where compile-time guarantees provide meaningful value.

Use trait objects where runtime registration and extensibility require them.

Custom workflow implementations must remain object-safe where they are stored dynamically.

Avoid forcing all workflows into one generic context type.

---

# 23. Testing Strategy

Testing must establish correctness of the workflow engine independently of any particular UI.

## 23.1 Definition Tests

Test:

- Valid definitions.
- Invalid definitions.
- Duplicate phase IDs.
- Missing transition targets.
- Missing terminal phases.
- Unreachable phases.
- Conditional transitions.
- Bounded cycles.
- Unbounded cycles.
- Invalid parameters.
- Version compatibility.

## 23.2 Registry Tests

Test:

- Built-in registration.
- User registration.
- Duplicate detection.
- Provenance.
- Lazy resolution.
- Version lookup.
- Enable/disable.
- Source precedence.

## 23.3 Declarative Runner Tests

Test:

- Linear workflow.
- Branching workflow.
- Conditional transition.
- Terminal phase.
- Phase retry.
- Phase failure.
- Approval gate.
- User input.
- Resource exhaustion.
- Cancellation.
- Checkpoint creation.

## 23.4 Custom Runner Tests

Test:

- Runner construction.
- Initial execution.
- Resume.
- Cancellation.
- Context serialization.
- Checkpoint restoration.
- Error finalization.
- Definition compatibility.

## 23.5 Workflow Stack Tests

Test:

- Parent execution.
- Child invocation.
- Parent suspension.
- Child completion.
- Return packet delivery.
- Parent resumption.
- Child failure.
- Child cancellation.
- Abandonment.
- Maximum depth.
- Recursive invocation.
- Stack recovery after restart.

## 23.6 Permission Tests

Test:

- Session permission inheritance.
- Parent permission inheritance.
- A phase's own settings are used as written, not intersected with the parent's.
- A child workflow's own settings are used as written, not clamped to the parent's.
- Agent role tool sets.
- Deny rules apply to phase turns.
- The permission mode applies to phase turns.
- Approval requirements.
- Headless handling of interactive gates.
- Hooks cannot change permission settings or approve requests.

## 23.7 Checkpoint and Recovery Tests

Test:

- Checkpoint creation.
- Checkpoint integrity.
- Context serialization.
- Context schema migration.
- Definition compatibility.
- Corrupted checkpoint.
- Missing definition.
- Conversation cursor mismatch.
- Event cursor mismatch.
- Worker interruption.
- Lease acquisition.
- Duplicate resume prevention.
- Recovery after process restart.

## 23.8 Retry Tests

Test:

- Provider error does not automatically fail the phase.
- Retryable phase failures.
- Non-retryable phase failures.
- Missing completion signal.
- Progress-aware retry.
- Attempt exhaustion.
- Retry budget reset after explicit user decision.
- Hard resource ceiling.
- Cancellation during backoff.

## 23.9 Replay Tests

Test:

- Historical workflow reconstruction.
- Deterministic simulation.
- Provider response playback.
- Tool output playback.
- Replay from checkpoint.
- Replay divergence.
- Provider re-execution.
- Side-effect prevention.
- Replay branching.
- Comparison of original and replayed runs.

## 23.10 Integration Tests

At minimum, implement these end-to-end scenarios.

### Scenario A: Successful workflow

1. Create a session.
2. Invoke a declarative workflow.
3. Execute multiple phases.
4. Call a provider.
5. Execute tools.
6. Transition between phases.
7. Complete the workflow.
8. Inspect the transcript and event history.

### Scenario B: Provider failure and resume

1. Start a workflow.
2. Complete the first phase.
3. Cause a provider failure during the second phase.
4. Verify a durable paused checkpoint.
5. Restart the daemon.
6. Resume the workflow.
7. Verify execution resumes at the correct phase.
8. Verify earlier completed phases are not repeated.

### Scenario C: Nested workflows

1. Start a parent workflow.
2. Invoke a child workflow.
3. Verify the parent is suspended.
4. Complete the child.
5. Verify a structured return packet.
6. Resume the parent.
7. Verify the parent consumes the result.

### Scenario D: Permission inheritance and enforcement

1. Start a session with an explicit permission policy that includes a deny rule.
2. Invoke a workflow.
3. Enter a phase that sets no permissions of its own and verify it inherits the session's policy.
4. Attempt an operation the deny rule covers and verify denial.
5. Enter a phase that sets its own tool permissions and verify they are used as written, not intersected with the session's.
6. Attempt an operation that requires approval and verify a durable approval request is created.

### Scenario E: Concurrent resume protection

1. Start a workflow.
2. Pause it.
3. Attempt to resume it from two workers.
4. Verify only one obtains ownership.
5. Verify no duplicate phase execution occurs.

### Scenario F: Deterministic replay

1. Execute a workflow with recorded provider and tool results.
2. Complete the workflow.
3. Create a deterministic replay.
4. Disable external provider access.
5. Run the replay.
6. Verify the same recorded transitions and outputs are reconstructed.

---

# 24. Performance and Scalability

The workflow engine must support:

- Long-running workflows.
- Large phase graphs.
- Multiple concurrent workflow runs.
- Nested workflows.
- Parallel child workflows.
- Multiple attached clients.
- Large workflow contexts.
- Frequent checkpointing.
- Recovery of many interrupted runs.

Requirements:

- Do not load every workflow definition into memory unnecessarily.
- Do not load every historical event for every status query.
- Use efficient indexes.
- Use bounded execution queues.
- Use bounded concurrency.
- Avoid polling where event-driven notification is practical.
- Avoid checkpointing on every token.
- Keep workflow context separate from large artifact payloads.
- Support pagination for run history.
- Benchmark workflow startup and recovery.

Define measurable performance targets after establishing a baseline from the actual Craft implementation.

Do not invent latency targets without measurement.

---

# 25. Observability

Every workflow run must be observable through Craft's telemetry and transcript architecture.

Record:

- Workflow ID and version.
- Workflow run ID.
- Parent run ID.
- Current phase.
- Phase attempt.
- Agent ID.
- Execution ID.
- Worker ID.
- Transition ID.
- Checkpoint ID.
- Trace ID.

Metrics should include:

- Active workflow runs.
- Completed workflow runs.
- Failed workflow runs.
- Paused workflow runs.
- Recovery attempts.
- Phase duration.
- Phase attempts.
- Transition duration.
- Child workflow count.
- Workflow resource consumption.
- Checkpoint duration.
- Checkpoint size.
- Recovery duration.

Traces should cover:

```text
Workflow Run
  |
  +-- Phase
  |     |
  |     +-- Phase Attempt
  |           |
  |           +-- Agent Turn
  |                 |
  |                 +-- Provider Invocation
  |                 +-- Tool Invocation
  |                 +-- Subagent Pool
  |
  +-- Transition
  |
  +-- Child Workflow
  |
  +-- Checkpoint
```

Every workflow failure must be correlated with the relevant event, transcript entry, provider invocation, tool invocation, and checkpoint where applicable.

---

# 26. Implementation Phases

The implementation must be incremental.

Do not attempt to implement all built-in workflows before establishing the engine.

## Phase 0: Repository Investigation

Inspect Craft's existing:

- Workspace and crate structure.
- Session lifecycle.
- Agent runtime.
- Execution model.
- Event architecture.
- Transcript architecture.
- Provider interfaces.
- Tool execution.
- Permission system.
- Worker supervision.
- Durable storage.
- Checkpointing.
- Replay infrastructure.
- Public protocol.
- TUI client.

Produce an architecture report identifying:

1. Existing reusable abstractions.
2. Missing workflow primitives.
3. Integration points.
4. Potential dependency cycles.
5. Persistence requirements.
6. Migration requirements.

Do not duplicate existing infrastructure.

## Phase 1: Domain Model

Implement:

- Workflow identifiers.
- Definition model.
- Workflow versions.
- Phase model.
- Transition model.
- Workflow run model.
- Phase attempt model.
- Workflow context representation.
- Workflow outcomes.
- Failure categories.

Add serialization and validation tests.

## Phase 2: Registry

Implement:

- Workflow descriptors.
- Registry.
- Built-in registration.
- Lookup.
- Listing.
- Provenance.
- Version resolution.
- Definition validation.

## Phase 3: Declarative Runner

Implement:

- Generic phase graph runner.
- Phase lifecycle.
- Agent runtime integration.
- Transition resolution.
- Completion validation.
- Retry policies.
- Cancellation.

Start with a small linear workflow and a branching workflow.

## Phase 4: Durable Workflow Runs

Implement:

- Workflow run persistence.
- Run handles.
- Durable state transitions.
- Event publication.
- Phase attempt persistence.
- Execution ownership.
- Checkpoints.

## Phase 5: Recovery

Implement:

- Checkpoint codecs.
- Checkpoint validation.
- Recovery coordinator.
- Worker interruption handling.
- Safe resume.
- Duplicate resume prevention.
- Definition compatibility checks.

## Phase 6: Nested Workflows

Implement:

- Workflow frames.
- Workflow stack.
- Parent suspension.
- Child invocation.
- Return packets.
- Parent resumption.
- Stack checkpointing.
- Depth and cycle limits.

## Phase 7: Custom Runners

Implement:

- Custom runner trait.
- Runner factory.
- Typed context codecs.
- Custom checkpoint support.
- Shared lifecycle integration.
- Error finalization.

Validate the design using `goal_flow` as the first nontrivial custom workflow.

## Phase 8: Agent Invocation

Implement:

- Workflow discovery tools.
- Workflow status tool.
- Agent-requested child workflow.
- Invocation policy.
- Approval handling.
- Headless restrictions.

## Phase 9: Replay and Debugging

Implement:

- Workflow timeline.
- Replay manifest.
- Inspection replay.
- Deterministic simulation.
- Replay branching.
- Divergence detection.
- Diagnostic export.

## Phase 10: Built-In Workflows

Implement:

1. `code_plan`.
2. `parallel_code_plan`.
3. `goal_flow`.
4. `create_workflow`.

Do not implement all future workflow ideas as part of this milestone.

## Phase 11: Public Protocol and Clients

Implement protocol operations and integrate the TUI.

Ensure that a second client can attach to and inspect an existing workflow run without taking ownership of its execution.

## Phase 12: Verification

Complete:

- Unit tests.
- Integration tests.
- Recovery tests.
- Replay tests.
- Security tests.
- Performance benchmarks.
- Documentation.

---

# 27. Subagent Orchestration

Use subagents extensively to investigate, implement, and review independent workstreams.

Recommended workstreams:

| Workstream | Responsibility |
|---|---|
| Architecture | Repository investigation, domain model, dependency boundaries. |
| Definition and registry | Workflow definitions, versions, descriptors, validation. |
| Declarative engine | Phase graph execution, transition resolution, lifecycle. |
| Persistence and recovery | Durable runs, checkpoints, leases, restoration. |
| Nested workflows | Workflow stack, child invocation, return packets. |
| Custom runners | Runner abstraction, context codecs, lifecycle integration. |
| Security | Permission inheritance, approval gates, trust boundaries. |
| Replay and observability | Timeline, replay, metrics, tracing. |
| Testing | Integration, crash recovery, concurrency, deterministic replay. |

Before parallel implementation:

1. Define the shared interfaces.
2. Assign explicit crate/module ownership.
3. Identify shared files.
4. Establish integration contracts.
5. Define acceptance criteria.
6. Use separate Git worktrees for concurrent implementation.

The main agent owns:

- Architecture decisions.
- Interface contracts.
- Cross-workstream integration.
- Conflict resolution.
- Final security review.
- Final verification.

Subagents must not independently redefine shared domain models.

Require each subagent to report:

- Files changed.
- Interfaces introduced.
- Tests added.
- Tests executed.
- Remaining limitations.
- Integration requirements.

---

# 28. Acceptance Criteria

## 28.1 Definitions

- [ ] Workflow definitions have stable identifiers.
- [ ] Workflow versions are explicit.
- [ ] Declarative phase graphs are supported.
- [ ] Conditional transitions are supported.
- [ ] Terminal phases are supported.
- [ ] Invalid definitions are rejected before execution.
- [ ] Workflow provenance is inspectable.
- [ ] Listing workflows does not require constructing every runner.

## 28.2 Execution

- [ ] Workflow runs have durable identities.
- [ ] Declarative workflows execute through a generic runner.
- [ ] Custom workflows can provide specialized runners.
- [ ] Both runner types use the shared phase lifecycle.
- [ ] Phases execute through the existing agent runtime.
- [ ] Phase completion requires explicit evidence.
- [ ] Phase attempts are durable.
- [ ] Retry policies are bounded.
- [ ] Cancellation is supported.
- [ ] Workflow state transitions are validated.

## 28.3 Security

- [ ] Phase and child-workflow permission settings are inherited unless set, and never clamped to the parent's.
- [ ] Every phase tool call goes through the central permission engine: deny rules and the permission mode apply.
- [ ] Approval requests are durable.
- [ ] User input requests are durable.
- [ ] Headless execution handles interactive gates explicitly.
- [ ] Workflow provenance is available for trust decisions.

## 28.4 Nested Workflows

- [ ] Parent workflows can invoke child workflows.
- [ ] Parent execution is suspended while the child runs.
- [ ] Child completion returns a structured result.
- [ ] Parent execution resumes after child completion.
- [ ] Nested stack state is durable.
- [ ] Stack recovery works after restart.
- [ ] Maximum depth is enforced.
- [ ] Recursive invocation is bounded.

## 28.5 Persistence and Recovery

- [ ] Workflow runs are persisted.
- [ ] Phase attempts are persisted.
- [ ] Workflow context is typed and versioned.
- [ ] Checkpoints are durable.
- [ ] Checkpoints include the last committed event sequence.
- [ ] Recovery validates workflow definition compatibility.
- [ ] Recovery validates context integrity.
- [ ] Interrupted runs can resume safely.
- [ ] Duplicate resume is prevented.
- [ ] Failed recovery does not silently create a new run.
- [ ] Incomplete side effects are not silently repeated.

## 28.6 Replay and Debugging

- [ ] Workflow timelines are available.
- [ ] Workflow events are correlated with agent turns.
- [ ] Provider and tool invocations are inspectable.
- [ ] Inspection replay is supported.
- [ ] Deterministic simulation is supported.
- [ ] Replay does not overwrite the original run.
- [ ] Side-effecting tools are protected.
- [ ] Replay divergence is inspectable.

## 28.7 Protocol and Clients

- [ ] Workflow discovery is exposed through the protocol.
- [ ] Workflow invocation is exposed through the protocol.
- [ ] Workflow inspection is exposed through the protocol.
- [ ] Workflow control operations are exposed through the protocol.
- [ ] Live workflow events are available to clients.
- [ ] Clients can reconnect and recover missed events.
- [ ] The TUI does not own workflow execution state.
- [ ] Multiple clients can inspect the same active workflow run.

## 28.8 Quality

- [ ] Unit tests cover domain and graph behavior.
- [ ] Integration tests cover complete workflow execution.
- [ ] Recovery tests cover daemon and worker failure.
- [ ] Concurrency tests cover duplicate execution prevention.
- [ ] Security tests cover deny rules, permission modes and approvals for phase turns.
- [ ] Replay tests cover deterministic simulation.
- [ ] Performance benchmarks cover large workflows.
- [ ] Documentation covers authoring, invocation, recovery, and replay.

---

# 29. Quality Gates

Run all applicable workspace checks:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo check --workspace --all-targets --all-features
cargo test --workspace --all-features
```

Also verify:

- No circular crate dependencies.
- No workflow-specific branching in the session manager.
- No duplicate provider or tool execution implementation.
- No unbounded phase retry.
- No unbounded nested workflow execution.
- No workflow state held exclusively in client memory.
- No workflow execution without durable ownership.
- No silent checkpoint incompatibility.
- No phase or child-workflow tool call that bypasses the central permission engine.
- No silent repetition of irreversible operations.
- No external provider credentials required by default tests.

Do not claim a quality gate passed unless it was actually executed.

---

# 30. Definition of Done

The workflow engine is complete when Craft can:

1. Discover registered workflows.
2. Inspect a workflow definition and its requirements.
3. Validate workflow parameters.
4. Start a durable workflow run.
5. Execute a declarative phase graph.
6. Execute a custom state-machine workflow.
7. Run every phase through the existing agent runtime.
8. Apply phase-specific tool sets and permission modes.
9. Request and persist human approvals.
10. Wait for and receive user input.
11. Retry phases according to bounded policies.
12. Pause and resume workflow execution.
13. Recover interrupted workflows after daemon restart.
14. Prevent two workers from advancing the same run.
15. Invoke nested workflows.
16. Return structured results to parent workflows.
17. Allow agents to discover and request eligible workflows.
18. Expose workflow state through the public protocol.
19. Allow multiple clients to inspect one workflow execution.
20. Reconstruct a historical workflow timeline.
21. Simulate a previous execution using recorded provider and tool results.
22. Branch from an earlier checkpoint without modifying the original execution.
23. Enforce resource limits across nested execution.
24. Preserve sufficient diagnostic information to explain every failure.

The fundamental architectural rule is:

**A workflow owns orchestration, not execution.**

It determines what should happen next, under which phase policy, and what constitutes completion. Craft's existing runtime performs the actual agent, provider, and tool operations.

A workflow must be durable independently of its runner process and client connections.

A phase must be recoverable independently of the terminal that initiated it.

A child workflow must be composable without coupling its implementation to its parent.

A workflow execution must be inspectable and replayable using the same durable history and telemetry infrastructure as the rest of Craft.

This establishes workflows as a first-class orchestration primitive for Craft rather than a collection of hard-coded agent prompts.
