//! Compare `validate_branch_name` with the real `git check-ref-format --branch`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::process::Command;

use craft_git::validate_branch_name;

fn git_accepts(name: &str) -> bool {
    Command::new("git")
        .args(["check-ref-format", "--branch", name])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(std::env::temp_dir())
        .output()
        .unwrap()
        .status
        .success()
}

fn table() -> Vec<String> {
    let mut v: Vec<String> = [
        "main",
        "master",
        "feature/login",
        "feature/a/b/c",
        "release-1.2.3",
        "a",
        "a.b",
        "a_b",
        "a-b",
        "UPPER",
        "ünïcode",
        "日本語/ブランチ",
        "emoji-🎉",
        "a@b",
        "@",
        "@{",
        "a@{b",
        "@{-1}",
        "HEAD",
        "head",
        "",
        " ",
        "a b",
        " a",
        "a ",
        "a\tb",
        "a\nb",
        "a\rb",
        "a\u{1}b",
        "a\u{7f}b",
        "a~1",
        "a^",
        "a:b",
        "a?b",
        "a*b",
        "a[b",
        "a]b",
        "a\\b",
        "a..b",
        "..",
        ".",
        ".a",
        "a/.b",
        "a/..b",
        "a.",
        "a/",
        "/a",
        "a//b",
        "a/b/",
        "a.lock",
        "a.lock/b",
        "a/b.lock",
        "a.locked",
        "lock",
        "-a",
        "--a",
        "-",
        "--upload-pack=x",
        "a-",
        "a/-b",
        "refs/heads/main",
        "heads/main",
        "a{b",
        "a}b",
        "a;b",
        "a|b",
        "a&b",
        "a$b",
        "a`b",
        "a'b",
        "a\"b",
        "a<b",
        "a>b",
        "a(b",
        "a)b",
        "a!b",
        "a#b",
        "a%b",
        "a=b",
        "a+b",
        "a,b",
        "1",
        "0",
        "123abc",
        "a.b.c",
        "a...",
        "a/./b",
        "a/../b",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    v.push("a".repeat(250));
    v
}

#[test]
fn validator_matches_git_check_ref_format() {
    require_git!();
    let mut disagreements = Vec::new();
    for name in table() {
        let ours = validate_branch_name(&name).is_ok();
        let theirs = git_accepts(&name);
        if ours != theirs {
            disagreements.push(format!("{name:?}: ours={ours} git={theirs}"));
        }
    }
    // Where we are stricter than git it must be deliberate and safe (we may
    // reject what git accepts, never the other way round).
    let unsafe_acceptances: Vec<_> = disagreements
        .iter()
        .filter(|d| d.contains("ours=true"))
        .collect();
    assert!(
        unsafe_acceptances.is_empty(),
        "accepted but git rejects: {unsafe_acceptances:#?}"
    );
    // Deliberate extra strictness is limited to this explicit list.
    let allowed_stricter = ["\"HEAD\"", "\"@{-1}\"", "\"@\""];
    for d in &disagreements {
        assert!(
            allowed_stricter.iter().any(|a| d.starts_with(a)),
            "unexpected disagreement: {d}"
        );
    }
}
