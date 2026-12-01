//! Ownership and safety tests against the in-memory tmux.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use tempfile::TempDir;

use super::*;
use crate::tmux::client::{LineBreaks, RunPlacement};
use crate::tmux::command::{FocusPolicy, SplitDirection, SplitSize};
use crate::tmux::fixtures::{FakeTmux, client_for, user_client_for};
use crate::tmux::registry::LoadOutcome;

async fn guard(fake: &FakeTmux, dir: &TempDir) -> TmuxGuard<FakeTmux> {
    TmuxGuard::open(client_for(fake), dir.path().join("registry.json"))
        .await
        .unwrap()
}

fn session_spec(name: &str) -> NewSession {
    NewSession {
        name: name.into(),
        window_name: Some("shell".into()),
        start_dir: std::env::temp_dir(),
        size: Some((120, 40)),
        command: PaneCommand::DefaultShell,
    }
}

fn window_spec(session: SessionId) -> NewWindow {
    NewWindow {
        session,
        name: Some("logs".into()),
        start_dir: std::env::temp_dir(),
        command: PaneCommand::DefaultShell,
        focus: FocusPolicy::Preserve,
    }
}

fn split_spec(target: PaneId) -> SplitPane {
    SplitPane {
        target,
        direction: SplitDirection::Horizontal,
        size: Some(SplitSize::Percent(40)),
        start_dir: std::env::temp_dir(),
        command: PaneCommand::DefaultShell,
        focus: FocusPolicy::Preserve,
    }
}

fn confirm(object: impl Into<ObjectId>) -> Confirmation {
    Confirmation::by_user(ConfirmScope::Object(object.into()))
}

fn workspace() -> WorkspaceId {
    WorkspaceId::new("/work/project").unwrap()
}

async fn managed(fake: &FakeTmux, dir: &TempDir) -> (TmuxGuard<FakeTmux>, Created) {
    let guard = guard(fake, dir).await;
    let created = guard
        .create_session(
            &session_spec("craft-main"),
            Some(&workspace()),
            Some("shell"),
        )
        .await
        .unwrap();
    (guard, created)
}

fn refused(result: Result<(), TmuxError>, needle: &str) {
    match result {
        Err(TmuxError::Refused { reason }) => {
            assert!(
                reason.contains(needle),
                "`{reason}` should mention `{needle}`"
            );
        }
        other => panic!("expected a refusal mentioning `{needle}`, got {other:?}"),
    }
}

#[tokio::test]
async fn created_objects_are_tagged_with_their_own_identifiers_and_registered() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let (guard, created) = managed(&fake, &dir).await;

    let survey = guard.survey().await.unwrap();
    assert!(survey.is_craft(created.session));
    assert!(survey.is_craft(created.window));
    assert!(survey.is_craft(created.pane));
    assert_eq!(survey.window_kind(created.window), Some("shell"));
    assert_eq!(survey.workspace_of(created.session), Some(&workspace()));
    assert_eq!(survey.session_of(&workspace()), Some(created.session));

    let session = survey.snapshot.session(created.session).unwrap();
    assert_eq!(session.tags.own_id.as_deref(), Some("$0"));
    assert_eq!(
        session.workspace_tag.as_deref(),
        Some(workspace().stable_hash().as_str())
    );
    let pane = survey.snapshot.pane(created.pane).unwrap();
    assert_eq!(pane.tags.own_id.as_deref(), Some("%0"));
    let owner = guard.registry().lock().await.owner().clone();
    assert_eq!(pane.tags.owner.as_deref(), Some(owner.as_str()));

    // All tags of one creation are written in a single invocation.
    let tags = fake.commands_named("set-option");
    assert_eq!(tags.len(), 7, "{tags:?}");
    // Creation never moved focus and never touched global options.
    assert_eq!(fake.focus_changes(), 0);
    assert!(fake.commands_named("kill-server").is_empty());
}

