//! AttachmentService: client registry, negotiation, attach / detach / ack,
//! presence, and the rule that presence never controls the runtime.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod services_support;

use craft_application::ports::{RuntimeRepo, SessionRepo};
use craft_application::services::{
    AttachRequest, AttachmentService, ClientCapabilities, ClientHello, ErrorKind, Principal,
    ServerCapabilities, StartTurn,
};
use craft_domain::authz::AccessLevel;
use craft_domain::entities::{ClientCapability, ClientType};
use craft_domain::events::EventType;
use craft_domain::ids::ClientId;
use craft_domain::sequence::Sequence;
use craft_domain::state::{RuntimeStatus, SessionStatus};
use services_support::Kit;

fn hello(caps: &[ClientCapability]) -> ClientHello {
    ClientHello {
        client_type: ClientType::Tui,
        client_version: "0.1.0".into(),
        protocol_min: 1,
        protocol_max: 3,
        capabilities: ClientCapabilities {
            render: caps.iter().copied().collect(),
            features: ["event_replay", "telepathy"]
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
        },
        existing_client_id: None,
    }
}

async fn client(k: &Kit, who: &Principal) -> ClientId {
    k.attachments
        .register_client(who, hello(&[ClientCapability::Markdown]))
        .await
        .unwrap()
        .client
        .id
}

#[tokio::test]
async fn hello_negotiates_the_intersection() {
    let k = Kit::new().await;
    let reg = k
        .attachments
        .register_client(
            &k.h.owner,
            hello(&[ClientCapability::Markdown, ClientCapability::Streaming]),
        )
        .await
        .unwrap();
    assert_eq!(reg.negotiated.protocol_version, 1);
    assert!(reg.negotiated.render.contains(&ClientCapability::Streaming));
    assert!(reg.negotiated.features.contains("event_replay"));
    assert!(!reg.negotiated.features.contains("telepathy"));
    assert_eq!(reg.client.capabilities, reg.negotiated.render);

    // A server that cannot stream drops it from the agreement.
    let ctx = k.h.ctx.clone();
    let server = ServerCapabilities {
        render: [ClientCapability::Markdown].into_iter().collect(),
        ..ServerCapabilities::default()
    };
    let narrow = AttachmentService::with_capabilities(ctx, server);
    let reg = narrow
        .register_client(
            &k.h.owner,
            hello(&[ClientCapability::Streaming, ClientCapability::Markdown]),
        )
        .await
        .unwrap();
    assert!(!reg.negotiated.render.contains(&ClientCapability::Streaming));
    assert!(
        reg.negotiated
            .unsupported_by_server
            .contains(&ClientCapability::Streaming)
    );
}

#[tokio::test]
async fn hello_without_common_protocol_version_is_unsupported() {
    let k = Kit::new().await;
    let mut h = hello(&[]);
    h.protocol_min = 5;
    h.protocol_max = 6;
    let e = k
        .attachments
        .register_client(&k.h.owner, h)
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Unsupported);
    assert_eq!(e.details()["server_max"], 1);
}

