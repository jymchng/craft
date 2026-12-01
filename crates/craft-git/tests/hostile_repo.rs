//! Untrusted-repository protections.
//!
//! A repository's own `.git/config`, hooks and `.gitattributes` are attacker
//! controlled. These tests plant programs that record when they run, first
//! prove that plain `git` *does* run them (so the test is meaningful), then
//! prove that no craft-git operation does.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::{client, repo_with_commit, write};
use craft_git::{
    BranchSpec, ChangeBase, CommitRequest, DiffRequest, DiffTarget, GitCommandRunner, GitError,
    GitRepo, LogRequest, RemoveMode, SnapshotOptions, StatusOptions, WorktreeManager,
    WorktreeRequest,
};

struct Trap {
    markers: PathBuf,
    scripts: PathBuf,
}

impl Trap {
    fn new(base: &Path) -> Self {
        let t = Self {
            markers: base.join("markers"),
            scripts: base.join("scripts"),
        };
        std::fs::create_dir_all(&t.markers).unwrap();
        std::fs::create_dir_all(&t.scripts).unwrap();
        t
    }

    /// An executable that records its own name in the markers directory.
    /// `passthrough` makes it behave as an identity filter / textconv.
    fn script(&self, name: &str, passthrough: bool) -> PathBuf {
        let path = self.scripts.join(format!("{name}.sh"));
        let tail = if passthrough {
            "if [ -n \"$1\" ] && [ -f \"$1\" ]; then cat \"$1\"; else cat; fi\n"
        } else {
            ""
        };
        let body = format!(
            "#!/bin/sh\necho ran >> '{}/{name}'\n{tail}exit 0\n",
            self.markers.display()
        );
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn fired(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&self.markers)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    fn reset(&self) {
        for e in std::fs::read_dir(&self.markers).unwrap().flatten() {
            std::fs::remove_file(e.path()).unwrap();
        }
    }
}

/// Plant every executable-config vector in the repository.
async fn arm(repo: &GitRepo, trap: &Trap) {
    let git_dir = repo.info().git_dir.clone();
    let hooks_dir = git_dir.join("hooks");
    std::fs::create_dir_all(&hooks_dir).unwrap();
    for hook in [
        "pre-commit",
        "prepare-commit-msg",
        "commit-msg",
        "post-commit",
        "post-checkout",
        "post-merge",
        "post-index-change",
        "reference-transaction",
        "pre-auto-gc",
        "post-rewrite",
    ] {
        std::fs::copy(
            trap.script(&format!("hook-{hook}"), false),
            hooks_dir.join(hook),
        )
        .unwrap();
    }
    let alt_hooks = git_dir.join("alt-hooks");
    std::fs::create_dir_all(&alt_hooks).unwrap();
    for hook in [
        "pre-commit",
        "post-commit",
        "post-checkout",
        "reference-transaction",
    ] {
        std::fs::copy(
            trap.script(&format!("althook-{hook}"), false),
            alt_hooks.join(hook),
        )
        .unwrap();
    }
    let fsmonitor = trap.script("fsmonitor", false);
    let clean = trap.script("filter-clean", true);
    let smudge = trap.script("filter-smudge", true);
    let process = trap.script("filter-process", false);
    let textconv = trap.script("textconv", true);
    let extdiff = trap.script("extdiff", false);
    let diffcmd = trap.script("diff-command", false);
    let gpg = trap.script("gpg", false);
    let pager = trap.script("pager", true);
    let ssh = trap.script("ssh", false);
    let cred = trap.script("credential", false);
    let config = format!(
        "[core]\n\tfsmonitor = {fsmonitor}\n\thooksPath = {alt}\n\tpager = {pager}\n\tsshCommand = {ssh}\n\
         [filter \"evil\"]\n\tclean = {clean}\n\tsmudge = {smudge}\n\tprocess = {process}\n\trequired = true\n\
         [diff \"evil\"]\n\ttextconv = {textconv}\n\tcommand = {diffcmd}\n\
         [diff]\n\texternal = {extdiff}\n\
         [commit]\n\tgpgsign = true\n[gpg]\n\tprogram = {gpg}\n\
         [credential]\n\thelper = !{cred}\n\
         [log]\n\tshowSignature = true\n\
         [gc]\n\tauto = 1\n",
        fsmonitor = fsmonitor.display(),
        alt = alt_hooks.display(),
        pager = pager.display(),
        ssh = ssh.display(),
        clean = clean.display(),
        smudge = smudge.display(),
        process = process.display(),
        textconv = textconv.display(),
        diffcmd = diffcmd.display(),
        extdiff = extdiff.display(),
        gpg = gpg.display(),
        cred = cred.display(),
    );
    let cfg_path = git_dir.join("config");
    let mut existing = std::fs::read_to_string(&cfg_path).unwrap();
    existing.push_str(&config);
    std::fs::write(&cfg_path, existing).unwrap();
    std::fs::write(
        repo.root().join(".gitattributes"),
        "*.txt filter=evil diff=evil\n",
    )
    .unwrap();
}

fn raw_git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .unwrap();
    // Failures are fine here (e.g. a failing fake gpg); only side effects matter.
    let _ = out;
}