/// The verifier's truth table: registry, tag, owner and server identity must
/// all agree.
#[tokio::test]
async fn ownership_truth_table() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let (guard, created) = managed(&fake, &dir).await;
    let owner = guard.registry().lock().await.owner().clone();
    let server = guard.client().server_identity().await.unwrap();

    // Baseline: all four agree.
    assert_eq!(
        guard.ownership(created.pane).await.unwrap(),
        Ownership::Craft
    );

    // The user opens a pane inside Craft's window. It inherits the session
    // and window tags and the owner token, but has no pane tag of its own.
    let user_pane = fake.user_split(created.pane);
    let survey = guard.survey().await.unwrap();
    let seen = survey.snapshot.pane(user_pane).unwrap();
    assert_eq!(
        seen.tags.owner.as_deref(),
        Some(owner.as_str()),
        "the owner token is inherited, which is why it proves nothing alone"
    );
    assert_eq!(
        survey.ownership(user_pane),
        Ownership::NotCraft(NotOwned::NotRegistered)
    );

    // Registry only: recorded, but not tagged.
    guard
        .registry()
        .lock()
        .await
        .update(|edit| {
            edit.record_pane(
                &server,
                PaneRecord {
                    id: user_pane,
                    window: created.window,
                },
            );
        })
        .await
        .unwrap();
    assert_eq!(
        guard.ownership(user_pane).await.unwrap(),
        Ownership::NotCraft(NotOwned::NotTagged)
    );

    // Registry plus an *inherited* tag: the window carries a pane tag naming
    // another pane; the user's pane sees it but it is not its own id.
    fake.force_window_option(created.window, TAG_PANE, &created.pane.to_string());
    assert_eq!(
        guard.ownership(user_pane).await.unwrap(),
        Ownership::NotCraft(NotOwned::TagMismatch {
            found: created.pane.to_string()
        })
    );
    assert_eq!(
        guard.ownership(created.pane).await.unwrap(),
        Ownership::Craft,
        "the real owner is unaffected"
    );

    // Registry plus own-id tag, but another installation's owner token.
    fake.force_pane_option(user_pane, TAG_PANE, &user_pane.to_string());
    fake.force_pane_option(user_pane, TAG_OWNER, "ffffffffffffffffffffffffffffffff");
    assert_eq!(
        guard.ownership(user_pane).await.unwrap(),
        Ownership::NotCraft(NotOwned::OwnerMismatch)
    );

    // Tag only: a perfectly tagged pane that the registry does not know.
    let tagged = fake.user_split(created.pane);
    fake.force_pane_option(tagged, TAG_PANE, &tagged.to_string());
    fake.force_pane_option(tagged, TAG_OWNER, owner.as_str());
    assert_eq!(
        guard.ownership(tagged).await.unwrap(),
        Ownership::NotCraft(NotOwned::NotRegistered)
    );

    // Tag removed from a pane that really was Craft's: no longer owned. (The
    // window-level tag forced above now names some other pane.)
    fake.force_window_option(created.window, TAG_PANE, "%77");
    fake.remove_pane_option(created.pane, TAG_PANE);
    assert!(matches!(
        guard.ownership(created.pane).await.unwrap(),
        Ownership::NotCraft(NotOwned::NotTagged | NotOwned::TagMismatch { .. })
    ));

    // Missing object.
    assert_eq!(
        guard.ownership(PaneId::new(999)).await.unwrap(),
        Ownership::NotCraft(NotOwned::Missing)
    );

    // No case above yields a proof.
    for pane in [user_pane, tagged, created.pane, PaneId::new(999)] {
        assert!(matches!(
            guard.prove(pane).await,
            Err(TmuxError::Refused { .. })
        ));
    }
}

