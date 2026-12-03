//! The pure, deterministic policy engine.
//!
//! # Precedence
//!
//! For every *unit* being evaluated (one simple command, one path, one URL)
//! the engine collects the policies that apply (scope, category, tool/command
//! filter, pattern, not expired) and resolves them with
//! [`craft_domain::entities::resolve_policies`]:
//!
//! 1. **Any applicable `Deny` wins**, whatever its scope.
//! 2. Otherwise the **most specific scope** wins
//!    (`Session` > `Workspace` > `Project` > `Global`; an exact-command
//!    filter breaks ties inside a scope).
//! 3. On a remaining tie **`Ask` beats `Allow`**.
//! 4. With no applicable policy the configured **default** applies (`Ask`
//!    unless configured otherwise).
//!
//! Expired policies (`expires_at <= now`) never apply.
//!
//! # Compound commands and hazards
//!
//! A shell command line is split into simple commands (see
//! [`crate::matcher::shell`]); each is resolved on its own and the results are
//! combined with *most restrictive wins* (`Deny` > `Ask` > `Allow`). A line
//! can only be `Allow` if **every** sub-command is allowed. Any construct the
//! tokenizer refuses to interpret (command substitution, redirections, ...)
//! raises the floor to `Ask`; a `Deny` rule still fires on commands that can
//! be extracted from such constructs, and on the program hidden behind
//! wrappers such as `sudo` or `env`.
//!
//! # Path targets
//!
//! Paths are normalised lexically. A path outside the workspace root is never
//! allowed by a *category-wide* policy; only a policy with an explicit path
//! pattern can allow it (everything else becomes `Ask`).
//!
//! # Permission modes
//!
//! The session's [`PermissionMode`] is applied **after** policy resolution
//! and can only move a decision within its documented set:
//!
//! | Mode | Effect |
//! |---|---|
//! | `default` | none |
//! | `accept_edits` | `FilesystemWrite` on a path inside the workspace root whose `Ask` came from the default policy becomes `Allow` |
//! | `plan` | every mutating category (see [`PermissionCategory::is_mutating`]) becomes `Deny` |
//! | `bypass` | every `Ask` becomes `Allow`, only when the engine was built with bypass enabled; otherwise it behaves as `default` |
//!
//! A policy `Deny` is never changed by any mode, and explicit `Ask` rules are
//! honoured by `accept_edits` (they are operator guard rails).

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use craft_domain::entities::{
    PermissionCategory, PermissionContext, PermissionMode, PermissionPolicy, PolicyEffect,
    RiskLevel, resolve_policies,
};
use craft_domain::ids::PolicyId;
use craft_domain::names::ToolId;
use craft_observability::Redactor;
use serde::{Deserialize, Serialize};

use crate::matcher::shell::WRAPPERS;
use crate::matcher::{
    Hazard, NetTarget, NormalizedPath, Origin, Segment, TargetPattern, canonical_command,
    normalize_path, parse_command,
};
use crate::request::{PermissionRequest, ScratchScope, Target};

/// Outcome of an evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// Execute without asking.
    Allow,
    /// Never execute.
    Deny,
    /// A human must decide.
    Ask,
}

impl Decision {
    const fn rank(self) -> u8 {
        match self {
            Self::Allow => 0,
            Self::Ask => 1,
            Self::Deny => 2,
        }
    }

    /// The more restrictive of two decisions (`Deny` > `Ask` > `Allow`).
    #[must_use]
    pub const fn most_restrictive(self, other: Self) -> Self {
        if other.rank() > self.rank() {
            other
        } else {
            self
        }
    }

    /// Stable lowercase name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
            Self::Ask => "ask",
        }
    }
}

impl From<PolicyEffect> for Decision {
    fn from(e: PolicyEffect) -> Self {
        match e {
            PolicyEffect::Allow => Self::Allow,
            PolicyEffect::Deny => Self::Deny,
            PolicyEffect::Ask => Self::Ask,
        }
    }
}

