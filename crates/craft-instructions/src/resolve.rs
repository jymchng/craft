//! [`Resolver`]: discovery, imports, rules, caps and on-demand activation.
//!
//! # Order (broadest first, as Claude Code injects them)
//!
//! 1. **managed** files (cannot be excluded);
//! 2. **user** files, then unscoped user rules;
//! 3. **project** files in every directory from the workspace root down to
//!    the working directory (`AGENTS.md`, `CLAUDE.md`, `.claude/CLAUDE.md`,
//!    `.craft/instructions.md`, per [`SourcePolicy`]), each followed by its
//!    `@imports` depth first;
//! 4. unscoped project **rules** (`.claude/rules/**/*.md`,
//!    `.craft/rules/**/*.md`);
//! 5. **local** files (`CLAUDE.local.md`, `.craft/instructions.local.md`);
//! 6. the session's **on-demand activations** (nested instruction files and
//!    path-scoped rules), in activation order.
//!
//! Everything is concatenated, never overridden; a file reached twice (for
//! example `CLAUDE.md` importing `@AGENTS.md`) appears once, at its first
//! position.

use std::collections::{BTreeSet, HashMap, HashSet};

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use sha2::{Digest, Sha256};

use crate::fs::{FsError, InstructionFs};
use crate::model::{
    Activation, ActivationKind, Diagnostic, DiagnosticCode, EntryKind, InstructionBundle,
    InstructionEntry, MAX_IMPORT_DEPTH, MAX_RULE_GLOBS, ResolveRequest, ResolverConfig, Scope,
    SourcePolicy, Trust,
};
use crate::paths;
use crate::text::{find_imports, parse_rule, strip_html_comments};

/// Project rule directories, relative to a walked directory.
const PROJECT_RULE_DIRS: &[&str] = &[".claude/rules", ".craft/rules"];
/// Local (not checked in) files, relative to a walked directory.
const LOCAL_FILES: &[&str] = &["CLAUDE.local.md", ".craft/instructions.local.md"];
/// Files that make `ClaudeMdOrAgentsMd` skip `AGENTS.md`.
const CLAUDE_FILES: &[&str] = &["CLAUDE.md", ".claude/CLAUDE.md", "CLAUDE.local.md"];
/// Smallest remainder worth cutting a file into; below it the file is
/// skipped as `budget_exceeded`.
const MIN_CUT_BYTES: usize = 512;

fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Cut `text` to at most `max` bytes on a character boundary.
fn cut_bytes(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Cut `text` to at most `max` characters.
fn cut_chars(text: &str, max: usize) -> Option<&str> {
    text.char_indices().nth(max).map(|(i, _)| &text[..i])
}

fn truncation_note(path: &str) -> String {
    format!("\n\n[Truncated. Read the rest of {path} with the file tool.]")
}

/// One file waiting to be loaded.
#[derive(Debug, Clone)]
struct Pending {
    path: String,
    scope: Scope,
    kind: EntryKind,
    trust: Trust,
    importer: Option<String>,
    depth: u8,
    chain: Vec<String>,
    on_demand: bool,
    rule: bool,
    globs: Vec<String>,
}

/// A path-scoped rule, waiting for a matching touch.
#[derive(Debug)]
struct ScopedRule {
    /// Activation path (workspace-relative or absolute).
    activation_path: String,
    sha256: String,
    globs: GlobSet,
}

type ReadResult = Result<Option<Vec<u8>>, FsError>;

#[derive(Debug, Default)]
struct Build {
    entries: Vec<InstructionEntry>,
    diags: Vec<Diagnostic>,
    loaded: HashSet<String>,
    cache: HashMap<String, ReadResult>,
    total: usize,
}

/// Resolves the instruction bundle of a workspace. Holds no state between
/// calls: every call reads the files again, so a change on disk is seen by
/// the next request.
#[derive(Debug)]
pub struct Resolver<'a> {
    fs: &'a dyn InstructionFs,
    config: &'a ResolverConfig,
    exclude: Option<GlobSet>,
    exclude_errors: Vec<Diagnostic>,
}

