use super::worker;
use super::*;

#[test]
fn logout_cleanup_removes_session_sidecars_and_account_caches() {
    let root = tempfile::tempdir().expect("temporary account root");
    let dirs = AppDirs::under(root.path());
    dirs.ensure().expect("app directories");
    let session = dirs.session_db();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut path = session.clone().into_os_string();
        path.push(suffix);
        std::fs::write(path, b"synthetic session fixture").expect("session fixture");
    }
    for directory in [
        dirs.avatar_cache_dir(),
        dirs.media_cache_dir(),
        dirs.sticker_cache_dir(),
    ] {
        std::fs::create_dir_all(&directory).expect("cache directory");
        std::fs::write(directory.join("fixture"), b"synthetic cache fixture")
            .expect("cache fixture");
    }
    let saved_sticker = dirs.saved_sticker_dir().join("user-saved.webp");
    std::fs::create_dir_all(dirs.saved_sticker_dir()).expect("saved sticker directory");
    std::fs::write(&saved_sticker, b"user-owned sticker").expect("saved sticker fixture");
    let archive = Archive::in_memory().expect("archive");
    archive
        .ensure_chat("synthetic@s.whatsapp.net", "Synthetic")
        .expect("synthetic chat");

    clear_logged_out_data(&dirs, &archive).expect("logout cleanup");

    assert!(archive.chats().expect("empty archive").is_empty());
    assert!(!session.exists());
    assert!(!dirs.avatar_cache_dir().exists());
    assert!(!dirs.media_cache_dir().exists());
    assert!(!dirs.sticker_cache_dir().exists());
    assert!(saved_sticker.exists(), "user-saved stickers are user data");
}

#[tokio::test]
async fn stale_attachment_outbound_cannot_use_new_session_or_archive_content() {
    let (mut worker, events, _, _) = worker();
    worker.session_generation = 2;
    let row = crate::archive::tests::message("chat", "old-account-message", 1, true);
    worker
        .handle_command(Command::Completed(Completion {
            generation: 1,
            done: Done::Outbound {
                chat: "chat".into(),
                row: Box::new(row),
                raw: Vec::new(),
            },
        }))
        .await;

    assert!(
        worker
            .archive
            .message("chat", "old-account-message")
            .expect("archive query")
            .is_none()
    );
    assert!(events.try_iter().next().is_none());

    let (sent, mut result) = mpsc::unbounded_channel();
    worker
        .handle_command(Command::Completed(Completion {
            generation: 1,
            done: Done::OutboundBatch {
                chat: "chat".into(),
                row: Box::new(crate::archive::tests::message(
                    "chat",
                    "old-account-batch",
                    2,
                    true,
                )),
                raw: Vec::new(),
                sent,
            },
        }))
        .await;
    assert_eq!(result.try_recv(), Ok(false));
    assert!(
        worker
            .archive
            .message("chat", "old-account-batch")
            .expect("archive query")
            .is_none()
    );
}

#[tokio::test]
async fn stale_contact_lookup_cannot_write_into_a_new_session() {
    let (mut worker, events, _, _) = worker();
    worker.session_generation = 4;

    worker
        .handle_command(Command::Completed(Completion {
            generation: 3,
            done: Done::ContactChecked {
                phone: "15551234567".into(),
                full_name: Some("Old account contact".into()),
                first_name: Some("Old".into()),
                to_phone: true,
                registered: true,
                lid: Some("900001".into()),
            },
        }))
        .await;

    assert!(
        worker
            .archive
            .contact("15551234567@s.whatsapp.net")
            .expect("archive query")
            .is_none()
    );
    assert!(events.try_iter().next().is_none());
}

#[tokio::test]
async fn stale_contact_save_and_me_info_cannot_repopulate_new_session() {
    let (mut worker, events, _, _) = worker();
    worker.session_generation = 7;

    worker
        .handle_command(Command::Completed(Completion {
            generation: 6,
            done: Done::ContactSaved {
                id: "15551234567@s.whatsapp.net".into(),
                name: "Old account contact".into(),
                error: None,
            },
        }))
        .await;
    worker
        .handle_command(Command::Completed(Completion {
            generation: 6,
            done: Done::MeInfo {
                about: Some("Old account status".into()),
            },
        }))
        .await;

    assert!(
        worker
            .archive
            .contact("15551234567@s.whatsapp.net")
            .expect("archive query")
            .is_none()
    );
    assert!(
        worker
            .archive
            .meta("me_about")
            .expect("archive metadata")
            .is_none()
    );
    assert!(events.try_iter().next().is_none());
}

