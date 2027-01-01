use super::*;

#[test]
fn copy_image_is_available_only_for_downloaded_images() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("photo.png");
    std::fs::write(&path, b"synthetic fixture").unwrap();
    let mut message = grouping_message("image", "sender", true, 1);
    let media = crate::model::Media {
        mime: "image/png".into(),
        size: 1,
        width: Some(1),
        height: Some(1),
        path: Some(path.clone()),
        state: crate::model::MediaState::Idle,
        view_once: false,
    };
    message.content = crate::model::Content::Image {
        caption: None,
        media: media.clone(),
    };
    assert_eq!(copy_image_path(&message), Some(path.as_path()));
    message.content = crate::model::Content::Video {
        caption: None,
        media: media.clone(),
        seconds: None,
        gif: false,
    };
    assert_eq!(copy_image_path(&message), None);
    std::fs::remove_file(&path).unwrap();
    message.content = crate::model::Content::Image {
        caption: None,
        media,
    };
    assert_eq!(copy_image_path(&message), None);
}

#[test]
fn open_chat_state_reset_preserves_external_starred_and_request_correlation() {
    let mut open = OpenChatState::default();
    assert!(open.message_ids.is_empty());
    assert!(open.message_snapshots.is_empty());
    assert!(open.editable_messages.is_empty());

    open.active_chat = Some("chat".into());
    open.pending_edit = Some(("chat".into(), "message".into(), "edit".into()));
    open.reply_to = Some(("chat".into(), "message".into()));
    open.editing = Some(("chat".into(), "message".into()));
    open.transcript
        .push(crate::native_transcript::TranscriptRow {
            header: "header".into(),
            text: "text".into(),
        });
    open.pending_transcript.mark();
    let message = grouping_message("message", "sender", true, 1);
    open.message_ids.push(message.id.clone());
    open.editable_messages
        .insert(message.id.clone(), "draft edit".into());
    open.message_snapshots.insert(message.id.clone(), message);
    let starred = std::collections::HashSet::from(["message".to_owned()]);
    let mut requests = TranscriptRequests::default();
    let old = requests.reload();

    open.reset();

    assert!(open.message_ids.is_empty());
    assert!(open.message_snapshots.is_empty());
    assert!(open.editable_messages.is_empty());
    assert!(open.active_chat.is_none());
    assert!(open.pending_edit.is_none());
    assert!(open.reply_to.is_none());
    assert!(open.editing.is_none());
    assert!(open.transcript.is_empty());
    assert_eq!(open.pending_transcript, Default::default());
    assert!(starred.contains("message"));
    let new = requests.reload();
    assert_ne!(old, new);
    assert!(!requests.accepts(Some(old), false));
    assert!(requests.accepts(Some(new), false));
}

#[test]
fn open_chat_state_reset_messages_preserves_composer_and_transcript_state() {
    let mut open = OpenChatState {
        active_chat: Some("chat".into()),
        pending_edit: Some(("chat".into(), "message".into(), "edit".into())),
        reply_to: Some(("chat".into(), "message".into())),
        editing: Some(("chat".into(), "message".into())),
        ..Default::default()
    };
    let message = grouping_message("message", "sender", true, 1);
    open.message_ids.push(message.id.clone());
    open.editable_messages
        .insert(message.id.clone(), "edit".into());
    open.message_snapshots.insert(message.id.clone(), message);
    open.transcript
        .push(crate::native_transcript::TranscriptRow {
            header: "header".into(),
            text: "text".into(),
        });
    open.pending_transcript.mark();

    open.reset_messages();

    assert!(open.message_ids.is_empty());
    assert!(open.message_snapshots.is_empty());
    assert!(open.editable_messages.is_empty());
    assert_eq!(open.active_chat.as_deref(), Some("chat"));
    assert_eq!(open.pending_edit.as_ref().unwrap().2, "edit");
    assert_eq!(open.reply_to.as_ref().unwrap().1, "message");
    assert_eq!(open.editing.as_ref().unwrap().1, "message");
    assert_eq!(open.transcript[0].text, "text");
    assert_ne!(open.pending_transcript, Default::default());
}

#[test]
fn audio_reset_for_chat_cancels_and_clears_only_chat_playback_state() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let key = ("chat".to_owned(), "message".to_owned());
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let mut audio = AudioState {
        selected_voice: None,
        selected_voice_message: Some("selected".into()),
        media: Default::default(),
        audio_waveforms: [(key.clone(), vec![1, 2])].into(),
        waveform_queue: [(key.0.clone(), key.1.clone(), "fixture".into())].into(),
        waveform_busy: true,
        waveform_cancel: Some(cancel.clone()),
        waveform_attempted: [key.clone()].into(),
        playing_audio: Some(key.1.clone()),
        picker_preview_path: None,
        audio_errors: [(key.clone(), "error".into())].into(),
        audio_registry: Default::default(),
        sticker_sound_registry: Default::default(),
        voice_send_pending: true,
        recording_meter: (),
        played_voice: [key.clone()].into(),
    };
    audio.media.set_speed(1.5);

    audio.reset_for_chat();

    assert!(cancel.load(Ordering::Acquire));
    assert!(audio.waveform_cancel.is_none());
    assert!(audio.waveform_queue.is_empty());
    assert!(audio.audio_waveforms.is_empty());
    assert!(audio.waveform_attempted.is_empty());
    assert!(audio.audio_errors.is_empty());
    assert!(audio.audio_registry.borrow().is_empty());
    assert!(audio.sticker_sound_registry.borrow().is_empty());
    assert!(audio.picker_preview_path.is_none());
    assert!(audio.playing_audio.is_none());
    assert!(audio.waveform_busy);
    assert!(audio.voice_send_pending);
    assert_eq!(audio.selected_voice_message.as_deref(), Some("selected"));
    assert!(audio.played_voice.contains(&key));
    assert_eq!(audio.media.speed(), 1.5);
}

#[test]
fn transcript_correlation_unsolicited_messages_do_not_settle_pending_pagination() {
    let mut requests = TranscriptRequests::default();
    let phone = requests.older(true);
    let mut complete = true;
    let mut loading = true;
    assert!(requests.messages(true, None, false, false, &mut complete, &mut loading));
    assert!(complete && loading);
    assert_eq!(requests.older, Some(phone));
    assert!(requests.messages(true, Some(phone), true, false, &mut complete, &mut loading));
    assert!(!complete && loading);
    assert_eq!(requests.older, Some(phone));
    assert!(requests.older_fetched(true, phone, false, &mut complete, &mut loading));
    assert!(complete && !loading);
    assert_eq!(requests.older, None);
    assert!(requests.phone_exhausted);

    let archive = requests.older(false);
    loading = true;
    assert!(requests.messages(true, None, true, false, &mut complete, &mut loading));
    assert!(complete && loading);
    assert_eq!(requests.older, Some(archive));
    assert!(requests.messages(
        true,
        Some(archive),
        true,
        false,
        &mut complete,
        &mut loading
    ));
    assert!(!complete && !loading);
    assert_eq!(requests.older, None);

    let initial = requests.reload();
    assert!(!requests.phone_exhausted, "a reload asks the phone again");
    complete = true;
    loading = true;
    assert!(requests.messages(true, None, false, false, &mut complete, &mut loading));
    assert!(complete && loading);
    assert_eq!(requests.initial, Some(initial));
    assert!(requests.messages(
        true,
        Some(initial),
        false,
        false,
        &mut complete,
        &mut loading
    ));
    assert!(!complete && !loading);
    assert_eq!(requests.initial, None);

    loading = true;
    assert!(requests.messages(true, None, false, true, &mut complete, &mut loading));
    assert!(complete && !loading);
}