/// A domain policy plus an optional target pattern.
///
/// The domain policy supplies scope, category, effect, expiry and the exact
/// tool/command filters; `pattern` adds glob/prefix/path/host refinement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyRule {
    /// Scope, category, effect, expiry.
    pub policy: PermissionPolicy,
    /// Extra constraint on the target. `None` means "any target".
    #[serde(default)]
    pub pattern: Option<TargetPattern>,
}

/// Why the engine decided what it decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ReasonKind {
    /// An explicit deny policy matched.
    ExplicitDeny,
    /// An allow policy was the most specific match.
    PolicyAllow,
    /// An ask policy was the most specific match (or tied with allow).
    PolicyAsk,
    /// No policy matched; the configured default applied.
    DefaultPolicy,
    /// The target could not be interpreted.
    UnparseableTarget,
    /// The command used constructs that cannot be matched safely.
    Hazards,
    /// A category-wide allow was not honoured outside the workspace.
    OutsideWorkspace,
    /// An approval was granted (produced when resuming after an approval).
    ApprovalGranted,
    /// An approval was rejected, expired or cancelled.
    ApprovalDenied,
    /// The session's permission mode decided (plan mode denied a mutation,
    /// accept-edits or bypass pre-approved an action policy would ask about).
    PermissionMode,
    /// The action stays inside the session's own scratch directory and the
    /// default policy would have asked (policy source `scratch`, ADR 0030).
    Scratch,
}

/// What a [`ScratchScope`] pre-approves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScratchPolicy {
    /// Nothing: a scope on a request is ignored.
    #[default]
    Off,
    /// File reads and writes inside the scratch directory.
    Files,
    /// Files, plus shell commands that run in the scratch directory, use no
    /// construct the tokenizer cannot interpret and name no path outside it.
    FilesAndShell,
}

/// The reason text of a scratch pre-approval.
pub const SCRATCH_REASON: &str =
    "inside the session's scratch directory: approved automatically (policy source: scratch)";

/// Evaluation of one unit (a sub-command, a path, a URL).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartEvaluation {
    /// Redacted description of the unit.
    pub target: String,
    /// Decision for this unit alone.
    pub decision: Decision,
    /// Policy that decided it, if any.
    pub matched_policy_id: Option<PolicyId>,
    /// Deny-only unit extracted from a substitution, nested shell or wrapper.
    pub extracted: bool,
}

/// Complete, explainable result of evaluating a [`PermissionRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evaluation {
    /// Final decision.
    pub decision: Decision,
    /// Policies that determined the decision (empty for the default policy).
    pub matched_policy_ids: Vec<PolicyId>,
    /// Structured reason.
    pub reason_kind: ReasonKind,
    /// Human-readable reason (contains no raw target text).
    pub reason: String,
    /// Risk of the action: category baseline, tool assessment and hazards.
    pub risk_level: RiskLevel,
    /// When an `Allow` stops being valid (earliest expiry of the allowing
    /// policies).
    pub expires_at: Option<DateTime<Utc>>,
    /// Capability evaluated.
    pub category: PermissionCategory,
    /// Tool that asked.
    pub tool_id: Option<ToolId>,
    /// Redacted, truncated description of the target.
    pub target_summary: String,
    /// Constructs the tokenizer refused to interpret.
    pub hazards: Vec<Hazard>,
    /// Per-unit breakdown.
    pub parts: Vec<PartEvaluation>,
    /// Time of evaluation.
    pub evaluated_at: DateTime<Utc>,
}

impl Evaluation {
    /// First matched policy, if any.
    #[must_use]
    pub fn matched_policy_id(&self) -> Option<PolicyId> {
        self.matched_policy_ids.first().copied()
    }