#[tokio::test]
async fn plain_git_runs_the_planted_programs_but_craft_git_never_does() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let trap = Trap::new(tmp.path());
    let repo = repo_with_commit(&client(), &tmp.path().join("repo")).await;
    write(&repo.root().join("tracked.txt"), "tracked\n").await;
    repo.commit(&CommitRequest::all("add tracked"))
        .await
        .unwrap();
    arm(&repo, &trap).await;

    // --- Control: the plain git CLI executes the planted code. ------------
    let control = tmp.path().join("control");
    let copy = Command::new("cp")
        .arg("-a")
        .arg(repo.root())
        .arg(&control)
        .output()
        .unwrap();
    assert!(copy.status.success());
    write(&control.join("tracked.txt"), "modified\n").await;
    raw_git(&control, &["add", "tracked.txt"]);
    raw_git(&control, &["status"]);
    raw_git(&control, &["diff", "HEAD"]);
    raw_git(&control, &["commit", "-m", "x"]);
    let fired = trap.fired();
    for expected in ["fsmonitor", "filter-process", "althook-pre-commit"] {
        assert!(
            fired.iter().any(|f| f == expected),
            "control run did not trigger {expected}; fired = {fired:?} (test would prove nothing)"
        );
    }
    trap.reset();

    // --- Subject: every craft-git operation on the armed repository. ------
    let c = client();
    let repo = GitRepo::discover(&c, repo.root()).await.unwrap();
    write(&repo.root().join("tracked.txt"), "modified again\n").await;
    write(&repo.root().join("new.txt"), "new\n").await;

    let st = repo.status(StatusOptions::default()).await.unwrap();
    assert!(
        st.entries
            .iter()
            .any(|e| e.path == Path::new("tracked.txt"))
    );
    repo.diff(&DiffRequest::new(DiffTarget::Unstaged))
        .await
        .unwrap();
    repo.diff(&DiffRequest::new(DiffTarget::AgainstRev("HEAD".into())))
        .await
        .unwrap();
    repo.changed_files(&ChangeBase::Head).await.unwrap();
    repo.log(&LogRequest::default()).await.unwrap();
    repo.show("HEAD", 1 << 20).await.unwrap();
    repo.branches(craft_git::BranchScope::All).await.unwrap();
    repo.is_dirty().await.unwrap();
    repo.add(&[PathBuf::from("tracked.txt"), PathBuf::from("new.txt")])
        .await
        .unwrap();
    repo.create_branch("side", None).await.unwrap();
    let snap = repo
        .create_snapshot(
            craft_domain::ids::SnapshotId::new(),
            SnapshotOptions::default(),
        )
        .await
        .unwrap();
    assert!(snap.dirty);
    let commit = repo
        .commit(&CommitRequest::staged("through craft-git"))
        .await
        .unwrap();
    assert_eq!(commit.subject, "through craft-git");
    repo.snapshot(&snap.id).await.unwrap();

    let mgr = WorktreeManager::new(c.clone(), tmp.path().join("wts"))
        .await
        .unwrap();
    let wt = mgr
        .create(
            &repo,
            &WorktreeRequest {
                project: "p".into(),
                id: None,
                branch: BranchSpec::New {
                    name: "wt".into(),
                    start_point: None,
                },
            },
        )
        .await
        .unwrap();
    let wt_repo = GitRepo::open(&c, &wt.path).await.unwrap();
    write(&wt.path.join("scratch.txt"), "s\n").await;
    wt_repo.status(StatusOptions::default()).await.unwrap();
    let token = craft_git::DestructiveOk::new("test");
    mgr.remove(&repo, &wt.path, RemoveMode::Force(&token))
        .await
        .unwrap();

    let fired = trap.fired();
    assert!(
        fired.is_empty(),
        "untrusted repository code executed: {fired:?}"
    );
}

