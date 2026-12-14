use super::*;

const FIRST: &str = "synthetic-first@s.whatsapp.net";
const SECOND: &str = "synthetic-second@s.whatsapp.net";
const TOKEN: &str = "synthetic-token";

fn chat(id: &str, name: &str, token: Option<&str>) -> crate::model::Chat {
    let mut chat = crate::model::Chat::new(id.into(), name.into());
    chat.archive_uncertainty = token.map(str::to_owned);
    chat
}

fn contains_label(widget: &gtk::Widget, text: &str) -> bool {
    if let Ok(label) = widget.clone().downcast::<gtk::Label>()
        && label.label() == text
    {
        return true;
    }
    let mut child = widget.first_child();
    while let Some(current) = child {
        if contains_label(&current, text) {
            return true;
        }
        child = current.next_sibling();
    }
    false
}

fn contains_private_text(widget: &gtk::Widget, text: &str) -> bool {
    if let Ok(label) = widget.clone().downcast::<gtk::Label>()
        && label.text().contains(text)
    {
        return true;
    }
    let mut child = widget.first_child();
    while let Some(current) = child {
        if contains_private_text(&current, text) {
            return true;
        }
        child = current.next_sibling();
    }
    false
}

fn find_acknowledge(widget: &gtk::Widget) -> Option<gtk::Button> {
    if let Ok(button) = widget.clone().downcast::<gtk::Button>()
        && button.is_mapped()
        && (button.label().as_deref() == Some("Acknowledge")
            || contains_label(button.upcast_ref(), "Acknowledge"))
    {
        return Some(button);
    }
    let mut child = widget.first_child();
    while let Some(current) = child {
        if let Some(button) = find_acknowledge(&current) {
            return Some(button);
        }
        child = current.next_sibling();
    }
    None
}

fn acknowledge_with_keyboard(window: &adw::ApplicationWindow, dialog: &adw::AlertDialog) {
    wait_until("acknowledge button mapped", || {
        find_acknowledge(dialog.upcast_ref()).is_some()
    });
    let button = find_acknowledge(dialog.upcast_ref()).expect("acknowledge button");
    for _ in 0..12 {
        if button.has_focus() {
            break;
        }
        native_wayland_input_on(window.upcast_ref(), button.upcast_ref(), "Tab");
        wait_for_frames(window, 1);
    }
    assert!(
        button.has_focus(),
        "acknowledge must be reachable by keyboard"
    );
    native_wayland_input_on(window.upcast_ref(), button.upcast_ref(), "Return");
}

fn send(events: &std::sync::mpsc::Sender<Event>, notifier: &EventNotifier, event: Event) {
    events.send(event).unwrap();
    crate::backend::Wake::wake(notifier);
}

