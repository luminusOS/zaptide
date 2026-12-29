use super::*;
use crate::model::{
    Chat, Content,
    call::{CallDirection, CallEntry, CallOutcome, CallSession},
    status::{STATUS_TEXT_MAX_CHARS, StatusItem, StatusThread},
};
use composer::ComposerState;
use std::time::{SystemTime, UNIX_EPOCH};
use support::widgets_of;

const CONTACT: &str = "15550000101@s.whatsapp.net";

struct Phone {
    app: AppHandle,
    window: adw::ApplicationWindow,
    events: mpsc::Sender<Event>,
    data: tempfile::TempDir,
    now: i64,
    _app: adw::Application,
}

impl Phone {
    fn launch() -> Self {
        let data = tempfile::tempdir().unwrap();
        let gtk_app = test_app("dev.luminusos.ZapTide.PhoneWindowFixture");
        let settings = gtk::Settings::default().unwrap();
        settings.set_gtk_enable_animations(false);
        settings.set_gtk_decoration_layout(Some("menu:close"));
        let (backend, events) = Backend::detached();
        TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
        let app = NativeApplication::launch(
            &gtk_app,
            Init {
                dirs: AppDirs::under(data.path()),
            },
        );
        let window = app.widget().clone();
        window.present();
        Self {
            app,
            window,
            events,
            data,
            now: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64,
            _app: gtk_app,
        }
    }

    fn send(&self, event: Event) {
        send_event(&self.events, &self.app.model().notifier, event);
    }

    fn fits(&self, page: &str) {
        wait_for_frames(&self.window, 3);
        let content = self.window.content().unwrap();
        let (width, height) = (self.window.width(), self.window.height());
        let needed = content.measure(gtk::Orientation::Horizontal, -1).0;
        assert!(
            needed <= width,
            "{page} needs {needed}px of width in a {width}x{height} window"
        );
        let needed = content.measure(gtk::Orientation::Vertical, width).0;
        assert!(
            needed <= height,
            "{page} needs {needed}px of height in a {width}x{height} window"
        );
    }

    fn dialog_fits(&self, name: &str) {
        let find = || self.window.visible_dialog();
        wait_until(name, || find().is_some_and(|dialog| dialog.is_mapped()));
        wait_for_frames(&self.window, 5);
        let dialog = find().unwrap();
        let bounds = dialog
            .child()
            .unwrap()
            .compute_bounds(&self.window)
            .unwrap();
        let (width, height) = (self.window.width(), self.window.height());
        assert!(
            bounds.x() >= 0.0
                && bounds.x() + bounds.width() <= width as f32
                && bounds.y() >= 0.0
                && bounds.y() + bounds.height() <= height as f32,
            "{name} at {bounds:?} leaves the {width}x{height} window"
        );
        dialog.force_close();
        wait_until("closed dialog", || find().is_none());
    }

    fn popover_fits(&self, name: &str, popover: &gtk::Popover) {
        wait_until(name, || popover.is_mapped());
        wait_for_frames(&self.window, 5);
        let phone = self.window.width().min(self.window.height()) <= 480;
        let focus = gtk::prelude::RootExt::focus(&self.window);
        assert!(
            !phone || !focus.is_some_and(|focus| focus.is::<gtk::Text>()),
            "{name} opens with the keyboard over it"
        );
        // The popover itself also counts its arrow and shadow.
        let contents = popover.first_child().unwrap();
        let bounds = contents.compute_bounds(popover).unwrap();
        let surface = popover.surface().and_downcast::<gtk::gdk::Popup>().unwrap();
        let left = surface.position_x() + bounds.x() as i32;
        let top = surface.position_y() + bounds.y() as i32;
        let (right, bottom) = (left + bounds.width() as i32, top + bounds.height() as i32);
        let (width, height) = (self.window.width(), self.window.height());
        assert!(
            left >= 0 && right <= width && top >= 0 && bottom <= height,
            "{name} spans {left}..{right} by {top}..{bottom} on a {width}x{height} display"
        );
        let natural = contents.measure(gtk::Orientation::Vertical, -1).1;
        assert!(
            bottom - top >= natural.min(100),
            "{name} is squeezed to {}px",
            bottom - top
        );
        popover.popdown();
        wait_until("closed popover", || !popover.is_mapped());
    }

