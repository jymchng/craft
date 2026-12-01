# Permissions and approvals

Crate: `craft-permissions` (adapter layer; depends on `craft-domain` and
`craft-observability` only, see ADR 0007). Relevant PRD sections: 16 (permissions
and approvals), 21 (security), 13.2 (tool lifecycle), AC-009, AC-010, AC-018;
PRD 04 sections 8.2 (permission history) and 8.3 (replay side effects).

## Shape

```text
craft-tools / craft-runtime
        |  authorize(PermissionRequest, &AuthContext)
        v
 PermissionBroker  ----------------------------------------------+
   |   \__ PolicyEngine (pure, deterministic)  <- matcher        |
   |                                                             |
   +--> PolicyStore   (rules: configured + granted)              |
   +--> ApprovalSink  (durable approvals, atomic decisions)      |
   +--> AuditSink     (who / what / which policy / decision)     |
   +--> Clock, Redactor                                          |
                                                                 |
 control plane (craft-application + craft-storage) implements ---+
 the three sinks over the database and the event log
```

The broker is the **single choke point** (PRD 16.1). It owns no authoritative
state: dropping it, or restarting the process, loses nothing, because policies,
approvals and the audit trail live behind the three traits. A remote worker
implements the same traits through the worker gateway, so the permission logic
runs unchanged in the embedded and the remote case.

## Request and result

`PermissionRequest` carries the policy facts: scopes (`session`, `project`,
`workspace`, agent), `PermissionCategory`, tool id, a `Target` (`None`,
`Command`, `Path`, `Network`), an optional tool-assessed risk and the workspace
root. `AuthContext` carries what an approval request needs: turn, runtime,
tool execution, requesting agent, the `ApprovalRule`, the approval TTL and an
optional fencing token.

`authorize` returns one of:

| Result | Meaning |
|---|---|
| `Granted { evaluation, permit }` | Run it. `permit` is an `ExecutionPermit`. |
| `Denied { evaluation, cause }` | Do not run it. `cause` is `Policy`, `ApprovalRejected`, `ApprovalExpired` or `ApprovalCancelled`. |
| `Pending { approval_id, request }` | A human must decide. Wait with `wait_for_resolution`. |

Every `Err` also means "do not run it": the broker fails closed on policy-store,
approval-store and (for grants) audit failures.

### Deny means the tool never executes

`ExecutionPermit` has private fields, is `#[non_exhaustive]`, has a
`pub(crate)` constructor and is not `Clone` or `Serialize`. The only public way
to obtain one is `Authorization::Granted`. A tool executor that takes an
`ExecutionPermit` can therefore not be called for a denied, pending, expired or
errored request: there is nothing to pass. `permit.validate(&request, now)`
additionally checks that the permit was issued for **this** session, category,
tool and target (SHA-256 fingerprint of the request) and has not expired, which
defeats confused-deputy reuse of a permit for a different command.
Permits live five minutes by default and never outlive the allowing policy.

Intended use in `craft-tools`:

```text
async fn run(permit: ExecutionPermit, req: &PermissionRequest, now) -> ToolResult {
    permit.validate(req, now)?;   // same call, still fresh
    /* execute */
}
```

## Policy evaluation

Policies are `craft_domain::entities::PermissionPolicy` (scope, category filter,
tool/exact-command filter, effect, expiry) plus an optional `TargetPattern`
refinement (`PolicyRule`). The engine resolves them per unit with the domain's
`resolve_policies`:

1. Any applicable **`Deny` wins**, at any scope.
2. Otherwise the **most specific scope** wins: `Session` > `Workspace` >
   `Project` > `Global`; an exact-command filter breaks ties inside a scope.
3. On a remaining tie **`Ask` beats `Allow`**.
4. No applicable policy: the configured **default** (`permissions.default_policy`,
   product default `ask`).
5. Policies with `expires_at <= now` never apply (the boundary instant is
   already expired). An `Allow` evaluation reports the earliest expiry of the
   policies that allowed it.

Scope outranks pattern breadth on purpose: a session-level
`Allow git *` overrides a global `Ask git push *` because the user made the
more local decision. Put guard rails in `Deny` rules, which nothing overrides.