#[tokio::test]
async fn a_server_scope_option_cannot_grant_ownership() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let (guard, created) = managed(&fake, &dir).await;
    let user_pane = fake.user_split(created.pane);
    // A server option overrides every scope in formats: every pane now
    // "sees" the tag of the user's pane.
    fake.force_server_option(TAG_PANE, &user_pane.to_string());
    let survey = guard.survey().await.unwrap();
    assert_eq!(
        survey.ownership(user_pane),
        Ownership::NotCraft(NotOwned::NotRegistered)
    );
    // Craft's own pane now fails the check too: the safe direction.
    assert!(!survey.is_craft(created.pane));
}

#[tokio::test]
async fn a_restarted_server_with_reused_identifiers_is_not_trusted() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let (guard, created) = managed(&fake, &dir).await;
    let proof = guard.prove(created.pane).await.unwrap();
    let owner = guard.registry().lock().await.owner().clone();

    // The server dies; the user starts a new one. Identifiers restart at
    // zero, so `$0`, `@0` and `%0` now name the *user's* objects. Even a
    // perfect copy of the tags does not help.
    fake.kill_server();
    let (session, window, pane) = fake.user_session("mine");
    assert_eq!(
        (session, window, pane),
        (created.session, created.window, created.pane)
    );
    fake.force_session_option(session, TAG_SESSION, &session.to_string());
    fake.force_session_option(session, TAG_OWNER, owner.as_str());
    fake.force_window_option(window, TAG_WINDOW, &window.to_string());
    fake.force_pane_option(pane, TAG_PANE, &pane.to_string());

    let survey = guard.survey().await.unwrap();
    for object in [ObjectId::from(session), window.into(), pane.into()] {
        assert_eq!(
            survey.ownership(object),
            Ownership::NotCraft(NotOwned::NotRegistered),
            "{object}"
        );
    }
    // The proof from before the restart is refused, not trusted.
    refused(guard.kill_pane(proof, &confirm(pane)).await, "restarted");
    assert_eq!(fake.pane_ids(), [pane], "the user's pane is still there");
    assert!(fake.commands_named("kill-pane").is_empty());

    // Reconciliation drops the stale record and says so.
    let report = guard.reconcile().await.unwrap();
    assert!(report.server_running);
    assert_eq!(report.stale_servers.len(), 1);
    assert!(guard.registry().lock().await.servers().is_empty());
}

#[tokio::test]
async fn user_created_panes_and_windows_are_never_closed() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let (guard, created) = managed(&fake, &dir).await;
    let user_pane = fake.user_split(created.pane);
    let (user_window, user_window_pane) = fake.user_window(created.session);

    // No proof can be obtained for the user's objects.
    for object in [
        ObjectId::from(user_pane),
        user_window.into(),
        user_window_pane.into(),
    ] {
        let error = guard.prove(object).await.unwrap_err();
        assert!(
            matches!(error, TmuxError::Refused { .. }),
            "{object}: {error:?}"
        );
    }

    // Craft's window cannot be closed while it holds the user's pane.
    let window_proof = guard.prove(created.window).await.unwrap();
    refused(
        guard
            .kill_window(window_proof, &confirm(created.window))
            .await,
        &user_pane.to_string(),
    );
    // Craft's session cannot be ended while it holds the user's objects.
    let session_proof = guard.prove(created.session).await.unwrap();
    refused(
        guard
            .kill_session(session_proof, &confirm(created.session))
            .await,
        "did not create",
    );
    assert!(fake.commands_named("kill-window").is_empty());
    assert!(fake.commands_named("kill-session").is_empty());
    assert_eq!(fake.pane_ids().len(), 3);

    // Craft's own pane in that window can be closed; the user's stays.
    let pane_proof = guard.prove(created.pane).await.unwrap();
    guard
        .kill_pane(pane_proof, &confirm(created.pane))
        .await
        .unwrap();
    assert_eq!(fake.pane_ids(), [user_pane, user_window_pane]);
    assert!(!guard.registry().lock().await.contains(
        &guard.client().server_identity().await.unwrap(),
        created.pane.into()
    ));
}

