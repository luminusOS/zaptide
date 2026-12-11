use super::*;

#[test]
#[ignore = "needs a display"]
fn whatsapp_link_opens_existing_chat_with_decoded_unsent_text() {
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.LinkFixture");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let notifier = app.model().notifier.clone();
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    send_event(
        &events,
        &notifier,
        Event::Chats(vec![crate::model::Chat::new(
            "12025550137@s.whatsapp.net".into(),
            "Synthetic contact".into(),
        )]),
    );
    wait_until("chat snapshot", || app.model().chat_snapshots.len() == 1);
    app.emit(Input::OpenWhatsAppLink(
        "whatsapp://send?phone=12025550137&text=Hello%20world".into(),
    ));
    wait_until("link draft", || app.model().draft == "Hello world");
    assert_eq!(
        app.model().open_chat.active_chat.as_deref(),
        Some("12025550137@s.whatsapp.net")
    );
}

#[test]
#[ignore = "needs a display"]
fn whatsapp_link_asks_before_changing_an_existing_draft() {
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.LinkDraftFixture");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let notifier = app.model().notifier.clone();
    app.widget().present();
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    send_event(
        &events,
        &notifier,
        Event::Chats(vec![crate::model::Chat::new(
            "12025550137@s.whatsapp.net".into(),
            "Synthetic contact".into(),
        )]),
    );
    wait_until("chat snapshot", || app.model().chat_snapshots.len() == 1);
    app.emit(Input::OpenChatId("12025550137@s.whatsapp.net".into()));
    wait_until("chat opened", || {
        app.model().open_chat.active_chat.as_deref() == Some("12025550137@s.whatsapp.net")
    });
    app.model().composer_buffer.set_text("Existing draft");
    wait_until("existing draft", || app.model().draft == "Existing draft");
    app.emit(Input::OpenWhatsAppLink(
        "whatsapp://send?phone=12025550137&text=Shared".into(),
    ));
    wait_until("draft conflict dialog", || {
        app.widget().visible_dialog().is_some()
    });
    let buffer = app.model().composer_buffer.clone();
    assert_eq!(
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), false),
        "Existing draft"
    );
    let dialog = app
        .widget()
        .visible_dialog()
        .unwrap()
        .downcast::<adw::AlertDialog>()
        .unwrap();
    dialog.emit_by_name::<()>("response", &[&"append"]);
    wait_until("appended text", || {
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), false) == "Existing draft\nShared"
    });
}
