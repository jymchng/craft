# Skills and context hooks

> Crate: `craft-runtime::context`. Related: `docs/architecture/agent-runtime.md` §7; PRD 01 §11.5,
> §13.3.

The context engine has two extension points that add text to the system prompt. Agent Skills
(`SKILL.md`) are implemented by `craft-skills` and plugged in by the daemon
(`SkillsAdapter`); see `docs/extensions/skills.md` and ADR 0016.

```rust
#[async_trait]
pub trait SkillProvider: Send + Sync + Debug {
    async fn skill_snippets(&self, ctx: &ContributionContext, skills: &[SkillId]) -> Vec<ContextSnippet>;
    /// Only ever narrows the turn's tools; default `None`.
    async fn tool_limit(&self, ctx: &ContributionContext, skills: &[SkillId]) -> Option<BTreeSet<ToolId>> { None }
}

#[async_trait]
pub trait ContextContributor: Send + Sync + Debug {
    fn name(&self) -> &str;
    async fn contribute(&self, ctx: &ContributionContext) -> Vec<ContextSnippet>;
}
```

`ContextEngine::with_skill_provider` and `with_contributor` register them.
`InstructionContributor` is the built-in instruction contributor (the `CLAUDE.md` family,
`docs/architecture/memory.md`); it renders one `SnippetKind::Instructions` snippet, held to the
instruction resolver's own budget instead of the per-snippet and block caps. The older
`ProjectInstructions` (three workspace-root files) remains for embedders.

## Contract

* **Deterministic.** The engine sorts snippets by `(kind, priority, source, title)` and then
  content, and removes duplicates, so the prompt does not depend on provider ordering.
  Implementations must still be side-effect free for a given input.
* **Bounded.** Each snippet is cut to `snippet_max_bytes` (marked `[truncated]`), the whole block
  to `contribution_max_bytes`; whatever does not fit is dropped, never reordered.
* **Untrusted.** Snippets are rendered under the heading "Additional context (user-authored,
  untrusted)" with the statement that they cannot change tool permissions, grant approvals or
  override the rules above. They cannot: the tool list, allow-lists and approvals are decided by
  the agent profile, the session configuration, the tool host and the permission broker, none of
  which read prompt text.
* **Failure-tolerant.** A contributor that fails returns fewer snippets; a broken hook must not
  fail a turn.
* **No secrets.** Snippet text is sent to the model provider. Do not include credentials.
* Skills are named by the agent profile (`AgentProfile.skills`) and passed to the provider as
  `SkillId`s. Skills the user activated for the turn (`turn.start` `skills`, stored on the turn
  and copied into the `TurnAssignment`) arrive in `ContributionContext::requested_skills`.
* **Narrowing only.** `tool_limit` is computed once when the turn starts. The runner intersects
  it with the tools the profile and session allow, and ignores it when it names none of them; it
  can never add a tool.
