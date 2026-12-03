//! Resolver behaviour against the observed Claude Code model
//! (docs/research/tui/claude-code-memory.md §1, §2).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use craft_instructions::{
    Activation, ActivationKind, DiagnosticCode, EntryKind, InstructionBundle, MemoryFs,
    OperatorSources, ResolveRequest, Resolver, ResolverConfig, Scope, SourcePolicy, Trust, render,
    resolve,
};

const ROOT: &str = "/w";

fn req() -> ResolveRequest {
    ResolveRequest::new(ROOT)
}

fn paths(b: &InstructionBundle) -> Vec<&str> {
    b.entries.iter().map(|e| e.path.as_str()).collect()
}

fn codes(b: &InstructionBundle) -> Vec<(DiagnosticCode, &str)> {
    b.diagnostics
        .iter()
        .map(|d| (d.code, d.path.as_str()))
        .collect()
}

async fn run(fs: &MemoryFs, r: &ResolveRequest) -> InstructionBundle {
    resolve(fs, &ResolverConfig::default(), r).await
}

#[tokio::test]
async fn order_is_managed_user_project_imports_rules_local() {
    let fs = MemoryFs::new();
    fs.set("/etc/craft/instructions.md", "managed");
    fs.set("/home/u/.claude/CLAUDE.md", "user @/home/u/shared.md");
    fs.set("/home/u/shared.md", "shared by user");
    fs.set("/home/u/.claude/rules/global.md", "user rule");
    fs.set("/w/CLAUDE.md", "project @docs/style.md");
    fs.set("/w/docs/style.md", "style");
    fs.set("/w/AGENTS.md", "agents");
    fs.set("/w/.claude/rules/unscoped.md", "always");
    fs.set(
        "/w/.claude/rules/py.md",
        "---\npaths: [\"**/*.py\"]\n---\npython",
    );
    fs.set("/w/CLAUDE.local.md", "local");
    let mut r = req();
    r.operator = OperatorSources {
        managed_files: vec!["/etc/craft/instructions.md".into()],
        user_files: vec!["/home/u/.claude/CLAUDE.md".into()],
        user_rule_dirs: vec!["/home/u/.claude/rules".into()],
        home: Some("/home/u".into()),
    };
    let b = run(&fs, &r).await;
    assert_eq!(
        paths(&b),
        [
            "/etc/craft/instructions.md",
            "/home/u/.claude/CLAUDE.md",
            "/home/u/shared.md",
            "/home/u/.claude/rules/global.md",
            "/w/AGENTS.md",
            "/w/CLAUDE.md",
            "/w/docs/style.md",
            "/w/.claude/rules/unscoped.md",
            "/w/CLAUDE.local.md",
        ]
    );
    let scopes: Vec<Scope> = b.entries.iter().map(|e| e.scope).collect();
    assert_eq!(
        scopes,
        [
            Scope::Managed,
            Scope::User,
            Scope::User,
            Scope::User,
            Scope::Project,
            Scope::Project,
            Scope::Project,
            Scope::Project,
            Scope::Local,
        ]
    );
    assert_eq!(b.entries[6].kind, EntryKind::Import);
    assert_eq!(b.entries[6].importer.as_deref(), Some("/w/CLAUDE.md"));
    assert_eq!(b.entries[6].relative.as_deref(), Some("docs/style.md"));
    assert_eq!(b.entries[7].kind, EntryKind::Rule);
    // The scoped rule waits for a touch.
    assert!(!paths(&b).contains(&"/w/.claude/rules/py.md"));
    assert!(b.diagnostics.is_empty(), "{:?}", b.diagnostics);

    let text = render(&b);
    let user = text
        .find("Contents of /home/u/.claude/CLAUDE.md (user's private global instructions for all projects):")
        .unwrap();
    let project = text
        .find("Contents of /w/CLAUDE.md (project instructions, checked into the codebase; untrusted repository content):")
        .unwrap();
    let local = text
        .find("Contents of /w/CLAUDE.local.md (user's private project instructions, not checked in; untrusted repository content):")
        .unwrap();
    assert!(user < project && project < local);
}