#[test]
fn avatar_texture_cache_tracks_shared_path_ownership() {
    let mut cache = std::collections::HashMap::from([
        (std::path::PathBuf::from("/synthetic/avatar-a.png"), 1),
        (std::path::PathBuf::from("/synthetic/avatar-b.png"), 2),
    ]);
    let mut references = std::collections::HashMap::from([
        (std::path::PathBuf::from("/synthetic/avatar-a.png"), 2),
        (std::path::PathBuf::from("/synthetic/avatar-b.png"), 1),
    ]);

    update_avatar_texture_references(
        &mut cache,
        &mut references,
        Some(std::path::PathBuf::from("/synthetic/avatar-a.png")),
        Some(std::path::PathBuf::from("/synthetic/avatar-b.png")),
    );

    assert_eq!(
        references.get(std::path::Path::new("/synthetic/avatar-a.png")),
        Some(&1)
    );
    assert_eq!(
        references.get(std::path::Path::new("/synthetic/avatar-b.png")),
        Some(&2)
    );
    update_avatar_texture_references(
        &mut cache,
        &mut references,
        Some(std::path::PathBuf::from("/synthetic/avatar-b.png")),
        Some(std::path::PathBuf::from("/synthetic/avatar-b.png")),
    );
    assert_eq!(
        references.get(std::path::Path::new("/synthetic/avatar-b.png")),
        Some(&2)
    );
    update_avatar_texture_references(
        &mut cache,
        &mut references,
        Some(std::path::PathBuf::from("/synthetic/avatar-a.png")),
        None,
    );
    assert!(!references.contains_key(std::path::Path::new("/synthetic/avatar-a.png")));
    assert!(!cache.contains_key(std::path::Path::new("/synthetic/avatar-a.png")));
}

#[test]
fn an_unreferenced_avatar_path_cannot_repopulate_the_cache() {
    assert!(
        super::dialogs::cached_texture(std::path::Path::new("/synthetic/stale-avatar.png"))
            .is_none()
    );
    assert!(!AVATAR_TEXTURES.with_borrow(|cache| {
        cache.contains_key(std::path::Path::new("/synthetic/stale-avatar.png"))
    }));
}

#[test]
fn avatar_cache_references_can_restart_after_logout_clear() {
    let path = std::path::PathBuf::from("/synthetic/relinked-avatar.png");
    clear_avatar_textures();
    assert!(!avatar_texture_is_referenced(&path));

    update_avatar_texture_reference(None, Some(path.clone()));

    assert!(avatar_texture_is_referenced(&path));
    clear_avatar_textures();
    assert!(!avatar_texture_is_referenced(&path));
}

#[test]
fn composer_sync_only_changes_when_draft_empty_state_changes() {
    assert!(!composer_draft_state_changed(false, false));
    assert!(!composer_draft_state_changed(true, true));
    assert!(composer_draft_state_changed(true, false));
    assert!(composer_draft_state_changed(false, true));
}

#[test]
fn attachment_summary_names_staged_files() {
    let names = ["a.jpg".to_owned(), "b.pdf".to_owned()];
    assert_eq!(attachment_summary(&names[..1], 1), "a.jpg");
    assert_eq!(attachment_summary(&names, 2), "a.jpg and 1 more");
    assert_eq!(
        attachment_summary(&["{more}.png".into()], 2),
        "{more}.png and 1 more"
    );
    // A clipboard image counts but has no file name.
    assert_eq!(attachment_summary(&names[..1], 2), "a.jpg and 1 more");
    assert_eq!(attachment_summary(&[], 1), "1 attachment ready");
}

#[test]
fn group_details_count_participants() {
    assert_eq!(group_detail(1), "Group · 1 participant");
    assert_eq!(group_detail(2), "Group · 2 participants");
}

pub(super) fn grouping_message(
    id: &str,
    sender: &str,
    from_me: bool,
    timestamp: i64,
) -> crate::model::Message {
    crate::model::Message {
        id: id.into(),
        chat: "chat".into(),
        sender: sender.into(),
        sender_name: Some(sender.into()),
        from_me,
        timestamp,
        content: crate::model::Content::text(id),
        status: crate::model::Delivery::None,
        delivered_at: None,
        read_at: None,
        quoted: None,
        reactions: Vec::new(),
        edited: false,
        mentions: Vec::new(),
        forwarded: false,
        thumbnail: None,
    }
}

#[test]
fn new_chat_lists_only_saved_contacts() {
    let contact = |id: &str, name: Option<&str>| crate::model::Contact {
        id: id.into(),
        full_name: name.map(Into::into),
        push_name: Some("Push".into()),
    };
    let contacts = [
        contact("5511999990001@s.whatsapp.net", None),
        contact("5511999990004@s.whatsapp.net", Some(" ")),
        contact("5511999990002@s.whatsapp.net", Some("bruna")),
        contact("5511999990003@s.whatsapp.net", Some("Ana")),
        contact("123456@lid", Some("Hidden")),
        contact("120363@g.us", Some("Group")),
    ]
    .into_iter()
    .map(|contact| (contact.id.clone(), contact))
    .collect();
    let names: Vec<_> = new_chat_contacts(&contacts)
        .into_iter()
        .map(|(_, name, _)| name)
        .collect();
    assert_eq!(names, ["Ana", "bruna"]);
}

#[test]
fn chat_list_replaces_only_the_changed_span() {
    let span = |old: &[i32], new: &[i32]| {
        super::changed_span(old.len(), new, |position, row| old[position] == *row)
    };
    // A chat moving to the top rewrites only the rows above its old place.
    assert_eq!(span(&[1, 2, 3, 4, 5], &[4, 1, 2, 3, 5]), (0, 4, 4));
    assert_eq!(span(&[1, 2, 3], &[1, 2, 3]), (3, 0, 0));
    assert_eq!(span(&[], &[1, 2]), (0, 0, 2));
    assert_eq!(span(&[1, 2], &[]), (0, 2, 0));
    assert_eq!(span(&[1, 2, 3], &[1, 9, 3]), (1, 1, 1));
    // Repeated rows must not let prefix and suffix overlap.
    assert_eq!(span(&[1, 1], &[1, 1, 1]), (2, 0, 1));
    assert_eq!(span(&[1, 1, 1], &[1]), (1, 2, 0));
}

#[test]
fn consecutive_messages_group_sender_and_timestamp_metadata() {
    let messages = vec![
        grouping_message("a1", "Alice", false, 1_700_000_000),
        grouping_message("a2", "Alice", false, 1_700_000_120),
        grouping_message("b1", "Bob", false, 1_700_000_180),
        grouping_message("a3", "Alice", false, 1_700_000_500),
    ];

    assert_eq!(
        message_group_boundaries(&messages),
        vec![(true, false), (false, true), (true, true), (true, true)]
    );
}

#[test]
fn a_wall_clock_jump_beyond_the_monotonic_one_is_a_suspend() {
    use std::time::Duration;
    let secs = Duration::from_secs;
    assert!(!slept_through(secs(5), secs(5)));
    // A late timer moves both clocks together.
    assert!(!slept_through(secs(40), secs(40)));
    assert!(slept_through(secs(3600), secs(5)));
    assert!(!slept_through(secs(5), secs(40)));
}