Rules are sorted by policy id before evaluation, so the result never depends on
the order a store returns them in.

`Evaluation::explain()` renders decision, risk, redacted target, reason, policy
ids, hazards and the per-sub-command breakdown. It contains no raw target text:
targets pass through `Redactor` and are truncated, unparseable network targets
are not echoed at all.

### Compound commands

A shell line is split into simple commands; each is resolved separately and the
results combine **most restrictive wins** (`Deny` > `Ask` > `Allow`). `Allow`
needs every sub-command allowed: an allow-rule for `ls` never matches
`ls; rm -rf /`, because the second sub-command is evaluated (and here denied or
asked) on its own. Patterns are never matched against the raw line.

### Tokenizer limits

`matcher::shell` is a conservative tokenizer, not a shell. It understands words,
single/double quotes, backslash escapes, the separators `; && || | |& \n`,
leading `VAR=value` assignments and the harmless redirections `2>&1`,
`>/dev/null`, `</dev/null`. Everything else is a `Hazard` that raises the floor
to at least `Ask` (never `Allow`, even if the default policy is `allow`):

| Hazard | Examples |
|---|---|
| command / process substitution | `$(...)`, backticks, `<(...)` |
| expansion | `$VAR`, `${VAR}`, `$((...))`, `$'\x72m'` |
| other redirections, here-documents | `> file`, `>> f`, `2> f`, `<<EOF`, `<<<` |
| background, subshell, braces | `cmd &`, `(a; b)`, `{a,b}`, `{ a; }` |
| shell keywords | `if`, `then`, `for`, `while`, `!`, `time` |
| `eval`, `source`, `.`, nested shells | `bash -c '...'` |
| environment assignments | `FOO=1 cmd` |
| malformed input | unterminated quote, trailing `\`, NUL/control characters, comments, empty, over 32 KiB, nesting deeper than 4 |

A hazard does **not** hide a command from `Deny` rules. The tokenizer still
extracts the commands inside substitutions and `sh -c '...'` strings, strips
shell keywords and assignments, and the engine also checks the program behind
wrappers (`sudo`, `env`, `nohup`, `timeout`, `xargs`, ...). `rm *` therefore
denies `echo $(rm -rf /)`, `bash -c 'rm -rf /'`, `sudo -u root rm x` and
`FOO=1 rm x`. Extracted commands are only ever used to deny; they can never
make a line allowed.

Known limits (by design): the tokenizer does not expand globs, variables or
aliases, so an allow-rule for a program authorises everything that program does
with its arguments; use `Deny` rules for dangerous flags
(`git push --force *`). Interpreters (`python -c`, `node -e`, `make`) run
arbitrary code; do not allow-list them casually. Shell dialect differences
(csh, fish, PowerShell) are not modelled: the tokenizer targets POSIX `sh`, which
is what the execution backends invoke.

### Patterns

| Kind | Syntax | Notes |
|---|---|---|
| Command | argv words, `*`/`?` inside a word, trailing standalone `*` = any further args | `git status *` matches `git status` and `git status -s`; `cargo test` matches exactly that. The pattern is tokenized itself, so it cannot contain `;`, `|`, `$(...)`, redirections. |
| Path | absolute, or relative to the workspace root; `*`/`?` stay in a segment, `**` crosses segments | Lexically normalised (`.`, `..`, `//`); matches the path **and anything beneath a matching directory**. |
| Network | `[scheme://]host[:port][/path]`, host exact or `*.suffix` (proper subdomains only) | Targets are parsed with the WHATWG URL parser, so `https://ok.example@evil.example/` is `evil.example`. A pattern with a scheme never matches a bare-host target. |
| Tool | glob over the tool id, e.g. `mcp__server__*` | |

Glob matching is dynamic programming (no backtracking), so adversarial patterns
cannot blow up. Path matching is **purely lexical**: it cannot see symlinks. The
tool layer must resolve symlinks and check at open time (no TOCTOU) before
building the request. A path outside the workspace root is never allowed by a
category-wide policy; only a policy with an explicit path pattern may allow it
(otherwise `Ask`, risk at least `High`).