impl<'a> Resolver<'a> {
    /// A resolver reading through `fs`.
    #[must_use]
    pub fn new(fs: &'a dyn InstructionFs, config: &'a ResolverConfig) -> Self {
        let mut errors = Vec::new();
        let exclude = if config.exclude.is_empty() {
            None
        } else {
            let mut b = GlobSetBuilder::new();
            for p in &config.exclude {
                match GlobBuilder::new(p).literal_separator(true).build() {
                    Ok(g) => {
                        b.add(g);
                    }
                    Err(e) => errors.push(Diagnostic::new(
                        DiagnosticCode::InvalidGlob,
                        p.clone(),
                        format!("instructions.exclude pattern ignored: {e}"),
                    )),
                }
            }
            b.build().ok()
        };
        Self {
            fs,
            config,
            exclude,
            exclude_errors: errors,
        }
    }

    fn repo_trust(req: &ResolveRequest) -> Trust {
        if req.trusted {
            Trust::TrustedRepository
        } else {
            Trust::UntrustedRepository
        }
    }

    /// Directories from the root down to the working directory.
    fn walk(req: &ResolveRequest) -> Vec<String> {
        let root = paths::normalize(&req.workspace_root).unwrap_or_else(|| "/".to_owned());
        let cwd = paths::normalize(&req.cwd)
            .filter(|c| paths::is_within(&root, c))
            .unwrap_or_else(|| root.clone());
        let mut dirs = vec![root.clone()];
        if let Some(rel) = paths::relative_to(&root, &cwd) {
            let mut cur = root;
            for seg in rel.split('/').filter(|s| !s.is_empty()) {
                cur = format!("{}/{seg}", cur.trim_end_matches('/'));
                dirs.push(cur.clone());
            }
        }
        dirs
    }

    fn root(req: &ResolveRequest) -> String {
        paths::normalize(&req.workspace_root).unwrap_or_else(|| "/".to_owned())
    }

    async fn read(&self, b: &mut Build, path: &str) -> ReadResult {
        if let Some(r) = b.cache.get(path) {
            return r.clone();
        }
        let r = self.fs.read(path, self.config.max_file_bytes).await;
        b.cache.insert(path.to_owned(), r.clone());
        r
    }

    async fn exists(&self, b: &mut Build, path: &str) -> bool {
        matches!(self.read(b, path).await, Ok(Some(_)))
    }

    fn excluded(&self, path: &str, scope: Scope) -> bool {
        scope != Scope::Managed && self.exclude.as_ref().is_some_and(|g| g.is_match(path))
    }