#[tokio::test]
async fn destructive_operations_need_a_matching_confirmation_and_the_right_proof() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let (guard, created) = managed(&fake, &dir).await;
    let second = guard
        .create_window(
            &window_spec(created.session),
            Some("logs"),
            Authority::Owned(&guard.prove(created.session).await.unwrap()),
        )
        .await
        .unwrap();

    // A confirmation for another object does not carry over.
    let proof = guard.prove(second.pane).await.unwrap();
    refused(
        guard.kill_pane(proof, &confirm(created.pane)).await,
        "not confirmed",
    );
    // A confirmation for another workspace does not either.
    let other = Confirmation::by_user(ConfirmScope::Workspace(
        WorkspaceId::new("/elsewhere").unwrap(),
    ));
    let proof = guard.prove(second.pane).await.unwrap();
    refused(guard.kill_pane(proof, &other).await, "not confirmed");
    // A proof for the wrong kind of object is refused by each method.
    let proof = guard.prove(second.window).await.unwrap();
    refused(
        guard.kill_pane(proof, &confirm(second.window)).await,
        "not for a pane",
    );
    let proof = guard.prove(second.pane).await.unwrap();
    refused(
        guard.kill_window(proof, &confirm(second.pane)).await,
        "not for a window",
    );
    let proof = guard.prove(second.pane).await.unwrap();
    refused(
        guard.kill_session(proof, &confirm(second.pane)).await,
        "not for a session",
    );
    assert_eq!(fake.pane_ids().len(), 2, "nothing was closed");

    // The workspace confirmation covers objects of that workspace.
    let mine = Confirmation::by_user(ConfirmScope::Workspace(workspace()));
    let proof = guard.prove(second.window).await.unwrap();
    guard.kill_window(proof, &mine).await.unwrap();
    assert_eq!(fake.pane_ids(), [created.pane]);

    // Ending the fully owned session works and empties the registry.
    let proof = guard.prove(created.session).await.unwrap();
    guard
        .kill_session(proof, &confirm(created.session))
        .await
        .unwrap();
    assert!(
        !fake.is_running(),
        "a tmux server exits with its last session"
    );
    assert!(guard.registry().lock().await.servers().is_empty());
    assert!(fake.commands_named("kill-server").is_empty());
}

#[tokio::test]
async fn in_a_user_session_craft_closes_only_what_it_created() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let (user_session, user_window, user_pane) = fake.user_session("work");
    let guard = TmuxGuard::open(user_client_for(&fake), dir.path().join("r.json"))
        .await
        .unwrap();

    // The user's session is not Craft's; no proof, so no implicit action.
    assert!(guard.prove(user_session).await.is_err());
    let no_proof_window = guard
        .create_window(
            &window_spec(user_session),
            None,
            Authority::Owned(&OwnershipProof {
                object: ObjectId::Session(SessionId::new(99)),
                server: guard.client().server_identity().await.unwrap(),
            }),
        )
        .await;
    assert!(matches!(no_proof_window, Err(TmuxError::Refused { .. })));

    // On the user's explicit request Craft opens a window there, detached.
    let created = guard
        .create_window(
            &window_spec(user_session),
            Some("logs"),
            Authority::UserRequest(ExplicitRequest::by_user()),
        )
        .await
        .unwrap();
    assert_eq!(
        fake.focus_changes(),
        0,
        "the user's current window is untouched"
    );
    let survey = guard.survey().await.unwrap();
    assert!(survey.is_craft(created.window) && survey.is_craft(created.pane));
    assert!(
        !survey.is_craft(user_session),
        "the session stays the user's"
    );
    assert!(!survey.is_craft(user_window) && !survey.is_craft(user_pane));

    // The session itself can never be ended by Craft.
    let everything = Confirmation::by_user(ConfirmScope::EverythingOwned);
    let report = guard
        .cleanup(CleanupScope::Server, &everything)
        .await
        .unwrap();
    assert_eq!(
        report.closed,
        [ObjectId::from(created.window), created.pane.into()]
    );
    assert!(report.left.is_empty(), "{:?}", report.left);
    assert_eq!(fake.session_ids(), [user_session]);
    assert_eq!(fake.pane_ids(), [user_pane]);
    assert!(fake.commands_named("kill-session").is_empty());
}

