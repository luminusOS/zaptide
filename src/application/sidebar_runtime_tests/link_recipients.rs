use super::*;

#[test]
#[ignore = "needs a display"]
fn whatsapp_link_without_number_asks_for_a_chat() {
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.LinkRecipientFixture");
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
    app.emit(Input::OpenWhatsAppLink(
        "whatsapp://send?text=Shared".into(),
    ));
    wait_until("recipient picker", || {
        app.widget().visible_dialog().is_some()
    });
    app.widget().visible_dialog().unwrap().close();
    wait_until("picker closed", || !app.model().link_picker_open);
    assert_eq!(app.model().pending_link_recipients.len(), 1);
    app.emit(Input::ReviewLinkText);
    wait_until("recipient picker reopened", || app.model().link_picker_open);
    let account = app.model().active_account;
    app.emit(Input::LinkRecipientChosen(
        account,
        "12025550137@s.whatsapp.net".into(),
    ));
    wait_until("shared text", || app.model().draft == "Shared");
}

#[test]
#[ignore = "needs a display"]
fn whatsapp_link_retries_an_inconclusive_number_check() {
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.LinkLookupFixture");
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
    send_event(&events, &notifier, Event::Chats(Vec::new()));
    app.emit(Input::OpenWhatsAppLink(
        "whatsapp://send?phone=12025550137&text=Shared".into(),
    ));
    wait_until("lookup requested", || app.model().link_lookup.is_some());
    let request = app.model().link_lookup.as_ref().unwrap().0;
    send_event(
        &events,
        &notifier,
        Event::LinkPhoneChecked {
            phone: "12025550137".into(),
            request,
            status: crate::backend::LinkPhoneStatus::Uncertain,
        },
    );
    wait_until("retry dialog", || app.widget().visible_dialog().is_some());
    app.widget()
        .visible_dialog()
        .unwrap()
        .downcast::<adw::AlertDialog>()
        .unwrap()
        .emit_by_name::<()>("response", &[&"retry"]);
    wait_until("retry requested", || {
        app.model()
            .link_lookup
            .as_ref()
            .is_some_and(|lookup| lookup.0 != request)
    });
    let request = app.model().link_lookup.as_ref().unwrap().0;
    send_event(
        &events,
        &notifier,
        Event::LinkPhoneChecked {
            phone: "12025550137".into(),
            request,
            status: crate::backend::LinkPhoneStatus::Registered,
        },
    );
    wait_until("verified link draft", || app.model().draft == "Shared");
    assert_eq!(
        app.model().open_chat.active_chat.as_deref(),
        Some("12025550137@s.whatsapp.net")
    );
}
