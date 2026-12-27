use super::*;
use support::widgets_of;

const CHAT: &str = "15550001001@s.whatsapp.net";
const TITLE: &str = "ZapTide message touch fixture";

fn touch(action: &str, title: &str, x: f32, y: f32) {
    crate::wayland_input(&[action, title, &x.to_string(), &y.to_string()]);
}

#[test]
#[ignore = "requires a private Wayland test session"]
fn touch_and_hold_opens_the_message_menu() {
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.MessageTouchFixture");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    let settings = gtk::Settings::default().unwrap();
    settings.set_gtk_enable_animations(false);
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let window = app.widget().clone();
    window.set_default_size(960, 640);
    window.set_title(Some(TITLE));
    window.present();
    let notifier = app.model().notifier.clone();
    let send = |event| send_event(&events, &notifier, event);
    send(Event::Link(LinkStatus::Connected));
    send(Event::Chats(vec![crate::model::Chat::new(
        CHAT.into(),
        "Synthetic contact".into(),
    )]));
    wait_until("chat list", || !app.model().chat_snapshots.is_empty());
    app.emit(Input::OpenChatId(CHAT.into()));
    wait_until("open chat", || {
        app.model().open_chat.active_chat.as_deref() == Some(CHAT)
    });
    let mut own = crate::archive::tests::message(CHAT, "own", 11, true);
    own.quoted = Some(crate::model::Quoted {
        id: "theirs".into(),
        sender: CHAT.into(),
        sender_name: None,
        summary: "message theirs".into(),
        mentions: Vec::new(),
    });
    let request = app.model().transcript_requests.initial;
    send(Event::Messages {
        chat: CHAT.into(),
        messages: vec![
            crate::archive::tests::message(CHAT, "theirs", 10, false),
            own,
        ],
        keep_states: Vec::new(),
        older: false,
        complete: true,
        request,
    });
    let (view, menu) = {
        let model = app.model();
        (model.messages.view.clone(), model.message_menu.clone())
    };
    let row = |id: &str| {
        widgets_of::<gtk::Box>(&view)
            .into_iter()
            .find(|row| row.widget_name() == id && row.is_mapped())
    };
    let part = |id: &str, class: &str| {
        widgets_of::<gtk::Widget>(&row(id).unwrap())
            .into_iter()
            .find(|widget| widget.has_css_class(class))
            .unwrap()
    };
    let on = |target: &gtk::Widget, action| {
        native_wayland_input_on(window.upcast_ref(), target, action);
    };
    wait_until("message rows", || {
        row("theirs").is_some() && row("own").is_some()
    });
    wait_for_frames(&window, 3);

    let text = part("own", "zaptide-message-text");
    on(&text, "touch-down");
    wait_until("menu of the held message", || menu.is_visible());
    assert_eq!(app.model().message_target.as_deref(), Some("own"));
    on(&text, "touch-up");
    wait_for_frames(&window, 5);
    assert!(menu.is_visible(), "lifting the finger closed the menu");
    let edit = widgets_of::<gtk::Widget>(&menu)
        .into_iter()
        .find(|item| {
            item.type_().name() == "GtkModelButton"
                && item.property::<Option<String>>("text") == Some(gettext("Edit"))
        })
        .expect("Edit in the menu of an own message");
    let popup = menu.surface().unwrap();
    let popup = popup.downcast::<gtk::gdk::Popup>().unwrap();
    // The popup position leaves out the shadow around the contents.
    let bounds = edit.compute_bounds(&menu.first_child().unwrap()).unwrap();
    let x = popup.position_x() as f32 + bounds.x() + bounds.width() / 2.0;
    let y = popup.position_y() as f32 + bounds.y() + bounds.height() / 2.0;
    touch("touch-down", "", x, y);
    touch("touch-up", "", x, y);
    wait_until("message being edited", || {
        app.model()
            .open_chat
            .editing
            .as_ref()
            .is_some_and(|(_, id)| id == "own")
    });
    app.emit(Input::CancelEdit);
    wait_until("menu closed", || !menu.is_visible());

    let quote = part("own", "zaptide-quote");
    let jumped = || row("theirs").is_some_and(|row| row.has_css_class("zaptide-message-flash"));
    on(&quote, "touch-down");
    wait_until("menu over the quote", || menu.is_visible());
    on(&quote, "touch-up");
    wait_for_frames(&window, 5);
    assert!(!jumped(), "holding the quote opened the quoted message");
    menu.popdown();
    wait_until("menu closed again", || !menu.is_visible());

    // Keep a slow test host from turning the next touches into long presses.
    settings.set_gtk_long_press_time(10_000);
    on(&quote, "touch-down");
    on(&quote, "touch-up");
    wait_until("quoted message", jumped);

    let bounds = part("theirs", "zaptide-message-text")
        .compute_bounds(&window)
        .unwrap();
    let (x, y) = (bounds.x() + 8.0, bounds.y() + bounds.height() / 2.0);
    touch("touch-down", TITLE, x, y);
    for step in 1..=10 {
        touch("touch-move", TITLE, x + 10.0 * step as f32, y);
        wait_for_frames(&window, 1);
    }
    touch("touch-up", TITLE, x, y);
    wait_until("reply after a swipe", || {
        app.model()
            .open_chat
            .reply_to
            .as_ref()
            .is_some_and(|(_, id)| id == "theirs")
    });
    assert!(!menu.is_visible());
    window.destroy();
}