#[tokio::test]
async fn craft_never_ends_a_user_session_by_closing_its_last_pane() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let (user_session, _, user_pane) = fake.user_session("work");
    let guard = TmuxGuard::open(user_client_for(&fake), dir.path().join("r.json"))
        .await
        .unwrap();
    let created = guard
        .split_pane(
            &split_spec(user_pane),
            Authority::UserRequest(ExplicitRequest::by_user()),
        )
        .await
        .unwrap();
    // The user closes their own pane: Craft's pane is now the session's
    // last one.
    fake.exit_pane(user_pane, 0);
    assert_eq!(fake.pane_ids(), [created.pane]);

    let proof = guard.prove(created.pane).await.unwrap();
    refused(
        guard.kill_pane(proof, &confirm(created.pane)).await,
        "would end session",
    );
    let everything = Confirmation::by_user(ConfirmScope::EverythingOwned);
    let report = guard
        .cleanup(CleanupScope::Server, &everything)
        .await
        .unwrap();
    assert!(report.closed.is_empty());
    assert_eq!(report.left.len(), 1);
    assert_eq!(report.left[0].object, ObjectId::from(created.pane));
    assert!(report.left[0].reason.contains("would end session"));
    assert_eq!(fake.session_ids(), [user_session]);
}

#[tokio::test]
async fn cleanup_closes_exactly_the_owned_resources_and_reports_the_rest() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let (guard, created) = managed(&fake, &dir).await;
    let session_proof = guard.prove(created.session).await.unwrap();
    let logs = guard
        .create_window(
            &window_spec(created.session),
            Some("logs"),
            Authority::Owned(&session_proof),
        )
        .await
        .unwrap();
    // The user works inside Craft's session and next to it.
    let user_pane = fake.user_split(created.pane);
    let (user_window, user_window_pane) = fake.user_window(created.session);
    let (foreign_session, _, foreign_pane) = fake.user_session("unrelated");

    // The confirmation must cover the scope.
    let wrong = Confirmation::by_user(ConfirmScope::Workspace(
        WorkspaceId::new("/elsewhere").unwrap(),
    ));
    assert!(matches!(
        guard
            .cleanup(CleanupScope::Session(created.session), &wrong)
            .await,
        Err(TmuxError::Refused { .. })
    ));
    assert!(matches!(
        guard
            .cleanup(CleanupScope::Server, &confirm(created.session))
            .await,
        Err(TmuxError::Refused { .. })
    ));

    let mine = Confirmation::by_user(ConfirmScope::Workspace(workspace()));
    let report = guard
        .cleanup(CleanupScope::Session(created.session), &mine)
        .await
        .unwrap();
    assert_eq!(
        report.closed,
        [
            ObjectId::from(created.pane),
            logs.window.into(),
            logs.pane.into()
        ]
    );
    let left: Vec<ObjectId> = report.left.iter().map(|left| left.object).collect();
    assert_eq!(
        left,
        [
            ObjectId::from(user_pane),
            created.window.into(),
            user_window_pane.into(),
            user_window.into(),
            created.session.into()
        ],
        "{:?}",
        report.left
    );
    assert!(report.left.iter().all(|left| !left.reason.is_empty()));

    // Exactly the user's panes survive, in both sessions.
    assert_eq!(fake.pane_ids(), [user_pane, user_window_pane, foreign_pane]);
    assert_eq!(fake.session_ids(), [created.session, foreign_session]);
    assert!(fake.commands_named("kill-session").is_empty());
    assert!(fake.commands_named("kill-server").is_empty());

    // A cleanup of a server that is gone is an empty report, not an error.
    fake.kill_server();
    let report = guard
        .cleanup(CleanupScope::Session(created.session), &mine)
        .await
        .unwrap();
    assert_eq!(report, CleanupReport::default());
}