    fn menus_fit(&self) {
        for button in widgets_of::<gtk::MenuButton>(&self.window) {
            if button.is_mapped() && button.is_sensitive() {
                button.popup();
                let name = button.tooltip_text().unwrap_or_default();
                self.popover_fits(&name, &button.popover().unwrap());
            }
        }
    }

    fn show_chats(&self) {
        self.send(Event::Link(LinkStatus::Connected));
        self.send(Event::Chats(vec![Chat::new(
            CONTACT.into(),
            "Synthetic".repeat(12),
        )]));
        wait_until("contact", || {
            !self.app.model().chat_snapshots.is_empty() && self.app.model().is_linked()
        });
    }

    fn open_conversation(&self) {
        self.app.emit(Input::OpenChatId(CONTACT.into()));
        wait_until("conversation request", || {
            self.app.model().transcript_requests.initial.is_some()
        });
        let mut message = tests::grouping_message("message", CONTACT, false, self.now);
        message.chat = CONTACT.into();
        let request = self.app.model().transcript_requests.initial;
        self.send(Event::Messages {
            chat: CONTACT.into(),
            messages: vec![message],
            keep_states: vec![],
            older: false,
            complete: true,
            request,
        });
        wait_until("message", || {
            self.app.model().open_chat.message_ids.len() == 1
        });
    }

    fn ring(&self) {
        self.app.emit(Input::TestCall(CallSession::new(
            "call".into(),
            CONTACT.into(),
            CallDirection::Incoming,
            true,
            self.now,
        )));
        self.app.emit(Input::ShowLiveCall);
        let live = self.app.model().calls.live_view.clone();
        wait_until("call", || live.is_mapped());
        wait_for_frames(&self.window, 3);
    }

    fn typing_pages_fit(&self) {
        self.send(Event::Link(LinkStatus::Failed("synthetic failure".into())));
        wait_until("attention screen", || {
            !self.app.model().is_linked() && matches!(self.app.model().link, LinkStatus::Failed(_))
        });
        self.fits("the attention screen");
        self.send(Event::Link(LinkStatus::Unlinked {
            qr: None,
            pair_code: Some("12345678".into()),
            pairing_phone: Some("15550000102".into()),
        }));
        wait_until("pairing code", || !self.app.model().is_linked());
        self.fits("the pairing code");
        self.show_chats();
        self.fits("the chat list");
        self.open_conversation();
        self.fits("a conversation");
    }

    fn other_pages_fit(&self) {
        let model = || self.app.model();
        self.app.emit(Input::SelectMessage(0));
        self.app.emit(Input::StartSelection);
        wait_until("selection", || model().message_selection.is_some());
        self.fits("the selection toolbar");
        self.app.emit(Input::CancelSelection);

        let photo = self.data.path().join("photo.png");
        image::RgbaImage::from_pixel(32, 32, image::Rgba([110, 130, 150, 255]))
            .save(&photo)
            .unwrap();
        self.app.emit(Input::AttachmentsPicked {
            chat: CONTACT.into(),
            paths: vec![photo],
            documents: false,
        });
        wait_until("attachment", || model().pending_attachment_count() == 1);
        self.fits("the attachment tray");
        self.app.emit(Input::ClearAttachments);
        wait_until("no attachment", || model().pending_attachment_count() == 0);

        model().composer_view.sync(ComposerState {
            active: true,
            recording: true,
            recording_time: "10:05".into(),
            ..Default::default()
        });
        let meter = model().audio.recording_meter.area.clone();
        wait_until("recording", || meter.is_mapped());
        self.fits("a voice recording");

        self.send(Event::Calls {
            entries: vec![CallEntry {
                chat: CONTACT.into(),
                id: "call".into(),
                video: true,
                outgoing: false,
                outcome: CallOutcome::Missed,
                seconds: None,
                timestamp: self.now,
            }],
            seen_at: self.now,
        });
        self.app.emit(Input::ShowCalls(true));
        let calls = model().calls.list.clone();
        wait_until("calls", || calls.is_mapped());
        self.app.emit(Input::SelectCall(0));
        let details = model().calls.details.clone();
        wait_until("call details", || details.is_mapped());
        self.fits("the call details");

        self.app.emit(Input::ShowStatus(true));
        let updates = model().status_ui.list.clone();
        wait_until("updates", || updates.is_mapped());
        self.fits("the updates");
        self.send(Event::Statuses(vec![StatusThread {
            sender: CONTACT.into(),
            name: "Maya Santos".into(),
            from_me: false,
            muted: false,
            items: vec![StatusItem {
                id: "status".into(),
                sender: CONTACT.into(),
                sender_name: None,
                from_me: false,
                timestamp: self.now,
                content: Content::text("Good morning"),
                thumbnail: None,
                background: None,
                viewed: false,
                reactions: vec![],
                viewers: vec![],
            }],
        }]));
        self.app.emit(Input::OpenStatus(CONTACT.into()));
        wait_until("status", || {
            model()
                .status_viewer
                .as_ref()
                .is_some_and(|viewer| viewer.widget.is_mapped())
        });
        self.fits("a status");
        self.app.emit(Input::CloseStatusViewer);
        wait_until("closed status", || model().status_viewer.is_none());
        wait_for_frames(&self.window, 3);

        self.ring();
        self.fits("a call");
        for button in widgets_of::<gtk::Button>(&model().calls.live_view) {
            if button.is_mapped() {
                let bounds = button.compute_bounds(&self.window).unwrap();
                let (width, height) = (self.window.width(), self.window.height());
                assert!(
                    bounds.x() >= 0.0
                        && bounds.x() + bounds.width() <= width as f32
                        && bounds.y() + bounds.height() <= height as f32,
                    "a call button at {bounds:?} leaves the {width}x{height} window"
                );
            }
        }
    }