    /// Multi-line explanation for audit logs and approval dialogs.
    ///
    /// Contains only redacted target text, policy identifiers and fixed
    /// phrases, never raw secrets.
    #[must_use]
    pub fn explain(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(
            s,
            "decision: {} (risk {:?})",
            self.decision.as_str(),
            self.risk_level
        );
        let _ = writeln!(
            s,
            "request: {:?}{}{}",
            self.category,
            self.tool_id
                .as_ref()
                .map_or_else(String::new, |t| format!(" via {t}")),
            if self.target_summary.is_empty() {
                String::new()
            } else {
                format!(" on `{}`", self.target_summary)
            }
        );
        let _ = writeln!(s, "reason: {}", self.reason);
        if self.matched_policy_ids.is_empty() {
            let _ = writeln!(s, "policies: none matched");
        } else {
            let ids: Vec<String> = self
                .matched_policy_ids
                .iter()
                .map(ToString::to_string)
                .collect();
            let _ = writeln!(s, "policies: {}", ids.join(", "));
        }
        if !self.hazards.is_empty() {
            let h: Vec<&str> = self.hazards.iter().map(|h| h.describe()).collect();
            let _ = writeln!(s, "hazards: {}", h.join(", "));
        }
        if let Some(e) = self.expires_at {
            let _ = writeln!(s, "valid until: {}", e.to_rfc3339());
        }
        for p in &self.parts {
            let _ = writeln!(
                s,
                "  - {} `{}`{}{}",
                p.decision.as_str(),
                p.target,
                p.matched_policy_id
                    .map_or_else(String::new, |id| format!(" by {id}")),
                if p.extracted { " (extracted)" } else { "" }
            );
        }
        s
    }
}

/// Internal result for one unit.
struct UnitResult {
    decision: Decision,
    matched: Option<PolicyId>,
    expires_at: Option<DateTime<Utc>>,
    /// The deciding rule carried a pattern of the unit's own kind.
    explicit: bool,
}

enum Unit<'a> {
    /// No target, or a target that could not be interpreted: only
    /// unconstrained and tool-pattern rules apply.
    Bare,
    Command(&'a [String]),
    Path(&'a NormalizedPath, Option<&'a NormalizedPath>),
    Network(&'a NetTarget),
}

/// Rules plus a default; evaluates requests deterministically.
#[derive(Debug, Clone)]
pub struct PolicyEngine {
    rules: Vec<PolicyRule>,
    default: Decision,
    redactor: Arc<Redactor>,
    mode: PermissionMode,
    bypass_enabled: bool,
    scratch: ScratchPolicy,
}

/// The model-visible reason of a plan-mode denial.
pub const PLAN_MODE_REASON: &str =
    "plan mode: read-only; this session's permission mode does not allow changes";

const MAX_SUMMARY_CHARS: usize = 256;

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut t: String = s.chars().take(max).collect();
        t.push('…');
        t
    }
}

/// Lexical backstop for a [`ScratchScope::Path`]: the (already canonical)
/// target must normalise to a path inside `dir`.
fn path_in_scratch(raw: &str, dir: &str) -> bool {
    let Ok(dir) = normalize_path(dir, None) else {
        return false;
    };
    dir.as_str() != "/" && normalize_path(raw, Some(&dir)).is_ok_and(|p| p.is_within(&dir))
}

/// Whether `line`, run in `cwd`, stays inside the scratch directory `dir` as
/// far as its text can tell.
///
/// Requirements: the tokenizer raised no hazard (so there is no redirection,
/// substitution, expansion, nested shell, assignment or background job), the
/// working directory is inside `dir`, no sub-command starts with a wrapper
/// (`sudo`, `env`, `xargs`, ...), and every word that names a path stays
/// inside `dir` ([`word_in_scratch`]).
///
/// This is deliberately not a sandbox: what a program does with its
/// arguments, and what a script in the directory contains, cannot be seen
/// here.
fn command_in_scratch(line: &str, dir: &str, cwd: &str) -> bool {
    let (Ok(dir), Ok(cwd)) = (normalize_path(dir, None), normalize_path(cwd, None)) else {
        return false;
    };
    if dir.as_str() == "/" || !cwd.is_within(&dir) {
        return false;
    }
    let parsed = parse_command(line);
    if !parsed.hazards.is_empty() || parsed.segments.iter().any(|s| s.origin != Origin::Direct) {
        return false;
    }
    let mut any = false;
    for seg in parsed.direct_segments() {
        any = true;
        let Some(program) = seg.argv.first() else {
            return false;
        };
        let head = program.rsplit('/').next().unwrap_or(program);
        if WRAPPERS.contains(&head) {
            return false;
        }
        if !seg.argv.iter().all(|w| word_in_scratch(w, &dir, &cwd)) {
            return false;
        }
    }
    any
}

