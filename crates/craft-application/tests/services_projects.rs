//! ProjectService / WorkspaceService paths not covered by
//! `services_sessions.rs`: listing scoped to the caller, every patch field,
//! validation on update, and not-found (rather than forbidden) answers for
//! callers who cannot see a workspace's project.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod services_support;

use craft_application::ports::{PageRequest, ProjectRepo};
use craft_application::services::{CreateProject, ErrorKind, ProjectPatch};
use craft_domain::ids::WorkspaceId;
use services_support::Kit;

#[tokio::test]
async fn list_returns_only_the_callers_projects() {
    let k = Kit::new().await;
    let created = k
        .projects
        .create(
            &k.h.owner,
            CreateProject {
                name: "second".into(),
                ..CreateProject::default()
            },
        )
        .await
        .unwrap();
    let mine = k
        .projects
        .list(&k.h.owner, &PageRequest::default())
        .await
        .unwrap();
    let mut ids: Vec<_> = mine.items.iter().map(|p| p.id).collect();
    ids.sort();
    let mut expected = vec![k.h.project.id, created.id];
    expected.sort();
    assert_eq!(ids, expected);

    let theirs = k
        .projects
        .list(&k.h.stranger(), &PageRequest::default())
        .await
        .unwrap();
    assert!(theirs.items.is_empty());
}

#[tokio::test]
async fn update_applies_every_patch_field_and_persists() {
    let k = Kit::new().await;
    let id = k.h.project.id;
    let updated = k
        .projects
        .update(
            &k.h.owner,
            &id,
            ProjectPatch {
                name: None,
                description: Some("the demo project".into()),
                repository_url: Some("https://example.invalid/demo.git".into()),
                default_branch: Some("trunk".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.name, "demo", "absent fields are unchanged");
    assert_eq!(updated.description, "the demo project");
    assert_eq!(
        updated.repository_url.as_deref(),
        Some("https://example.invalid/demo.git")
    );
    assert_eq!(updated.default_branch.as_deref(), Some("trunk"));
    let stored = ProjectRepo::get(&k.h.store, &id).await.unwrap();
    assert_eq!(stored, updated);
}

#[tokio::test]
async fn update_rejects_invalid_values_without_persisting_anything() {
    let k = Kit::new().await;
    let id = k.h.project.id;
    let before = ProjectRepo::get(&k.h.store, &id).await.unwrap();

    // Credentials embedded in a repository URL are refused by the domain.
    let err = k
        .projects
        .update(
            &k.h.owner,
            &id,
            ProjectPatch {
                description: Some("would be applied first".into()),
                repository_url: Some("https://user:pw@example.invalid/r.git".into()),
                ..ProjectPatch::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Validation);

    let err = k
        .projects
        .update(
            &k.h.owner,
            &id,
            ProjectPatch {
                name: Some(String::new()),
                ..ProjectPatch::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Validation);

    assert_eq!(ProjectRepo::get(&k.h.store, &id).await.unwrap(), before);
}

#[tokio::test]
async fn workspaces_are_hidden_from_callers_without_project_access() {
    let k = Kit::new().await;
    let ws = k.h.workspace.id;

    let own = k.workspaces.get(&k.h.owner, &ws).await.unwrap();
    assert_eq!(own, k.h.workspace);
    let listed = k
        .workspaces
        .list(&k.h.owner, &k.h.project.id, &PageRequest::default())
        .await
        .unwrap();
    assert_eq!(listed.items, vec![k.h.workspace.clone()]);

    // A stranger learns nothing: the workspace is "not found", and the error
    // names the workspace rather than revealing that a project exists.
    let err = k.workspaces.get(&k.h.stranger(), &ws).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound);
    assert!(err.message().contains("workspace"), "{}", err.message());
    assert!(!err.message().contains("project"), "{}", err.message());
    let err = k
        .workspaces
        .list(&k.h.stranger(), &k.h.project.id, &PageRequest::default())
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound);

    // An unknown id is not found for everyone.
    let err = k
        .workspaces
        .get(&k.h.owner, &WorkspaceId::new())
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound);
}