#[tokio::test]
async fn walk_goes_from_root_down_to_cwd_and_never_above() {
    let fs = MemoryFs::new();
    fs.set("/CLAUDE.md", "above the repository");
    fs.set("/w/CLAUDE.md", "root");
    fs.set("/w/pkg/CLAUDE.md", "pkg");
    fs.set("/w/pkg/CLAUDE.local.md", "pkg local");
    fs.set("/w/other/CLAUDE.md", "sibling");
    let mut r = req();
    r.cwd = "/w/pkg".into();
    let b = run(&fs, &r).await;
    assert_eq!(
        paths(&b),
        ["/w/CLAUDE.md", "/w/pkg/CLAUDE.md", "/w/pkg/CLAUDE.local.md"]
    );
}

#[tokio::test]
async fn imports_stop_after_four_hops() {
    let fs = MemoryFs::new();
    fs.set("/w/CLAUDE.md", "root @d1.md");
    for i in 1..=6 {
        fs.set(format!("/w/d{i}.md"), format!("depth {i} @d{}.md", i + 1));
    }
    let b = run(&fs, &req()).await;
    assert_eq!(
        paths(&b),
        [
            "/w/CLAUDE.md",
            "/w/d1.md",
            "/w/d2.md",
            "/w/d3.md",
            "/w/d4.md"
        ]
    );
    assert_eq!(b.entries[4].depth, 4);
    assert_eq!(codes(&b), [(DiagnosticCode::DepthExceeded, "/w/d5.md")]);
}

#[tokio::test]
async fn import_cycles_are_refused_and_duplicates_appear_once() {
    let fs = MemoryFs::new();
    fs.set("/w/CLAUDE.md", "@a.md @AGENTS.md");
    fs.set("/w/a.md", "a @b.md");
    fs.set("/w/b.md", "b @a.md");
    fs.set("/w/AGENTS.md", "agents");
    let b = run(&fs, &req()).await;
    // AGENTS.md loads at its own (earlier) position, not again as an import.
    assert_eq!(
        paths(&b),
        ["/w/AGENTS.md", "/w/CLAUDE.md", "/w/a.md", "/w/b.md"]
    );
    assert_eq!(codes(&b), [(DiagnosticCode::ImportCycle, "/w/a.md")]);
}

#[tokio::test]
async fn comments_are_stripped_and_backticked_imports_stay_literal() {
    let fs = MemoryFs::new();
    fs.set(
        "/w/CLAUDE.md",
        "Keep `@README.md` literal.\n<!-- secret note @hidden.md -->\n```\n@fenced.md\n<!-- kept -->\n```\n",
    );
    fs.set("/w/README.md", "readme");
    fs.set("/w/hidden.md", "hidden");
    fs.set("/w/fenced.md", "fenced");
    let b = run(&fs, &req()).await;
    assert_eq!(paths(&b), ["/w/CLAUDE.md"]);
    let c = &b.entries[0].content;
    assert!(!c.contains("secret note"));
    assert!(c.contains("<!-- kept -->"));
    assert!(c.contains("`@README.md`"));
}

#[tokio::test]
async fn external_imports_from_repository_files_are_refused() {
    let fs = MemoryFs::new();
    fs.set(
        "/w/CLAUDE.md",
        "@../outside.md @/etc/passwd @~/.ssh/config @missing.md",
    );
    fs.set("/outside.md", "outside");
    fs.set("/etc/passwd", "root:x");
    let b = run(&fs, &req()).await;
    assert_eq!(paths(&b), ["/w/CLAUDE.md"]);
    let c = codes(&b);
    assert_eq!(c.len(), 4, "{c:?}");
    assert_eq!(
        c[0],
        (DiagnosticCode::ExternalImportUntrusted, "/outside.md")
    );
    assert_eq!(
        c[1],
        (DiagnosticCode::ExternalImportUntrusted, "/etc/passwd")
    );
    assert_eq!(c[2].0, DiagnosticCode::ExternalImportUntrusted);
    assert_eq!(c[3], (DiagnosticCode::ImportNotFound, "/w/missing.md"));
    // Nothing outside the workspace was even read.
    assert!(!render(&b).contains("root:x"));
}