/// Whether one word of a command is harmless for the scratch boundary: it
/// names no path, or only paths that normalise (relative ones against `cwd`)
/// to something inside `dir`.
///
/// A word names a path when it contains `/` or is `.` / `..`. Option values
/// are checked too: the text after `=` (`--out=/x`), each piece of a
/// `:`-separated list, and for a `-` option without `=` the text from its
/// first `/` (`-I/usr/include`). Words with a URL scheme or a `~` are never
/// accepted.
fn word_in_scratch(word: &str, dir: &NormalizedPath, cwd: &NormalizedPath) -> bool {
    if word.contains("://") || word.contains('~') || word.contains('\0') {
        return false;
    }
    let inside = |text: &str| {
        text.split(':').all(|piece| {
            let names_path = piece.contains('/') || piece == "." || piece == "..";
            !names_path || normalize_path(piece, Some(cwd)).is_ok_and(|p| p.is_within(dir))
        })
    };
    match word.split_once('=') {
        // `--out=/x`, `of=/x`: both sides must be harmless.
        Some((key, value)) => inside(key.trim_start_matches('-')) && inside(value),
        None if word.starts_with('-') => word.find('/').is_none_or(|i| inside(&word[i..])),
        None => inside(word),
    }
}

impl PolicyEngine {
    /// An engine with no rules. `default` applies when nothing matches; the
    /// product default is [`PolicyEffect::Ask`].
    #[must_use]
    pub fn new(default: PolicyEffect, redactor: Arc<Redactor>) -> Self {
        Self {
            rules: Vec::new(),
            default: default.into(),
            redactor,
            mode: PermissionMode::Default,
            bypass_enabled: false,
            scratch: ScratchPolicy::Off,
        }
    }

    /// Honour [`ScratchScope`]s on requests according to `policy`. The
    /// default is [`ScratchPolicy::Off`].
    #[must_use]
    pub const fn with_scratch(mut self, policy: ScratchPolicy) -> Self {
        self.scratch = policy;
        self
    }

    /// Evaluate in the session's permission `mode`. `bypass_enabled` is the
    /// operator switch: without it `Bypass` behaves as `Default`.
    #[must_use]
    pub const fn with_mode(mut self, mode: PermissionMode, bypass_enabled: bool) -> Self {
        self.mode = mode;
        self.bypass_enabled = bypass_enabled;
        self
    }

    /// The mode actually applied (`Bypass` without the operator switch is
    /// `Default`).
    #[must_use]
    pub const fn effective_mode(&self) -> PermissionMode {
        match self.mode {
            PermissionMode::Bypass if !self.bypass_enabled => PermissionMode::Default,
            m => m,
        }
    }

    /// Replace the rule set. Rules are sorted by policy id so that evaluation
    /// does not depend on the order the store returned them in.
    #[must_use]
    pub fn with_rules(mut self, mut rules: Vec<PolicyRule>) -> Self {
        rules.sort_by_key(|r| r.policy.id);
        self.rules = rules;
        self
    }

    /// Number of rules loaded.
    #[must_use]
    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    fn redact(&self, s: &str) -> String {
        truncate(&self.redactor.redact_str(s), MAX_SUMMARY_CHARS)
    }