#[tokio::test]
async fn a_foreign_session_on_the_same_server_is_never_touched() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let (guard, created) = managed(&fake, &dir).await;
    let (foreign_session, foreign_window, foreign_pane) = fake.user_session("unrelated");
    let everything = Confirmation::by_user(ConfirmScope::EverythingOwned);
    let report = guard
        .cleanup(CleanupScope::Server, &everything)
        .await
        .unwrap();
    assert_eq!(
        report.closed,
        [
            ObjectId::from(created.session),
            created.window.into(),
            created.pane.into()
        ]
    );
    assert!(report.left.is_empty());
    assert_eq!(fake.session_ids(), [foreign_session]);
    assert_eq!(fake.pane_ids(), [foreign_pane]);
    let survey = guard.survey().await.unwrap();
    assert!(!survey.is_craft(foreign_window));
}

#[tokio::test]
async fn changes_to_existing_objects_need_authority() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let (guard, created) = managed(&fake, &dir).await;
    let (user_window, user_pane) = fake.user_window(created.session);
    let window_proof = guard.prove(created.window).await.unwrap();
    let pane_proof = guard.prove(created.pane).await.unwrap();

    // A proof for one object is not authority over another.
    refused(
        guard
            .rename_window(user_window, "mine-now", Authority::Owned(&window_proof))
            .await,
        "not for",
    );
    refused(
        guard
            .resize_pane(
                user_pane,
                Resize::To {
                    width: Some(10),
                    height: None,
                },
                Authority::Owned(&pane_proof),
            )
            .await,
        "not for",
    );
    let text = SendText {
        text: "echo hi".into(),
        line_breaks: LineBreaks::Reject,
        submit: true,
    };
    refused(
        guard
            .send_text(user_pane, &text, Authority::Owned(&pane_proof))
            .await,
        "not for",
    );
    assert_eq!(fake.window_name(user_window), "user");
    assert_eq!(fake.typed(user_pane), "");

    // With the right proof, Craft's own objects can be changed.
    guard
        .rename_window(created.window, "main", Authority::Owned(&window_proof))
        .await
        .unwrap();
    assert_eq!(fake.window_name(created.window), "main");
    guard
        .send_text(created.pane, &text, Authority::Owned(&pane_proof))
        .await
        .unwrap();
    assert_eq!(fake.typed(created.pane), "echo hi<Enter>");

    // The user's objects change only on the user's explicit request.
    guard
        .send_keys(
            user_pane,
            &[Key::Ctrl('c')],
            Authority::UserRequest(ExplicitRequest::by_user()),
        )
        .await
        .unwrap();
    assert_eq!(fake.typed(user_pane), "<C-c>");

    // A layout change would resize the user's pane: refused under a proof.
    let intruder = fake.user_split(created.pane);
    refused(
        guard
            .select_layout(
                created.window,
                LayoutPreset::Tiled,
                Authority::Owned(&window_proof),
            )
            .await,
        &intruder.to_string(),
    );
    assert!(fake.commands_named("select-layout").is_empty());

    // Focus moves only through the explicit methods.
    assert_eq!(fake.focus_changes(), 0);
    guard
        .select_window(user_window, ExplicitRequest::by_user())
        .await
        .unwrap();
    assert_eq!(fake.focus_changes(), 1);
}

