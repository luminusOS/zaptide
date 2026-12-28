use super::*;
use crate::model::{
    Chat, Content, Media, MediaState,
    call::{CallEntry, CallOutcome},
};

const CONTACT: &str = "15550001001@s.whatsapp.net";
const GROUP: &str = "120363000000000001@g.us";
/// A group where only admins can write.
const NOTICES: &str = "120363000000000002@g.us";

fn in_text_field(window: &adw::ApplicationWindow) -> bool {
    gtk::prelude::RootExt::focus(window)
        .is_some_and(|focus| focus.is::<gtk::Text>() || focus.is::<gtk::TextView>())
}

#[test]
fn large_text_does_not_turn_a_laptop_into_a_phone() {
    assert!(is_phone_side(360, 65));
    assert!(
        is_phone_side(360, 0),
        "a display that does not tell its size"
    );
    assert!(!is_phone_side(480, 174), "a laptop at 225%");
    assert!(!is_phone_side(1080, 0));
}

/// A text field that has the focus opens the keyboard of a phone, so there the
/// focus waits for a tap. On a desktop the field is ready for writing at once.
#[test]
#[ignore = "requires a private Wayland test session"]
fn a_phone_opens_its_keyboard_only_for_someone_who_writes() {
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.PhoneKeyboardFixture");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    let settings = gtk::Settings::default().unwrap();
    settings.set_gtk_enable_animations(false);
    // Every touch is a single tap, however slow or fast the test host is.
    settings.set_gtk_long_press_time(10_000);
    settings.set_gtk_double_click_time(0);
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let window = app.widget().clone();
    window.set_title(Some("ZapTide phone keyboard fixture"));
    window.maximize();
    window.present();
    let monitors = gtk::prelude::WidgetExt::display(&window).monitors();
    let monitor = monitors.item(0).and_downcast::<gtk::gdk::Monitor>();
    let area = monitor.expect("display").geometry();
    let desktop = area.width().min(area.height()) > 480;

    let (list, text, split, link, calls, details) = {
        let (model, widgets) = (app.model(), app.widgets());
        (
            model.chats.view.clone(),
            model.composer_view.model().text_view(),
            widgets.main_split_view.clone(),
            model.link_page.widget().clone(),
            model.calls.list.clone(),
            model.calls.details.clone(),
        )
    };
    let notifier = app.model().notifier.clone();
    let send = |event| send_event(&events, &notifier, event);
    let shows = |chat: &str| app.model().open_chat.active_chat.as_deref() == Some(chat);

    // The keyboard answers even to a field that loses the focus right away.
    let touched_field = Rc::new(Cell::new(false));
    window.connect_notify_local(Some("focus-widget"), {
        let touched_field = touched_field.clone();
        move |window, _| touched_field.set(touched_field.get() || in_text_field(window))
    });
    let ready_to_write = |page: &str, shown: &dyn Fn() -> bool| {
        wait_until(page, shown);
        wait_for_frames(&window, 5);
        touched_field.replace(false) || in_text_field(&window)
    };
    let tap = |target: &gtk::Widget| {
        wait_for_frames(&window, 3);
        native_wayland_input_on(window.upcast_ref(), target, "touch-down");
        native_wayland_input_on(window.upcast_ref(), target, "touch-up");
    };
    let write = || {
        tap(text.upcast_ref());
        wait_until("focus in the tapped field", || text.is_focus());
        touched_field.set(false);
    };
    let open = |chat: &str| {
        let row = || row_wrapper(&list, chat).filter(gtk::Widget::is_mapped);
        wait_until("chat list", || row().is_some());
        tap(&row().unwrap());
        ready_to_write("conversation", &|| shows(chat))
    };
    // As the gesture does, this leaves the focus in the message field, which
    // would have it again as soon as any page replaces the list.
    let go_back = || {
        if split.is_collapsed() {
            split.activate_action("navigation.pop", None).unwrap();
            wait_until("list of a phone", || !split.shows_content());
        }
    };

    link.child_focus(gtk::DirectionType::TabForward);
    let mut notices = Chat::new(NOTICES.into(), "Synthetic notices".into());
    notices.read_only = true;
    send(Event::Link(LinkStatus::Connected));
    send(Event::Chats(vec![
        Chat::new(CONTACT.into(), "Synthetic contact".into()),
        Chat::new(GROUP.into(), "Synthetic group".into()),
        notices,
    ]));
    wait_until("chat list", || list.is_mapped());
    wait_for_frames(&window, 3);
    assert_eq!(in_text_field(&window), desktop, "the chat search");
    touched_field.set(false);

    assert_eq!(open(CONTACT), desktop, "a conversation from the list");
    write();
    native_wayland_input_on(window.upcast_ref(), text.upcast_ref(), "a");
    wait_until("typed letter", || app.model().draft == "a");
    go_back();
    assert_eq!(open(GROUP), desktop, "a conversation after writing");
    write();
    go_back();
    assert!(!open(NOTICES), "a conversation without a message field");
    go_back();
    open(GROUP);
    write();
    go_back();
    send(Event::Calls {
        entries: vec![CallEntry {
            chat: CONTACT.into(),
            id: "call".into(),
            video: false,
            outgoing: false,
            outcome: CallOutcome::Missed,
            seconds: None,
            timestamp: 10,
        }],
        seen_at: 10,
    });
    app.emit(Input::ShowCalls(true));
    ready_to_write("calls", &|| {
        calls.is_mapped() && calls.first_child().is_some()
    });
    app.emit(Input::SelectCall(0));
    let ready = ready_to_write("call details", &|| details.is_mapped());
    assert!(!ready, "the details of a call");
    app.emit(Input::OpenChatId(GROUP.into()));
    let ready = ready_to_write("conversation", &|| shows(GROUP) && text.is_mapped());
    assert_eq!(ready, desktop, "a conversation from a call");

    let photo = data.path().join("photo.png");
    image::RgbaImage::from_pixel(32, 32, image::Rgba([110, 130, 150, 255]))
        .save(&photo)
        .unwrap();
    let mut message = crate::archive::tests::message(GROUP, "photo", 10, false);
    message.content = Content::Image {
        caption: None,
        media: Media {
            mime: "image/png".into(),
            size: 100,
            width: Some(32),
            height: Some(32),
            path: Some(photo.clone()),
            state: MediaState::Idle,
            view_once: false,
        },
    };
    let request = app.model().transcript_requests.initial;
    send(Event::Messages {
        chat: GROUP.into(),
        messages: vec![message],
        keep_states: Vec::new(),
        older: false,
        complete: true,
        request,
    });
    wait_until("photo", || {
        app.model().open_chat.message_ids.as_slice() == ["photo"]
    });
    app.emit(Input::MediaAction(
        crate::native_media::NativeMediaAction::ViewPhotos {
            chat: GROUP.into(),
            messages: vec!["photo".into()],
            start: 0,
        },
    ));
    ready_to_write("viewer", &|| app.model().media_viewer.is_some());
    app.emit(Input::EscapePressed);
    let ready = ready_to_write("closed viewer", &|| app.model().media_viewer.is_none());
    assert_eq!(ready, desktop, "a closed photo");

    let target = ChatTarget::new(app.model().active_account, GROUP);
    app.emit(Input::ReplyTo(target, "photo".into()));
    let ready = ready_to_write("reply", &|| app.model().open_chat.reply_to.is_some());
    assert!(ready, "a reply");
    app.emit(Input::StartSelection);
    ready_to_write("selection", &|| app.model().message_selection.is_some());
    app.emit(Input::CancelSelection);
    let ready = ready_to_write("no selection", &|| app.model().message_selection.is_none());
    assert_eq!(ready, desktop, "a cancelled selection");
    app.emit(Input::AttachDropped(vec![photo]));
    let ready = ready_to_write("attachment", &|| {
        app.model().pending_attachment_count() == 1
    });
    assert_eq!(ready, desktop, "an attachment");

    write();
    app.emit(Input::OpenChatId(CONTACT.into()));
    let ready = ready_to_write("other conversation", &|| shows(CONTACT));
    assert_eq!(ready, desktop, "a notification while writing");
    write();
    window.set_visible(false);
    wait_until("hidden window", || !window.is_mapped());
    window.present();
    let ready = ready_to_write("window", &|| window.is_mapped());
    assert_eq!(ready, desktop, "a window that comes back");
    window.destroy();
}