#[test]
fn photos_sent_together_form_one_album() {
    use crate::model::{Content, Media, MediaState};
    let photo = |id: &str, from_me: bool, timestamp: i64, caption: Option<&str>| {
        let mut message = grouping_message(id, "Alice", from_me, timestamp);
        message.content = Content::Image {
            media: Media {
                mime: "image/jpeg".into(),
                size: 1,
                width: None,
                height: None,
                path: None,
                state: MediaState::Idle,
                view_once: false,
            },
            caption: caption.map(Into::into),
        };
        message
    };
    let messages = vec![
        photo("a", true, 100, Some("trip")),
        photo("b", true, 101, None),
        photo("c", true, 102, None),
        // A caption starts a new run; a text or another sender ends one.
        photo("d", true, 103, Some("again")),
        photo("e", true, 104, None),
        grouping_message("t", "Alice", true, 105),
        photo("f", true, 106, None),
        photo("g", false, 107, None),
        // Too long after the previous photo.
        photo("h", false, 1_000, None),
    ];
    let mut separated = vec![false; messages.len()];
    assert_eq!(
        album_roles(&messages, &separated),
        [
            AlbumRole::Leader(3),
            AlbumRole::Follower,
            AlbumRole::Follower,
            AlbumRole::Leader(2),
            AlbumRole::Follower,
            AlbumRole::Single,
            AlbumRole::Single,
            AlbumRole::Single,
            AlbumRole::Single,
        ]
    );
    // A divider above a photo ends the album there.
    separated[2] = true;
    assert_eq!(
        &album_roles(&messages, &separated)[..3],
        [AlbumRole::Leader(2), AlbumRole::Follower, AlbumRole::Single]
    );
}

#[test]
fn view_once_photos_never_join_an_album() {
    use crate::model::{Content, Media, MediaState};
    let photo = |id: &str, timestamp: i64, view_once: bool| {
        let mut message = grouping_message(id, "Alice", false, timestamp);
        message.content = Content::Image {
            media: Media {
                mime: "image/jpeg".into(),
                size: 1,
                width: None,
                height: None,
                path: None,
                state: MediaState::Idle,
                view_once,
            },
            caption: None,
        };
        message
    };
    let messages = vec![
        photo("a", 100, false),
        photo("b", 101, true),
        photo("c", 102, true),
        photo("d", 103, false),
        photo("e", 104, false),
    ];
    assert_eq!(
        album_roles(&messages, &[false; 5]),
        [
            AlbumRole::Single,
            AlbumRole::Single,
            AlbumRole::Single,
            AlbumRole::Leader(2),
            AlbumRole::Follower,
        ]
    );
}

#[test]
fn forward_chat_picker_filters_locked_and_broadcast_destinations() {
    let mut chat =
        crate::model::Chat::new("15551234567@s.whatsapp.net".into(), "Ada Lovelace".into());
    assert!(forwardable_chat(&chat));
    assert!(dialogs::forward_search_key(&chat).contains("ada lovelace"));
    assert!(dialogs::forward_search_key(&chat).contains("15551234567"));

    let same_name =
        crate::model::Chat::new("15557654321@s.whatsapp.net".into(), "Ada Lovelace".into());
    assert_ne!(
        dialogs::forward_chat_detail(&chat),
        dialogs::forward_chat_detail(&same_name),
        "duplicate chat names remain distinguishable to assistive technology"
    );

    chat.locked = true;
    assert!(!forwardable_chat(&chat));
    chat.locked = false;
    chat.kind = crate::model::ChatKind::Broadcast;
    assert!(!forwardable_chat(&chat));
}

#[test]
fn only_own_text_messages_are_editable() {
    let mut message = crate::model::Message {
        id: "message".into(),
        chat: "chat".into(),
        sender: "me".into(),
        sender_name: None,
        from_me: true,
        timestamp: 0,
        content: crate::model::Content::text("hello"),
        status: Default::default(),
        delivered_at: None,
        read_at: None,
        quoted: None,
        reactions: Vec::new(),
        edited: false,
        mentions: Vec::new(),
        forwarded: false,
        thumbnail: None,
    };

    assert_eq!(editable_text(&message).as_deref(), Some("hello"));
    message.from_me = false;
    assert_eq!(editable_text(&message), None);
}

#[test]
fn transcript_keeps_full_text_message_body() {
    let message = crate::model::Message {
        id: "message".into(),
        chat: "chat".into(),
        sender: "sender".into(),
        sender_name: Some("Contact".into()),
        from_me: false,
        timestamp: 0,
        content: crate::model::Content::text("first line\nsecond line"),
        status: Default::default(),
        delivered_at: None,
        read_at: None,
        quoted: None,
        reactions: Vec::new(),
        edited: false,
        mentions: Vec::new(),
        forwarded: false,
        thumbnail: None,
    };

    assert_eq!(transcript_text(&message), "first line\nsecond line");
}

#[test]
fn mention_labels_with_at_sign_show_one_prefix() {
    let mentions = [crate::safety::MentionLabel {
        user: "15581".into(),
        label: "@Alice".into(),
        phone: None,
        hint: None,
    }];
    assert_eq!(
        crate::safety::display_mentions("Hi @15581", &mentions),
        "Hi @Alice"
    );
    assert_eq!(
        crate::safety::linkify_markup_with_mentions("@15581", &mentions),
        "<b>@Alice</b>"
    );
}

#[test]
fn mention_names_prefer_saved_then_whatsapp_then_phone() {
    let mut message = crate::archive::tests::message("group@g.us", "M", 10, false);
    let id = "15551234567@s.whatsapp.net";
    message.mentions.push(crate::model::MentionRef {
        user: "15551234567".into(),
        id: id.into(),
        name: Some("Message Name".into()),
    });
    let mut contacts = std::collections::HashMap::new();
    assert_eq!(mention_labels(&message, &contacts)[0].label, "Message Name");
    contacts.insert(
        id.into(),
        crate::model::Contact {
            id: id.into(),
            full_name: None,
            push_name: Some("WhatsApp Name".into()),
        },
    );
    assert_eq!(
        mention_labels(&message, &contacts)[0].label,
        "WhatsApp Name"
    );
    contacts.get_mut(id).unwrap().full_name = Some("Saved Name".into());
    assert_eq!(mention_labels(&message, &contacts)[0].label, "Saved Name");
    contacts.clear();
    message.mentions[0].name = None;
    assert_eq!(
        mention_labels(&message, &contacts)[0].label,
        crate::util::phone("15551234567")
    );
}

#[test]
fn notifications_prefer_current_names_and_resolve_mentions_in_plain_text() {
    let mut message = crate::archive::tests::message("group@g.us", "M", 10, false);
    message.content = crate::model::Content::text("Hi @15551234567");
    message.mentions.push(crate::model::MentionRef {
        user: "15551234567".into(),
        id: "15551234567@s.whatsapp.net".into(),
        name: Some("Mention Name".into()),
    });
    let mut contacts = std::collections::HashMap::from([(
        message.sender.clone(),
        crate::model::Contact {
            id: message.sender.clone(),
            full_name: None,
            push_name: Some("WhatsApp Sender".into()),
        },
    )]);
    let mut group = crate::model::Chat::new(message.chat.clone(), "Synthetic Group".into());
    group.kind = crate::model::ChatKind::Group;
    assert_eq!(
        accounts::notice_text(Some(&group), &message, true, &contacts),
        (
            "Synthetic Group".into(),
            "~WhatsApp Sender: Hi @Mention Name".into()
        )
    );
    contacts.get_mut(&message.sender).unwrap().full_name = Some("Saved Sender".into());
    assert_eq!(
        accounts::notice_text(Some(&group), &message, true, &contacts).1,
        "Saved Sender: Hi @Mention Name"
    );
    assert_eq!(
        accounts::notice_text(Some(&group), &message, false, &contacts).1,
        "New message"
    );
}

#[test]
fn copied_transcript_uses_the_name_shown_for_mentions() {
    let mut message = crate::archive::tests::message("group@g.us", "M", 10, false);
    message.content = crate::model::Content::text("hi @15581, not a@15581.com");
    message.mentions.push(crate::model::MentionRef {
        user: "15581".into(),
        id: "5511912345678@s.whatsapp.net".into(),
        name: None,
    });
    let contacts = std::collections::HashMap::from([(
        "5511912345678@s.whatsapp.net".into(),
        crate::model::Contact {
            id: "5511912345678@s.whatsapp.net".into(),
            full_name: Some("Ana".into()),
            push_name: None,
        },
    )]);
    assert_eq!(
        transcript_row(&message, &contacts).text,
        "hi @Ana, not a@15581.com"
    );
}

