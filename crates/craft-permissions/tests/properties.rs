//! Property tests for the matcher and the engine's safety invariants.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use craft_domain::entities::{PermissionCategory as Cat, PolicyEffect as Effect, PolicyScope};
use craft_permissions::Decision;
use craft_permissions::matcher::glob::Glob;
use craft_permissions::matcher::{
    HostPattern, NetTarget, NormalizedPath, Origin, PathPattern, PatternKind, canonical_command,
    normalize_path, parse_command,
};
use proptest::prelude::*;

fn allow_rule(pattern: &str) -> craft_permissions::PolicyRule {
    pat_rule(
        PolicyScope::Global,
        Cat::ShellExecution,
        Effect::Allow,
        PatternKind::Command,
        pattern,
    )
}

fn deny_rule(pattern: &str) -> craft_permissions::PolicyRule {
    pat_rule(
        PolicyScope::Global,
        Cat::ShellExecution,
        Effect::Deny,
        PatternKind::Command,
        pattern,
    )
}

/// Operators and constructs a malicious command line might use.
const INJECTIONS: &[&str] = &[
    "; ", " && ", " || ", " | ", " |& ", " & ", "\n", " $(", " `", " > ", " >> ", " 2> ", " < ",
    " <<EOF\n", " <(", " >(", "; (", " ; { ", "\r", ";\t", " ;; ",
];

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, failure_persistence: None, ..ProptestConfig::default() })]

    /// An allow-rule for `w *` never lets a line through that runs anything
    /// else, however the extra command is attached.
    #[test]
    fn allow_for_one_command_never_matches_through_operators(
        w in "[a-z]{1,8}",
        other in "[A-Z]{1,8}",
        inj in prop::sample::select(INJECTIONS),
        tail in "[A-Za-z0-9 /._-]{0,12}",
    ) {
        let s = scope();
        let e = engine(Effect::Ask).with_rules(vec![allow_rule(&format!("{w} *"))]);
        let line = format!("{w} {inj}{other} {tail}");
        let ev = e.evaluate(&shell(&s, &line), now());
        prop_assert_ne!(ev.decision, Decision::Allow, "{:?}", line);
        // And with the dangerous thing first.
        let line = format!("{other} {inj}{w} {tail}");
        let ev = e.evaluate(&shell(&s, &line), now());
        prop_assert_ne!(ev.decision, Decision::Allow, "{:?}", line);
    }

    /// For arbitrary text: if the engine says Allow for `ls *`, then the line
    /// was fully understood and every command it runs is `ls`.
    #[test]
    fn allow_implies_fully_understood_and_only_allowed_commands(
        body in "[a-z A-Z0-9\t\n;&|<>()$`'\"\\\\#{}*?=~!./_-]{0,40}",
    ) {
        let s = scope();
        let e = engine(Effect::Ask).with_rules(vec![allow_rule("ls *")]);
        let line = format!("ls {body}");
        let ev = e.evaluate(&shell(&s, &line), now());
        if ev.decision == Decision::Allow {
            let parsed = parse_command(&line);
            prop_assert!(parsed.is_clean(), "{:?}: {:?}", line, parsed.hazards);
            prop_assert!(!parsed.segments.is_empty());
            for seg in &parsed.segments {
                prop_assert_eq!(seg.origin, Origin::Direct);
                prop_assert_eq!(seg.argv[0].as_str(), "ls", "{:?}", line);
            }
        }
    }

    /// A deny-rule for `rm *` fires whenever any parsed command is `rm`,
    /// including ones hidden in substitutions and nested shells.
    #[test]
    fn deny_fires_on_any_extracted_rm(
        body in "[a-z A-Z0-9\t\n;&|<>()$`'\"\\\\#{}*?=~!./_-]{0,40}",
    ) {
        let s = scope();
        let e = engine(Effect::Allow).with_rules(vec![deny_rule("rm *")]);
        let line = format!("echo {body}");
        let parsed = parse_command(&line);
        let has_rm = parsed.segments.iter().any(|s| s.argv[0] == "rm");
        let ev = e.evaluate(&shell(&s, &line), now());
        if has_rm {
            prop_assert_eq!(ev.decision, Decision::Deny, "{:?}", line);
        }
        // Deny never fires without an rm somewhere in the parse.
        if ev.decision == Decision::Deny {
            let wrapped = parsed.segments.iter().any(|s| s.argv.iter().any(|a| a == "rm"));
            prop_assert!(has_rm || wrapped, "{:?}", line);
        }
    }

    /// The tokenizer is total and deterministic on arbitrary Unicode.
    #[test]
    fn tokenizer_never_panics(line in "\\PC{0,200}") {
        let a = parse_command(&line);
        let b = parse_command(&line);
        prop_assert_eq!(&a, &b);
        for seg in &a.segments {
            prop_assert!(!seg.argv.is_empty());
        }
    }

    #[test]
    fn tokenizer_never_panics_on_shell_soup(
        parts in prop::collection::vec(
            prop::sample::select(vec![
                "ls", " ", "'", "\"", "\\", "$(", ")", "`", "$", "${", "}", "{", ";", "&&", "||",
                "|", "&", "<", ">", "<<", ">&", "2>&1", "#", "\n", "=", "FOO=1", "if", "then", "fi",
                "bash -c", "eval", "(", "*", "?", "[",
            ]),
            0..30,
        ),
    ) {
        let line = parts.concat();
        let _ = parse_command(&line);
        let s = scope();
        let e = engine(Effect::Allow).with_rules(vec![deny_rule("rm *")]);
        let _ = e.evaluate(&shell(&s, &line), now());
    }

    /// canonical_command round-trips and is injective.
    #[test]
    fn canonical_command_roundtrips(
        head in "p[a-z0-9_]{0,6}",
        rest in prop::collection::vec("[ -~]{0,12}", 0..5),
    ) {
        let mut argv = vec![head];
        argv.extend(rest);
        let line = canonical_command(&argv);
        let parsed = parse_command(&line);
        prop_assert_eq!(parsed.segments.len(), 1, "{:?}", line);
        prop_assert_eq!(&parsed.segments[0].argv, &argv, "{:?}", line);
        // Quoted words never look like expansions or operators.
        prop_assert!(parsed.is_clean(), "{:?}: {:?}", line, parsed.hazards);
    }

    #[test]
    fn canonical_command_is_injective(
        a in prop::collection::vec("[ -~]{0,6}", 1..4),
        b in prop::collection::vec("[ -~]{0,6}", 1..4),
    ) {
        prop_assume!(a != b);
        prop_assert_ne!(canonical_command(&a), canonical_command(&b));
    }

    /// The glob DP agrees with a naive reference matcher.
    #[test]
    fn glob_matches_reference(pat in "[ab?*]{0,8}", text in "[ab/]{0,10}") {
        for sep in [None, Some('/')] {
            let got = Glob::new(&pat, sep).is_match(&text);
            prop_assert_eq!(got, reference_glob(&pat, &text, sep), "{:?} vs {:?} sep={:?}", pat, text, sep);
        }
    }

    /// Normalisation is idempotent, absolute and free of dot segments.
    #[test]
    fn normalisation_properties(
        segs in prop::collection::vec(prop::sample::select(vec!["a", "b", "..", ".", "", "c.d", "..."]), 0..12),
        absolute in any::<bool>(),
    ) {
        let raw = format!("{}{}", if absolute { "/" } else { "" }, segs.join("/"));
        prop_assume!(!raw.is_empty());
        let root = normalize_path("/ws/proj", None).unwrap();
        let n = normalize_path(&raw, Some(&root)).unwrap();
        prop_assert!(n.as_str().starts_with('/'));
        prop_assert!(!n.as_str().split('/').any(|s| s == ".." || s == "."));
        prop_assert!(!n.as_str().contains("//"));
        prop_assert!(n.as_str() == "/" || !n.as_str().ends_with('/'));
        prop_assert_eq!(normalize_path(n.as_str(), None).unwrap(), n);
    }

    /// A path pattern for `/etc` matches exactly the paths that normalise to
    /// somewhere under `/etc`, whatever dot noise the input contains.
    #[test]
    fn etc_pattern_matches_iff_normalised_under_etc(
        segs in prop::collection::vec(prop::sample::select(vec!["etc", "..", ".", "", "passwd", "ws", "x"]), 1..10),
        absolute in any::<bool>(),
    ) {
        let raw = format!("{}{}", if absolute { "/" } else { "" }, segs.join("/"));
        prop_assume!(!raw.is_empty());
        let root: NormalizedPath = normalize_path("/ws", None).unwrap();
        let n = normalize_path(&raw, Some(&root)).unwrap();
        let etc = normalize_path("/etc", None).unwrap();
        let p = PathPattern::parse("/etc").unwrap();
        prop_assert_eq!(p.matches(&n, Some(&root)), n.is_within(&etc), "{:?} -> {}", raw, n);
    }

    /// `*.example.com` never matches a host that is not a proper subdomain.
    #[test]
    fn subdomain_wildcard_is_sound(host in "[a-z]{1,5}(\\.[a-z]{1,5}){0,3}") {
        let p = HostPattern::parse("*.example.com").unwrap();
        let t = NetTarget::parse(&format!("https://{host}/")).unwrap();
        prop_assert_eq!(p.matches(&t), t.host.ends_with(".example.com") && t.host.len() > ".example.com".len());
    }
}

fn reference_glob(pat: &str, text: &str, sep: Option<char>) -> bool {
    fn go(p: &[char], t: &[char], sep: Option<char>) -> bool {
        match p.split_first() {
            None => t.is_empty(),
            Some(('*', rest)) => {
                if rest.first() == Some(&'*') {
                    // `**`: any run
                    let mut rest = rest;
                    while rest.first() == Some(&'*') {
                        rest = &rest[1..];
                    }
                    (0..=t.len()).any(|i| go(rest, &t[i..], sep))
                } else {
                    (0..=t.len())
                        .any(|i| t[..i].iter().all(|c| Some(*c) != sep) && go(rest, &t[i..], sep))
                }
            }
            Some(('?', rest)) => {
                t.first().is_some_and(|c| Some(*c) != sep) && go(rest, &t[1..], sep)
            }
            Some((c, rest)) => t.first() == Some(c) && go(rest, &t[1..], sep),
        }
    }
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = text.chars().collect();
    go(&p, &t, sep)
}
