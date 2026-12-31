use super::*;

const CHAT: &str = "15550000101@s.whatsapp.net";

#[test]
#[ignore = "needs a display"]
fn unsent_text_returns_and_sent_text_does_not() {
    let data = tempfile::tempdir().unwrap();
    let gtk_app = test_app("dev.luminusos.ZapTide.AttachmentCaptionFixture");
    let (backend, events, _commands) = Backend::detached_with_commands();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::launch(
        &gtk_app,
        Init {
            dirs: AppDirs::under(data.path()),
        },
    );
    let window = app.widget().clone();
    window.present();
    let notifier = app.model().notifier.clone();
    let send = |event| send_event(&events, &notifier, event);
    let account = app.model().active_account;
    send(Event::Link(LinkStatus::Connected));
    send(Event::Chats(vec![crate::model::Chat::new(
        CHAT.into(),
        "Synthetic chat".into(),
    )]));
    wait_until("the chats", || !app.model().chat_snapshots.is_empty());
    app.emit(Input::SelectChat(account, CHAT.into()));
    wait_until("the chat", || {
        app.model().open_chat.active_chat.as_deref() == Some(CHAT)
    });

    // Whether the caption went out, whether the last file did, and what is left.
    for (caption_sent, last_sent, draft) in [
        (Some(false), true, "typed text"),
        (Some(true), true, ""),
        (Some(true), false, ""),
        (None, false, "typed text"),
    ] {
        let files = ["photo.jpg", "song.mp3"].map(|name| data.path().join(name));
        app.emit(Input::AttachmentsPicked {
            chat: CHAT.into(),
            paths: files.to_vec(),
            documents: false,
        });
        wait_until("staged files", || {
            app.model().pending_attachments.contains_key(CHAT)
        });
        app.emit(Input::SendText {
            text: "typed text".into(),
            link_preview: None,
        });
        wait_until("a started send", || app.model().pending_send.is_some());
        // Every delivered message reports itself, the caption included.
        send(Event::Sent {
            chat: CHAT.into(),
            success: true,
        });
        let total = files.len();
        for (index, path) in files.into_iter().enumerate() {
            // An earlier send, left behind by an account switch, reports late.
            for sent in [true, false] {
                send(Event::AttachmentCaption {
                    chat: CHAT.into(),
                    path: data.path().join("earlier.mp3"),
                    sent,
                });
            }
            if index + 1 == total
                && let Some(sent) = caption_sent
            {
                send(Event::AttachmentCaption {
                    chat: CHAT.into(),
                    path: path.clone(),
                    sent,
                });
            }
            assert!(app.model().pending_send.is_some());
            send(Event::AttachmentCompleted {
                chat: CHAT.into(),
                batch: 1,
                index,
                total,
                path,
                success: index + 1 < total || last_sent,
            });
        }
        wait_until("a finished send", || app.model().pending_send.is_none());
        assert_eq!(app.model().draft, draft, "{caption_sent:?} {last_sent}");
        assert_eq!(
            app.model().pending_attachments.contains_key(CHAT),
            !last_sent,
            "only a failed file is staged again"
        );
        let mut state = app.state().get_mut();
        state.model.pending_attachments.clear();
        state.model.composer_buffer.set_text("");
        drop(state);
        wait_for_frames(&window, 3);
    }
    window.close();
}