#[test]
fn edit_completion_matches_only_its_result() {
    let pending = ("chat".into(), "message".into(), "saved".into());

    assert!(is_edit_completion(Some(&pending), "chat", "message"));
    assert!(!is_edit_completion(Some(&pending), "chat", "other"));
    assert!(!is_edit_completion(Some(&pending), "other", "message"));
}

#[test]
fn attachment_caption_omits_whitespace_and_keeps_text() {
    assert_eq!(caption("  "), None);
    assert_eq!(caption("  caption  ").as_deref(), Some("caption"));
}

#[test]
fn native_preference_changes_round_trip_through_existing_settings_json() {
    let directory = tempfile::tempdir().expect("temporary settings directory");
    let path = directory.path().join("settings.json");
    let mut settings = crate::settings::Settings::default();
    crate::native_preferences::PreferenceChange::SetSendTyping(false)
        .apply(&mut settings)
        .expect("valid preference change");
    crate::native_preferences::PreferenceChange::SetNotificationPreviews(false)
        .apply(&mut settings)
        .expect("valid preference change");
    settings.save(&path).expect("persist preference");

    let loaded = crate::settings::Settings::load(&path);
    assert!(!loaded.send_typing);
    assert!(!loaded.notification_previews);
    assert!(crate::settings::Settings::default().notification_previews);
}

#[test]
#[ignore = "requires an isolated graphical process"]
fn preference_coordination_propagates_and_persists_changes() {
    use crate::native_preferences::PreferenceChange;

    let data = tempfile::tempdir().expect("private fixture");
    let dirs = AppDirs::under(data.path());
    let gtk_app = test_app("dev.luminusos.ZapTide.PreferencesFixture");
    let (backend, _events, mut active_commands) = Backend::detached_with_commands();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::launch(&gtk_app, Init { dirs: dirs.clone() });
    let hidden_id = crate::account::AccountId(2);
    let mut hidden = accounts::AccountSession::detached_for_tests(hidden_id);
    let mut hidden_commands = hidden.backend.as_mut().unwrap().capture_commands();
    app.state()
        .get_mut()
        .model
        .accounts
        .insert(hidden_id, hidden);

    while active_commands.try_recv().is_ok() {}
    while hidden_commands.try_recv().is_ok() {}

    let model = &mut app.state().get_mut().model;
    let account_path = model.active_dirs.account_settings_file();
    let chat = "synthetic-preferences@s.whatsapp.net";
    model.open_chat.active_chat = Some(chat.into());
    model.apply_preference_change(PreferenceChange::SetLinkPreviews(false));
    assert_eq!(model.status, gettext("Preferences saved"));
    assert!(matches!(
        active_commands.try_recv(),
        Ok(crate::backend::Command::SetLinkPreviews(false))
    ));
    assert!(hidden_commands.try_recv().is_err());
    let shared = crate::settings::Settings::load(&dirs.settings_file());
    let account: crate::account::AccountSettings =
        serde_json::from_slice(&std::fs::read(&account_path).unwrap()).unwrap();
    assert!(!shared.link_previews);
    assert!(!account.link_previews);
    assert_eq!(shared.last_chat.as_deref(), Some(chat));
    assert_eq!(account.last_chat.as_deref(), Some(chat));

    model.apply_preference_change(PreferenceChange::SetMediaRetentionDays(30));
    model.apply_preference_change(PreferenceChange::SetMediaRetention(true));
    for commands in [&mut active_commands, &mut hidden_commands] {
        assert!(matches!(
            commands.try_recv(),
            Ok(crate::backend::Command::SetMediaRetention(None))
        ));
        assert!(matches!(
            commands.try_recv(),
            Ok(crate::backend::Command::SetMediaRetention(Some(30)))
        ));
    }
    let shared = crate::settings::Settings::load(&dirs.settings_file());
    assert!(shared.media_retention);
    assert_eq!(shared.media_retention_days, 30);

    model.apply_preference_change(PreferenceChange::SetMicrophone(Some("usb.input".into())));
    model.apply_preference_change(PreferenceChange::SetSpeaker(Some("headset.output".into())));
    model.apply_preference_change(PreferenceChange::SetCamera(Some("usb.camera".into())));
    let shared = crate::settings::Settings::load(&dirs.settings_file());
    assert_eq!(shared.call_devices.camera.as_deref(), Some("usb.camera"));
    assert_eq!(shared.call_devices.microphone.as_deref(), Some("usb.input"));
    assert_eq!(
        shared.call_devices.speaker.as_deref(),
        Some("headset.output")
    );
    for commands in [&mut active_commands, &mut hidden_commands] {
        assert!(matches!(
            commands.try_recv(),
            Ok(crate::backend::Command::SetCallDevices(devices))
                if devices.microphone == shared.call_devices.microphone && devices.speaker.is_none()
        ));
        assert!(matches!(
            commands.try_recv(),
            Ok(crate::backend::Command::SetCallDevices(devices))
                if devices.speaker == shared.call_devices.speaker && devices.camera.is_none()
        ));
        assert!(matches!(
            commands.try_recv(),
            Ok(crate::backend::Command::SetCallDevices(devices)) if devices == shared.call_devices
        ));
    }

    let download_dir = data.path().join("downloads");
    model.apply_preference_change(PreferenceChange::SetDownloadDirectory(Some(
        download_dir.to_string_lossy().into_owned(),
    )));
    for commands in [&mut active_commands, &mut hidden_commands] {
        assert!(matches!(
            commands.try_recv(),
            Ok(crate::backend::Command::SetMediaDownloadDir(Some(path))) if path == download_dir
        ));
    }
    assert_eq!(
        crate::settings::Settings::load(&dirs.settings_file()).download_directory,
        Some(download_dir)
    );

    let shared_before = std::fs::read(dirs.settings_file()).unwrap();
    let account_before = std::fs::read(&account_path).unwrap();
    model.apply_preference_change(PreferenceChange::SetDownloadDirectory(Some(
        "relative/path".into(),
    )));
    assert_eq!(model.status, gettext("Preference value is invalid"));
    assert_eq!(std::fs::read(dirs.settings_file()).unwrap(), shared_before);
    assert_eq!(std::fs::read(&account_path).unwrap(), account_before);
    assert!(active_commands.try_recv().is_err());
    assert!(hidden_commands.try_recv().is_err());

    let blocked = data.path().join("not-a-directory");
    std::fs::write(&blocked, b"fixture").unwrap();
    let shared_path = model.settings_path.clone();
    model.settings_path = blocked.join("settings.json");
    model.apply_preference_change(PreferenceChange::SetSendTyping(false));
    assert_eq!(model.status, gettext("Could not save preferences"));
    assert_eq!(std::fs::read(&account_path).unwrap(), account_before);

    model.settings_path = shared_path;
    let account_state = model.active_dirs.state.clone();
    model.active_dirs.state = blocked.clone();
    model.apply_preference_change(PreferenceChange::SetSendReadReceipts(false));
    assert_eq!(model.status, gettext("Could not save preferences"));
    let shared = crate::settings::Settings::load(&dirs.settings_file());
    assert!(!shared.send_typing);
    assert!(!shared.send_read_receipts);
    assert_eq!(std::fs::read(&account_path).unwrap(), account_before);

    model.active_dirs.state = account_state;
    model.legacy_layout = true;
    model.apply_preference_change(PreferenceChange::SetSendTyping(true));
    assert_eq!(model.status, gettext("Preferences saved"));
    assert!(crate::settings::Settings::load(&dirs.settings_file()).send_typing);
    assert_eq!(std::fs::read(&account_path).unwrap(), account_before);
}