    fn dialogs_fit(&self) {
        self.app.emit(Input::ShowPreferences);
        self.dialog_fits("Preferences");
        self.app.emit(Input::ShowAbout);
        self.dialog_fits("About");
        self.app.emit(Input::NewStatus);
        wait_until("status composer", || self.window.visible_dialog().is_some());
        let long = "Synthetic words. "
            .chars()
            .cycle()
            .take(STATUS_TEXT_MAX_CHARS)
            .collect::<String>();
        for text in widgets_of::<gtk::TextView>(&self.window.visible_dialog().unwrap()) {
            text.buffer().set_text(&long);
        }
        self.dialog_fits("the status composer");
    }
}

#[test]
#[ignore = "needs a display"]
fn attention_screen_offers_copy_logs_and_report_issue() {
    let phone = Phone::launch();
    let window = &phone.window;
    window.set_default_size(MIN_WIDTH, MIN_HEIGHT);
    wait_until("narrow window", || {
        (window.width(), window.height()) == (MIN_WIDTH, MIN_HEIGHT)
    });

    let find_button = |label: &str| {
        widgets_of::<gtk::Button>(window)
            .into_iter()
            .find(|button| {
                button.is_visible()
                    && button
                        .child()
                        .and_downcast::<adw::ButtonContent>()
                        .is_some_and(|content| content.label() == label)
            })
    };

    phone.send(Event::Link(LinkStatus::AccountLocked));
    wait_until("account locked", || {
        matches!(phone.app.model().link, LinkStatus::AccountLocked)
    });
    wait_for_frames(window, 3);
    assert!(
        find_button("Copy Logs").is_none(),
        "AccountLocked should not show failure log actions"
    );
    assert!(
        find_button("Report Issue").is_none(),
        "AccountLocked should not show failure report actions"
    );

    phone.send(Event::Link(LinkStatus::Failed("synthetic failure".into())));
    wait_until("attention screen", || {
        matches!(phone.app.model().link, LinkStatus::Failed(_))
    });
    wait_for_frames(window, 3);
    phone.fits("the attention screen");

    let copy_button = find_button("Copy Logs").expect("Copy Logs button");
    let report_button = find_button("Report Issue").expect("Report Issue button");
    assert!(copy_button.is_mapped());
    assert!(report_button.is_mapped());

    let theme = gtk::IconTheme::for_display(&gtk::prelude::WidgetExt::display(window));
    assert!(theme.has_icon("edit-copy-symbolic"));
    assert!(theme.has_icon("adw-external-link-symbolic"));

    let status_before = phone.app.model().status.clone();
    assert!(!status_before.contains("synthetic failure"));
    copy_button.emit_clicked();
    wait_for_frames(window, 3);
    assert_eq!(
        phone.app.model().status,
        status_before,
        "copying logs must not replace the attention message"
    );

    let copied = Rc::new(RefCell::new(None::<String>));
    let copied_slot = copied.clone();
    window
        .clipboard()
        .read_text_async(None::<&gtk::gio::Cancellable>, move |result| {
            *copied_slot.borrow_mut() = Some(
                result
                    .ok()
                    .flatten()
                    .map(|text| text.to_string())
                    .unwrap_or_default(),
            );
        });
    wait_until("copied diagnostic report", || copied.borrow().is_some());
    let report = copied.borrow().clone().unwrap_or_default();
    assert!(report.contains(&format!("ZapTide {}", env!("CARGO_PKG_VERSION"))));
    assert!(report.contains("GTK "));
    assert!(report.contains("libadwaita "));
    assert!(report.contains("Recent logs:"));
}

