use super::support::widgets_of;
use super::*;
use crate::backend::BanReason;
use crate::model::call::{CallEntry, CallOutcome};
use crate::model::status::{StatusItem, StatusThread};
use gtk::gio;
use gtk::glib::{Variant, variant::ToVariant};

const CHAT: &str = "15550000101@s.whatsapp.net";
const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS: &str = "org.freedesktop.portal.Settings";
const INTERFACE: &str = r#"<node><interface name="org.freedesktop.portal.Settings">
  <method name="Read">
    <arg type="s" direction="in"/><arg type="s" direction="in"/>
    <arg type="v" direction="out"/>
  </method>
  <signal name="SettingChanged"><arg type="s"/><arg type="s"/><arg type="v"/></signal>
  <property name="version" type="u" access="read"/>
</interface></node>"#;

/// Answers the settings portal on the private test bus, with a 12-hour clock.
/// It runs on its own thread because libadwaita blocks the GTK thread on it.
struct Portal {
    bus: gio::DBusConnection,
    main_loop: gtk::glib::MainLoop,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Portal {
    fn start() -> Self {
        let context = gtk::glib::MainContext::new();
        let main_loop = gtk::glib::MainLoop::new(Some(&context), false);
        let (ready, started) = mpsc::channel();
        let served = main_loop.clone();
        let thread = std::thread::spawn(move || {
            context
                .with_thread_default(|| serve_portal(&served, &ready))
                .unwrap();
        });
        let bus = started
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .expect("another portal is running: use a private bus");
        Self {
            bus,
            main_loop,
            thread: Some(thread),
        }
    }
}

impl Drop for Portal {
    fn drop(&mut self) {
        self.main_loop.quit();
        let _ = self.thread.take().unwrap().join();
    }
}

fn serve_portal(
    main_loop: &gtk::glib::MainLoop,
    ready: &mpsc::Sender<Option<gio::DBusConnection>>,
) {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
    let node = gio::DBusNodeInfo::for_xml(INTERFACE).unwrap();
    let object = bus
        .register_object(PORTAL_PATH, &node.lookup_interface(SETTINGS).unwrap())
        .method_call(|_, _, _, _, _, arguments, invocation| {
            match arguments.get::<(String, String)>() {
                Some((namespace, key))
                    if namespace == "org.gnome.desktop.interface" && key == "clock-format" =>
                {
                    // `Read` wraps its value in a second variant.
                    let value = Variant::from_variant(&"12h".to_variant());
                    invocation.return_value(Some(&Variant::tuple_from_iter([value.to_variant()])));
                }
                _ => invocation.return_dbus_error(
                    "org.freedesktop.portal.Error.NotFound",
                    "Requested setting not found",
                ),
            }
        })
        .property(|_, _, _, _, _| 2_u32.to_variant())
        .build()
        .unwrap();
    let (acquired, lost) = (ready.clone(), ready.clone());
    let owner = gio::bus_own_name_on_connection(
        &bus,
        PORTAL,
        gio::BusNameOwnerFlags::DO_NOT_QUEUE,
        move |bus, _| {
            let _ = acquired.send(Some(bus));
        },
        move |_, _| {
            let _ = lost.send(None);
        },
    );
    main_loop.run();
    gio::bus_unown_name(owner);
    bus.unregister_object(object).unwrap();
}

fn announce(bus: &gio::DBusConnection, value: &Variant) {
    bus.emit_signal(
        None,
        PORTAL_PATH,
        SETTINGS,
        "SettingChanged",
        Some(&Variant::tuple_from_iter([
            "org.gnome.desktop.interface".to_variant(),
            "clock-format".to_variant(),
            Variant::from_variant(value),
        ])),
    )
    .unwrap();
}

/// The format is shared by the process, so other tests need it back.
struct RestoreFormat;

impl Drop for RestoreFormat {
    fn drop(&mut self) {
        crate::util::set_clock_format(crate::util::ClockFormat::TwentyFourHour);
    }
}

#[test]
#[ignore = "needs a display and a private session bus"]
fn visible_times_follow_the_desktop_clock_in_place() {
    let _restore = RestoreFormat;
    let portal = Portal::start();
    let bus = portal.bus.clone();
    let data = tempfile::tempdir().unwrap();
    let gtk_app = test_app("dev.luminusos.ZapTide.ClockFormatFixture");
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::launch(
        &gtk_app,
        Init {
            dirs: AppDirs::under(data.path()),
        },
    );
    let window = app.widget().clone();
    window.set_default_size(960, 640);
    window.present();
    let notifier = app.model().notifier.clone();
    let send = |event| send_event(&events, &notifier, event);
    let account = app.model().active_account;
    let noon = crate::util::noon_today();
    let afternoon = noon + 65 * 60;
    send(Event::Link(LinkStatus::Connected));
    send(Event::Chats(vec![crate::model::Chat::new(
        CHAT.into(),
        "Maya Santos".into(),
    )]));
    send(Event::Presence {
        id: CHAT.into(),
        online: false,
        last_seen: Some(afternoon),
    });
    send(Event::Calls {
        entries: vec![CallEntry {
            chat: CHAT.into(),
            id: "call".into(),
            video: false,
            outgoing: true,
            outcome: CallOutcome::Completed,
            seconds: Some(60),
            timestamp: afternoon,
        }],
        seen_at: 0,
    });
    send(Event::Statuses(vec![StatusThread {
        sender: CHAT.into(),
        name: "Maya Santos".into(),
        from_me: false,
        muted: false,
        items: vec![StatusItem {
            id: "status".into(),
            sender: CHAT.into(),
            sender_name: None,
            from_me: false,
            timestamp: afternoon,
            content: crate::model::Content::text("Good morning"),
            thumbnail: None,
            background: None,
            viewed: false,
            reactions: vec![],
            viewers: vec![],
        }],
    }]));
    wait_until("chat available", || !app.model().chat_snapshots.is_empty());
    app.emit(Input::SelectChat(account, CHAT.into()));
    wait_until("chat open", || {
        app.model().open_chat.active_chat.as_deref() == Some(CHAT)
    });
    let request = app.model().transcript_requests.initial;
    send(Event::Messages {
        chat: CHAT.into(),
        messages: (0..60)
            .map(|index| {
                let mut message = crate::archive::tests::message(
                    CHAT,
                    &format!("message-{index:02}"),
                    afternoon + index,
                    index % 2 == 0,
                );
                message.reactions = vec![crate::model::Reaction {
                    sender: CHAT.into(),
                    from_me: false,
                    emoji: "👍".into(),
                    count: None,
                }];
                message
            })
            .collect(),
        keep_states: Vec::new(),
        older: false,
        complete: true,
        request,
    });
    wait_until("messages loaded", || {
        app.model().open_chat.message_ids.len() == 60
    });

    let messages = app.model().messages.view.clone();
    let subtitle = app.window().conversation_subtitle();
    let shows = |root: &gtk::Widget, text: &str| {
        widgets_of::<gtk::Label>(root)
            .iter()
            .any(|label| label.is_mapped() && label.label().ends_with(text))
    };
    wait_until("the desktop's 12-hour clock", || {
        shows(messages.upcast_ref(), "1:05 PM") && subtitle.label().contains("1:05 PM")
    });
    assert!(!shows(messages.upcast_ref(), "13:05"));

    // Reading back in the history with the focus in the composer.
    let adjustment = messages.vadjustment().unwrap();
    wait_until("newest message", || {
        adjustment.value() > 0.0
            && adjustment.value() + adjustment.page_size() >= adjustment.upper() - 1.0
    });
    // As scrolling by hand does, before leaving the end.
    motion::cancel_auto_scroll();
    adjustment.set_value(adjustment.upper() / 3.0);
    let composer = app.model().composer_view.text_view();
    composer.grab_focus();
    wait_for_frames(&window, 5);
    let position = adjustment.value();
    assert!(position > 0.0 && position + adjustment.page_size() < adjustment.upper() - 48.0);
    announce(&bus, &"24h".to_variant());
    wait_until("24-hour messages", || {
        shows(messages.upcast_ref(), "13:05") && subtitle.label().contains("13:05")
    });
    wait_for_frames(&window, 5);
    assert!(!shows(messages.upcast_ref(), "1:05 PM"));
    assert!(
        (adjustment.value() - position).abs() < 1.0,
        "moved from {position} to {}",
        adjustment.value()
    );
    assert!(composer.has_focus());

    // Just above the end, with the focus on a reaction.
    motion::cancel_auto_scroll();
    adjustment.set_value(adjustment.upper() - adjustment.page_size() - 20.0);
    wait_for_frames(&window, 5);
    let reaction = widgets_of::<gtk::Button>(&messages)
        .into_iter()
        .filter(|button| button.is_mapped() && button.label().as_deref() == Some("👍"))
        .find(|button| {
            let bounds = button.compute_bounds(&messages).unwrap();
            bounds.y() > 100.0 && bounds.y() + bounds.height() < messages.height() as f32 - 100.0
        })
        .expect("a reaction in view");
    assert!(reaction.grab_focus());
    wait_for_frames(&window, 5);
    let position = adjustment.value();
    let above_end = adjustment.upper() - adjustment.page_size() - position;
    assert!(
        (10.0..48.0).contains(&above_end),
        "{above_end}px above the end"
    );
    announce(&bus, &"12h".to_variant());
    wait_until("12-hour messages", || {
        shows(messages.upcast_ref(), "1:05 PM")
    });
    wait_for_frames(&window, 5);
    assert!(
        (adjustment.value() - position).abs() < 1.0,
        "moved from {position} to {}",
        adjustment.value()
    );
    assert!(reaction.has_focus());
    announce(&bus, &"24h".to_variant());
    wait_until("24-hour messages again", || {
        shows(messages.upcast_ref(), "13:05")
    });

    app.emit(Input::ShowCalls(true));
    let calls = app.model().calls.list.clone();
    let call = || calls.row_at_index(0).and_downcast::<adw::ActionRow>();
    wait_until("call", || call().is_some_and(|row| row.is_mapped()));
    let row = call().unwrap();
    assert!(row.subtitle().unwrap().contains("13:05"));
    row.grab_focus();
    announce(&bus, &"12h".to_variant());
    wait_until("12-hour call", || {
        row.subtitle().unwrap().contains("1:05 PM")
    });
    assert_eq!(call().as_ref(), Some(&row));
    assert!(row.has_focus());

    // A value of the wrong type is ignored; the next one still arrives.
    announce(&bus, &12_u32.to_variant());
    wait_for_frames(&window, 20);
    assert!(row.subtitle().unwrap().contains("1:05 PM"));
    app.emit(Input::SelectCall(0));
    let details = app.model().calls_details().clone();
    wait_until("call details", || shows(details.upcast_ref(), "1:05 PM"));
    announce(&bus, &"24h".to_variant());
    wait_until("24-hour call details", || {
        shows(details.upcast_ref(), "13:05")
    });
    announce(&bus, &"12h".to_variant());
    wait_until("12-hour call details", || {
        shows(details.upcast_ref(), "1:05 PM")
    });

    app.emit(Input::ShowStatus(true));
    let updates = app.model().status_ui.list.clone();
    wait_until("status", || shows(updates.upcast_ref(), "1:05 PM"));
    let row = widgets_of::<gtk::ListBoxRow>(&updates)
        .into_iter()
        .find(|row| shows(row.upcast_ref(), "1:05 PM"))
        .unwrap();
    row.grab_focus();
    announce(&bus, &"24h".to_variant());
    wait_until("24-hour status", || shows(row.upcast_ref(), "13:05"));
    assert!(row.has_focus());

    app.emit(Input::OpenStatus(CHAT.into()));
    let viewer = || app.model().status_viewer.clone();
    wait_until("status viewer", || {
        viewer().is_some_and(|viewer| shows(viewer.widget.upcast_ref(), "13:05"))
    });
    announce(&bus, &"12h".to_variant());
    wait_until("12-hour status viewer", || {
        shows(viewer().unwrap().widget.upcast_ref(), "1:05 PM")
    });

    send(Event::Link(LinkStatus::TemporarilyBanned {
        reason: BanReason::Other,
        until: Some(afternoon),
    }));
    wait_until("ban", || app.model().status.contains("1:05 PM"));
    announce(&bus, &"24h".to_variant());
    wait_until("24-hour ban", || app.model().status.contains("13:05"));
    window.close();
}