#[test]
fn auto_download_requires_unfetched_idle_media_within_size_limit() {
    let media = crate::model::Media {
        mime: "image/jpeg".into(),
        size: 64 * 1024 * 1024,
        width: None,
        height: None,
        path: None,
        state: crate::model::MediaState::Idle,
        view_once: false,
    };
    assert!(should_auto_download(Some(&media)));

    let too_large = crate::model::Media {
        size: 64 * 1024 * 1024 + 1,
        ..media.clone()
    };
    assert!(!should_auto_download(Some(&too_large)));

    let already_downloading = crate::model::Media {
        state: crate::model::MediaState::Downloading,
        ..media.clone()
    };
    assert!(!should_auto_download(Some(&already_downloading)));

    let downloaded = crate::model::Media {
        path: Some("cached.jpg".into()),
        ..media
    };
    assert!(!should_auto_download(Some(&downloaded)));
    assert!(!should_auto_download(None));
}

#[test]
fn enter_send_respects_setting_control_and_shift() {
    assert!(should_send_on_enter(true, false, false));
    assert!(should_send_on_enter(false, true, false));
    assert!(!should_send_on_enter(false, false, false));
    assert!(!should_send_on_enter(true, true, true));
}

#[test]
fn pairing_and_contact_phone_numbers_normalize_to_international_digits() {
    assert_eq!(
        normalized_phone("+1 (202) 555-0137").as_deref(),
        Some("12025550137")
    );
    assert_eq!(normalized_phone("123456").as_deref(), None);
    assert_eq!(normalized_phone("1234567890123456").as_deref(), None);
}

#[test]
fn new_contact_phone_previews_the_number_that_will_be_checked() {
    for (input, iso, digits, country) in [
        ("(11) 96123-4567", "BR", "5511961234567", "Brazil"),
        ("(11) 2345-6789", "BR", "551123456789", "Brazil"),
        ("011 96123-4567", "BR", "5511961234567", "Brazil"),
        ("0 21 11 96123-4567", "BR", "5511961234567", "Brazil"),
        ("+55 (11) 96123-4567", "AR", "5511961234567", "Brazil"),
        ("0055 11 2345-6789", "AR", "551123456789", "Brazil"),
        ("011 15 2345-6789", "AR", "5491123456789", "Argentina"),
        ("11 2345-6789", "AR", "5491123456789", "Argentina"),
        ("+54 9 11 2345 6789", "BR", "5491123456789", "Argentina"),
        ("+54 11 2345-6789", "AR", "541123456789", "Argentina"),
        ("0054 11 2345-6789", "BR", "541123456789", "Argentina"),
        ("+1 (202) 555-0137", "AR", "12025550137", "United States"),
        ("0044 7981 555555", "AR", "447981555555", "United Kingdom"),
    ] {
        let (actual, preview) = new_contact_phone(input, iso).expect(input);
        assert_eq!(actual, digits, "{input}");
        let (number, label) = preview.split_once(" · ").expect(&preview);
        assert_eq!(label, country);
        assert_eq!(normalized_phone(number).as_deref(), Some(digits));
        match digits {
            "5491123456789" => assert_eq!(number, "+54 9 11 2345-6789"),
            "5511961234567" => assert_eq!(number, "+55 11 96123-4567"),
            "551123456789" => assert_eq!(number, "+55 11 2345-6789"),
            _ => {}
        }
    }
}

#[test]
fn new_contact_phone_accepts_a_national_trunk_equal_to_the_calling_code() {
    let (digits, preview) = new_contact_phone("1 (202) 555-0137", "US").unwrap();
    assert_eq!(digits, "12025550137");
    assert_eq!(preview, "+1 202-555-0137 · United States");
}

#[test]
fn new_contact_phone_rejects_invalid_or_incomplete_input() {
    for input in [
        "11 2345 abcd",
        "11 96123–4567",
        "96123-4567",
        "+55+11 96123-4567",
        "55 11 96123-4567",
        "+1234567890123456",
    ] {
        assert!(new_contact_phone(input, "BR").is_none(), "{input}");
    }
}

#[test]
fn notifications_skip_the_visible_muted_archived_and_locked_chats() {
    assert!(notification_should_show(
        true,
        true,
        Some("other"),
        "chat",
        None
    ));
    assert!(!notification_should_show(
        false,
        true,
        Some("other"),
        "chat",
        None
    ));
    assert!(!notification_should_show(
        true,
        true,
        Some("chat"),
        "chat",
        None
    ));
    assert!(notification_should_show(
        true,
        false,
        Some("chat"),
        "chat",
        None
    ));
    assert!(notification_should_show(true, true, None, "chat", None));
    let mut known = crate::model::Chat::new("chat".into(), "Chat".into());
    assert!(notification_should_show(
        true,
        true,
        None,
        "chat",
        Some(&known)
    ));
    known.muted_until = Some(crate::util::now() + 3600);
    assert!(!notification_should_show(
        true,
        true,
        None,
        "chat",
        Some(&known)
    ));
    known.muted_until = None;
    known.archived = true;
    assert!(!notification_should_show(
        true,
        true,
        None,
        "chat",
        Some(&known)
    ));
    known.archived = false;
    known.locked = true;
    assert!(!notification_should_show(
        true,
        true,
        None,
        "chat",
        Some(&known)
    ));
}

#[test]
fn attachment_send_waits_for_every_completion() {
    let failed_path = std::path::PathBuf::from("failed.png");
    let mut pending = PendingSend {
        chat: "chat".into(),
        text: String::new(),
        reply: None,
        attachments: vec!["sent.png".into(), failed_path.clone()],
        failed_attachments: Vec::new(),
        clipboard_image: false,
        hd: false,
        remaining: 2,
        failed: false,
        text_sent: false,
    };

    assert!(!pending.complete_attachment("sent.png".into(), true));
    assert!(!pending.failed);
    assert!(pending.complete_attachment(failed_path.clone(), false));
    assert!(pending.failed);
    assert_eq!(pending.failed_attachments, vec![failed_path]);
}

#[test]
fn backend_errors_are_reduced_to_safe_actionable_feedback() {
    assert_eq!(
        sanitized_error_feedback("connect failed for private jid 123"),
        "Connection failed. Check your network and try again."
    );
    assert_eq!(
        sanitized_error_feedback("unclassified private backend detail"),
        "Action failed. Check connection and try again."
    );
}

#[test]
fn linking_projection_shows_only_required_pairing_details() {
    let (_, pairing) = link_page(&LinkStatus::Unlinked {
        qr: Some("private-qr".into()),
        pair_code: Some("123-456".into()),
        pairing_phone: Some("15551234567".into()),
    });
    let (_, failure) = link_page(&LinkStatus::Failed("private protocol detail".into()));

    assert!(pairing.contains("Link with phone number instead"));
    assert!(!pairing.contains("15551234567"));
    assert!(!failure.contains("private protocol detail"));
}

#[test]
fn linking_qr_becomes_a_decodable_native_image() {
    let texture = qr_texture("synthetic-link-payload").expect("QR texture");
    assert!(texture.width() >= 200);
    assert_eq!(texture.width(), texture.height());
}

#[test]
fn conversation_rows_mark_day_changes_and_unread_boundary() {
    let timeline = [
        (1_700_000_000, false),
        (1_700_000_060, false),
        (1_700_086_400, false),
    ];
    let prefixes = conversation_prefixes(&timeline, 2);
    assert!(prefixes[0].contains("──"));
    assert!(prefixes[1].contains("Unread messages"));
    assert!(prefixes[2].contains("──"));
    assert!(!prefixes[0].contains("Unread messages"));
}