#[test]
#[ignore = "needs a display"]
fn every_page_fits_the_narrowest_window() {
    let phone = Phone::launch();
    let window = &phone.window;
    window.maximize();
    wait_until("maximized window", || window.is_maximized());
    assert_eq!(
        window.size_request(),
        (MIN_MAXIMIZED_WIDTH, MIN_MAXIMIZED_HEIGHT)
    );
    window.unmaximize();
    wait_until("floating window", || !window.is_maximized());
    assert_eq!(window.size_request(), (MIN_WIDTH, MIN_HEIGHT));

    window.set_default_size(MIN_WIDTH, MIN_HEIGHT);
    wait_until("narrow window", || {
        (window.width(), window.height()) == (MIN_WIDTH, MIN_HEIGHT)
    });
    phone.typing_pages_fit();
    let settings = gtk::Settings::default().unwrap();
    settings.set_gtk_decoration_layout(Some("menu:minimize,maximize,close"));
    phone.fits("a header with three window buttons");
    settings.set_gtk_decoration_layout(Some("menu:close"));
    phone.other_pages_fit();
}

/// The on-screen keyboard makes the window this short. A text field that leaves
/// the screen, even for a frame, can lose the focus and close the keyboard.
#[test]
#[ignore = "needs a display"]
fn the_text_field_stays_on_screen_while_the_headers_hide() {
    let phone = Phone::launch();
    let window = &phone.window;
    phone.show_chats();
    phone.open_conversation();
    let conversation = phone.app.window().conversation_view();
    let text = widgets_of::<gtk::TextView>(&conversation)
        .into_iter()
        .find(|text| text.is_editable())
        .expect("text field");
    wait_until("text field", || text.is_mapped());
    let gone = Rc::new(Cell::new(false));
    let unmapped = gone.clone();
    text.connect_unmap(move |_| unmapped.set(true));
    // Only a maximized window gets this short, and it has no shadow.
    window.set_size_request(MIN_MAXIMIZED_WIDTH, MIN_MAXIMIZED_HEIGHT);
    window.add_css_class("maximized");
    for (height, headers) in [(120, false), (640, true)] {
        wait_until("window height", || {
            // A window that has just got the focus is told its old size once more.
            window.set_default_size(960, height);
            window.height() == height && conversation.reveals_top_bars() == headers
        });
        wait_for_frames(window, 3);
        assert!(!gone.get(), "the text field left the screen at {height}px");
    }
}

/// Run by the coverage workflow on displays with the size of a phone.
#[test]
#[ignore = "needs a display the size of a phone"]
fn every_page_fits_the_display_of_a_phone() {
    let phone = Phone::launch();
    let window = &phone.window;
    window.maximize();
    wait_until("maximized window", || window.is_maximized());
    wait_for_frames(window, 3);
    phone.typing_pages_fit();
    let conversation = phone.app.window().conversation_view();
    let typing_only = window.height() <= TYPING_ONLY_HEIGHT;
    assert_eq!(
        conversation.reveals_top_bars(),
        !typing_only,
        "only the keyboard of a phone held sideways hides the header"
    );
    if typing_only {
        phone.ring();
        phone.app.emit(Input::OpenChatId(CONTACT.into()));
        wait_until("conversation", || conversation.is_mapped());
        phone.fits("a conversation during a call");
        return;
    }

    phone.menus_fit();
    phone.app.emit(Input::ShowStickerPicker);
    wait_until("stickers", || phone.app.model().sticker_picker.is_some());
    let (stickers, _) = phone.app.model().sticker_picker.clone().unwrap();
    phone.popover_fits("the sticker picker", &stickers);
    let menu = phone.app.model().message_menu.clone();
    phone.app.emit(Input::ShowMessageMenu {
        id: "message".into(),
        x: 60.0,
        y: 60.0,
        selected_text: None,
    });
    phone.popover_fits("the message menu", menu.upcast_ref());
    phone.dialogs_fit();
    phone.app.emit(Input::CloseChat);
    phone.menus_fit();
    phone.open_conversation();
    phone.other_pages_fit();
}