#[tokio::test]
async fn user_options_can_be_set_but_ownership_marks_cannot_be_forged() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let (guard, created) = managed(&fake, &dir).await;
    let user_pane = fake.user_split(created.pane);
    let proof = guard.prove(created.pane).await.unwrap();
    let note = OptionName::new("@note").unwrap();
    let scope = OptionScope::Pane(created.pane);

    guard
        .set_user_option(scope, &note, "build output", Authority::Owned(&proof))
        .await
        .unwrap();
    assert_eq!(
        guard
            .client()
            .show_option(scope, &note, false)
            .await
            .unwrap(),
        Some("build output".to_owned())
    );
    guard
        .unset_user_option(scope, &note, Authority::Owned(&proof))
        .await
        .unwrap();
    assert_eq!(
        guard
            .client()
            .show_option(scope, &note, false)
            .await
            .unwrap(),
        None
    );

    // Not on somebody else's pane with a proof for ours.
    refused(
        guard
            .set_user_option(
                OptionScope::Pane(user_pane),
                &note,
                "x",
                Authority::Owned(&proof),
            )
            .await,
        "not for",
    );
    // Never a real tmux option, and never an ownership mark, even on the
    // user's explicit request.
    for name in [
        "status-left",
        TAG_PANE,
        TAG_OWNER,
        TAG_SESSION,
        "@craft-anything",
    ] {
        let name = OptionName::new(name).unwrap();
        let result = guard
            .set_user_option(
                OptionScope::Pane(user_pane),
                &name,
                &user_pane.to_string(),
                Authority::UserRequest(ExplicitRequest::by_user()),
            )
            .await;
        assert!(
            matches!(result, Err(TmuxError::Refused { .. })),
            "{name:?}: {result:?}"
        );
    }
    assert!(!guard.survey().await.unwrap().is_craft(user_pane));
}

#[tokio::test]
async fn running_a_program_adopts_what_it_creates() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let (guard, created) = managed(&fake, &dir).await;
    let session_proof = guard.prove(created.session).await.unwrap();
    let run = guard
        .run(
            &RunSpec {
                placement: RunPlacement::NewWindow {
                    session: created.session,
                    name: Some("build".into()),
                },
                start_dir: std::env::temp_dir(),
                command: PaneCommand::program(["cargo", "test"]),
                focus: FocusPolicy::Preserve,
            },
            Some("run"),
            Authority::Owned(&session_proof),
        )
        .await
        .unwrap();
    let survey = guard.survey().await.unwrap();
    assert!(survey.is_craft(run.window) && survey.is_craft(run.pane));
    assert_eq!(survey.window_kind(run.window), Some("run"));

    let pane_proof = guard.prove(created.pane).await.unwrap();
    let split = guard
        .run(
            &RunSpec {
                placement: RunPlacement::Split {
                    target: created.pane,
                    direction: SplitDirection::Vertical,
                    size: None,
                },
                start_dir: std::env::temp_dir(),
                command: PaneCommand::program(["tail", "-f", "log"]),
                focus: FocusPolicy::Preserve,
            },
            None,
            Authority::Owned(&pane_proof),
        )
        .await
        .unwrap();
    assert_eq!(split.window, created.window);
    assert!(guard.survey().await.unwrap().is_craft(split.pane));

    // Splitting the user's pane needs the user's request.
    let user_pane = fake.user_split(created.pane);
    let denied = guard
        .run(
            &RunSpec {
                placement: RunPlacement::Split {
                    target: user_pane,
                    direction: SplitDirection::Vertical,
                    size: None,
                },
                start_dir: std::env::temp_dir(),
                command: PaneCommand::program(["true", "x"]),
                focus: FocusPolicy::Preserve,
            },
            None,
            Authority::Owned(&pane_proof),
        )
        .await;
    assert!(matches!(denied, Err(TmuxError::Refused { .. })));
}

#[tokio::test]
async fn an_object_that_could_not_be_recorded_is_left_alone() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let (guard, created) = managed(&fake, &dir).await;
    let session_proof = guard.prove(created.session).await.unwrap();
    fake.fail_next("set-option", "server exited unexpectedly");
    let error = guard
        .create_window(
            &window_spec(created.session),
            Some("logs"),
            Authority::Owned(&session_proof),
        )
        .await
        .unwrap_err();
    let TmuxError::Refused { reason } = &error else {
        panic!("expected a refusal, got {error:?}");
    };
    assert!(reason.contains("left in place"), "{reason}");
    // The window exists, is not Craft's, and is not closed by cleanup.
    assert_eq!(fake.pane_ids().len(), 2);
    let orphan = fake.pane_ids()[1];
    assert!(!guard.survey().await.unwrap().is_craft(orphan));
    assert!(fake.commands_named("kill-pane").is_empty());
    assert!(fake.commands_named("kill-window").is_empty());
}