## Approval lifecycle

Consistent with ADR 0004 (approvals stay pending across restarts, decisions are
fenced and atomic):

```mermaid
sequenceDiagram
    autonumber
    participant T as Tool / runtime
    participant B as PermissionBroker
    participant P as PolicyStore
    participant S as ApprovalSink (durable)
    participant A as AuditSink
    participant C as Client (any, attached or not)

    T->>B: authorize(request, ctx)
    B->>P: rules_for(scope)
    B->>B: PolicyEngine.evaluate
    alt Allow
        B->>A: record(evaluation)
        B-->>T: Granted(permit)
    else Deny
        B->>A: record(evaluation)
        B-->>T: Denied
    else Ask
        B->>S: find_by_tool_execution (reuse after retry/recovery)
        B->>S: create(ApprovalRecord)  [durable, publishes approval event]
        B->>A: record(approval requested)
        B-->>T: Pending(approval_id)
        T->>B: wait_for_resolution(approval_id, cancel)
        Note over T,S: runtime may restart here; the approval stays pending
        C->>B: resolve(approval_id, approver, verdict, now)
        B->>S: decide_atomic(id, decision, expected = Pending)
        S-->>B: outcome (exactly one concurrent decision wins)
        B->>A: record(decision)
        opt verdict carries a grant and approver chose "allow for ..."
            B->>P: add_rules(grant)
        end
        B-->>C: Resolution
        B-->>T: Resolved (Approved -> Granted(permit) / otherwise Denied)
    end
```

### Decisions (`resolve`)

* The approver's `AccessLevel` must allow `ResolveApproval` (Owner and Approver
  only; Editor and Observer are refused and the refusal is audited).
* The approval's `ApprovalRule` is enforced: any approver, owner only,
  designated approvers, or N-of-M distinct approvers where **a single rejection
  is a veto**.
* **Atomic**: the sink applies the decision as a compare-and-set
  (`expected_status = Pending`). With 32 concurrent resolvers exactly one is
  applied; the rest fail with `Conflict`. `apply_decision` is the reference
  implementation every sink calls inside its atomic section.
* **Idempotent per approver**: repeating the same decision returns the current
  outcome (`replayed = true`) and writes nothing; the opposite decision is a
  `DuplicateVote` conflict.
* **Expiry**: a decision at or after `expires_at` yields `Expired` and the
  approval becomes `Expired`; it can never become `Approved`
  (`ApprovalStatus` has no such edge). `expire_due(now)` sweeps due approvals;
  `wait_for_resolution` also expires the approval itself when its deadline
  passes, so a waiter never hangs on an abandoned request.

### Waiting

`wait_for_resolution(approval_id, cancel)` re-reads the sink (the source of
truth) in a loop and sleeps on three things: a single bounded `watch` channel
that every state change made through this broker bumps (immediate wake-up),
`min(time to deadline, poll_interval)` (decisions made by another process, and
expiry), and the caller's `CancellationToken`. There is no per-approval channel
to leak. Cancelling the wait leaves the approval pending.

### Recovery (AC-009, AC-010)

When `AuthContext::tool_execution_id` is set, `authorize` first looks for an
approval of that tool execution whose request fingerprint and scopes match:

| Existing approval | Result |
|---|---|
| `Pending` | `Pending(existing id)`, no duplicate is created |
| `Approved` | `Granted` with a fresh permit (source: that approval) |
| `Rejected` | `Denied` |
| `Expired`, `Cancelled`, or a different request | a **new** approval |

So a runtime that restarted while waiting (or after the approval arrived)
resumes without the original client and without asking twice. This does not
override ADR 0004's recovery table: a tool whose side effects may have started
is `needs_intervention` and is never re-authorized or re-run silently by the
runtime.

### Grants ("allow for session / workspace / project / command")

An approver may attach a `GrantSpec` (scope, exact or pattern target, optional
TTL) to an approval. The grant is an ordinary `Allow` `PolicyRule`, evaluated,
expired and audited like configured policy. Safety rules (`grant.rs`):