    fn pattern_ok(pattern: Option<&TargetPattern>, tool: Option<&ToolId>, unit: &Unit<'_>) -> bool {
        match (pattern, unit) {
            (None, _) => true,
            (Some(TargetPattern::Tool(p)), _) => tool.is_some_and(|t| p.matches(t.as_str())),
            (Some(TargetPattern::Command(p)), Unit::Command(argv)) => p.matches(argv),
            (Some(TargetPattern::Path(p)), Unit::Path(path, root)) => p.matches(path, *root),
            (Some(TargetPattern::Network(p)), Unit::Network(t)) => p.matches(t),
            _ => false,
        }
    }

    fn resolve_unit(
        &self,
        req: &PermissionRequest,
        unit: &Unit<'_>,
        now: DateTime<Utc>,
    ) -> UnitResult {
        let ctx = PermissionContext {
            session_id: req.scope.session_id,
            project_id: req.scope.project_id,
            workspace_id: req.scope.workspace_id,
            category: req.category,
            tool_id: req.tool_id.clone(),
            command: match unit {
                Unit::Command(argv) => Some(canonical_command(argv)),
                _ => None,
            },
        };
        let candidates: Vec<&PolicyRule> = self
            .rules
            .iter()
            .filter(|r| r.policy.applies_to(&ctx, now))
            .filter(|r| Self::pattern_ok(r.pattern.as_ref(), req.tool_id.as_ref(), unit))
            .collect();
        let policies: Vec<PermissionPolicy> = candidates.iter().map(|r| r.policy.clone()).collect();
        let resolution = resolve_policies(&policies, &ctx, now);
        match resolution.matched {
            None => UnitResult {
                decision: self.default,
                matched: None,
                expires_at: None,
                explicit: false,
            },
            Some(id) => {
                let rule = candidates.iter().find(|r| r.policy.id == id);
                UnitResult {
                    decision: resolution.effect.into(),
                    matched: Some(id),
                    expires_at: rule.and_then(|r| r.policy.expires_at),
                    explicit: rule.is_some_and(|r| {
                        matches!(
                            (&r.pattern, unit),
                            (Some(TargetPattern::Command(_)), Unit::Command(_))
                                | (Some(TargetPattern::Path(_)), Unit::Path(..))
                                | (Some(TargetPattern::Network(_)), Unit::Network(_))
                        )
                    }),
                }
            }
        }
    }

    /// Evaluate `req` at `now`.
    #[must_use]
    pub fn evaluate(&self, req: &PermissionRequest, now: DateTime<Utc>) -> Evaluation {
        let mut out = match &req.target {
            Target::None => self.eval_bare(req, now),
            Target::Command(line) => self.eval_command(req, line, now),
            Target::Path(p) => self.eval_path(req, p, now),
            Target::Network(n) => self.eval_network(req, n, now),
        };
        out.category = req.category;
        out.tool_id = req.tool_id.clone();
        out.evaluated_at = now;
        out.risk_level = out.risk_level.max(req.base_risk());
        let out = self.apply_scratch(req, out);
        self.apply_mode(req, out)
    }

    /// Apply the session's scratch scope to a policy evaluation, before the
    /// permission mode. It only ever turns an `Ask` into an `Allow`, and
    /// only an `Ask` nobody configured: one that came from the default
    /// policy, or from the rule that a category-wide allow does not reach
    /// outside the workspace. A `Deny`, an explicit `Ask` rule, a hazard and
    /// an uninterpretable target are left alone.
    fn apply_scratch(&self, req: &PermissionRequest, mut e: Evaluation) -> Evaluation {
        let Some(scope) = &req.scratch else {
            return e;
        };
        if e.decision != Decision::Ask
            || !matches!(
                e.reason_kind,
                ReasonKind::DefaultPolicy | ReasonKind::OutsideWorkspace
            )
        {
            return e;
        }
        let covered = match (scope, &req.target, req.category) {
            (
                ScratchScope::Path { dir },
                Target::Path(raw),
                PermissionCategory::FilesystemRead | PermissionCategory::FilesystemWrite,
            ) => self.scratch != ScratchPolicy::Off && path_in_scratch(raw, dir),
            (
                ScratchScope::Command { dir, cwd },
                Target::Command(line),
                PermissionCategory::ShellExecution,
            ) => self.scratch == ScratchPolicy::FilesAndShell && command_in_scratch(line, dir, cwd),
            _ => false,
        };
        if covered {
            e.decision = Decision::Allow;
            e.reason_kind = ReasonKind::Scratch;
            SCRATCH_REASON.clone_into(&mut e.reason);
            e.expires_at = None;
            for p in e.parts.iter_mut().filter(|p| !p.extracted) {
                p.decision = Decision::Allow;
            }
        }
        e
    }