#[tokio::test]
async fn reconcile_recovers_from_vanished_objects_and_servers() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let (guard, created) = managed(&fake, &dir).await;
    let session_proof = guard.prove(created.session).await.unwrap();
    let logs = guard
        .create_window(
            &window_spec(created.session),
            Some("logs"),
            Authority::Owned(&session_proof),
        )
        .await
        .unwrap();
    assert!(!guard.reconcile().await.unwrap().lost_anything());

    // The user closes Craft's logs window and removes the tag of a pane.
    fake.exit_pane(logs.pane, 0);
    fake.remove_pane_option(created.pane, TAG_PANE);
    let report = guard.reconcile().await.unwrap();
    assert!(report.server_running);
    assert_eq!(
        report.vanished,
        [ObjectId::from(logs.window), logs.pane.into()]
    );
    assert_eq!(report.disowned.len(), 1);
    assert_eq!(report.disowned[0].0, ObjectId::from(created.pane));
    let server = guard.client().server_identity().await.unwrap();
    {
        let registry = guard.registry().lock().await;
        assert!(!registry.contains(&server, logs.window.into()));
        assert!(!registry.contains(&server, created.pane.into()));
        assert!(registry.contains(&server, created.session.into()));
    }
    // A second pass has nothing left to report.
    assert!(!guard.reconcile().await.unwrap().lost_anything());

    // The whole server disappears: recovered, reported, no error.
    fake.kill_server();
    let report = guard.reconcile().await.unwrap();
    assert!(!report.server_running);
    assert_eq!(report.stale_servers, [server]);
    assert!(guard.registry().lock().await.servers().is_empty());
    assert!(matches!(
        guard.prove(created.session).await,
        Err(TmuxError::NoServer { .. })
    ));
    assert_eq!(guard.survey_if_running().await.unwrap(), None);
}

#[tokio::test]
async fn a_corrupt_registry_means_nothing_is_owned() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let (guard, created) = managed(&fake, &dir).await;
    drop(guard);
    let path = dir.path().join("registry.json");
    std::fs::write(&path, "{ definitely not a registry").unwrap();
    let guard = TmuxGuard::open(client_for(&fake), &path).await.unwrap();
    assert!(matches!(
        guard.registry().lock().await.outcome(),
        LoadOutcome::Recovered { .. }
    ));
    assert_eq!(
        guard.ownership(created.session).await.unwrap(),
        Ownership::NotCraft(NotOwned::NotRegistered)
    );
    let everything = Confirmation::by_user(ConfirmScope::EverythingOwned);
    let report = guard
        .cleanup(CleanupScope::Server, &everything)
        .await
        .unwrap();
    assert!(report.closed.is_empty());
    assert_eq!(fake.pane_ids(), [created.pane]);
}

#[test]
fn operating_modes() {
    use crate::tmux::detect::MapEnv;
    let outside = TmuxEnvironment::from_env(&MapEnv::default());
    let inside = TmuxEnvironment::from_env(&MapEnv::new([("TMUX", "/tmp/s,1,0")]));
    assert_eq!(
        OperatingMode::determine(false, &inside, true),
        OperatingMode::Standalone,
        "without tmux everything is standalone"
    );
    assert_eq!(
        OperatingMode::determine(true, &outside, false),
        OperatingMode::Standalone
    );
    assert_eq!(
        OperatingMode::determine(true, &inside, false),
        OperatingMode::ExistingSession
    );
    assert_eq!(
        OperatingMode::determine(true, &outside, true),
        OperatingMode::Managed
    );
    assert_eq!(
        OperatingMode::determine(true, &inside, true),
        OperatingMode::Managed
    );
}