#[test]
fn own_messages_never_carry_the_unread_marker() {
    let unread = |prefixes: Vec<String>| {
        prefixes
            .iter()
            .position(|prefix| prefix.contains("Unread messages"))
    };
    // Incoming, then your replies: a stale count must not mark them.
    let replied = [(1, false), (2, true), (3, true), (4, true)];
    assert_eq!(unread(conversation_prefixes(&replied, 1)), None);
    // Only the incoming messages after your last reply are unread.
    let new = [(1, false), (2, true), (3, false), (4, false)];
    assert_eq!(unread(conversation_prefixes(&new, 5)), Some(2));
    assert_eq!(unread(conversation_prefixes(&new, 1)), Some(3));
}

#[test]
fn delivery_projection_distinguishes_each_outgoing_state() {
    assert_eq!(delivery_label(crate::model::Delivery::Pending), " · Queued");
    assert_eq!(delivery_label(crate::model::Delivery::Sent), " · Sent");
    assert_eq!(
        delivery_label(crate::model::Delivery::Delivered),
        " · Delivered"
    );
    assert_eq!(delivery_label(crate::model::Delivery::Read), " · Read");
    assert_eq!(delivery_label(crate::model::Delivery::Played), " · Played");
    assert_eq!(
        delivery_mark(crate::model::Delivery::Sent),
        ("✓", None, false)
    );
    assert!(!delivery_mark(crate::model::Delivery::Delivered).2);
    assert!(delivery_mark(crate::model::Delivery::Read).2);
    assert!(delivery_mark(crate::model::Delivery::Pending).1.is_some());
    assert!(delivery_mark(crate::model::Delivery::Failed).1.is_some());
    assert_eq!(
        delivery_mark(crate::model::Delivery::None),
        ("", None, false)
    );
    assert_eq!(delivery_label(crate::model::Delivery::Failed), " · Failed");
    assert_eq!(delivery_label(crate::model::Delivery::None), "");
}

#[test]
fn reaction_summary_aggregates_counts_and_marks_our_reaction() {
    let reactions = vec![
        crate::model::Reaction {
            sender: "a".into(),
            from_me: true,
            emoji: "👍".into(),
            count: None,
        },
        crate::model::Reaction {
            sender: "b".into(),
            from_me: false,
            emoji: "👍".into(),
            count: None,
        },
    ];

    assert_eq!(reaction_summary(&reactions), "\n👍 × 2 · You");
    let mut reactions = reactions;
    reactions.insert(
        0,
        crate::model::Reaction {
            sender: "c".into(),
            from_me: false,
            emoji: "😂".into(),
            count: None,
        },
    );
    reactions.push(crate::model::Reaction {
        sender: "d".into(),
        from_me: false,
        emoji: String::new(),
        count: None,
    });
    assert_eq!(
        reaction_counts(&reactions),
        [("😂".to_owned(), 1, false), ("👍".to_owned(), 2, true)]
    );
}

#[test]
fn crowded_reactions_keep_the_most_used_and_ours_in_view() {
    let counted = |amounts: &[usize], ours: Option<usize>| {
        amounts
            .iter()
            .enumerate()
            .map(|(index, amount)| (index.to_string(), *amount, ours == Some(index)))
            .collect::<Vec<_>>()
    };
    let split = |mut shown: Vec<(String, usize, bool)>| {
        let rest = split_off_rest(&mut shown);
        [shown, rest].map(|counts| {
            let emoji: Vec<_> = counts.into_iter().map(|(emoji, ..)| emoji).collect();
            emoji.join(" ")
        })
    };

    let fits = [1, 9, 3, 4, 5, 6, 7, 8];
    assert_eq!(split(counted(&fits, None)), ["0 1 2 3 4 5 6 7", ""]);

    let crowded = [1, 9, 3, 4, 5, 6, 7, 8, 2];
    assert_eq!(split(counted(&crowded, None)), ["1 7 6 5 4 3 2", "8 0"]);
    assert_eq!(split(counted(&crowded, Some(1))), ["1 7 6 5 4 3 2", "8 0"]);
    assert_eq!(split(counted(&crowded, Some(0))), ["1 7 6 5 4 3 0", "2 8"]);
}

#[test]
fn clipboard_texture_channels_become_straight_alpha_rgba() {
    let mut pixels = [0, 0, 128, 128, 200, 20, 10, 0];
    convert_premultiplied_bgra_to_rgba(&mut pixels);

    assert_eq!(&pixels[..4], &[255, 0, 0, 128]);
    assert_eq!(&pixels[4..], &[0, 0, 0, 0]);
}

#[test]
fn footer_notes_name_forwarded_and_edited_messages_only() {
    let mut message = grouping_message("m", "ana", false, 0);
    assert_eq!(footer_notes(&message), "");
    message.forwarded = true;
    assert_eq!(footer_notes(&message), "Forwarded ·");
    message.edited = true;
    assert_eq!(footer_notes(&message), "Forwarded · Edited ·");
    message.forwarded = false;
    assert_eq!(footer_notes(&message), "Edited ·");
}

#[test]
fn footer_notes_mark_view_once_media_first() {
    let mut message = grouping_message("m", "ana", false, 0);
    message.content = crate::model::Content::Image {
        caption: None,
        media: crate::model::Media {
            mime: "image/jpeg".into(),
            size: 1,
            width: None,
            height: None,
            path: None,
            state: crate::model::MediaState::Idle,
            view_once: true,
        },
    };
    assert_eq!(footer_notes(&message), "View once ·");
    message.forwarded = true;
    assert_eq!(footer_notes(&message), "View once · Forwarded ·");
}

fn star_of(row: &gtk::Box) -> gtk::Image {
    let mut child = row.first_child();
    while let Some(widget) = child {
        if let Ok(image) = widget.clone().downcast::<gtk::Image>() {
            return image;
        }
        child = widget.next_sibling();
    }
    panic!("footer has no star");
}

fn plain_row(message: crate::model::Message, starred: bool) -> MessageRow<()> {
    MessageRow {
        id: message.id.clone(),
        account: crate::account::AccountId::FIRST,
        separator: String::new(),
        unread_divider: false,
        sender: "ana".into(),
        sender_class: "zaptide-sender-blue",
        avatar: None,
        quote: String::new(),
        body: String::new(),
        mentions: Vec::new(),
        notes: String::new(),
        clock: "11:13".into(),
        starred,
        accessible_label: String::new(),
        show_sender: true,
        show_timestamp: true,
        pointer_sender: (),
        message,
        album: Vec::new(),
        collapsed: false,
        audio: None,
        audio_registry: Default::default(),
        sticker_sound: None,
        sticker_sound_registry: Default::default(),
        selected: None,
        hd: None,
        upload: None,
    }
}

#[test]
fn a_row_redraws_when_only_its_star_changes() {
    let plain = plain_row(grouping_message("a", "ana", false, 0), false);
    let starred = plain_row(grouping_message("a", "ana", false, 0), true);
    assert!(plain.renders_like(&plain_row(grouping_message("a", "ana", false, 0), false)));
    assert!(!plain.renders_like(&starred));
    assert!(!starred.renders_like(&plain));
}

#[test]
fn starring_one_message_rebinds_only_its_row() {
    let before = [
        plain_row(grouping_message("a", "ana", false, 0), false),
        plain_row(grouping_message("b", "ana", false, 1), false),
        plain_row(grouping_message("c", "ana", false, 2), false),
    ];
    let after = [
        plain_row(grouping_message("a", "ana", false, 0), false),
        plain_row(grouping_message("b", "ana", false, 1), true),
        plain_row(grouping_message("c", "ana", false, 2), false),
    ];
    let span = changed_span(before.len(), &after, |position, row| {
        before[position].renders_like(row)
    });
    assert_eq!(span, (1, 1, 1));
    let unchanged = changed_span(before.len(), &before, |position, row| {
        before[position].renders_like(row)
    });
    assert_eq!(unchanged, (3, 0, 0));
}