#[test]
#[ignore = "requires a private Wayland display"]
fn archive_uncertainty_keyboard_target_and_stale_acknowledgement() {
    assert_eq!(
        std::env::var("ZAPTIDE_TEST_PRIVATE_WAYLAND").as_deref(),
        Ok("1")
    );
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.UncertaintyFixture");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    let (mut backend, events) = Backend::detached();
    let mut commands = backend.capture_commands();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let window = app.widget().clone();
    window.set_default_size(360, 640);
    window.set_title(Some("ZapTide Uncertainty Fixture"));
    window.present();
    let account = app.model().active_account;
    let notifier = app.model().notifier.clone();
    let list = app.model().chats.view.clone();
    send(&events, &notifier, Event::Link(LinkStatus::Connected));
    send(
        &events,
        &notifier,
        Event::Chats(vec![
            chat(FIRST, "<Alice & Co>", Some(TOKEN)),
            chat(SECOND, "Bob", Some("other-token")),
        ]),
    );
    wait_until("uncertain chat rows", || {
        row_wrapper(&list, FIRST).is_some()
    });
    wait_for_frames(&window, 3);
    assert_eq!(window.width(), 360);
    let row = row_wrapper(&list, FIRST).unwrap();
    assert!(contains_label(
        &row,
        "<Alice & Co> (archive status uncertain)"
    ));
    assert!(list.grab_focus());
    native_wayland_input_on(window.upcast_ref(), list.upcast_ref(), "Down");
    wait_until("first row selected", || {
        app.model().chats.selection_model.selected() == 0
    });
    native_wayland_input_on(window.upcast_ref(), list.upcast_ref(), "Shift+F10");
    wait_until("context menu", || {
        app.model().chat_row_menu.upgrade().is_some()
    });
    let menu = app.model().chat_row_menu.upgrade().unwrap();
    let model = menu.menu_model().unwrap();
    let section = model.item_link(1, "section").unwrap();
    let mut found = None;
    for index in 0..section.n_items() {
        let label = section
            .item_attribute_value(index, "label", None)
            .and_then(|value| value.get::<String>());
        if label.as_deref() == Some("Review Archive Status…") {
            found = section
                .item_attribute_value(index, "target", None)
                .and_then(|value| value.get::<(u32, String, String)>());
        }
    }
    assert_eq!(found, Some((account.0, FIRST.into(), TOKEN.into())));
    for _ in 0..12 {
        if gtk::prelude::GtkWindowExt::focus(&window)
            .is_some_and(|focus| contains_label(&focus, "Review Archive Status…"))
        {
            break;
        }
        native_wayland_input_on(window.upcast_ref(), list.upcast_ref(), "Down");
        wait_for_frames(&window, 1);
    }
    assert!(
        gtk::prelude::GtkWindowExt::focus(&window)
            .is_some_and(|focus| contains_label(&focus, "Review Archive Status…")),
        "review action must be reachable by keyboard"
    );
    native_wayland_input_on(window.upcast_ref(), list.upcast_ref(), "Return");
    wait_until("review dialog", || window.visible_dialog().is_some());
    let dialog = window
        .visible_dialog()
        .unwrap()
        .downcast::<adw::AlertDialog>()
        .unwrap();
    assert_eq!(
        dialog.heading().as_deref(),
        Some("Archive Status Uncertain")
    );
    let body = dialog.body();
    assert!(body.contains("this chat"));
    assert!(body.contains("does not synchronize"));
    assert!(!body.contains(FIRST) && !body.contains(SECOND) && !body.contains(TOKEN));
    assert!(!dialog.is_body_use_markup());
    assert!(dialog.has_response("cancel") && dialog.has_response("acknowledge"));
    let target = ChatTarget::new(account, FIRST);
    send(
        &events,
        &notifier,
        Event::ChatUpdated(Box::new(chat(FIRST, "<Alice & Co>", Some("new-token")))),
    );
    wait_until("new warning replaces old", || {
        app.model()
            .targeted_chat(&target)
            .is_some_and(|chat| chat.archive_uncertainty.as_deref() == Some("new-token"))
    });
    while commands.try_recv().is_ok() {}
    acknowledge_with_keyboard(&window, &dialog);
    wait_until("stale dialog closes", || window.visible_dialog().is_none());
    wait_for_frames(&window, 3);
    while let Ok(command) = commands.try_recv() {
        assert!(!matches!(
            command,
            crate::backend::Command::AcknowledgeArchiveUncertainty { .. }
        ));
    }
    app.emit(Input::ReviewArchiveUncertainty(
        target.clone(),
        TOKEN.into(),
    ));
    wait_for_frames(&window, 3);
    assert!(window.visible_dialog().is_none());
    app.emit(Input::ReviewArchiveUncertainty(
        target.clone(),
        "new-token".into(),
    ));
    wait_until("current review dialog", || {
        window.visible_dialog().is_some()
    });
    let dialog = window
        .visible_dialog()
        .unwrap()
        .downcast::<adw::AlertDialog>()
        .unwrap();
    while commands.try_recv().is_ok() {}
    acknowledge_with_keyboard(&window, &dialog);
    wait_until("acknowledgement sent", || {
        matches!(
            commands.try_recv(),
            Ok(crate::backend::Command::AcknowledgeArchiveUncertainty { chat, token })
                if chat == FIRST && token == "new-token"
        )
    });
    wait_until("acknowledged dialog closes", || {
        window.visible_dialog().is_none()
    });
    app.emit(Input::ReviewArchiveUncertainty(
        target.clone(),
        "new-token".into(),
    ));
    wait_until("review before remote lock", || {
        window.visible_dialog().is_some()
    });
    let dialog = window
        .visible_dialog()
        .unwrap()
        .downcast::<adw::AlertDialog>()
        .unwrap();
    let mut locked = chat(FIRST, "<Alice & Co>", Some("new-token"));
    locked.locked = true;
    send(&events, &notifier, Event::ChatUpdated(Box::new(locked)));
    wait_until("remote lock applied", || {
        app.model()
            .targeted_chat(&target)
            .is_some_and(|chat| chat.locked)
    });
    assert!(window.visible_dialog().is_some());
    let heading = dialog.heading().unwrap_or_default();
    let body = dialog.body();
    for private in ["<Alice & Co>", FIRST, "new-token"] {
        assert!(!heading.contains(private) && !body.contains(private));
        assert!(!contains_private_text(dialog.upcast_ref(), private));
    }
    while commands.try_recv().is_ok() {}
    acknowledge_with_keyboard(&window, &dialog);
    wait_until("locked dialog closes", || window.visible_dialog().is_none());
    wait_for_frames(&window, 3);
    while let Ok(command) = commands.try_recv() {
        assert!(!matches!(
            command,
            crate::backend::Command::AcknowledgeArchiveUncertainty { .. }
        ));
    }
    window.destroy();
}