#[tokio::test]
async fn reconnecting_client_keeps_its_id_but_only_for_its_user() {
    let k = Kit::new().await;
    let first = k
        .attachments
        .register_client(&k.h.owner, hello(&[ClientCapability::Markdown]))
        .await
        .unwrap();
    let mut again = hello(&[ClientCapability::Markdown, ClientCapability::Diffs]);
    again.existing_client_id = Some(first.client.id);
    let second = k
        .attachments
        .register_client(&k.h.owner, again.clone())
        .await
        .unwrap();
    assert_eq!(second.client.id, first.client.id);
    assert_ne!(second.client.connection_id, first.client.connection_id);
    assert!(
        second
            .client
            .capabilities
            .contains(&ClientCapability::Diffs)
    );
    let e = k
        .attachments
        .register_client(&k.h.stranger(), again)
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn attach_is_idempotent_audited_and_supports_multiple_clients() {
    let k = Kit::new().await;
    let s = k.session("att").await;
    let c1 = client(&k, &k.h.owner).await;
    let c2 = client(&k, &k.h.owner).await;
    let a1 = k
        .attachments
        .attach(
            &k.h.owner,
            AttachRequest {
                session_id: s.id,
                client_id: c1,
                requested_access: None,
                resume_from: None,
            },
        )
        .await
        .unwrap();
    assert!(a1.created);
    assert_eq!(a1.attachment.access_level, AccessLevel::Owner);
    let again = k
        .attachments
        .attach(
            &k.h.owner,
            AttachRequest {
                session_id: s.id,
                client_id: c1,
                requested_access: None,
                resume_from: None,
            },
        )
        .await
        .unwrap();
    assert!(!again.created);
    assert_eq!(again.attachment.id, a1.attachment.id);
    k.attachments
        .attach(
            &k.h.owner,
            AttachRequest {
                session_id: s.id,
                client_id: c2,
                requested_access: Some(AccessLevel::Observer),
                resume_from: None,
            },
        )
        .await
        .unwrap();
    let presence = k.attachments.presence(&k.h.owner, &s.id).await.unwrap();
    assert_eq!(presence.len(), 2);
    let attached = k
        .event_types(&s.id)
        .iter()
        .filter(|t| **t == EventType::SessionAttached)
        .count();
    assert_eq!(
        attached, 2,
        "one audit event per attachment, none for the repeat"
    );
}

#[tokio::test]
async fn attach_access_is_bounded_by_what_the_caller_holds() {
    let k = Kit::new().await;
    let s = k.session("lvl").await;
    let observer = k.h.member(&s, AccessLevel::Observer);
    let c = client(&k, &observer).await;
    // Cannot attach with more than held.
    let e = k
        .attachments
        .attach(
            &observer,
            AttachRequest {
                session_id: s.id,
                client_id: c,
                requested_access: Some(AccessLevel::Editor),
                resume_from: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Authorization);
    let ok = k
        .attachments
        .attach(
            &observer,
            AttachRequest {
                session_id: s.id,
                client_id: c,
                requested_access: None,
                resume_from: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(ok.attachment.access_level, AccessLevel::Observer);
    // A stranger cannot attach and cannot use someone else's client.
    let stranger = k.h.stranger();
    let sc = client(&k, &stranger).await;
    let e = k
        .attachments
        .attach(
            &stranger,
            AttachRequest {
                session_id: s.id,
                client_id: sc,
                requested_access: None,
                resume_from: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound);
    let e = k
        .attachments
        .attach(
            &stranger,
            AttachRequest {
                session_id: s.id,
                client_id: c,
                requested_access: None,
                resume_from: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        e.kind(),
        ErrorKind::NotFound,
        "client of another user is invisible"
    );
}

#[tokio::test]
async fn a_read_only_attachment_caps_the_owner_on_that_client() {
    let k = Kit::new().await;
    let s = k.session("cap").await;
    let c = client(&k, &k.h.owner).await;
    k.attachments
        .attach(
            &k.h.owner,
            AttachRequest {
                session_id: s.id,
                client_id: c,
                requested_access: Some(AccessLevel::Observer),
                resume_from: None,
            },
        )
        .await
        .unwrap();
    let via_client = k.h.owner.clone().with_client(c);
    let e = k
        .turns
        .start(
            &via_client,
            StartTurn {
                session_id: s.id,
                text: "x".into(),
                idempotency_key: None,
                queue_if_busy: false,
                skills: Vec::new(),
                file_references: Vec::new(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Authorization);
    // The same user without that client is still the owner.
    assert!(
        k.turns
            .start(
                &k.h.owner,
                StartTurn {
                    session_id: s.id,
                    text: "x".into(),
                    idempotency_key: None,
                    queue_if_busy: false,
                    skills: Vec::new(),
                    file_references: Vec::new(),
                },
            )
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn acknowledgements_are_monotonic_and_bounded_and_drive_resume() {
    let k = Kit::new().await;
    let s = k.session("ack").await;
    // Produce a few events.
    for i in 0..3 {
        k.sessions
            .update(
                &k.h.owner,
                &s.id,
                craft_application::services::SessionPatch {
                    title: Some(format!("t{i}")),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }
    let head = k.h.store.head(&s.id).unwrap();
    assert!(head.get() >= 4);
    let c = client(&k, &k.h.owner).await;
    let req = || AttachRequest {
        session_id: s.id,
        client_id: c,
        requested_access: None,
        resume_from: None,
    };
    let a = k.attachments.attach(&k.h.owner, req()).await.unwrap();
    assert_eq!(a.resume_after, None);
    let id = a.attachment.id;
    let (_, advanced) = k
        .attachments
        .acknowledge(&k.h.owner, &id, Sequence::new(3).unwrap())
        .await
        .unwrap();
    assert!(advanced);
    // Older ack: accepted, does not move backwards.
    let (att, advanced) = k
        .attachments
        .acknowledge(&k.h.owner, &id, Sequence::new(2).unwrap())
        .await
        .unwrap();
    assert!(!advanced);
    assert_eq!(att.last_acknowledged_sequence, Sequence::new(3).ok());
    // Beyond the head: rejected.
    let beyond = Sequence::new(head.get() + 10).unwrap();
    let e = k
        .attachments
        .acknowledge(&k.h.owner, &id, beyond)
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Validation);
    // Someone else cannot ack for this attachment.
    let e = k
        .attachments
        .acknowledge(&k.h.stranger(), &id, Sequence::new(1).unwrap())
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound);
    // Detach, reconnect: resume continues from the last ack.
    assert!(
        k.attachments
            .detach(&k.h.owner, &id, Some("closing"))
            .await
            .unwrap()
    );
    assert!(
        !k.attachments.detach(&k.h.owner, &id, None).await.unwrap(),
        "idempotent"
    );
    let again = k.attachments.attach(&k.h.owner, req()).await.unwrap();
    assert!(again.created);
    assert_eq!(again.resume_after, Sequence::new(3).ok());
    // An explicit cursor wins.
    k.attachments
        .detach(&k.h.owner, &again.attachment.id, None)
        .await
        .unwrap();
    let explicit = k
        .attachments
        .attach(
            &k.h.owner,
            AttachRequest {
                resume_from: Sequence::new(1).ok(),
                ..req()
            },
        )
        .await
        .unwrap();
    assert_eq!(explicit.resume_after, Sequence::new(1).ok());
    // Detach produced exactly one audit event per real detach.
    let detached = k
        .event_types(&s.id)
        .iter()
        .filter(|t| **t == EventType::SessionDetached)
        .count();
    assert_eq!(detached, 2);
}

#[tokio::test]
async fn detaching_the_last_attachment_never_touches_runtime_or_session() {
    let k = Kit::new().await;
    let s = k.session("bg").await;
    let started = k
        .turns
        .start(
            &k.h.owner,
            StartTurn {
                session_id: s.id,
                text: "long job".into(),
                idempotency_key: None,
                queue_if_busy: false,
                skills: Vec::new(),
                file_references: Vec::new(),
            },
        )
        .await
        .unwrap();
    let (rt, token) = k.runtime_for(&s).await;
    k.turns
        .begin_execution(&k.system(), &token, &started.turn.value.id)
        .await
        .unwrap();
    let c = client(&k, &k.h.owner).await;
    let att = k
        .attachments
        .attach(
            &k.h.owner,
            AttachRequest {
                session_id: s.id,
                client_id: c,
                requested_access: None,
                resume_from: None,
            },
        )
        .await
        .unwrap();
    let before = SessionRepo::get(&k.h.store, &s.id).await.unwrap().value;
    assert_eq!(before.status, SessionStatus::Running);
    let rt_before = RuntimeRepo::get(&k.h.store, &rt.id).await.unwrap();
    k.attachments
        .detach(&k.h.owner, &att.attachment.id, Some("tab closed"))
        .await
        .unwrap();
    assert!(
        k.attachments
            .presence(&k.h.owner, &s.id)
            .await
            .unwrap()
            .is_empty()
    );
    let after = SessionRepo::get(&k.h.store, &s.id).await.unwrap().value;
    assert_eq!(
        after.status,
        SessionStatus::Running,
        "session keeps running"
    );
    assert_eq!(after.current_runtime_id, before.current_runtime_id);
    assert_eq!(after.current_turn_id, before.current_turn_id);
    let rt_after = RuntimeRepo::get(&k.h.store, &rt.id).await.unwrap();
    assert_eq!(rt_after.status, RuntimeStatus::Running);
    assert_eq!(rt_after, rt_before);
    assert!(
        k.h.control.calls().is_empty(),
        "no stop/terminate command was sent to the execution plane"
    );
    // A different client can still attach and observe.
    let c2 = client(&k, &k.h.owner).await;
    assert!(
        k.attachments
            .attach(
                &k.h.owner,
                AttachRequest {
                    session_id: s.id,
                    client_id: c2,
                    requested_access: None,
                    resume_from: None
                }
            )
            .await
            .is_ok()
    );
}
