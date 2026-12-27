use super::*;
use crate::model::{
    Chat,
    call::{CallEntry, CallOutcome},
};
use composer::{ComposerState, ComposerViewInput};
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
#[ignore = "needs a display"]
fn every_page_fits_the_narrowest_window() {
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.PhoneWindowFixture");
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
    window.present();
    window.maximize();
    wait_until("maximized window", || window.is_maximized());
    assert_eq!(window.width_request(), MIN_MAXIMIZED_WIDTH);
    window.unmaximize();
    wait_until("floating window", || !window.is_maximized());
    assert_eq!(window.width_request(), MIN_WIDTH);

    let notifier = app.model().notifier.clone();
    let send = |event| send_event(&events, &notifier, event);
    let contact = "15550000101@s.whatsapp.net";
    let unbroken = "Synthetic".repeat(12);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    send(Event::Link(LinkStatus::Connected));
    send(Event::Chats(vec![Chat::new(
        contact.into(),
        unbroken.clone(),
    )]));
    wait_until("contact", || !app.model().chat_snapshots.is_empty());
    app.emit(Input::OpenChatId(contact.into()));
    wait_until("conversation request", || {
        app.model().transcript_requests.initial.is_some()
    });
    let mut message = tests::grouping_message("message", contact, false, now);
    message.chat = contact.into();
    let request = app.model().transcript_requests.initial;
    send(Event::Messages {
        chat: contact.into(),
        messages: vec![message],
        keep_states: vec![],
        older: false,
        complete: true,
        request,
    });
    wait_until("message", || app.model().open_chat.message_ids.len() == 1);

    let content = window.content().unwrap();
    let fits = |page: &str| {
        wait_for_frames(&window, 3);
        let needed = content.measure(gtk::Orientation::Horizontal, -1).0;
        assert!(
            needed <= window.width(),
            "{page} needs {needed}px in a {}px window",
            window.width()
        );
    };
    let narrow = |width| {
        window.set_default_size(width, 640);
        wait_until("narrow window", || window.width() == width);
    };
    settings.set_gtk_decoration_layout(Some("menu:minimize,maximize,close"));
    narrow(MIN_WIDTH);
    fits("a header with three window buttons");

    // The display of the tests is wider than a phone, so narrow it by hand.
    settings.set_gtk_decoration_layout(Some("menu:close"));
    window.set_width_request(MIN_MAXIMIZED_WIDTH);
    narrow(MIN_MAXIMIZED_WIDTH);
    fits("a conversation");

    app.emit(Input::SelectMessage(0));
    app.emit(Input::StartSelection);
    wait_until("selection", || app.model().message_selection.is_some());
    fits("the selection toolbar");
    app.emit(Input::CancelSelection);

    let photo = data.path().join("photo.png");
    image::RgbaImage::from_pixel(32, 32, image::Rgba([110, 130, 150, 255]))
        .save(&photo)
        .unwrap();
    app.emit(Input::AttachmentsPicked {
        chat: contact.into(),
        paths: vec![photo],
        documents: false,
    });
    wait_until("attachment", || app.model().pending_attachment_count() == 1);
    fits("the attachment tray");
    app.emit(Input::ClearAttachments);
    wait_until("no attachment", || {
        app.model().pending_attachment_count() == 0
    });

    app.model()
        .composer_view
        .emit(ComposerViewInput::Sync(ComposerState {
            active: true,
            recording: true,
            recording_time: "10:05".into(),
            ..Default::default()
        }));
    let meter = app.model().audio.recording_meter.area.clone();
    wait_until("recording", || meter.is_mapped());
    fits("a voice recording");

    send(Event::Calls {
        entries: vec![CallEntry {
            chat: contact.into(),
            id: "call".into(),
            video: true,
            outgoing: false,
            outcome: CallOutcome::Missed,
            seconds: None,
            timestamp: now,
        }],
        seen_at: now,
    });
    app.emit(Input::ShowCalls(true));
    let calls = app.model().calls.list.clone();
    wait_until("calls", || calls.is_mapped());
    app.emit(Input::SelectCall(0));
    let details = app.model().calls.details.clone();
    wait_until("call details", || details.is_mapped());
    fits("the call details");

    send(Event::Link(LinkStatus::Unlinked {
        qr: None,
        pair_code: Some("12345678".into()),
        pairing_phone: Some("15550000102".into()),
    }));
    wait_until("pairing code", || !app.model().is_linked());
    fits("the pairing code");
}