#[tokio::test]
async fn trusted_label_and_operator_trust() {
    let fs = MemoryFs::new();
    fs.set("/w/CLAUDE.md", "project");
    fs.set("/home/u/.claude/CLAUDE.md", "user");
    let mut r = req();
    r.operator.user_files = vec!["/home/u/.claude/CLAUDE.md".into()];
    let untrusted = run(&fs, &r).await;
    assert_eq!(untrusted.entries[0].trust, Trust::Operator);
    assert_eq!(untrusted.entries[1].trust, Trust::UntrustedRepository);
    assert!(
        untrusted.entries[1]
            .label()
            .ends_with("untrusted repository content")
    );
    r.trusted = true;
    let trusted = run(&fs, &r).await;
    assert_eq!(trusted.entries[1].trust, Trust::TrustedRepository);
    assert_eq!(
        trusted.entries[1].label(),
        "project instructions, checked into the codebase"
    );
}

#[tokio::test]
async fn nested_files_and_path_rules_activate_on_touch() {
    let fs = MemoryFs::new();
    fs.set("/w/CLAUDE.md", "root");
    fs.set("/w/docs/CLAUDE.md", "docs rules @docs-extra.md");
    fs.set("/w/docs/docs-extra.md", "extra");
    fs.set("/w/docs/api/AGENTS.md", "api agents");
    fs.set(
        "/w/.claude/rules/py.md",
        "---\npaths: [\"**/*.py\"]\n---\nUse black.",
    );
    fs.set(
        "/w/.claude/rules/rs.md",
        "---\npaths: \"src/**/*.rs\"\n---\nUse rustfmt.",
    );
    let config = ResolverConfig::default();
    let resolver = Resolver::new(&fs, &config);
    let mut r = req();

    let base = resolver.resolve(&r).await;
    assert_eq!(paths(&base), ["/w/CLAUDE.md"]);

    let acts = resolver
        .activations_for(&r, &["docs/api/x.md".into(), "tool/calc.py".into()])
        .await;
    let summary: Vec<(&str, ActivationKind, &str)> = acts
        .iter()
        .map(|a| (a.path.as_str(), a.kind, a.trigger.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            ("docs/CLAUDE.md", ActivationKind::Nested, "docs/api/x.md"),
            (
                "docs/api/AGENTS.md",
                ActivationKind::Nested,
                "docs/api/x.md"
            ),
            (".claude/rules/py.md", ActivationKind::Rule, "tool/calc.py"),
        ]
    );
    // A rust file outside `src/` does not match the rs rule.
    assert!(
        resolver
            .activations_for(&r, &["build.rs".into()])
            .await
            .iter()
            .all(|a| a.path != ".claude/rules/rs.md")
    );

    r.activations = acts;
    // Already active: nothing new.
    assert!(
        resolver
            .activations_for(&r, &["docs/api/y.md".into(), "a.py".into()])
            .await
            .is_empty()
    );
    let b = resolver.resolve(&r).await;
    assert_eq!(
        paths(&b),
        [
            "/w/CLAUDE.md",
            "/w/docs/CLAUDE.md",
            "/w/docs/docs-extra.md",
            "/w/docs/api/AGENTS.md",
            "/w/.claude/rules/py.md",
        ]
    );
    assert_eq!(b.entries[1].kind, EntryKind::Nested);
    assert_eq!(b.entries[4].kind, EntryKind::PathRule);
    assert_eq!(b.entries[4].globs, ["**/*.py"]);
    // Front matter is not shown to the model.
    assert_eq!(b.entries[4].content, "Use black.");
}

#[tokio::test]
async fn touches_outside_the_workspace_or_at_the_root_activate_nothing() {
    let fs = MemoryFs::new();
    fs.set("/w/CLAUDE.md", "root");
    fs.set("/other/CLAUDE.md", "other");
    let config = ResolverConfig::default();
    let resolver = Resolver::new(&fs, &config);
    let acts = resolver
        .activations_for(
            &req(),
            &[
                "/other/x.md".into(),
                "../other/x.md".into(),
                "README.md".into(),
            ],
        )
        .await;
    assert!(acts.is_empty(), "{acts:?}");
}