#[test]
fn accessible_label_announces_the_star_before_the_delivery_state() {
    assert_eq!(
        accessible_label("", "Ana", "hi", "11:13", None, " · Read"),
        "Ana: hi · 11:13 · Read"
    );
    assert_eq!(
        accessible_label("", "Ana", "hi", "11:13", Some("Starred"), " · Read"),
        "Ana: hi · 11:13 · Starred · Read"
    );
}

#[test]
fn only_a_star_the_user_just_added_is_confirmed_with_a_toast() {
    assert!(stars::confirms_starring(true, true, true));
    assert!(
        !stars::confirms_starring(true, true, false),
        "synced from the phone"
    );
    assert!(!stars::confirms_starring(true, false, true), "unstarring");
    assert!(
        !stars::confirms_starring(false, true, true),
        "already starred"
    );
}

/// Run under a display: `cargo test starred_indicator -- --ignored`.
#[test]
#[ignore = "needs a display"]
fn starred_indicator_sits_before_the_time_and_follows_the_star() {
    gtk::init().expect("display");
    let footer = FooterLabels::new();
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    footer.append_to(&row);
    let star = star_of(&row);

    footer.set("", "11:13", false);
    assert!(!star.is_visible());
    footer.set("", "11:13", true);
    assert!(star.is_visible());
    assert_eq!(star.icon_name().as_deref(), Some("starred-symbolic"));
    assert_eq!(star.tooltip_text().as_deref(), Some("Starred"));
    assert_eq!(
        star.next_sibling()
            .and_downcast::<gtk::Label>()
            .map(|clock| clock.label().to_string())
            .as_deref(),
        Some("11:13")
    );
    footer.set("Edited ·", "11:13", false);
    assert!(!star.is_visible());
}

/// Appends a row to a real list view and samples its opacity frame by frame.
/// Run under a display: `.github/tests/run-wayland cargo test arriving_row -- --ignored --nocapture`.
#[test]
#[ignore = "needs a display"]
fn arriving_row_fades_in_on_first_bind() {
    use crate::application::list_view::{ListRowItem, TypedListView};
    use std::time::{Duration, Instant};

    struct Probe(String);
    impl ListRowItem for Probe {
        type Root = gtk::Box;
        type Widgets = ();
        fn setup(_item: &gtk::ListItem) -> (gtk::Box, ()) {
            let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
            root.set_height_request(40);
            (root, ())
        }
        fn bind(&mut self, _widgets: &mut (), root: &mut gtk::Box) {
            root.set_widget_name(&self.0);
            fade_in_if_arriving(root, &self.0);
        }
    }

    gtk::init().expect("display");
    adw::init().expect("libadwaita");
    // `REDUCED_MOTION=1` switches animations off and expects no fade.
    let reduced = std::env::var_os("REDUCED_MOTION").is_some_and(|value| !value.is_empty());
    if reduced && let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_enable_animations(false);
    }
    let context = gtk::glib::MainContext::default();
    let spin = |duration: Duration, mut each: Box<dyn FnMut()>| {
        let end = Instant::now() + duration;
        while Instant::now() < end {
            context.iteration(false);
            each();
            std::thread::sleep(Duration::from_millis(2));
        }
    };

    let mut list = TypedListView::<Probe, gtk::NoSelection>::new();
    list.extend_from_iter((0..5).map(|i| Probe(format!("m{i}"))));
    let window = gtk::Window::builder()
        .default_width(300)
        .default_height(400)
        .child(&list.view)
        .build();
    window.present();
    spin(Duration::from_millis(400), Box::new(|| {}));

    mark_arriving("new".into());
    list.append(Probe("new".into()));
    let samples = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(u128, f64)>::new()));
    let start = Instant::now();
    let view = list.view.clone();
    let log = samples.clone();
    spin(
        Duration::from_millis(500),
        Box::new(move || {
            let mut child = view.first_child();
            while let Some(current) = child {
                if let Some(root) = current.first_child()
                    && root.widget_name() == "new"
                {
                    log.borrow_mut()
                        .push((start.elapsed().as_millis(), root.opacity()));
                }
                child = current.next_sibling();
            }
        }),
    );
    let samples = samples.borrow();
    let line = samples
        .iter()
        .step_by(8)
        .map(|(ms, opacity)| format!("{ms}ms:{opacity:.2}"))
        .collect::<Vec<_>>()
        .join(" ");
    println!("new row opacity: {line}");
    assert!(!samples.is_empty(), "new row was never bound");
    assert_eq!(
        samples.iter().any(|(_, opacity)| *opacity < 1.0),
        !reduced,
        "unexpected fade behaviour: {line}"
    );
    assert_eq!(samples.last().map(|(_, opacity)| *opacity), Some(1.0));
}

/// Synthetic timings for the hot paths behind a long conversation and a
/// large chat list. Run with `cargo test --release bench_synthetic -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark"]
fn bench_synthetic() {
    use std::time::Instant;
    let time = |label: &str, run: &mut dyn FnMut()| {
        let start = Instant::now();
        for _ in 0..20 {
            run();
        }
        println!("{label}: {:?} per run", start.elapsed() / 20);
    };

    let messages = (0..2000)
        .map(|i| {
            let from_me = i % 3 == 0;
            grouping_message(
                &format!("m{i}"),
                if from_me { "me" } else { "them" },
                from_me,
                1_700_000_000 + i * 90,
            )
        })
        .collect::<Vec<_>>();
    let contacts = std::collections::HashMap::new();
    let timeline = messages
        .iter()
        .map(|message| (message.timestamp, message.from_me))
        .collect::<Vec<_>>();
    time("2000 messages: prefixes", &mut || {
        std::hint::black_box(conversation_prefixes(&timeline, 5));
    });
    time("2000 messages: group boundaries", &mut || {
        std::hint::black_box(message_group_boundaries(&messages));
    });
    let separated = vec![false; messages.len()];
    time("2000 messages: album roles", &mut || {
        std::hint::black_box(album_roles(&messages, &separated));
    });
    time("2000 messages: clone snapshots", &mut || {
        std::hint::black_box(messages.clone());
    });
    time("2000 messages: transcript rows", &mut || {
        let rows = messages
            .iter()
            .map(|message| transcript_row(message, &contacts))
            .collect::<Vec<_>>();
        std::hint::black_box(rows);
    });

    let ids = messages.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
    let snapshots = messages
        .iter()
        .map(|m| (m.id.clone(), ()))
        .collect::<std::collections::HashMap<_, _>>();
    let page = (0..50).map(|i| format!("m{}", i * 40)).collect::<Vec<_>>();
    time("page dedupe, linear scan (old)", &mut || {
        let kept = page
            .iter()
            .filter(|id| !ids.iter().any(|known| known == *id))
            .count();
        std::hint::black_box(kept);
    });
    time("page dedupe, map lookup (new)", &mut || {
        let kept = page
            .iter()
            .filter(|id| !snapshots.contains_key(*id))
            .count();
        std::hint::black_box(kept);
    });

    let chats = (0..10_000)
        .map(|i| {
            let mut chat =
                crate::model::Chat::new(format!("c{i}@s.whatsapp.net"), format!("Chat {i}"));
            chat.last_activity = 1_700_000_000 - i;
            chat
        })
        .collect::<Vec<_>>();
    let mut projection = crate::native_chat_list::ChatListProjection::default();
    time("10000 chats: replace snapshot", &mut || {
        projection.replace_snapshot(chats.clone());
    });
    time("10000 chats: visible", &mut || {
        std::hint::black_box(projection.visible().count());
    });
    projection.set_query("chat 99");
    time("10000 chats: visible with search", &mut || {
        std::hint::black_box(projection.visible().count());
    });
}