#[tokio::test]
async fn stale_download_cannot_recreate_cleared_account_cache() {
    let root = tempfile::tempdir().expect("temporary cache root");
    let cache = root.path().join("media");
    let path = cache.join("old-account-image.jpg");
    let session_generation = AtomicU64::new(9);
    let cache_lock = tokio::sync::Mutex::new(());

    let result = write_session_cache_file(
        &cache,
        &path,
        b"fixture",
        8,
        &session_generation,
        None,
        &cache_lock,
    )
    .await;

    assert!(result.is_err());
    assert!(!path.exists());
    assert!(!cache.exists());
}

#[tokio::test]
async fn invalidated_avatar_fetch_cannot_restore_old_profile_picture() {
    let root = tempfile::tempdir().expect("temporary avatar cache");
    let cache = root.path().join("avatars");
    let path = cache.join("contact.jpg");
    let session_generation = AtomicU64::new(5);
    let avatar_generation = AtomicU64::new(8);
    let cache_lock = tokio::sync::Mutex::new(());

    let result = write_session_cache_file(
        &cache,
        &path,
        b"old avatar",
        5,
        &session_generation,
        Some((7, &avatar_generation)),
        &cache_lock,
    )
    .await;

    assert!(result.is_err());
    assert!(!path.exists());
    assert!(!cache.exists());
}

fn seed_synthetic_account_state(worker: &mut Worker) -> (tempfile::TempDir, std::path::PathBuf) {
    let root = tempfile::tempdir().expect("synthetic account root");
    worker.dirs = AppDirs::under(root.path());
    worker.dirs.ensure().expect("app directories");
    let session = worker.dirs.session_db();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut path = session.clone().into_os_string();
        path.push(suffix);
        std::fs::write(path, b"synthetic session fixture").expect("session fixture");
    }
    for directory in [
        worker.dirs.avatar_cache_dir(),
        worker.dirs.media_cache_dir(),
        worker.dirs.sticker_cache_dir(),
    ] {
        std::fs::create_dir_all(&directory).expect("cache directory");
        std::fs::write(directory.join("fixture"), b"synthetic cache fixture")
            .expect("cache fixture");
    }
    worker
        .archive
        .ensure_chat("synthetic@s.whatsapp.net", "Synthetic Contact")
        .expect("synthetic chat");
    worker
        .archive
        .insert_message(
            &crate::archive::tests::message(
                "synthetic@s.whatsapp.net",
                "synthetic-msg-1",
                1_700_000_000,
                false,
            ),
            None,
        )
        .expect("synthetic message");
    (root, session)
}

#[tokio::test]
async fn account_locked_logged_out_preserves_archive_session_and_caches() {
    let (mut worker, events, _dir, _) = worker();
    worker.status = LinkStatus::Connected;
    let (_root, session) = seed_synthetic_account_state(&mut worker);

    let event = wa_events::LoggedOut::builder()
        .on_connect(true)
        .reason(wa_events::ConnectFailureReason::AccountLocked)
        .build();
    worker
        .handle_runtime_event(RuntimeEvent::WhatsApp(Arc::new(
            wa_events::Event::LoggedOut(Box::new(event)),
        )))
        .await;

    let emitted: Vec<_> = events.try_iter().collect();
    assert!(
        emitted
            .iter()
            .any(|event| matches!(event, Event::Link(LinkStatus::AccountLocked))),
        "expected AccountLocked link status, got {emitted:?}"
    );
    assert!(
        !emitted
            .iter()
            .any(|event| matches!(event, Event::Link(LinkStatus::LoggedOut))),
        "account lock must not emit LoggedOut"
    );
    assert!(
        !emitted
            .iter()
            .any(|event| matches!(event, Event::Chats(chats) if chats.is_empty())),
        "account lock must not clear chats in the UI"
    );
    assert_eq!(worker.status, LinkStatus::AccountLocked);
    assert_eq!(worker.archive.chats().expect("archive chats").len(), 1);
    assert!(
        worker
            .archive
            .message("synthetic@s.whatsapp.net", "synthetic-msg-1")
            .expect("archive message")
            .is_some()
    );
    assert!(
        !worker
            .archive
            .logout_cleanup_required()
            .expect("cleanup marker")
    );
    assert!(session.exists());
    assert!(worker.dirs.avatar_cache_dir().join("fixture").exists());
    assert!(worker.dirs.media_cache_dir().join("fixture").exists());
    assert!(worker.dirs.sticker_cache_dir().join("fixture").exists());
}