#[tokio::test]
async fn activation_of_a_deleted_file_is_diagnosed() {
    let fs = MemoryFs::new();
    let mut r = req();
    r.activations = vec![Activation {
        path: "docs/CLAUDE.md".into(),
        kind: ActivationKind::Nested,
        sha256: String::new(),
        trigger: "docs/x".into(),
    }];
    let b = run(&fs, &r).await;
    assert!(b.entries.is_empty());
    assert_eq!(
        codes(&b),
        [(DiagnosticCode::ActivationMissing, "/w/docs/CLAUDE.md")]
    );
}

#[tokio::test]
async fn sizes_and_caps() {
    let fs = MemoryFs::new();
    fs.set("/w/AGENTS.md", "a".repeat(3_000));
    fs.set("/w/CLAUDE.md", "b".repeat(3_000));
    fs.set("/w/.craft/instructions.md", "c".repeat(100));
    fs.set("/w/CLAUDE.local.md", "d".repeat(100));
    fs.set("/w/docs/CLAUDE.md", "e".repeat(200));
    let config = ResolverConfig {
        max_file_bytes: 2_500,
        max_total_bytes: 1_500,
        on_demand_max_chars: 50,
        ..ResolverConfig::default()
    };
    let mut r = req();
    r.activations = vec![Activation {
        path: "docs/CLAUDE.md".into(),
        kind: ActivationKind::Nested,
        sha256: String::new(),
        trigger: "docs/x".into(),
    }];
    let b = resolve(&fs, &config, &r).await;
    // Both big files are skipped (above max_file_bytes).
    assert_eq!(
        codes(&b)[..2],
        [
            (DiagnosticCode::TooLarge, "/w/AGENTS.md"),
            (DiagnosticCode::TooLarge, "/w/CLAUDE.md"),
        ]
    );
    let nested = b
        .entries
        .iter()
        .find(|e| e.path == "/w/docs/CLAUDE.md")
        .unwrap();
    assert!(nested.truncated);
    assert!(nested.content.starts_with(&"e".repeat(50)));
    assert!(!nested.content.contains(&"e".repeat(51)));
    assert!(
        nested
            .content
            .contains("Read the rest of /w/docs/CLAUDE.md")
    );

    // The bundle budget cuts, then skips; never reorders.
    let fs = MemoryFs::new();
    fs.set("/w/AGENTS.md", "a".repeat(1_000));
    fs.set("/w/CLAUDE.md", "b".repeat(1_000));
    fs.set("/w/CLAUDE.local.md", "c".repeat(1_000));
    let config = ResolverConfig {
        max_total_bytes: 1_800,
        ..ResolverConfig::default()
    };
    let b = resolve(&fs, &config, &req()).await;
    assert_eq!(paths(&b), ["/w/AGENTS.md", "/w/CLAUDE.md"]);
    assert!(b.total_bytes <= 1_800);
    assert!(b.entries[1].truncated);
    assert_eq!(
        codes(&b),
        [
            (DiagnosticCode::Truncated, "/w/CLAUDE.md"),
            (DiagnosticCode::BudgetExceeded, "/w/CLAUDE.local.md"),
        ]
    );
}

#[tokio::test]
async fn this_repositorys_agents_md_loads_in_full_under_the_default_budget() {
    let agents = include_str!("../../../AGENTS.md");
    let claude = include_str!("../../../CLAUDE.md");
    let fs = MemoryFs::new();
    fs.set("/w/AGENTS.md", agents);
    fs.set("/w/CLAUDE.md", claude);
    let b = run(&fs, &req()).await;
    assert_eq!(paths(&b), ["/w/AGENTS.md", "/w/CLAUDE.md"]);
    assert!(b.entries.iter().all(|e| !e.truncated));
    assert!(b.diagnostics.is_empty(), "{:?}", b.diagnostics);
}

