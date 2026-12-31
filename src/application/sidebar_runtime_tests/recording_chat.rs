use super::*;

#[test]
#[ignore = "needs a display"]
fn a_recording_never_follows_the_person_into_another_chat() {
    let data = tempfile::tempdir().unwrap();
    let gtk_app = test_app("dev.luminusos.ZapTide.RecordingChatFixture");
    let (backend, events, mut commands) = Backend::detached_with_commands();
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
    let first = "15550000101@s.whatsapp.net";
    let second = "15550000102@s.whatsapp.net";
    send(Event::Link(LinkStatus::Connected));
    send(Event::Chats(
        [first, second]
            .map(|id| crate::model::Chat::new(id.into(), "Synthetic chat".into()))
            .into(),
    ));
    wait_until("the chats", || !app.model().chat_snapshots.is_empty());
    let open = |chat: &str| {
        app.emit(Input::SelectChat(account, chat.into()));
        wait_until("the chat", || {
            app.model().open_chat.active_chat.as_deref() == Some(chat)
        });
        wait_for_frames(&window, 3);
    };
    let record = || {
        app.state()
            .get_mut()
            .model
            .audio
            .media
            .start_test_recording("audiotestsrc is-live=true");
        wait_until("recorded sound", || {
            !app.model().audio.media.recording_levels().is_empty()
        });
    };

    open(first);
    record();
    open(first);
    assert!(
        app.model().recording_active(),
        "opening the same chat again keeps the recording"
    );
    open(second);
    assert!(!app.model().recording_active());
    app.emit(Input::Recording(crate::native_voice::RecordingIntent::Send));
    wait_for_frames(&window, 3);

    record();
    app.state().get_mut().model.leave_screen();
    assert!(
        !app.model().recording_active(),
        "switching accounts ends the recording"
    );
    while let Ok(command) = commands.try_recv() {
        assert!(!matches!(
            command,
            crate::backend::Command::SendVoice { .. }
        ));
    }
    window.close();
}