    /// Apply the permission mode to a policy evaluation. Never touches a
    /// `Deny`.
    fn apply_mode(&self, req: &PermissionRequest, mut e: Evaluation) -> Evaluation {
        if e.decision == Decision::Deny {
            return e;
        }
        let mode = self.effective_mode();
        let set = |e: &mut Evaluation, decision: Decision, reason: &str| {
            e.decision = decision;
            e.reason_kind = ReasonKind::PermissionMode;
            reason.clone_into(&mut e.reason);
            if decision != Decision::Allow {
                e.expires_at = None;
            }
            for p in e.parts.iter_mut().filter(|p| !p.extracted) {
                p.decision = decision;
            }
        };
        match mode {
            PermissionMode::Default => {}
            PermissionMode::Plan => {
                if mode.forbids(req.category) {
                    e.matched_policy_ids.clear();
                    set(&mut e, Decision::Deny, PLAN_MODE_REASON);
                }
            }
            PermissionMode::AcceptEdits => {
                if e.decision == Decision::Ask
                    && e.reason_kind == ReasonKind::DefaultPolicy
                    && req.category == PermissionCategory::FilesystemWrite
                    && Self::inside_workspace(req)
                {
                    set(
                        &mut e,
                        Decision::Allow,
                        "accept-edits mode: file edit inside the workspace approved automatically",
                    );
                }
            }
            PermissionMode::Bypass => {
                if e.decision == Decision::Ask {
                    set(
                        &mut e,
                        Decision::Allow,
                        "bypass mode: approval skipped (enabled by the operator)",
                    );
                }
            }
        }
        e
    }

    /// The request targets a path lexically inside a known workspace root.
    fn inside_workspace(req: &PermissionRequest) -> bool {
        let Target::Path(raw) = &req.target else {
            return false;
        };
        let Some(root) = req
            .workspace_root
            .as_deref()
            .and_then(|r| normalize_path(r, None).ok())
        else {
            return false;
        };
        normalize_path(raw, Some(&root)).is_ok_and(|p| p.is_within(&root))
    }

    fn blank(&self, decision: Decision, kind: ReasonKind, reason: String) -> Evaluation {
        Evaluation {
            decision,
            matched_policy_ids: Vec::new(),
            reason_kind: kind,
            reason,
            risk_level: RiskLevel::Low,
            expires_at: None,
            category: PermissionCategory::FilesystemRead,
            tool_id: None,
            target_summary: String::new(),
            hazards: Vec::new(),
            parts: Vec::new(),
            evaluated_at: DateTime::<Utc>::UNIX_EPOCH,
        }
    }

    /// Reason for a single unit result.
    fn describe_single(&self, r: &UnitResult) -> (ReasonKind, String) {
        match (r.decision, r.matched) {
            (Decision::Deny, Some(id)) => {
                (ReasonKind::ExplicitDeny, format!("denied by policy {id}"))
            }
            (Decision::Allow, Some(id)) => {
                (ReasonKind::PolicyAllow, format!("allowed by policy {id}"))
            }
            (Decision::Ask, Some(id)) => (
                ReasonKind::PolicyAsk,
                format!("policy {id} requires approval"),
            ),
            (d, None) => (
                ReasonKind::DefaultPolicy,
                format!("no policy matched; default policy is {}", d.as_str()),
            ),
        }
    }