* built from the **stored approval subject**, never from new model input;
* exact grants reproduce the approved target only (a compound command yields one
  rule per sub-command);
* pattern grants must cover the approved target and be anchored (literal
  program, narrow path, specific host);
* commands with hazards, subjects whose target contained redacted material and
  risk above `GrantLimits::max_risk` (default `High`: no grants for credential
  access or remote execution) are refused;
* only single-approver rules mint grants;
* `GrantLimits::max_ttl` caps lifetime.

A refused grant does not undo the decision; `Resolution::grant_error` says why.

## Audit

`AuditRecord` captures time, kind (`evaluation`, `approval_requested`,
`approval_reused`, `approval_decided`, `approval_decision_refused`,
`approval_expired`, `approval_cancelled`, `grant_created`, `grant_refused`),
session / turn / tool execution / agent / actor, category, tool, **redacted
target**, decision, matched policy ids, risk, approval id, approver and the
approval status, plus a redacted explanation. A `Granted` decision is only
returned if its audit record was written; denials and approval bookkeeping are
best effort (logged on failure) so a broken audit sink cannot be used to
convert a denial into something else. The application layer persists records
and publishes the corresponding events (`permission.*`, see the event catalog).

## Replay and side effects

`profile::ToolPermissionProfile { tool_id, categories, side_effect_class,
default_replay_policy }` is the hook `craft-tools` fills in and the replay
machinery reads (PRD 04 section 8.3, 11.6). `SideEffectClass`
(`PureReadOnly`, `Deterministic`, `Recordable`, `SideEffecting`, `Irreversible`,
`Unknown`) maps to `ReplayPolicy` (`ReexecuteReadOnly`, `ReplayRecordedResult`,
`ReexecuteWithApproval`, `NeverReexecute`, `Custom`); unknown behaviour defaults
to replaying the recorded result and irreversible actions are never re-executed.
These types are local to `craft-permissions` because `craft-domain` does not yet
define them; when it does, `profile.rs` becomes `pub use` re-exports.

## Threat notes

| Threat | Mitigation |
|---|---|
| Model output as policy input (command injection through allow-lists) | Tokenizer + per-sub-command evaluation; hazards force `Ask`; allow never matches through operators (property tested) |
| Hiding a denied command in a substitution, nested shell, keyword or wrapper | Extraction for deny matching; wrapper suffix check |
| Path traversal / `..` games | Lexical normalisation before matching; outside-workspace rule; symlinks are the tool layer's duty |
| URL host confusion (userinfo, backslash, trailing dot, IP forms) | WHATWG URL parsing, lower-casing, dot trimming |
| Approval bypass | `ExecutionPermit` is the only path to execute; fail-closed on every backend error |
| Approving one thing, running another | Permit and approval reuse are bound to a SHA-256 request fingerprint |
| Double or conflicting decisions, replay of a decision | Atomic CAS in the sink, idempotent per approver, domain duplicate-vote rule |
| Late approval of an expired request | Expired is terminal; a new request is required |
| Weak approvers | `AccessLevel` matrix (`Observer`/`Editor` cannot approve) plus rule (owner-only, designated, N-of-M) |
| Over-broad "remember this" | Grant limits above |
| Secrets in diagnostics | Redactor on targets, explanations, reasons and descriptions; raw target stored only when redaction is a no-op; fingerprints are hashes |
| Stale worker | `AuthContext::fencing` is stored with the approval for the sink to validate |
| Resource exhaustion | Command length cap, nesting cap, DP glob matching with bounded input, bounded patterns |

## Testing

`crates/craft-permissions/tests`: `engine.rs` (precedence matrix over all 144
policy pairs, expiry boundary, scope specificity, adversarial command lines,
paths, URLs, explanation redaction), `broker.rs` (lifecycle, N-of-M and veto,
owner-only, designated, observer refusal, 32-way concurrent resolution,
exact-expiry, restart/recovery, wait wake/cancel, grants, audit completeness
and secret absence, fail-closed), `properties.rs` (proptests: allow never
matches through operators, tokenizer totality, canonical quoting round-trip,
glob vs reference matcher, path normalisation, host wildcard soundness).