#[test]
fn translucent_sidebar_requires_linked_expanded_layout() {
    let enabled = crate::settings::Settings {
        translucent_sidebar: true,
        ..Default::default()
    };
    assert!(!translucent_sidebar_active(&enabled, false, false));
    assert!(!translucent_sidebar_active(&enabled, true, true));
    assert!(translucent_sidebar_active(&enabled, true, false));
    let disabled = crate::settings::Settings::default();
    assert!(!translucent_sidebar_active(&disabled, true, false));
}

#[test]
fn transcript_correlation_rejects_stale_pages_and_completion_after_refresh() {
    let mut requests = super::TranscriptRequests::default();
    let first = requests.reload();
    let old_older = requests.older(true);
    let refreshed = requests.reload();
    let mut complete = false;
    let mut loading = false;
    assert!(!requests.messages(true, Some(first), false, true, &mut complete, &mut loading));
    assert!(!requests.messages(
        true,
        Some(old_older),
        true,
        true,
        &mut complete,
        &mut loading
    ));
    assert!(requests.messages(
        true,
        Some(refreshed),
        false,
        true,
        &mut complete,
        &mut loading
    ));
    let new_older = requests.older(true);
    loading = true;
    assert!(!requests.older_fetched(true, old_older, false, &mut complete, &mut loading));
    assert!(complete && loading);
    assert!(!requests.messages(
        true,
        Some(old_older),
        true,
        false,
        &mut complete,
        &mut loading
    ));
    assert!(complete && loading);
    assert!(requests.messages(
        true,
        Some(new_older),
        true,
        false,
        &mut complete,
        &mut loading
    ));
    assert!(!complete && loading);
    assert!(requests.older_fetched(true, new_older, false, &mut complete, &mut loading));
    assert!(complete && !loading);
}

#[test]
fn transcript_correlation_same_chat_reload_and_account_switch() {
    let mut requests = super::TranscriptRequests::default();
    let before_switch = requests.reload();
    let after_switch = requests.reload();
    let mut complete = false;
    let mut loading = true;
    assert!(!requests.messages(
        false,
        Some(before_switch),
        false,
        true,
        &mut complete,
        &mut loading
    ));
    assert!(!requests.messages(
        true,
        Some(before_switch),
        false,
        true,
        &mut complete,
        &mut loading
    ));
    assert!(!complete && loading);
    assert!(requests.messages(
        true,
        Some(after_switch),
        false,
        true,
        &mut complete,
        &mut loading
    ));
    assert!(complete && !loading);
    assert!(requests.messages(true, None, false, false, &mut complete, &mut loading));
    assert!(!complete);
}
#[test]
fn whatsapp_links_decode_text_and_require_a_valid_destination_or_message() {
    use super::whatsapp_link::{WhatsAppLink, parse};

    assert_eq!(
        parse("whatsapp://send?phone=12025550137&text=Hello%20world%0A%F0%9F%91%8B"),
        Some(WhatsAppLink {
            phone: Some("12025550137".into()),
            text: Some("Hello world\n👋".into()),
        })
    );
    assert_eq!(
        parse("whatsapp://send?text=Hello+world"),
        Some(WhatsAppLink {
            phone: None,
            text: Some("Hello world".into()),
        })
    );
    for link in [
        "whatsapp://join?code=abc",
        "https://example.com/send?text=hello",
        "whatsapp://send",
        "whatsapp://send?phone=not-a-phone&text=hello",
        "whatsapp://send?phone=12025550137&phone=12025550138",
        "whatsapp://send?text=hello%00world",
    ] {
        assert_eq!(parse(link), None, "{link}");
    }
}

/// The tray, a relaunch and an opened link bring the window back. A click
/// right after minimising, before Mutter marks the window suspended three
/// seconds later, must bring it back too, here without the activation token a
/// real tray host may send.
#[test]
#[ignore = "requires an isolated graphical process"]
fn tray_relaunch_and_links_bring_the_window_back() {
    use crate::native_tray::{TrayAction, TrayRequest};
    use std::time::{Duration, Instant};

    fn wait_until(mut ready: impl FnMut() -> bool, failure: &str) {
        let context = gtk::glib::MainContext::default();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready() {
            assert!(Instant::now() < deadline, "{failure}");
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    let data = tempfile::tempdir().expect("private fixture");
    let gtk_app = adw::Application::builder()
        .application_id("dev.luminusos.ZapTide.WindowFixture")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    // As in `run`: GApplication reads its flags when registering.
    install_activate_handler(gtk_app.upcast_ref());
    install_link_open_handler(gtk_app.upcast_ref());
    gtk_app
        .register(None::<&gtk::gio::Cancellable>)
        .expect("register fixture");
    let (mut backend, _events) = Backend::detached();
    let mut commands = backend.capture_commands();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::launch(
        &gtk_app,
        Init {
            dirs: AppDirs::under(data.path()),
        },
    );
    let window = app.widget().clone();
    gtk_app.add_window(&window);
    let tray = |action| {
        app.emit(Input::Tray(TrayRequest {
            action,
            activation_token: None,
        }))
    };

    // Headless Mutter focuses a window only on request.
    const TITLE: &str = "ZapTide Window Fixture";
    window.set_title(Some(TITLE));
    let focus = |failure: &str| {
        wait_until(|| window.is_mapped(), failure);
        if std::env::var_os("ZAPTIDE_TEST_PRIVATE_WAYLAND").is_some() {
            crate::wayland_input(&["focus", TITLE]);
        }
        wait_until(|| window.is_active(), failure);
    };

    window.present();
    focus("the window never got focus");
    tray(TrayAction::ToggleWindow);
    wait_until(|| !window.is_visible(), "the tray did not hide the window");
    tray(TrayAction::ToggleWindow);
    focus("the tray did not show the window");

    window.minimize();
    wait_until(|| !window.is_active(), "the minimised window kept focus");
    tray(TrayAction::ToggleWindow);
    wait_until(
        || window.is_visible() && window.is_mapped() && !window.is_suspended(),
        "the tray did not bring back the minimised window",
    );
    // GTK minimised a window mapped anew again, which Mutter reports only
    // three seconds later.
    let later = Instant::now() + Duration::from_secs(4);
    wait_until(|| Instant::now() > later, "unreachable");
    assert!(!window.is_suspended(), "the window was minimised again");

    // Focus moved to another window, so the compositor may now map the
    // window without focusing it.
    let shown = || window.is_visible() && window.is_mapped();
    window.set_visible(false);
    wait_until(|| !window.is_mapped(), "the window was not hidden");
    gtk_app.activate();
    wait_until(shown, "relaunching did not show the window");

    focus("the window did not receive focus before opening a link");
    window.minimize();
    wait_until(|| window.is_suspended(), "the window was not minimised");
    gtk_app.open(
        &[gtk::gio::File::for_uri("whatsapp://send?text=Hello+world")],
        "",
    );
    wait_until(
        || shown() && !window.is_suspended(),
        "opening a link did not restore the minimised window",
    );
    let later = Instant::now() + Duration::from_secs(4);
    wait_until(|| Instant::now() > later, "unreachable");
    assert!(!window.is_suspended(), "the window was minimised again");
    wait_until(
        || {
            matches!(
                commands.try_recv(),
                Ok(crate::backend::Command::SaveSharedLink(uri, _)) if uri.contains("Hello")
            )
        },
        "the opened link was not saved",
    );
}
