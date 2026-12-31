use super::*;

fn settle() {
    let context = gtk::glib::MainContext::default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    while std::time::Instant::now() < deadline {
        context.iteration(false);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

fn message(chat: &str, index: i64) -> crate::model::Message {
    let mut message = tests::grouping_message(
        &format!("history-{index}"),
        "Synthetic sender",
        index % 2 == 0,
        1_700_000_000 + index * 60,
    );
    message.chat = chat.into();
    message.content = crate::model::Content::text(
        "Synthetic pagination fixture\n".repeat((index.rem_euclid(5) + 1) as usize),
    );
    message
}

#[test]
#[ignore = "requires an isolated graphical process"]
fn channel_refresh_merges_cached_and_remote_posts_in_order() {
    let data = tempfile::tempdir().unwrap();
    let gtk_app = test_app("dev.luminusos.ZapTide.ChannelFixture");
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::launch(
        &gtk_app,
        Init {
            dirs: AppDirs::under(data.path()),
        },
    );
    let notifier = app.model().notifier.clone();
    let send = |event| {
        events.send(event).unwrap();
        crate::backend::Wake::wake(&notifier);
        settle();
    };
    app.widget().present();
    let id = "123@newsletter";
    let mut channel = crate::model::Chat::new(id.into(), "Synthetic news".into());
    channel.channel = Some(crate::model::ChannelInfo::default());
    channel.unread = 1;
    send(Event::Link(LinkStatus::Connected));
    send(Event::Chats(vec![channel]));
    assert!(app.model().chat_ids.is_empty());
    assert_eq!(app.model().channel_unread_count(), 1);
    app.emit(Input::ShowStatus(true));
    app.emit(Input::OpenChannel(id.into()));
    settle();
    assert!(app.model().status_ui.tab);
    assert!(app.model().channel_read_only());
    let request = app.model().transcript_requests.initial;
    assert!(request.is_some());
    let page = |request, messages| {
        send(Event::Messages {
            chat: id.into(),
            messages,
            keep_states: vec![],
            older: false,
            complete: true,
            request,
        });
    };
    page(request, vec![message(id, 2)]);
    assert!(app.model().older_messages_exhausted());
    let mut edited = message(id, 2);
    edited.edited = true;
    edited.content = crate::model::Content::text("Updated".to_owned());
    page(None, vec![message(id, 1), edited, message(id, 3)]);
    page(request, vec![message(id, 4)]);
    let model = app.model();
    assert_eq!(
        model.open_chat.message_ids,
        ["history-1", "history-2", "history-3"]
    );
    assert!(model.open_chat.message_snapshots["history-2"].edited);
}

#[test]
#[ignore = "requires an isolated graphical process"]
fn keep_metadata_stays_with_the_current_transcript_request() {
    let data = tempfile::tempdir().expect("private fixture");
    let gtk_app = test_app("dev.luminusos.ZapTide.KeepFixture");
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::launch(
        &gtk_app,
        Init {
            dirs: AppDirs::under(data.path()),
        },
    );
    let notifier = app.model().notifier.clone();
    let send = |event| {
        events.send(event).expect("fixture event");
        crate::backend::Wake::wake(&notifier);
        settle();
    };
    let account = app.model().active_account;
    let a = "keep-first@s.whatsapp.net";
    let b = "keep-second@s.whatsapp.net";
    let id = message(a, 1).id;
    let page = |chat: &str, request, kept: bool| {
        send(Event::Messages {
            chat: chat.into(),
            messages: vec![message(chat, 1)],
            keep_states: if kept {
                vec![(id.clone(), i64::MAX, true)]
            } else {
                Vec::new()
            },
            older: false,
            complete: true,
            request,
        });
    };
    send(Event::Link(LinkStatus::Connected));
    send(Event::Chats(vec![
        crate::model::Chat::new(a.into(), "First".into()),
        crate::model::Chat::new(b.into(), "Second".into()),
    ]));
    let select = |chat: &str| {
        app.emit(Input::SelectChat(account, chat.into()));
        settle();
        app.model().transcript_requests.initial
    };
    let first_request = select(a);
    assert!(first_request.is_some());
    page(a, first_request, true);
    assert!(app.model().open_chat.kept.contains(&id));

    let has_keep_metadata = || {
        let model = app.model();
        model.open_chat.kept.contains(&id) || model.open_chat.keepable.contains_key(&id)
    };

    page(b, select(b), false);
    let leaked_to_b = has_keep_metadata();

    let current_request = select(a);
    assert_ne!(first_request, current_request);
    page(a, first_request, true);
    assert_eq!(app.model().transcript_requests.initial, current_request);
    let leaked_before_current = has_keep_metadata();
    page(a, current_request, false);
    page(a, first_request, true);
    let leaked_from_stale = has_keep_metadata();
    page(b, None, true);
    let leaked_from_inactive_live = has_keep_metadata();

    assert_eq!(
        (
            leaked_to_b,
            leaked_before_current,
            leaked_from_stale,
            leaked_from_inactive_live,
        ),
        (false, false, false, false)
    );
}

#[test]
#[ignore = "requires an isolated graphical process"]
fn final_history_page_preserves_reading_position_and_rejects_stale_clicks() {
    let data = tempfile::tempdir().expect("private fixture");
    let gtk_app = test_app("org.luminusos.ZapTide.HistoryFixture");
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::launch(
        &gtk_app,
        Init {
            dirs: AppDirs::under(data.path()),
        },
    );
    let notifier = app.model().notifier.clone();
    let send = |event| {
        events.send(event).expect("fixture event");
        crate::backend::Wake::wake(&notifier);
        settle();
    };
    let window = app.widget().clone();
    window.present();
    let account = app.model().active_account;
    let chat = "history-fixture@s.whatsapp.net";
    let other = "other-fixture@s.whatsapp.net";
    let mut notices = crate::model::Chat::new(other.into(), "Synthetic notices".into());
    notices.read_only = true;
    send(Event::Link(LinkStatus::Connected));
    send(Event::Chats(vec![
        crate::model::Chat::new(chat.into(), "Synthetic history".into()),
        notices,
    ]));
    app.emit(Input::SelectChat(account, chat.into()));
    settle();
    let request = app.model().transcript_requests.initial;
    send(Event::Messages {
        chat: chat.into(),
        messages: (60..120).map(|index| message(chat, index)).collect(),
        keep_states: Vec::new(),
        older: false,
        complete: false,
        request,
    });
    let view = app.model().messages.view.clone();
    let scroller = view
        .ancestor(gtk::ScrolledWindow::static_type())
        .and_downcast::<gtk::ScrolledWindow>()
        .expect("message scroller");
    scroller.vadjustment().set_value(0.0);
    settle();
    let height = scroller.height();
    let (id, offset) = motion::reading_anchor(&view, &app.model().open_chat.message_ids)
        .expect("visible message before pagination");
    let epoch = app.model().transcript_requests.next;
    app.emit(Input::LoadOlder(epoch));
    settle();
    assert!(app.model().loading_older);
    let request = app.model().transcript_requests.older;
    // Two messages of one second, whose ids sort against the archive's order.
    let mut page: Vec<_> = (0..60).map(|index| message(chat, index)).collect();
    page[0].id = "history-z".into();
    page[1].timestamp = page[0].timestamp;
    let first = (page[0].timestamp, page[0].id.clone());
    send(Event::Messages {
        chat: chat.into(),
        messages: page,
        keep_states: Vec::new(),
        older: true,
        complete: true,
        request,
    });
    // Restoring the reading position can take up to 16 frames on a busy display.
    sidebar_runtime_tests::wait_for_frames(&window, 16);
    let restored = motion::reading_anchor(&view, std::slice::from_ref(&id))
        .expect("same message visible after final page");
    assert_eq!(restored.0, id);
    assert!(
        (restored.1 - offset).abs() <= 1.0,
        "before={offset}, after={restored:?}"
    );
    assert_eq!(scroller.height(), height);
    assert!(app.model().history_complete);
    assert!(!app.model().loading_older);
    assert_eq!(app.model().open_chat.message_ids.len(), 120);
    settle();
    let settled =
        motion::reading_anchor(&view, std::slice::from_ref(&id)).expect("settled message");
    assert!((settled.1 - offset).abs() <= 1.0);

    assert_eq!(app.model().recent_messages_pending, 0);
    let upload = message(chat, 122);
    send(Event::UploadStarted {
        row: Box::new(upload.clone()),
    });
    assert_eq!(app.model().recent_messages_pending, 0);
    for (ids, pending) in [(vec![119, 120, 121, 121, 123], 2), (vec![123, 125], 3)] {
        send(Event::Messages {
            chat: chat.into(),
            messages: ids.into_iter().map(|index| message(chat, index)).collect(),
            keep_states: Vec::new(),
            older: false,
            complete: true,
            request: None,
        });
        assert_eq!(app.model().recent_messages_pending, pending);
    }
    send(Event::UploadEnded {
        chat: chat.into(),
        id: upload.id,
    });
    window.set_default_size(1500, 650);
    settle();
    let actions = app.model().shell.conversation_actions();
    assert_eq!(actions.width(), scroller.width());
    assert!((view.width() - actions.width()).abs() <= 1);
    assert_eq!(app.model().recent_messages_pending, 3);
    transcript_view::tests::capture_history_fixture(window.upcast_ref(), "new-messages");
    app.emit(Input::ScrollToRecentMessages);
    settle();
    let adjustment = scroller.vadjustment();
    assert!((adjustment.upper() - adjustment.page_size() - adjustment.value()).abs() < 2.0);
    assert_eq!(app.model().recent_messages_pending, 0);
    app.emit(Input::StartSelection);
    settle();
    assert_eq!(actions.visible_child_name().as_deref(), Some("selection"));
    assert!(!app.model().composer_view.text_view().is_mapped());
    app.emit(Input::CancelSelection);
    settle();
    assert_eq!(actions.visible_child_name().as_deref(), Some("compose"));
    assert!(app.model().composer_view.text_view().is_mapped());

    assert_eq!(app.model().older_boundary(false), Some(first.clone()));
    assert_eq!(app.model().older_boundary(true), Some(first.clone()));
    // An entry older than all others arrives last and stands at the end.
    let late = message(chat, -5);
    let oldest = (late.timestamp, late.id.clone());
    send(Event::Messages {
        chat: chat.into(),
        messages: vec![late],
        keep_states: Vec::new(),
        older: false,
        complete: true,
        request: None,
    });
    assert_eq!(app.model().older_boundary(false), Some(first));
    assert_eq!(app.model().older_boundary(true), Some(oldest));
    // The archive is exhausted, but the phone may still hold older messages.
    let ask = || {
        let epoch = app.model().transcript_requests.next;
        app.emit(Input::LoadOlder(epoch));
        settle();
        app.model().transcript_requests.older.expect("request")
    };
    let empty_page = |request| {
        send(Event::Messages {
            chat: chat.into(),
            messages: Vec::new(),
            keep_states: Vec::new(),
            older: true,
            complete: true,
            request: Some(request),
        });
    };
    let answer = |request, more| {
        send(Event::OlderFetched {
            chat: chat.into(),
            more,
            request,
        });
    };
    let offered = || app.model().transcript_view.offers_older();
    assert!(offered(), "the phone was not asked yet");
    let request = ask();
    assert!(app.model().transcript_requests.older_phone);
    answer(request, true);
    assert!(offered());
    // One click passes an archive page with nothing left on to the phone.
    let archive_request = ask();
    assert!(!app.model().transcript_requests.older_phone);
    empty_page(archive_request);
    let request = app.model().transcript_requests.older.expect("request");
    assert_ne!(request, archive_request);
    assert!(app.model().transcript_requests.older_phone);
    assert!(app.model().loading_older);
    answer(request, false);
    assert!(!offered());
    assert!(!app.model().loading_older);

    let stale_epoch = app.model().transcript_requests.next;
    app.emit(Input::SelectChat(account, other.into()));
    app.emit(Input::LoadOlder(stale_epoch));
    settle();
    assert_eq!(app.model().open_chat.active_chat.as_deref(), Some(other));
    assert_eq!(actions.visible_child_name().as_deref(), Some("read-only"));
    assert!(!app.model().composer_view.text_view().is_mapped());
    assert!(app.model().transcript_requests.older.is_none());
    assert!(!app.model().loading_older);
    window.close();
}