    fn single_evaluation(&self, r: &UnitResult, summary: String) -> Evaluation {
        let (kind, reason) = self.describe_single(r);
        let mut e = self.blank(r.decision, kind, reason);
        e.matched_policy_ids = r.matched.into_iter().collect();
        if r.decision == Decision::Allow {
            e.expires_at = r.expires_at;
        }
        e.parts.push(PartEvaluation {
            target: summary.clone(),
            decision: r.decision,
            matched_policy_id: r.matched,
            extracted: false,
        });
        e.target_summary = summary;
        e
    }

    fn eval_bare(&self, req: &PermissionRequest, now: DateTime<Utc>) -> Evaluation {
        let r = self.resolve_unit(req, &Unit::Bare, now);
        self.single_evaluation(&r, String::new())
    }

    /// A target that cannot be interpreted: evaluate unconstrained rules,
    /// then floor the decision at `Ask`.
    fn eval_unparseable(
        &self,
        req: &PermissionRequest,
        now: DateTime<Utc>,
        summary: String,
        why: &str,
    ) -> Evaluation {
        let r = self.resolve_unit(req, &Unit::Bare, now);
        let mut e = self.single_evaluation(&r, summary);
        if r.decision != Decision::Deny {
            e.decision = Decision::Ask;
            e.expires_at = None;
            e.reason_kind = ReasonKind::UnparseableTarget;
            e.reason = format!("target could not be interpreted ({why}); approval required");
        }
        e.risk_level = e.risk_level.max(RiskLevel::High);
        e
    }

    fn eval_path(&self, req: &PermissionRequest, raw: &str, now: DateTime<Utc>) -> Evaluation {
        let root = req
            .workspace_root
            .as_deref()
            .and_then(|r| normalize_path(r, None).ok());
        let path = match normalize_path(raw, root.as_ref()) {
            Ok(p) => p,
            Err(e) => {
                return self.eval_unparseable(req, now, self.redact(raw), &e.to_string());
            }
        };
        let r = self.resolve_unit(req, &Unit::Path(&path, root.as_ref()), now);
        let mut e = self.single_evaluation(&r, self.redact(path.as_str()));
        if let Some(root) = &root
            && !path.is_within(root)
        {
            e.risk_level = e.risk_level.max(RiskLevel::High);
            if r.decision == Decision::Allow && !r.explicit {
                e.decision = Decision::Ask;
                e.expires_at = None;
                e.reason_kind = ReasonKind::OutsideWorkspace;
                e.reason = "path is outside the workspace and no path-specific policy allows it; approval required".to_owned();
                if let Some(p) = e.parts.first_mut() {
                    p.decision = Decision::Ask;
                }
            }
        }
        e
    }

    fn eval_network(&self, req: &PermissionRequest, raw: &str, now: DateTime<Utc>) -> Evaluation {
        match NetTarget::parse(raw) {
            Ok(t) => {
                let r = self.resolve_unit(req, &Unit::Network(&t), now);
                self.single_evaluation(&r, self.redact(&t.display_origin()))
            }
            Err(e) => {
                // Never echo the raw string: it may carry credentials.
                self.eval_unparseable(req, now, "network target".to_owned(), &e.to_string())
            }
        }
    }