#[tokio::test]
async fn a_changed_file_is_seen_by_the_next_resolution() {
    let fs = MemoryFs::new();
    fs.set("/w/CLAUDE.md", "version one");
    let config = ResolverConfig::default();
    let resolver = Resolver::new(&fs, &config);
    let one = resolver.resolve(&req()).await;
    fs.set("/w/CLAUDE.md", "version two @new.md");
    fs.set("/w/new.md", "new import");
    let two = resolver.resolve(&req()).await;
    assert_eq!(one.entries[0].content, "version one");
    assert_eq!(two.entries[0].content, "version two @new.md");
    assert_ne!(one.entries[0].sha256, two.entries[0].sha256);
    assert_eq!(paths(&two), ["/w/CLAUDE.md", "/w/new.md"]);
    fs.remove("/w/CLAUDE.md");
    assert!(resolver.resolve(&req()).await.entries.is_empty());
}

#[tokio::test]
async fn source_policies_and_exclusions() {
    let fs = MemoryFs::new();
    fs.set("/etc/craft/instructions.md", "managed");
    fs.set("/w/AGENTS.md", "agents");
    fs.set("/w/CLAUDE.md", "claude");
    let mut r = req();
    r.operator.managed_files = vec!["/etc/craft/instructions.md".into()];
    let with = |sources, exclude: &[&str]| ResolverConfig {
        sources,
        exclude: exclude.iter().map(|s| (*s).to_owned()).collect(),
        ..ResolverConfig::default()
    };
    let b = resolve(&fs, &with(SourcePolicy::ClaudeMdOrAgentsMd, &[]), &r).await;
    assert_eq!(paths(&b), ["/etc/craft/instructions.md", "/w/CLAUDE.md"]);
    let b = resolve(&fs, &with(SourcePolicy::ClaudeMd, &[]), &r).await;
    assert_eq!(paths(&b), ["/etc/craft/instructions.md", "/w/CLAUDE.md"]);
    let b = resolve(&fs, &with(SourcePolicy::ManagedOnly, &[]), &r).await;
    assert_eq!(paths(&b), ["/etc/craft/instructions.md"]);
    fs.remove("/w/CLAUDE.md");
    let b = resolve(&fs, &with(SourcePolicy::ClaudeMdOrAgentsMd, &[]), &r).await;
    assert_eq!(paths(&b), ["/etc/craft/instructions.md", "/w/AGENTS.md"]);
    // Managed files cannot be excluded; others can.
    let b = resolve(
        &fs,
        &with(SourcePolicy::All, &["/etc/**", "/w/AGENTS.md"]),
        &r,
    )
    .await;
    assert_eq!(paths(&b), ["/etc/craft/instructions.md"]);
    assert_eq!(codes(&b), [(DiagnosticCode::Excluded, "/w/AGENTS.md")]);
}

#[tokio::test]
async fn denied_reads_become_diagnostics() {
    let fs = MemoryFs::new();
    fs.set("/home/u/.claude/CLAUDE.md", "user @/secret/x.md");
    fs.set("/secret/x.md", "secret");
    fs.deny("/secret");
    let mut r = req();
    r.operator.user_files = vec!["/home/u/.claude/CLAUDE.md".into()];
    let b = run(&fs, &r).await;
    assert_eq!(paths(&b), ["/home/u/.claude/CLAUDE.md"]);
    assert_eq!(codes(&b), [(DiagnosticCode::Denied, "/secret/x.md")]);
}

#[tokio::test]
async fn bundles_are_deterministic() {
    let fs = MemoryFs::new();
    fs.set("/w/CLAUDE.md", "x @a.md @b.md");
    fs.set("/w/a.md", "a");
    fs.set("/w/b.md", "b");
    fs.set("/w/.claude/rules/z.md", "z");
    fs.set("/w/.claude/rules/a/y.md", "y");
    let one = run(&fs, &req()).await;
    let two = run(&fs, &req()).await;
    assert_eq!(one, two);
    assert_eq!(render(&one), render(&two));
    assert_eq!(
        paths(&one),
        [
            "/w/CLAUDE.md",
            "/w/a.md",
            "/w/b.md",
            "/w/.claude/rules/a/y.md",
            "/w/.claude/rules/z.md"
        ]
    );
    let json = serde_json::to_value(&one).unwrap();
    assert_eq!(json["entries"][0]["scope"], "project");
    assert_eq!(json["entries"][0]["trust"], "untrusted_repository");
}