    /// Project file names of one directory under the policy.
    async fn project_names(&self, b: &mut Build, req: &ResolveRequest) -> Vec<&'static str> {
        let mut names = vec![
            "AGENTS.md",
            "CLAUDE.md",
            ".claude/CLAUDE.md",
            ".craft/instructions.md",
        ];
        match self.config.sources {
            SourcePolicy::All => {}
            SourcePolicy::ClaudeMd => names.retain(|n| *n != "AGENTS.md"),
            SourcePolicy::ClaudeMdOrAgentsMd => {
                let mut any = false;
                for dir in Self::walk(req) {
                    for f in CLAUDE_FILES {
                        if self.exists(b, &format!("{dir}/{f}")).await {
                            any = true;
                        }
                    }
                }
                if any {
                    names.retain(|n| *n != "AGENTS.md");
                }
            }
            SourcePolicy::ManagedOnly => names.clear(),
        }
        names
    }

    /// Resolve the bundle for `req`. Never fails: every problem becomes a
    /// [`Diagnostic`] and the file is left out.
    pub async fn resolve(&self, req: &ResolveRequest) -> InstructionBundle {
        let mut b = Build::default();
        b.diags.extend(self.exclude_errors.iter().cloned());
        let root = Self::root(req);
        let repo = Self::repo_trust(req);

        for m in &req.operator.managed_files {
            self.load_tree(
                &mut b,
                req,
                self.pending(m, Scope::Managed, EntryKind::File, Trust::Operator),
            )
            .await;
        }
        if self.config.sources != SourcePolicy::ManagedOnly {
            for u in &req.operator.user_files {
                self.load_tree(
                    &mut b,
                    req,
                    self.pending(u, Scope::User, EntryKind::File, Trust::Operator),
                )
                .await;
            }
            for dir in &req.operator.user_rule_dirs {
                self.load_rules(&mut b, req, dir, Scope::User, Trust::Operator)
                    .await;
            }
            let names = self.project_names(&mut b, req).await;
            let walk = Self::walk(req);
            for dir in &walk {
                for name in &names {
                    let p = format!("{}/{name}", dir.trim_end_matches('/'));
                    self.load_tree(
                        &mut b,
                        req,
                        self.pending(&p, Scope::Project, EntryKind::File, repo),
                    )
                    .await;
                }
            }
            for dir in &walk {
                for rd in PROJECT_RULE_DIRS {
                    let p = format!("{}/{rd}", dir.trim_end_matches('/'));
                    self.load_rules(&mut b, req, &p, Scope::Project, repo).await;
                }
            }
            for dir in &walk {
                for name in LOCAL_FILES {
                    let p = format!("{}/{name}", dir.trim_end_matches('/'));
                    self.load_tree(
                        &mut b,
                        req,
                        self.pending(&p, Scope::Local, EntryKind::File, repo),
                    )
                    .await;
                }
            }
            for a in &req.activations {
                self.load_activation(&mut b, req, &root, a).await;
            }
        }

        with_relative(
            InstructionBundle {
                entries: b.entries,
                diagnostics: b.diags,
                total_bytes: b.total,
                budget_bytes: self.config.max_total_bytes,
            },
            &root,
        )
    }

    fn pending(&self, path: &str, scope: Scope, kind: EntryKind, trust: Trust) -> Pending {
        Pending {
            path: paths::normalize(path).unwrap_or_else(|| path.to_owned()),
            scope,
            kind,
            trust,
            importer: None,
            depth: 0,
            chain: Vec::new(),
            on_demand: false,
            rule: false,
            globs: Vec::new(),
        }
    }

    async fn load_activation(
        &self,
        b: &mut Build,
        req: &ResolveRequest,
        root: &str,
        a: &Activation,
    ) {
        let abs = if a.path.starts_with('/') {
            paths::normalize(&a.path)
        } else {
            paths::join(root, &a.path)
        };
        let Some(abs) = abs else {
            return;
        };
        let inside = paths::is_within(root, &abs);
        let (scope, trust) = if inside {
            let local = LOCAL_FILES.iter().any(|f| abs.ends_with(&format!("/{f}")));
            (
                if local { Scope::Local } else { Scope::Project },
                Self::repo_trust(req),
            )
        } else {
            (Scope::User, Trust::Operator)
        };
        if !inside && a.kind == ActivationKind::Nested {
            // Nested files are always repository files; anything else is a
            // corrupted record and is not read.
            return;
        }
        match self.read(b, &abs).await {
            Ok(Some(_)) => {}
            Ok(None) => {
                b.diags.push(Diagnostic::new(
                    DiagnosticCode::ActivationMissing,
                    abs,
                    "an activated instruction file no longer exists",
                ));
                return;
            }
            // Reported by `load_tree`.
            Err(_) => {}
        }
        let mut p = self.pending(
            &abs,
            scope,
            match a.kind {
                ActivationKind::Nested => EntryKind::Nested,
                ActivationKind::Rule => EntryKind::PathRule,
            },
            trust,
        );
        p.on_demand = true;
        p.rule = a.kind == ActivationKind::Rule;
        self.load_tree(b, req, p).await;
    }

    /// Unscoped rules of `dir` are loaded; scoped ones wait for a touch.
    async fn load_rules(
        &self,
        b: &mut Build,
        req: &ResolveRequest,
        dir: &str,
        scope: Scope,
        trust: Trust,
    ) {
        let files = match self.fs.list_markdown(dir).await {
            Ok(f) => f,
            Err(FsError::Denied(_)) | Err(FsError::TooLarge { .. }) => return,
            Err(FsError::Unavailable(e)) => {
                b.diags.push(Diagnostic::new(
                    DiagnosticCode::Unreadable,
                    dir,
                    format!("rule directory unreadable: {e}"),
                ));
                return;
            }
        };
        for rel in files {
            let path = format!("{}/{rel}", dir.trim_end_matches('/'));
            let Ok(Some(bytes)) = self.read(b, &path).await else {
                // Errors are reported when (if) the rule is loaded.
                let mut p = self.pending(&path, scope, EntryKind::Rule, trust);
                p.rule = true;
                self.load_tree(b, req, p).await;
                continue;
            };
            let rule = parse_rule(&String::from_utf8_lossy(&bytes));
            if !rule.paths.is_empty() {
                continue;
            }
            let mut p = self.pending(&path, scope, EntryKind::Rule, trust);
            p.rule = true;
            self.load_tree(b, req, p).await;
        }
    }

    /// Load `first` and its imports, depth first (pre-order).
    async fn load_tree(&self, b: &mut Build, req: &ResolveRequest, first: Pending) {
        let root = Self::root(req);
        let mut stack = vec![first];
        while let Some(p) = stack.pop() {
            let Some(imports) = self.load_one(b, &p).await else {
                continue;
            };
            let mut chain = p.chain.clone();
            chain.push(p.path.clone());
            let base = paths::parent(&p.path);
            let mut next = Vec::new();
            for imp in imports {
                let written = imp.path.clone();
                let target = if let Some(rest) = written.strip_prefix("~/") {
                    match (&req.operator.home, p.trust) {
                        (Some(home), Trust::Operator) => paths::join(home, rest),
                        _ => {
                            b.diags.push(Diagnostic::new(
                                DiagnosticCode::ExternalImportUntrusted,
                                written.clone(),
                                format!(
                                    "`@{written}` in {} points outside the workspace; repository files may only import files inside it",
                                    p.path
                                ),
                            ));
                            continue;
                        }
                    }
                } else {
                    paths::join(&base, &written)
                };
                let Some(target) = target else {
                    b.diags.push(Diagnostic::new(
                        DiagnosticCode::ImportNotFound,
                        written.clone(),
                        format!("`@{written}` in {} is not a valid path", p.path),
                    ));
                    continue;
                };
                let inside = paths::is_within(&root, &target);
                if p.trust != Trust::Operator && !inside {
                    b.diags.push(Diagnostic::new(
                        DiagnosticCode::ExternalImportUntrusted,
                        target,
                        format!(
                            "`@{written}` in {} resolves outside the workspace; external imports from repository files are not loaded",
                            p.path
                        ),
                    ));
                    continue;
                }
                if chain.contains(&target) {
                    b.diags.push(Diagnostic::new(
                        DiagnosticCode::ImportCycle,
                        target,
                        format!("`@{written}` in {} closes an import cycle", p.path),
                    ));
                    continue;
                }
                if p.depth >= MAX_IMPORT_DEPTH {
                    b.diags.push(Diagnostic::new(
                        DiagnosticCode::DepthExceeded,
                        target,
                        format!(
                            "`@{written}` in {} is more than {MAX_IMPORT_DEPTH} imports deep",
                            p.path
                        ),
                    ));
                    continue;
                }
                let trust = if inside && p.trust == Trust::Operator {
                    Self::repo_trust(req)
                } else {
                    p.trust
                };
                next.push(Pending {
                    path: target,
                    scope: p.scope,
                    kind: EntryKind::Import,
                    trust,
                    importer: Some(p.path.clone()),
                    depth: p.depth + 1,
                    chain: chain.clone(),
                    on_demand: p.on_demand,
                    rule: false,
                    globs: Vec::new(),
                });
            }
            // Reverse so the first import is processed first.
            stack.extend(next.into_iter().rev());
        }
    }

    /// Load one file; returns its imports, or `None` when it was not loaded.
    async fn load_one(&self, b: &mut Build, p: &Pending) -> Option<Vec<crate::text::ImportRef>> {
        if b.loaded.contains(&p.path) {
            return None;
        }
        if self.excluded(&p.path, p.scope) {
            b.diags.push(Diagnostic::new(
                DiagnosticCode::Excluded,
                p.path.clone(),
                "matched instructions.exclude",
            ));
            return None;
        }
        let bytes = match self.read(b, &p.path).await {
            Ok(Some(bytes)) => bytes,
            Ok(None) => {
                if p.kind == EntryKind::Import {
                    b.diags.push(Diagnostic::new(
                        DiagnosticCode::ImportNotFound,
                        p.path.clone(),
                        format!(
                            "imported by {} but does not exist",
                            p.importer.as_deref().unwrap_or("?")
                        ),
                    ));
                }
                return None;
            }
            Err(FsError::TooLarge { max_bytes }) => {
                b.diags.push(Diagnostic::new(
                    DiagnosticCode::TooLarge,
                    p.path.clone(),
                    format!("larger than {max_bytes} bytes; skipped"),
                ));
                return None;
            }
            Err(FsError::Denied(_)) => {
                b.diags.push(Diagnostic::new(
                    DiagnosticCode::Denied,
                    p.path.clone(),
                    "the workspace's path policy refused the read",
                ));
                return None;
            }
            Err(FsError::Unavailable(e)) => {
                b.diags.push(Diagnostic::new(
                    DiagnosticCode::Unreadable,
                    p.path.clone(),
                    format!("cannot be read: {e}"),
                ));
                return None;
            }
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut globs = p.globs.clone();
        let body = if p.rule {
            let rule = parse_rule(&text);
            if let Some(err) = &rule.invalid_frontmatter {
                b.diags.push(Diagnostic::new(
                    DiagnosticCode::InvalidFrontmatter,
                    p.path.clone(),
                    format!("front matter ignored, loaded as an unscoped rule: {err}"),
                ));
            }
            globs.clone_from(&rule.paths);
            rule.body
        } else {
            text.into_owned()
        };
        let stripped = strip_html_comments(&body);
        let imports = find_imports(&stripped);
        let mut content = stripped.trim().to_owned();
        let mut truncated = false;

        if p.on_demand
            && let Some(cut) = cut_chars(&content, self.config.on_demand_max_chars)
        {
            let note = truncation_note(&p.path);
            content = format!("{}{note}", cut.trim_end());
            truncated = true;
            b.diags.push(Diagnostic::new(
                DiagnosticCode::Truncated,
                p.path.clone(),
                format!(
                    "on-demand file cut to {} characters",
                    self.config.on_demand_max_chars
                ),
            ));
        }
        if b.entries.len() >= self.config.max_entries {
            b.diags.push(Diagnostic::new(
                DiagnosticCode::BudgetExceeded,
                p.path.clone(),
                format!("more than {} instruction files", self.config.max_entries),
            ));
            return None;
        }
        let remaining = self.config.max_total_bytes.saturating_sub(b.total);
        if content.len() > remaining {
            let note = truncation_note(&p.path);
            if remaining < MIN_CUT_BYTES + note.len() {
                b.diags.push(Diagnostic::new(
                    DiagnosticCode::BudgetExceeded,
                    p.path.clone(),
                    format!(
                        "the instruction budget of {} bytes is used up",
                        self.config.max_total_bytes
                    ),
                ));
                return None;
            }
            content = format!(
                "{}{note}",
                cut_bytes(&content, remaining - note.len()).trim_end()
            );
            truncated = true;
            b.diags.push(Diagnostic::new(
                DiagnosticCode::Truncated,
                p.path.clone(),
                format!(
                    "cut to fit the instruction budget of {} bytes",
                    self.config.max_total_bytes
                ),
            ));
        }
        if content.is_empty() {
            // Nothing to inject; imports of an empty file are still honoured.
            b.loaded.insert(p.path.clone());
            return Some(imports);
        }
        b.total += content.len();
        b.loaded.insert(p.path.clone());
        b.entries.push(InstructionEntry {
            relative: None,
            path: p.path.clone(),
            scope: p.scope,
            kind: p.kind,
            importer: p.importer.clone(),
            depth: p.depth,
            globs,
            trust: p.trust,
            content,
            sha256: sha256_hex(&bytes),
            file_bytes: bytes.len() as u64,
            truncated,
        });
        Some(imports)
    }

    /// Path-scoped rules of the request (user and project).
    async fn scoped_rules(
        &self,
        b: &mut Build,
        req: &ResolveRequest,
        diags: &mut Vec<Diagnostic>,
    ) -> Vec<ScopedRule> {
        let root = Self::root(req);
        let mut dirs: Vec<String> = req.operator.user_rule_dirs.clone();
        for dir in Self::walk(req) {
            for rd in PROJECT_RULE_DIRS {
                dirs.push(format!("{}/{rd}", dir.trim_end_matches('/')));
            }
        }
        let mut out = Vec::new();
        for dir in dirs {
            let Ok(files) = self.fs.list_markdown(&dir).await else {
                continue;
            };
            for rel in files {
                let path = format!("{}/{rel}", dir.trim_end_matches('/'));
                if self.excluded(&path, Scope::Project) {
                    continue;
                }
                let Ok(Some(bytes)) = self.read(b, &path).await else {
                    continue;
                };
                let rule = parse_rule(&String::from_utf8_lossy(&bytes));
                if rule.paths.is_empty() {
                    continue;
                }
                if rule.paths.len() > MAX_RULE_GLOBS {
                    diags.push(Diagnostic::new(
                        DiagnosticCode::InvalidGlob,
                        path.clone(),
                        format!(
                            "more than {MAX_RULE_GLOBS} path patterns; the rule never activates"
                        ),
                    ));
                    continue;
                }
                let mut set = GlobSetBuilder::new();
                for g in &rule.paths {
                    match GlobBuilder::new(g).literal_separator(true).build() {
                        Ok(glob) => {
                            set.add(glob);
                        }
                        Err(e) => diags.push(Diagnostic::new(
                            DiagnosticCode::InvalidGlob,
                            path.clone(),
                            format!("pattern `{g}` ignored: {e}"),
                        )),
                    }
                }
                let Ok(globs) = set.build() else {
                    continue;
                };
                out.push(ScopedRule {
                    activation_path: paths::relative_to(&root, &path).unwrap_or(path),
                    sha256: sha256_hex(&bytes),
                    globs,
                });
            }
        }
        out
    }

    /// The new on-demand activations caused by the agent touching `touched`
    /// (workspace-relative or absolute paths inside the workspace): nested
    /// instruction files in the directories between the working directory's
    /// walk and the touched file, and path-scoped rules whose globs match.
    /// Activations already in `req.activations` are not returned again.
    /// Deterministic: touched paths in order, then nested files from the
    /// outermost directory, then rules in discovery order.
    pub async fn activations_for(
        &self,
        req: &ResolveRequest,
        touched: &[String],
    ) -> Vec<Activation> {
        if self.config.sources == SourcePolicy::ManagedOnly || touched.is_empty() {
            return Vec::new();
        }
        let root = Self::root(req);
        let mut b = Build::default();
        let mut ignored = Vec::new();
        let rules = self.scoped_rules(&mut b, req, &mut ignored).await;
        let walked: BTreeSet<String> = Self::walk(req).into_iter().collect();
        let mut known: HashSet<String> = req.activations.iter().map(|a| a.path.clone()).collect();
        let mut names: Vec<&str> = vec!["AGENTS.md", "CLAUDE.md", "CLAUDE.local.md"];
        match self.config.sources {
            SourcePolicy::ClaudeMd => names.retain(|n| *n != "AGENTS.md"),
            SourcePolicy::ClaudeMdOrAgentsMd => {
                let mut any = false;
                for dir in &walked {
                    for f in CLAUDE_FILES {
                        if self.exists(&mut b, &format!("{dir}/{f}")).await {
                            any = true;
                        }
                    }
                }
                if any {
                    names.retain(|n| *n != "AGENTS.md");
                }
            }
            SourcePolicy::All | SourcePolicy::ManagedOnly => {}
        }
        let mut out = Vec::new();
        for t in touched {
            let abs = if t.starts_with('/') {
                paths::normalize(t)
            } else {
                paths::join(&root, t)
            };
            let Some(abs) = abs else {
                continue;
            };
            let Some(rel) = paths::relative_to(&root, &abs).filter(|r| !r.is_empty()) else {
                continue;
            };
            // Nested instruction files, outermost directory first.
            let segs: Vec<&str> = rel.split('/').collect();
            let mut dir = root.clone();
            for seg in &segs[..segs.len().saturating_sub(1)] {
                dir = format!("{}/{seg}", dir.trim_end_matches('/'));
                if walked.contains(&dir) {
                    continue;
                }
                for name in &names {
                    let file = format!("{dir}/{name}");
                    let Some(file_rel) = paths::relative_to(&root, &file) else {
                        continue;
                    };
                    if known.contains(&file_rel) || self.excluded(&file, Scope::Project) {
                        continue;
                    }
                    if let Ok(Some(bytes)) = self.read(&mut b, &file).await {
                        known.insert(file_rel.clone());
                        out.push(Activation {
                            path: file_rel,
                            kind: ActivationKind::Nested,
                            sha256: sha256_hex(&bytes),
                            trigger: rel.clone(),
                        });
                    }
                }
            }
            for r in &rules {
                if !known.contains(&r.activation_path) && r.globs.is_match(&rel) {
                    known.insert(r.activation_path.clone());
                    out.push(Activation {
                        path: r.activation_path.clone(),
                        kind: ActivationKind::Rule,
                        sha256: r.sha256.clone(),
                        trigger: rel.clone(),
                    });
                }
            }
        }
        out
    }
}

/// Fill [`InstructionEntry::relative`] for entries inside `root`.
fn with_relative(mut bundle: InstructionBundle, root: &str) -> InstructionBundle {
    for e in &mut bundle.entries {
        e.relative = paths::relative_to(root, &e.path).filter(|r| !r.is_empty());
    }
    bundle
}

/// Resolve `req` through `fs` with `config` (convenience over [`Resolver`]).
pub async fn resolve(
    fs: &dyn InstructionFs,
    config: &ResolverConfig,
    req: &ResolveRequest,
) -> InstructionBundle {
    Resolver::new(fs, config).resolve(req).await
}