    fn eval_command(&self, req: &PermissionRequest, line: &str, now: DateTime<Utc>) -> Evaluation {
        let parsed = parse_command(line);
        let summary = self.redact(line);

        // Deny-only units: commands extracted from substitutions, nested
        // shells and behind wrappers.
        let mut denies: Vec<(PolicyId, String)> = Vec::new();
        let mut extracted_parts: Vec<PartEvaluation> = Vec::new();
        let mut consider_extracted = |argv: &[String], this: &Self| {
            let r = this.resolve_unit(req, &Unit::Command(argv), now);
            if r.decision == Decision::Deny {
                let label = this.redact(&canonical_command(argv));
                if let Some(id) = r.matched {
                    denies.push((id, label.clone()));
                }
                extracted_parts.push(PartEvaluation {
                    target: label,
                    decision: Decision::Deny,
                    matched_policy_id: r.matched,
                    extracted: true,
                });
            }
        };
        for seg in parsed
            .segments
            .iter()
            .filter(|s| s.origin != Origin::Direct)
        {
            consider_extracted(&seg.argv, self);
        }
        for seg in parsed.direct_segments() {
            let head = seg.argv[0].rsplit('/').next().unwrap_or(&seg.argv[0]);
            if WRAPPERS.contains(&head) {
                for i in 1..seg.argv.len() {
                    consider_extracted(&seg.argv[i..], self);
                }
            }
        }

        let direct: Vec<&Segment> = parsed.direct_segments().collect();
        let mut parts: Vec<PartEvaluation> = Vec::new();
        let mut results: Vec<UnitResult> = Vec::new();
        for seg in &direct {
            let r = self.resolve_unit(req, &Unit::Command(&seg.argv), now);
            parts.push(PartEvaluation {
                target: self.redact(&canonical_command(&seg.argv)),
                decision: r.decision,
                matched_policy_id: r.matched,
                extracted: false,
            });
            results.push(r);
        }
        parts.extend(extracted_parts);

        let hazards = parsed.hazards.clone();
        let mut risk = RiskLevel::Low;
        if !hazards.is_empty() {
            risk = RiskLevel::High;
        }

        // 1. Deny anywhere wins.
        let deny = results
            .iter()
            .find(|r| r.decision == Decision::Deny)
            .and_then(|r| r.matched.map(|id| (id, String::new())))
            .or_else(|| denies.first().cloned());
        if let Some((id, label)) = deny {
            let mut e = self.blank(
                Decision::Deny,
                ReasonKind::ExplicitDeny,
                if label.is_empty() {
                    format!("denied by policy {id}")
                } else {
                    format!("denied by policy {id} (sub-command `{label}`)")
                },
            );
            e.matched_policy_ids = vec![id];
            e.parts = parts;
            e.hazards = hazards;
            e.target_summary = summary;
            e.risk_level = risk;
            return e;
        }

        // 2. Combine: most restrictive wins; hazards floor at Ask.
        let mut decision = Decision::Allow;
        for r in &results {
            decision = decision.most_restrictive(r.decision);
        }
        let mut kind = if results.iter().all(|r| r.matched.is_none()) {
            ReasonKind::DefaultPolicy
        } else if decision == Decision::Allow {
            ReasonKind::PolicyAllow
        } else {
            ReasonKind::PolicyAsk
        };
        let mut reason = match decision {
            Decision::Allow => "every sub-command is allowed by policy".to_owned(),
            _ if kind == ReasonKind::DefaultPolicy => format!(
                "no policy matched; default policy is {}",
                self.default.as_str()
            ),
            _ => "a sub-command requires approval".to_owned(),
        };
        if (direct.is_empty() || !hazards.is_empty()) && decision != Decision::Deny {
            decision = Decision::Ask;
            kind = if direct.is_empty() {
                ReasonKind::UnparseableTarget
            } else {
                ReasonKind::Hazards
            };
            let list: Vec<&str> = hazards.iter().map(|h| h.describe()).collect();
            reason = format!(
                "command uses constructs that cannot be matched safely ({}); approval required",
                list.join(", ")
            );
        }

        let mut matched: Vec<PolicyId> = Vec::new();
        for r in &results {
            if let Some(id) = r.matched
                && !matched.contains(&id)
                && (decision != Decision::Allow || r.decision == Decision::Allow)
            {
                matched.push(id);
            }
        }
        let expires_at = if decision == Decision::Allow {
            results.iter().filter_map(|r| r.expires_at).min()
        } else {
            None
        };

        let mut e = self.blank(decision, kind, reason);
        e.matched_policy_ids = matched;
        e.expires_at = expires_at;
        e.parts = parts;
        e.hazards = hazards;
        e.target_summary = summary;
        e.risk_level = risk;
        e
    }

    /// Distinct policies referenced by an evaluation, for audit indexes.
    #[must_use]
    pub fn policy_ids_of(e: &Evaluation) -> BTreeSet<PolicyId> {
        e.matched_policy_ids.iter().copied().collect()
    }
}