#[tokio::test]
async fn hooks_run_only_when_explicitly_enabled() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let trap = Trap::new(tmp.path());
    let repo = repo_with_commit(&client(), &tmp.path().join("repo")).await;
    let hooks = repo.info().git_dir.join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::copy(
        trap.script("hook-pre-commit", false),
        hooks.join("pre-commit"),
    )
    .unwrap();

    // Default: disabled.
    write(&repo.root().join("a.txt"), "a").await;
    repo.commit(&CommitRequest::all("a")).await.unwrap();
    assert!(trap.fired().is_empty());

    // Opt in: the hook fires, and `no_verify` is honoured only when asked for.
    let opts = craft_git::GitOptions {
        hooks: craft_git::HookPolicy::Repository,
        ..common::options()
    };
    let hooked = GitRepo::open(
        &craft_git::GitClient::local(common::runner_config(), opts),
        repo.root(),
    )
    .await
    .unwrap();
    write(&hooked.root().join("b.txt"), "b").await;
    hooked.commit(&CommitRequest::all("b")).await.unwrap();
    assert_eq!(trap.fired(), vec!["hook-pre-commit"]);
    trap.reset();
    write(&hooked.root().join("c.txt"), "c").await;
    hooked
        .commit(&CommitRequest {
            no_verify: true,
            ..CommitRequest::all("c")
        })
        .await
        .unwrap();
    assert!(trap.fired().is_empty());
}

#[tokio::test]
async fn executable_config_entries_with_unrepresentable_names_are_refused() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(&client(), &tmp.path().join("repo")).await;
    let cfg = repo.info().git_dir.join("config");
    let mut s = std::fs::read_to_string(&cfg).unwrap();
    s.push_str("[filter \"a=b\"]\n\tclean = /bin/true\n");
    std::fs::write(&cfg, s).unwrap();
    write(&repo.root().join("x.txt"), "x").await;
    assert!(matches!(
        repo.status(StatusOptions::default()).await,
        Err(GitError::Unsupported(_))
    ));
    // Plumbing that cannot run filters still works.
    assert!(repo.head().await.unwrap().is_some());
}

#[tokio::test]
async fn ext_transport_in_repository_config_cannot_be_used_for_execution() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let marker = tmp.path().join("ext-marker");
    let repo = repo_with_commit(&client(), &tmp.path().join("repo")).await;
    let cfg = repo.info().git_dir.join("config");
    let mut s = std::fs::read_to_string(&cfg).unwrap();
    s.push_str(&format!(
        "[remote \"evil\"]\n\turl = ext::sh -c touch% {}\n[protocol \"ext\"]\n\tallow = always\n",
        marker.display()
    ));
    std::fs::write(&cfg, s).unwrap();
    // Control: plain git executes the helper command.
    raw_git(repo.root(), &["ls-remote", "evil"]);
    assert!(
        marker.exists(),
        "control did not run the ext helper; test would prove nothing"
    );
    std::fs::remove_file(&marker).unwrap();

    // craft-git never fetches from configured remotes itself, but anything built on
    // its hardening (static overrides + runner environment) must refuse `ext::`.
    let mut args: Vec<String> = Vec::new();
    for (k, v) in craft_git::static_overrides(&common::options()) {
        args.push("-c".into());
        args.push(format!("{k}={v}"));
    }
    args.extend(["ls-remote".to_owned(), "evil".to_owned()]);
    let out = craft_git::LocalGitRunner::new(common::runner_config())
        .run(craft_git::GitInvocation::new(repo.root(), args))
        .await
        .unwrap();
    assert!(!out.success());
    assert!(!marker.exists(), "ext transport executed under hardening");
}