#[tokio::test]
async fn unknown_logout_reason_preserves_archive_session_and_caches() {
    let (mut worker, events, _dir, _) = worker();
    worker.status = LinkStatus::Connected;
    let (_root, session) = seed_synthetic_account_state(&mut worker);

    let event = wa_events::LoggedOut::builder()
        .on_connect(true)
        .reason(wa_events::ConnectFailureReason::UnknownLogout)
        .build();
    worker
        .handle_runtime_event(RuntimeEvent::WhatsApp(Arc::new(
            wa_events::Event::LoggedOut(Box::new(event)),
        )))
        .await;

    let emitted: Vec<_> = events.try_iter().collect();
    assert!(
        emitted
            .iter()
            .any(|event| matches!(event, Event::Link(LinkStatus::Failed(_)))),
        "expected Failed status for unknown logout reason, got {emitted:?}"
    );
    assert!(
        !emitted
            .iter()
            .any(|event| matches!(event, Event::Link(LinkStatus::LoggedOut)))
    );
    assert_eq!(worker.archive.chats().expect("archive chats").len(), 1);
    assert!(session.exists());
    assert!(worker.dirs.media_cache_dir().join("fixture").exists());
}

#[tokio::test]
async fn confirmed_unlink_logged_out_clears_archive_session_and_caches() {
    let (mut worker, events, _dir, _) = worker();
    worker.status = LinkStatus::Connected;
    let (_root, session) = seed_synthetic_account_state(&mut worker);

    let event = wa_events::LoggedOut::builder()
        .on_connect(false)
        .reason(wa_events::ConnectFailureReason::LoggedOut)
        .build();
    worker
        .handle_runtime_event(RuntimeEvent::WhatsApp(Arc::new(
            wa_events::Event::LoggedOut(Box::new(event)),
        )))
        .await;

    let emitted: Vec<_> = events.try_iter().collect();
    assert!(
        emitted
            .iter()
            .any(|event| matches!(event, Event::Link(LinkStatus::LoggedOut)))
    );
    assert!(worker.archive.chats().expect("empty archive").is_empty());
    assert!(!session.exists());
    assert!(!worker.dirs.avatar_cache_dir().exists());
    assert!(!worker.dirs.media_cache_dir().exists());
    assert!(!worker.dirs.sticker_cache_dir().exists());
}

#[tokio::test]
async fn temporary_ban_preserves_archive_and_surfaces_reason_and_expiry() {
    let (mut worker, events, _dir, _) = worker();
    worker.status = LinkStatus::Connected;
    let (_root, session) = seed_synthetic_account_state(&mut worker);
    let before = crate::util::now();

    let ban = wa_events::TemporaryBan::builder()
        .code(wa_events::TempBanReason::SentToTooManyPeople)
        .expire(Duration::from_secs(7_200))
        .build();
    worker
        .handle_runtime_event(RuntimeEvent::WhatsApp(Arc::new(
            wa_events::Event::TemporaryBan(Box::new(ban)),
        )))
        .await;

    let after = crate::util::now();
    let emitted: Vec<_> = events.try_iter().collect();
    let status = emitted.iter().find_map(|event| match event {
        Event::Link(LinkStatus::TemporarilyBanned { reason, until }) => Some((*reason, *until)),
        _ => None,
    });
    let (reason, until) = status.expect("TemporarilyBanned status");
    assert_eq!(reason, crate::backend::BanReason::SentToTooManyPeople);
    let until = until.expect("ban expiry timestamp");
    assert!((before + 7_200..=after + 7_200).contains(&until));
    assert_eq!(worker.archive.chats().expect("archive chats").len(), 1);
    assert!(session.exists());
    assert!(worker.dirs.media_cache_dir().join("fixture").exists());
}
