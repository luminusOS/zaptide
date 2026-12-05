use super::*;
use relm4::ComponentController;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

fn wait_until(description: &str, mut ready: impl FnMut() -> bool) {
    let context = gtk::glib::MainContext::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {description}"
        );
        context.iteration(false);
    }
}

#[test]
#[ignore = "needs a display"]
fn application_open_forwards_uri_to_window_action() {
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.OpenFixture");
    let app = relm4::main_application();
    app.set_flags(app.flags() | gtk::gio::ApplicationFlags::NON_UNIQUE);
    install_link_open_handler(&app);
    app.register(None::<&gtk::gio::Cancellable>).unwrap();
    let window = gtk::ApplicationWindow::new(&app);
    let received = Rc::new(RefCell::new(None::<String>));
    let observed = received.clone();
    let action =
        gtk::gio::SimpleAction::new("open-whatsapp-link", Some(&String::static_variant_type()));
    action.connect_activate(move |_, value| {
        *observed.borrow_mut() = value.and_then(|value| value.get::<String>());
    });
    window.add_action(&action);
    window.present();
    let uri = "whatsapp://send?phone=12025550137&text=hello%20world";
    app.open(&[gtk::gio::File::for_uri(uri)], "");
    wait_until("open action", || received.borrow().is_some());
    assert_eq!(
        whatsapp_link::parse(received.borrow().as_deref().unwrap()),
        whatsapp_link::parse(uri)
    );
}

#[test]
#[ignore = "needs a display and a private session bus"]
fn application_open_reaches_primary_on_cold_and_remote_launch() {
    const TEST_NAME: &str = "application::sidebar_runtime_tests::application_open_reaches_primary_on_cold_and_remote_launch";
    const CHILD: &str = "ZAPTIDE_OPEN_TEST_CHILD";
    const OUTPUT: &str = "ZAPTIDE_OPEN_TEST_OUTPUT";
    if let Ok(uri) = std::env::var(CHILD) {
        use std::io::Write;
        let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.OpenProcessFixture");
        let app = relm4::main_application();
        install_link_open_handler(&app);
        app.connect_startup(|app| {
            let window = gtk::ApplicationWindow::new(app);
            let action = gtk::gio::SimpleAction::new(
                "open-whatsapp-link",
                Some(&String::static_variant_type()),
            );
            let app = app.downgrade();
            action.connect_activate(move |_, value| {
                let uri = value.and_then(|value| value.get::<String>()).unwrap();
                let path = std::env::var_os(OUTPUT).unwrap();
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .unwrap();
                writeln!(file, "{uri}").unwrap();
                if std::fs::read_to_string(path).unwrap().lines().count() == 2
                    && let Some(app) = app.upgrade()
                {
                    app.quit();
                }
            });
            window.add_action(&action);
            window.present();
        });
        let status = app.run_with_args(&["zaptide-open-fixture", &uri]);
        assert_eq!(status, gtk::glib::ExitCode::SUCCESS);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("received");
    let executable = std::env::current_exe().unwrap();
    let spawn = |uri: &str| {
        std::process::Command::new(&executable)
            .args(["--exact", TEST_NAME, "--ignored"])
            .env(CHILD, uri)
            .env(OUTPUT, &output)
            .spawn()
            .unwrap()
    };
    let mut primary = spawn("whatsapp://send?text=first");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !output.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    if !output.exists() {
        let _ = primary.kill();
        let _ = primary.wait();
        panic!("cold launch did not deliver the link");
    }
    let mut secondary = spawn("whatsapp://send?text=second");
    while Instant::now() < deadline {
        if primary.try_wait().unwrap().is_some() && secondary.try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let primary_status = primary.try_wait().unwrap();
    let secondary_status = secondary.try_wait().unwrap();
    if primary_status.is_none() {
        let _ = primary.kill();
        let _ = primary.wait();
    }
    if secondary_status.is_none() {
        let _ = secondary.kill();
        let _ = secondary.wait();
    }
    assert!(primary_status.is_some_and(|status| status.success()));
    assert!(secondary_status.is_some_and(|status| status.success()));
    let received = std::fs::read_to_string(output).unwrap();
    let links: Vec<_> = received
        .lines()
        .map(|line| whatsapp_link::parse(line).unwrap().text.unwrap())
        .collect();
    assert_eq!(links, ["first", "second"]);
}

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

#[test]
#[ignore = "needs a display"]
fn saved_link_waits_for_chat_snapshot_and_connection() {
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.LinkStartupFixture");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    let (backend, events, _commands) = Backend::detached_with_commands();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let notifier = app.model().notifier.clone();
    app.emit(Input::OpenExternalWhatsAppLink(
        "whatsapp://send?phone=12025550137&text=Shared".into(),
    ));
    wait_until("save queued", || {
        !app.model().shared_link_saves_inflight.is_empty()
    });
    let request = app.model().shared_link_saves_inflight[0].2;
    send_event(
        &events,
        &notifier,
        Event::SharedLinkSaved {
            uri: "whatsapp://send?phone=12025550137&text=Shared".into(),
            request,
            saved: true,
        },
    );
    wait_until("saved link waiting", || {
        app.model().waiting_shared_links.len() == 1
    });
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    assert!(app.model().draft.is_empty());
    send_event(
        &events,
        &notifier,
        Event::Chats(vec![crate::model::Chat::new(
            "12025550137@s.whatsapp.net".into(),
            "Synthetic contact".into(),
        )]),
    );
    wait_until("shared draft", || app.model().draft == "Shared");
    assert!(app.model().waiting_shared_links.is_empty());
}

#[test]
#[ignore = "needs a display"]
fn unknown_number_offers_to_copy_shared_text() {
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.MissingLinkFixture");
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
            status: crate::backend::LinkPhoneStatus::NotRegistered,
        },
    );
    wait_until("missing number dialog", || {
        app.widget().visible_dialog().is_some()
    });
    let dialog = app
        .widget()
        .visible_dialog()
        .unwrap()
        .downcast::<adw::AlertDialog>()
        .unwrap();
    assert!(dialog.has_response("copy"));
    assert!(!dialog.has_response("retry"));
    dialog.emit_by_name::<()>("response", &[&"close"]);
    wait_until("lookup finished", || app.model().link_lookup.is_none());
    assert!(app.model().draft.is_empty());
}

#[test]
#[ignore = "needs a display"]
fn consecutive_links_do_not_replace_the_first_text() {
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.ConsecutiveLinksFixture");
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
        "whatsapp://send?phone=12025550137&text=First".into(),
    ));
    app.emit(Input::OpenWhatsAppLink(
        "whatsapp://send?phone=12025550137&text=Second".into(),
    ));
    wait_until("draft conflict", || app.widget().visible_dialog().is_some());
    let buffer = app.model().composer_buffer.clone();
    assert_eq!(
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), false),
        "First"
    );
    assert_eq!(app.model().pending_link_texts.front().unwrap().2, "Second");
    app.widget()
        .visible_dialog()
        .unwrap()
        .downcast::<adw::AlertDialog>()
        .unwrap()
        .emit_by_name::<()>("response", &[&"append"]);
    wait_until("appended draft", || {
        let buffer = &app.model().composer_buffer;
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), false) == "First\nSecond"
    });
}

#[test]
#[ignore = "needs a display"]
fn failed_shared_text_save_is_retained_and_blocks_quit_until_copied() {
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.UnsavedLinkFixture");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    let (backend, _events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    app.widget().present();
    app.emit(Input::OpenExternalWhatsAppLink(
        "whatsapp://send?text=Unsaved".into(),
    ));
    wait_until("save failure", || app.widget().visible_dialog().is_some());
    assert_eq!(app.model().waiting_unsaved_shared_links.len(), 1);
    let dialog = app
        .widget()
        .visible_dialog()
        .unwrap()
        .downcast::<adw::AlertDialog>()
        .unwrap();
    dialog.emit_by_name::<()>("response", &[&"keep"]);
    wait_until("dialog dismissed", || !app.model().unsaved_link_dialog_open);
    app.emit(Input::Quit);
    wait_until("quit shows unsaved warning", || {
        app.model().unsaved_link_dialog_open
    });
    assert!(!app.model().shutdown_started);
    let dialog = app
        .widget()
        .visible_dialog()
        .unwrap()
        .downcast::<adw::AlertDialog>()
        .unwrap();
    dialog.emit_by_name::<()>("response", &[&"copy"]);
    wait_until("copied link removed from unsaved queue", || {
        app.model().waiting_unsaved_shared_links.is_empty()
    });
}

#[test]
#[ignore = "needs a display"]
fn shared_link_reaches_composer_and_survives_encrypted_archive_reopen() {
    use std::sync::{Arc, OnceLock};

    struct AttachNotifier(Arc<OnceLock<EventNotifier>>);
    impl crate::backend::Wake for AttachNotifier {
        fn wake(&self) {
            crate::backend::Wake::wake(self.0.get().expect("notifier attached"));
        }
    }

    let data = tempfile::tempdir().unwrap();
    let dirs = AppDirs::under(data.path());
    dirs.ensure().unwrap();
    let archive_path = data.path().join("synthetic-shared-links.db");
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.EncryptedSharedLinkFixture");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    let notifier_slot = Arc::new(OnceLock::new());
    let backend = Backend::spawn_shared_link_fixture(
        dirs.clone(),
        archive_path.clone(),
        AttachNotifier(notifier_slot.clone()),
        vec![crate::model::Chat::new(
            "12025550137@s.whatsapp.net".into(),
            "Synthetic contact".into(),
        )],
    );
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init { dirs });
    assert!(notifier_slot.set(app.model().notifier.clone()).is_ok());
    app.widget().present();
    wait_until("fixture backend", || {
        app.model().link.is_connected() && app.model().chat_snapshots.len() == 1
    });
    let uri = "whatsapp://send?phone=12025550137&text=Encrypted%20fixture";
    app.emit(Input::OpenExternalWhatsAppLink(uri.into()));
    wait_until("shared draft", || app.model().draft == "Encrypted fixture");
    assert!(app.model().waiting_unsaved_shared_links.is_empty());
    app.emit(Input::Quit);
    wait_until("backend shutdown", || {
        app.model().status == gettext("Shutdown complete")
    });
    let archive =
        crate::archive::Archive::open_encrypted_for_test(&archive_path, &[42; 32]).unwrap();
    assert_eq!(archive.shared_link_texts().unwrap(), [uri]);
}

#[test]
#[ignore = "needs a display"]
fn switching_accounts_requeues_the_pending_number_lookup() {
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.LinkSwitchFixture");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    let (backend, _events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let (first, second) = {
        let mut state = app.state().get_mut();
        let model = &mut state.model;
        let first = model.active_account;
        let second = model.registry.add();
        let mut session = super::accounts::AccountSession::detached_for_tests(second);
        session.dirs = AppDirs::under(&data.path().join("second"));
        session.dirs.ensure().unwrap();
        model.accounts.insert(second, session);
        model.link_lookup = Some((17, first, "12025550137".into(), Some("Shared".into())));
        model.link_lookup_inflight = true;
        (first, second)
    };
    app.emit(Input::SwitchAccount(second));
    wait_until("account switched", || app.model().active_account == second);
    assert!(app.model().link_lookup.is_none());
    assert!(!app.model().link_lookup_inflight);
    let (account, uri) = app.model().waiting_shared_links.front().unwrap().clone();
    assert_eq!(account, first);
    let link = whatsapp_link::parse(&uri).unwrap();
    assert_eq!(link.phone.as_deref(), Some("12025550137"));
    assert_eq!(link.text.as_deref(), Some("Shared"));
}

fn wait_for_frames(widget: &impl IsA<gtk::Widget>, count: u32) {
    let frames = Rc::new(Cell::new(0));
    let observed = frames.clone();
    widget.add_tick_callback(move |_, _| {
        let next = observed.get() + 1;
        observed.set(next);
        if next >= count {
            gtk::glib::ControlFlow::Break
        } else {
            gtk::glib::ControlFlow::Continue
        }
    });
    widget.queue_draw();
    wait_until("frame clock", || frames.get() >= count);
}

fn fixture_chats() -> Vec<crate::model::Chat> {
    (0..300)
        .map(|index| {
            let mut chat = crate::model::Chat::new(
                format!("fixture-{index:03}@s.whatsapp.net"),
                format!("Fixture {index:03}"),
            );
            chat.last_activity = 300 - i64::from(index);
            chat
        })
        .collect()
}

fn send_event(events: &mpsc::Sender<Event>, notifier: &EventNotifier, event: Event) {
    events.send(event).expect("detached backend event receiver");
    crate::backend::Wake::wake(notifier);
}

fn row_ids(model: &NativeApplication) -> Vec<String> {
    (0..model.chats.len())
        .map(|position| {
            model
                .chats
                .get_visible(position)
                .expect("chat model row")
                .borrow()
                .id
                .clone()
        })
        .collect()
}

fn list_filter_buttons(wrap: &adw::WrapBox) -> Vec<gtk::ToggleButton> {
    let mut result = Vec::new();
    let mut child = wrap.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Ok(button) = widget.downcast::<gtk::ToggleButton>() {
            result.push(button);
        }
    }
    result
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn profile_opens_list_manager() {
    profile_list_manager_fixture(360);
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn profile_opens_list_manager_desktop() {
    profile_list_manager_fixture(960);
}

fn profile_list_manager_fixture(width: i32) {
    fn find_row(widget: &gtk::Widget) -> Option<adw::ActionRow> {
        if let Some(row) = widget.downcast_ref::<adw::ActionRow>()
            && row.title() == "Manage lists"
        {
            return Some(row.clone());
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(row) = find_row(&current) {
                return Some(row);
            }
            child = current.next_sibling();
        }
        None
    }

    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.ProfileListsTest");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let window = app.widget().clone();
    window.set_default_size(width, 640);
    window.present();
    wait_for_frames(&window, 3);
    if width == 960 {
        assert!(
            std::process::Command::new("xdotool")
                .args([
                    "search",
                    "--name",
                    window.title().as_deref().unwrap(),
                    "windowsize",
                    "960",
                    "640",
                ])
                .status()
                .unwrap()
                .success()
        );
        wait_until("desktop fixture allocation", || window.width() >= 900);
    }
    assert!(
        if width == 360 {
            window.width() <= 450
        } else {
            window.width() >= 900
        },
        "requested {width}, allocated {}",
        window.width(),
    );
    send_event(
        &events,
        &app.model().notifier,
        Event::Profile {
            phone: Some("15550000001".into()),
            name: Some("Synthetic profile".into()),
        },
    );
    wait_until("synthetic account profile", || {
        app.model()
            .registry
            .entry(app.model().active_account)
            .is_some_and(|entry| entry.phone.is_some())
    });
    app.emit(Input::ShowProfile);
    wait_until("profile dialog", || window.visible_dialog().is_some());
    let profile = window.visible_dialog().unwrap();
    let row = find_row(profile.upcast_ref()).expect("profile list management");
    assert_eq!(
        row.subtitle().as_deref(),
        Some("Lists aren’t available yet")
    );
    send_event(
        &events,
        &app.model().notifier,
        Event::CustomListsUpdating(true),
    );
    wait_until("profile shows list recovery", || {
        row.subtitle().as_deref() == Some("Updating lists…")
    });
    for count in 0..=2 {
        let lists = (0..count)
            .map(|id| crate::model::CustomChatList {
                id: format!("profile-fixture-{id}"),
                ..Default::default()
            })
            .collect();
        send_event(
            &events,
            &app.model().notifier,
            Event::CustomLists(Some(lists)),
        );
        let expected = format!("{count} {}", if count == 1 { "list" } else { "lists" });
        wait_until("profile updates list count", || {
            row.subtitle().as_deref() == Some(expected.as_str())
        });
        if std::env::var("GTK_A11Y").as_deref() == Ok("test") {
            use gtk::glib::translate::{IntoGlib, ToGlibPtr, from_glib_full};
            let label = std::ffi::CString::new(format!("Manage lists: {expected}")).unwrap();
            let mismatch: Option<gtk::glib::GString> = unsafe {
                from_glib_full(gtk::ffi::gtk_test_accessible_check_property(
                    row.upcast_ref::<gtk::Widget>()
                        .upcast_ref::<gtk::Accessible>()
                        .to_glib_none()
                        .0,
                    gtk::AccessibleProperty::Label.into_glib(),
                    label.as_ptr(),
                ))
            };
            assert!(mismatch.is_none(), "profile accessible name: {mismatch:?}");
        }
    }
    row.emit_activate();
    wait_until("profile opens Lists", || {
        window
            .visible_dialog()
            .is_some_and(|dialog| dialog.title() == "Lists")
    });
    let manager = window.visible_dialog().unwrap();
    wait_for_frames(&window, 3);
    native_x11_input_on(window.upcast_ref(), manager.upcast_ref(), "Escape");
    wait_until("profile is restored", || {
        window.visible_dialog().as_ref() == Some(&profile)
    });
    wait_until("management row regains focus", || row.has_focus());
    wait_for_frames(&window, 4);
    let click_native_close = || {
        row.emit_activate();
        wait_until("Lists reopens for pointer close", || {
            window
                .visible_dialog()
                .is_some_and(|dialog| dialog.title() == "Lists")
        });
        let manager = window.visible_dialog().unwrap();
        wait_for_frames(&window, 3);
        let close = find_mapped(manager.upcast_ref(), &|focused| {
            use gtk::glib::translate::{IntoGlib, ToGlibPtr, from_glib_full};
            if focused.accessible_role() != gtk::AccessibleRole::Button || !focused.is_sensitive() {
                return false;
            }
            let name = std::ffi::CString::new(gettext("Close")).unwrap();
            // SAFETY: the accessible and NUL-terminated name remain alive during the call.
            let mismatch: Option<gtk::glib::GString> = unsafe {
                from_glib_full(gtk::ffi::gtk_test_accessible_check_property(
                    focused.upcast_ref::<gtk::Accessible>().to_glib_none().0,
                    gtk::AccessibleProperty::Label.into_glib(),
                    name.as_ptr(),
                ))
            };
            mismatch.is_none()
        })
        .expect("visible, sensitive native Close with accessible name");
        native_x11_input_on(window.upcast_ref(), &close, "click");
        wait_until("native Close restores profile", || {
            window.visible_dialog().as_ref() == Some(&profile)
        });
        wait_until("native Close restores origin focus", || row.has_focus());
        wait_for_frames(&window, 4);
    };
    click_native_close();
    let second = {
        let mut state = app.state().get_mut();
        let model = &mut state.model;
        let id = model.registry.add();
        model.registry.entry_mut(id).unwrap().phone = Some("15550000002".into());
        let mut session = super::accounts::AccountSession::detached_for_tests(id);
        session.dirs = AppDirs::under(&data.path().join("second"));
        session.dirs.ensure().unwrap();
        session.custom_lists = Some(Vec::new());
        model.accounts.insert(id, session);
        id
    };
    row.emit_activate();
    wait_until("Lists reopens before switching accounts", || {
        window
            .visible_dialog()
            .is_some_and(|dialog| dialog.title() == "Lists")
    });
    app.emit(Input::SwitchAccount(second));
    wait_until("switch closes profile", || {
        app.model().active_account == second && window.visible_dialog().is_none()
    });
    app.emit(Input::ShowProfile);
    wait_until("second account profile", || {
        window.visible_dialog().is_some()
    });
    let row = find_row(window.visible_dialog().unwrap().upcast_ref()).unwrap();
    assert_eq!(row.subtitle().as_deref(), Some("0 lists"));
    window.destroy();
}

fn find_filter_button(widget: &gtk::Widget) -> Option<gtk::MenuButton> {
    if let Some(button) = widget.downcast_ref::<gtk::MenuButton>()
        && button.has_css_class("zaptide-filter-button")
    {
        return Some(button.clone());
    }
    let mut child = widget.first_child();
    while let Some(current) = child {
        if let Some(button) = find_filter_button(&current) {
            return Some(button);
        }
        child = current.next_sibling();
    }
    None
}

fn run_filter_atspi_probe(selected: bool) {
    let Ok(probe) = std::env::var("ZAPTIDE_TEST_FILTER_ATSPI") else {
        return;
    };
    let mut child = std::process::Command::new("python3")
        .arg(probe)
        .arg(if selected { "selected" } else { "unselected" })
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "filter AT-SPI probe timed out");
        gtk::glib::MainContext::default().iteration(false);
    };
    assert!(status.success(), "filter AT-SPI probe failed");
}

fn native_wayland_key(keysym: u32) {
    assert_eq!(
        std::env::var("ZAPTIDE_TEST_PRIVATE_WAYLAND").as_deref(),
        Ok("1")
    );
    let script = r#"
import sys, time
from gi.repository import Gio, GLib
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
name = 'org.gnome.Mutter.RemoteDesktop'
def call(path, interface, method, args=None):
    return bus.call_sync(name, path, interface, method, args, None, Gio.DBusCallFlags.NONE, 5000, None)
path = call('/org/gnome/Mutter/RemoteDesktop', name, 'CreateSession').unpack()[0]
interface = name + '.Session'
call(path, interface, 'Start')
for pressed in (True, False):
    call(path, interface, 'NotifyKeyboardKeysym', GLib.Variant('(ub)', (0xffe1, pressed)))
    time.sleep(.15)
time.sleep(.3)
for pressed in (True, False):
    call(path, interface, 'NotifyKeyboardKeysym', GLib.Variant('(ub)', (int(sys.argv[1]), pressed)))
    time.sleep(.15)
time.sleep(.3)
call(path, interface, 'Stop')
"#;
    let mut process = std::process::Command::new("python3")
        .args(["-c", script, &keysym.to_string()])
        .spawn()
        .expect("Mutter RemoteDesktop");
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = process.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "Wayland keyboard timed out");
        gtk::glib::MainContext::default().iteration(false);
    };
    assert!(status.success(), "Wayland keyboard injection failed");
}

struct WaylandKeyboardGuard(std::process::Child);

impl WaylandKeyboardGuard {
    fn new() -> Self {
        use std::io::BufRead;
        use std::process::Stdio;

        let script = r#"
import sys
from gi.repository import Gio, GLib
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
name = 'org.gnome.Mutter.RemoteDesktop'
def call(path, interface, method, args=None):
    return bus.call_sync(name, path, interface, method, args, None, Gio.DBusCallFlags.NONE, 5000, None)
path = call('/org/gnome/Mutter/RemoteDesktop', name, 'CreateSession').unpack()[0]
interface = name + '.Session'
call(path, interface, 'Start')
for pressed in (True, False):
    call(path, interface, 'NotifyKeyboardKeysym', GLib.Variant('(ub)', (0xffe1, pressed)))
print('ready', flush=True)
sys.stdin.read()
call(path, interface, 'Stop')
"#;
        let mut child = std::process::Command::new("python3")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start virtual keyboard");
        let mut ready = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut ready)
            .expect("read virtual keyboard status");
        assert_eq!(ready.trim(), "ready");
        Self(child)
    }
}

impl Drop for WaylandKeyboardGuard {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

fn native_wayland_click(popover: &gtk::Popover, target: &impl IsA<gtk::Widget>) {
    let surface = popover.native().unwrap().surface().unwrap();
    let popup = surface.dynamic_cast::<gtk::gdk::Popup>().unwrap();
    let bounds = target.as_ref().compute_bounds(popover).unwrap();
    let x = f64::from(popup.position_x()) + f64::from(bounds.x() + bounds.width() / 2.0);
    let y = f64::from(popup.position_y()) + f64::from(bounds.y() + bounds.height() / 2.0);
    eprintln!(
        "POINTER x={x} y={y} popup=({}, {}) bounds={bounds:?}",
        popup.position_x(),
        popup.position_y()
    );
    native_wayland_click_coordinates(x, y);
}

fn native_wayland_click_coordinates(x: f64, y: f64) {
    let script = r#"
import sys, time
from gi.repository import Gio, GLib
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
name = 'org.gnome.Mutter.RemoteDesktop'
def call(path, interface, method, args=None):
    return bus.call_sync(name, path, interface, method, args, None, Gio.DBusCallFlags.NONE, 5000, None)
path = call('/org/gnome/Mutter/RemoteDesktop', name, 'CreateSession').unpack()[0]
interface = name + '.Session'
call(path, interface, 'Start')
for pressed in (True, False):
    call(path, interface, 'NotifyKeyboardKeysym', GLib.Variant('(ub)', (0xffe1, pressed)))
    time.sleep(.15)
for x,y in [(-10000.,-10000.),(-10000.,-10000.),(float(sys.argv[1]),float(sys.argv[2]))]:
    call(path, interface, 'NotifyPointerMotionRelative', GLib.Variant('(dd)', (x,y)))
    time.sleep(.25)
for state in (True,False):
    call(path, interface, 'NotifyPointerButton', GLib.Variant('(ib)', (272,state)))
    time.sleep(.2)
time.sleep(.3)
call(path, interface, 'Stop')
"#;
    let mut child = std::process::Command::new("python3")
        .args(["-c", script, &x.to_string(), &y.to_string()])
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(Instant::now() < deadline, "pointer injection timed out");
        gtk::glib::MainContext::default().iteration(false);
    }
}

#[test]
#[ignore = "requires private Xvfb, Python, X11 and XTest"]
fn custom_list_sqlite_worker_reaches_gtk_through_sdk_label_events() {
    use std::sync::{Arc, OnceLock};
    use whatsapp_rust::TokioRuntime;
    use whatsapp_rust::appstate_sync::AppStateProcessor;
    use whatsapp_rust::store::{AppStateSyncKey, AppSyncStore, SqliteDatabase, SqliteStore};
    use whatsapp_rust::types::events as wa_events;
    use whatsapp_rust::waproto::whatsapp as wa;

    struct AttachNotifier(Arc<OnceLock<EventNotifier>>);

    impl crate::backend::Wake for AttachNotifier {
        fn wake(&self) {
            crate::backend::Wake::wake(self.0.get().expect("fixture notifier attached"));
        }
    }

    async fn save_list(
        processor: &AppStateProcessor,
        signals: Option<&crate::backend::SdkEvents>,
        version: u64,
        name: Option<&str>,
        members: &[&str],
    ) {
        fn record(index: String, value: wa::SyncActionValue) -> wa::SyncdPlainTextRecord {
            let mut action = wa::SyncActionData::default();
            action.index = Some(index.into_bytes());
            action.value = value.into();
            let mut record = wa::SyncdPlainTextRecord::default();
            record.key_id = Some(b"synthetic-key".to_vec());
            record.mac = Some(vec![42; 32]);
            record.value = action.into();
            record
        }
        let mut records = Vec::new();
        if let Some(name) = name {
            let mut value = wa::SyncActionValue::default();
            let edit = value.label_edit_action.get_or_insert_default();
            edit.name = Some(name.into());
            edit.r#type = Some(wa::sync_action_value::label_edit_action::ListType::CUSTOM);
            records.push(record(r#"["label_edit","shared"]"#.into(), value));
        }
        for member in members {
            let mut value = wa::SyncActionValue::default();
            value
                .label_association_action
                .get_or_insert_default()
                .labeled = Some(true);
            records.push(record(
                format!(r#"["label_jid","shared","{member}"]"#),
                value,
            ));
        }
        let mut snapshot_version = wa::SyncdVersion::default();
        snapshot_version.version = Some(version);
        let mut recovery = wa::SyncdSnapshotRecovery::default();
        recovery.collection_name = Some("regular".into());
        recovery.collection_lthash = Some(vec![0; 128]);
        recovery.version = snapshot_version.into();
        recovery.mutation_records = records;
        processor
            .apply_snapshot_recovery(recovery, "regular", &|| true)
            .await
            .unwrap();
        let Some(signals) = signals else {
            return;
        };
        let mut edit = wa::sync_action_value::LabelEditAction::default();
        edit.name = name.map(str::to_owned);
        signals.dispatch(wa_events::Event::LabelEditUpdate(
            wa_events::LabelEditUpdate::builder()
                .label_id("shared".into())
                .timestamp(whatsapp_rust::wacore::time::now_utc())
                .action(Box::new(edit))
                .from_full_sync(false)
                .build(),
        ));
    }

    async fn provision(db: &SqliteDatabase, device: Option<i32>, account: &str) -> SqliteStore {
        use whatsapp_rust::store::DeviceStore;
        let store = match device {
            Some(id) => db.provision_device(id).await.unwrap(),
            None => db.create_device().await.unwrap(),
        };
        let mut identity = store.load().await.unwrap().expect("provisioned device");
        identity.pn = Some(account.parse().unwrap());
        store.save(&identity).await.unwrap();
        store
            .set_sync_key(
                b"synthetic-key",
                AppStateSyncKey {
                    key_data: vec![17; 32],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        store
    }

    fn mapped_text(widget: &gtk::Widget, text: &str) -> bool {
        if widget.is_mapped()
            && widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text() == text)
        {
            return true;
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            if mapped_text(&widget, text) {
                return true;
            }
            child = widget.next_sibling();
        }
        false
    }

    fn capture(window: &impl IsA<gtk::Widget>, name: &str) {
        let Some(folder) = std::env::var_os("ZAPTIDE_LIST_FIXTURE_SCREENSHOTS") else {
            return;
        };
        let root = window.as_ref();
        let native = root.native().unwrap();
        let renderer = native.renderer().unwrap();
        let paintable = gtk::WidgetPaintable::new(Some(root));
        let frame = gtk::Snapshot::new();
        paintable.snapshot(&frame, f64::from(root.width()), f64::from(root.height()));
        renderer
            .render_texture(frame.to_node().unwrap(), None)
            .save_to_png(std::path::PathBuf::from(folder).join(name))
            .unwrap();
    }

    const MEMBER: &str = "15550000001@s.whatsapp.net";
    const OTHER: &str = "15550000002@s.whatsapp.net";
    const LIST: &str = "Saturday, 8h";
    let mut chats = Vec::new();
    for (id, name, unread, archived) in [
        (MEMBER, "Class 3A", 2, false),
        (OTHER, "Class 4B", 3, false),
        ("15550000003@s.whatsapp.net", "Class 5C", 0, false),
        ("15550000004@s.whatsapp.net", "Project", 1, false),
        ("15550000005@s.whatsapp.net", "Class archived", 1, true),
    ] {
        let mut chat = crate::model::Chat::new(id.into(), name.into());
        chat.unread = unread;
        chat.archived = archived;
        chat.last_activity = 10 - chats.len() as i64;
        chats.push(chat);
    }
    let data = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (db, store, other_store, processor, other_processor) = runtime.block_on(async {
        let db = SqliteDatabase::open(
            data.path().join("sdk-fixture.db").to_str().unwrap(),
            Default::default(),
        )
        .await
        .unwrap();
        let store = provision(&db, Some(1), "15550003001@s.whatsapp.net").await;
        let other_store = provision(&db, None, "15550003002@s.whatsapp.net").await;
        let processor = AppStateProcessor::new(Arc::new(store.clone()), Arc::new(TokioRuntime));
        let other_processor =
            AppStateProcessor::new(Arc::new(other_store.clone()), Arc::new(TokioRuntime));
        save_list(
            &other_processor,
            None,
            1,
            Some("Second account list"),
            &[MEMBER],
        )
        .await;
        (db, store, other_store, processor, other_processor)
    });
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.CustomListWorkerTest");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    let dirs = AppDirs::under(&data.path().join("first"));
    dirs.ensure().unwrap();
    let notifier_slot = Arc::new(OnceLock::new());
    let (backend, signals) = Backend::spawn_list_fixture(
        dirs.clone(),
        AttachNotifier(notifier_slot.clone()),
        store.clone(),
        chats.clone(),
    );
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init { dirs });
    assert!(notifier_slot.set(app.model().notifier.clone()).is_ok());
    let window = app.widget().clone();
    window.set_default_size(960, 640);
    window.set_title(Some("ZapTide Custom Lists Worker Fixture"));
    window.present();
    wait_until("worker connects with fixture chats", || {
        app.model().link.is_connected() && app.model().chats.len() == 4
    });
    wait_until("wide layout maps the transcript and sidebar", || {
        app.model().transcript_view.widget().is_mapped() && app.model().chats.view.is_mapped()
    });
    assert!(app.model().custom_lists.is_none());

    runtime.block_on(save_list(
        &processor,
        Some(&signals),
        1,
        Some(LIST),
        &[MEMBER, "15550000003@s.whatsapp.net"],
    ));
    let combo = app.model().sidebar.model().list_filter_widget();
    wait_until("watch delivers SQLite list to dropdown", || {
        list_filter_buttons(&combo).len() == 1
    });
    let list_view = app.model().chats.view.clone();
    wait_until("the committed list appears on the member row", || {
        row_wrapper(&list_view, MEMBER).is_some_and(|row| mapped_text(&row, LIST))
    });
    wait_for_frames(&window, 2);
    capture(&window, "gtk-01-list-chips.png");

    app.emit(Input::Filter(ChatFilterInput::Unread(true)));
    app.emit(Input::SearchChats("class".into()));
    wait_until("unread search", || row_ids(&app.model()) == [MEMBER, OTHER]);
    list_filter_buttons(&combo)[0].emit_clicked();
    wait_until("list intersects unread, search and archive filters", || {
        row_ids(&app.model()) == [MEMBER]
    });
    wait_for_frames(&window, 2);
    let list_empty_description = mapped_text(
        window.upcast_ref(),
        "Choose a conversation from Saturday, 8h to start messaging.",
    );
    assert!(!mapped_text(
        &row_wrapper(&list_view, MEMBER).unwrap(),
        LIST
    ));
    capture(&window, "gtk-02-filtered-list.png");

    assert!(list_view.grab_focus());
    wait_for_frames(&window, 2);
    native_x11_input_on(window.upcast_ref(), list_view.upcast_ref(), "Down");
    wait_until("keyboard highlights the member without opening it", || {
        app.model().chat_projection.selected_id() == Some(MEMBER)
            && app.model().open_chat.active_chat.is_none()
    });
    runtime.block_on(save_list(&processor, None, 2, None, &[]));
    signals.dispatch(wa_events::Event::AppStateSyncFailed(
        wa_events::AppStateSyncFailed::builder()
            .fatal(Vec::new())
            .retryable(vec!["regular_low".into()])
            .skipped(Vec::new())
            .connected(true)
            .build(),
    ));
    wait_until(
        "snapshot removal without label event restores filtered rows",
        || row_ids(&app.model()) == [MEMBER, OTHER] && list_filter_buttons(&combo).is_empty(),
    );
    assert!(app.model().selected_custom_list.is_none());
    assert!(app.model().open_chat.active_chat.is_none());
    assert!(app.model().chat_projection.selected_id().is_none());
    assert_eq!(
        app.model().chats.selection_model.selected(),
        gtk::INVALID_LIST_POSITION
    );
    wait_for_frames(&window, 2);
    assert!(!mapped_text(
        &row_wrapper(&list_view, MEMBER).unwrap(),
        LIST
    ));
    assert!(!mapped_text(
        window.upcast_ref(),
        "Choose a conversation from Saturday, 8h to start messaging."
    ));
    assert!(
        gtk::prelude::GtkWindowExt::focus(&window).is_some_and(|widget| {
            widget == *list_view.upcast_ref::<gtk::Widget>() || widget.is_ancestor(&list_view)
        }),
        "replacing the filtered rows must leave keyboard focus in the chat list"
    );
    native_x11_input_on(window.upcast_ref(), list_view.upcast_ref(), "Up");
    wait_until("keyboard highlights the last restored row", || {
        app.model().chat_projection.selected_id() == Some(OTHER)
    });
    native_x11_input_on(window.upcast_ref(), list_view.upcast_ref(), "Return");
    wait_until("keyboard opens restored row", || {
        app.model().open_chat.active_chat.as_deref() == Some(OTHER)
    });

    runtime.block_on(save_list(
        &processor,
        Some(&signals),
        3,
        Some(LIST),
        &[MEMBER],
    ));
    wait_until("first account list returns", || {
        list_filter_buttons(&combo).len() == 1
    });
    list_filter_buttons(&combo)[0].emit_clicked();
    wait_until("reselected first account filter", || {
        app.model().selected_custom_list.as_deref() == Some("shared")
    });
    let first = app.model().active_account;
    let second = {
        let mut state = app.state().get_mut();
        let model = &mut state.model;
        let id = model.registry.add();
        model.registry.entry_mut(id).unwrap().linked = true;
        let mut session = super::accounts::AccountSession::detached_for_tests(id);
        session.dirs = AppDirs::under(&data.path().join("second"));
        session.dirs.ensure().unwrap();
        let (notifier, drain) = EventNotifier::new();
        let (mut backend, _) =
            Backend::spawn_list_fixture(session.dirs.clone(), notifier.clone(), other_store, chats);
        let sender = app.sender().clone();
        session.drain = Some(GlibEventDrain::install(
            &notifier,
            drain,
            gtk::glib::MainContext::default(),
            move || {
                let _ = sender.send(Input::BackendReady(id));
            },
        ));
        session.notifier = notifier;
        backend.take_startup().unwrap().send(()).unwrap();
        session.backend = Some(backend);
        model.accounts.insert(id, session);
        id
    };
    app.emit(Input::SwitchAccount(second));
    wait_until("second SQLite list appears unselected", || {
        app.model().active_account == second
            && list_filter_buttons(&combo).first().is_some_and(|button| {
                !button.is_active()
                    && button.tooltip_text().as_deref() == Some("Second account list")
            })
    });
    app.emit(Input::FilterCustomList(first, Some("shared".into())));
    wait_for_frames(&window, 2);
    assert!(app.model().selected_custom_list.is_none());
    list_filter_buttons(&combo)[0].emit_clicked();
    wait_until("second catalogue selected", || {
        app.model().selected_custom_list.as_deref() == Some("shared")
    });
    app.model()
        .backend
        .as_ref()
        .unwrap()
        .send(crate::backend::Command::Unlink);
    wait_until("worker logout clears catalogue, filter and rows", || {
        let model = app.model();
        matches!(model.link, LinkStatus::LoggedOut)
            && model.custom_lists.is_none()
            && model.selected_custom_list.is_none()
            && model.chats.is_empty()
            && model.open_chat.active_chat.is_none()
    });
    {
        let mut state = app.state().get_mut();
        let model = &mut state.model;
        model.backend.as_mut().unwrap().shutdown();
        model
            .accounts
            .get_mut(&first)
            .unwrap()
            .backend
            .as_mut()
            .unwrap()
            .shutdown();
    }
    drop((db, other_processor));
    window.destroy();
    assert!(
        list_empty_description,
        "the empty transcript must name the active list"
    );
}

#[test]
#[ignore = "requires a display and a dedicated test process"]
fn list_addition_toast_replaces_previous_result_and_leaves_with_account() {
    use crate::model::{CustomChatList, ListChangeOutcome};
    use crate::settings::Language;

    fn label_text(widget: &gtk::Widget) -> Option<String> {
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            return Some(label.text().into());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            if let Some(text) = label_text(&widget) {
                return Some(text);
            }
            child = widget.next_sibling();
        }
        None
    }

    let code = std::env::var("ZAPTIDE_TEST_LIST_LANGUAGE").unwrap_or_else(|_| "en".into());
    let (language, rejected, confirmed) = match code.as_str() {
        "en" => (
            Language::English,
            "Could not add “Synthetic Person” to “Saturday”",
            "Added “Synthetic Group” to “Saturday”",
        ),
        "pt_BR" => (
            Language::PortugueseBrazil,
            "Não foi possível adicionar “Synthetic Person” à lista “Saturday”",
            "Conversa “Synthetic Group” adicionada à lista “Saturday”",
        ),
        "es" => (
            Language::Spanish,
            "No se pudo añadir «Synthetic Person» a «Saturday»",
            "Se añadió «Synthetic Group» a «Saturday»",
        ),
        "tr_TR" => (
            Language::Turkish,
            "“Synthetic Person” sohbeti “Saturday” listesine eklenemedi",
            "“Synthetic Group” sohbeti “Saturday” listesine eklendi",
        ),
        _ => panic!("unsupported fixture language: {code}"),
    };
    let locale = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/locale");
    crate::i18n::select_catalog_for_test(&locale, language);

    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.ListAdditionToastTest");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let notifier = app.model().notifier.clone();
    let window = app.widget().clone();
    window.set_default_size(1100, 760);
    window.present();
    let overlay = window
        .content()
        .and_downcast::<adw::ToastOverlay>()
        .unwrap();
    let capture = |stage: &str| {
        let Some(folder) = std::env::var_os("ZAPTIDE_TEST_CAPTURE_DIR") else {
            return;
        };
        let paintable = gtk::WidgetPaintable::new(Some(&window));
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(
            &snapshot,
            f64::from(window.width()),
            f64::from(window.height()),
        );
        window
            .renderer()
            .unwrap()
            .render_texture(snapshot.to_node().unwrap(), None)
            .save_to_png(std::path::PathBuf::from(folder).join(format!("{stage}-{code}.png")))
            .unwrap();
    };

    let shown_toasts = || {
        let mut titles = Vec::new();
        let mut child = overlay.first_child();
        while let Some(widget) = child {
            if widget.css_name() == "toast"
                && widget.is_mapped()
                && widget.opacity() > 0.0
                && widget.compute_bounds(&overlay).is_some_and(|bounds| {
                    bounds.width() > 0.0
                        && bounds.height() > 0.0
                        && bounds.y() < overlay.height() as f32
                        && bounds.y() + bounds.height() > 0.0
                })
            {
                titles.push(label_text(&widget).expect("visible toast title"));
            }
            child = widget.next_sibling();
        }
        titles
    };
    let settle_toast_animation = || {
        let elapsed = Rc::new(Cell::new(false));
        let callback_flag = elapsed.clone();
        gtk::glib::timeout_add_local_once(Duration::from_millis(400), move || {
            callback_flag.set(true);
        });
        wait_until("toast transition", || elapsed.get());
        wait_for_frames(&window, 2);
    };
    let person = "15550000002@s.whatsapp.net";
    let group = "120363000000000001@g.us";
    let catalogs = |members: &[&str]| {
        Event::CustomLists(Some(vec![CustomChatList {
            id: "saturday".into(),
            name: Some("Saturday".into()),
            editable: true,
            members: std::sync::Arc::new(members.iter().map(|id| (*id).into()).collect()),
            ..Default::default()
        }]))
    };
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    send_event(
        &events,
        &notifier,
        Event::Chats(vec![
            crate::model::Chat::new(person.into(), "Synthetic Person".into()),
            crate::model::Chat::new(group.into(), "Synthetic Group".into()),
        ]),
    );
    send_event(&events, &notifier, catalogs(&[]));
    let list = app.model().chats.view.clone();
    wait_until("synthetic sidebar and catalogue", || {
        app.model().custom_lists.is_some() && row_wrapper(&list, group).is_some()
    });
    let result = |chat: &str, outcome| {
        send_event(
            &events,
            &notifier,
            Event::CustomListChange {
                kind: crate::model::ListChangeKind::AddChat,
                chat: chat.into(),
                list: "saturday".into(),
                list_name: Some("Saturday".into()),
                outcome,
            },
        );
    };
    result(person, ListChangeOutcome::Rejected);
    settle_toast_animation();
    let first_result = shown_toasts();
    capture("rejected-person");

    let row = row_wrapper(&list, group).unwrap();
    assert!(row.grab_focus());
    send_event(&events, &notifier, catalogs(&[group]));
    result(group, ListChangeOutcome::Confirmed);
    settle_toast_animation();
    let second_result = shown_toasts();
    capture("confirmed-group");
    assert_eq!(gtk::prelude::RootExt::focus(&window), Some(row));

    let Event::CustomLists(Some(mut pending)) = catalogs(&[group]) else {
        unreachable!()
    };
    pending[0].pending = std::sync::Arc::new([person.into()].into_iter().collect());
    send_event(&events, &notifier, Event::CustomLists(Some(pending)));
    wait_until("person pending in Saturday", || {
        app.model().custom_lists.as_ref().unwrap()[0]
            .pending
            .contains(person)
    });
    send_event(&events, &notifier, Event::CustomLists(Some(vec![])));
    result(person, ListChangeOutcome::Unavailable);
    settle_toast_animation();
    let unavailable = match code.as_str() {
        "en" => "Could not add “Synthetic Person”: “Saturday” is unavailable",
        "pt_BR" => {
            "Não foi possível adicionar “Synthetic Person”: a lista “Saturday” está indisponível"
        }
        "es" => "No se pudo añadir «Synthetic Person»: «Saturday» no está disponible",
        "tr_TR" => "“Synthetic Person” sohbeti eklenemedi: “Saturday” listesi kullanılamıyor",
        _ => unreachable!(),
    };
    assert_eq!(
        shown_toasts(),
        [unavailable],
        "removed list keeps its request name"
    );
    capture("unavailable-removed-list");

    let first = app.model().active_account;
    let second = {
        let mut state = app.state().get_mut();
        let model = &mut state.model;
        let id = model.registry.add();
        let mut session = super::accounts::AccountSession::detached_for_tests(id);
        session.dirs = AppDirs::under(&data.path().join("second"));
        session.dirs.ensure().unwrap();
        session.link = LinkStatus::Connected;
        model.accounts.insert(id, session);
        id
    };
    app.emit(Input::SwitchAccount(second));
    wait_until("second account is active", || {
        app.model().active_account == second
    });
    result(person, ListChangeOutcome::Rejected);
    send_event(&events, &notifier, catalogs(&[group]));
    wait_until("late events were drained for the hidden account", || {
        app.model().accounts[&first]
            .custom_lists
            .as_ref()
            .is_some_and(|lists| !lists.is_empty())
    });
    settle_toast_animation();
    let after_switch = shown_toasts();
    capture("switched-account");
    assert_eq!(
        (first_result, second_result, after_switch),
        (vec![rejected.into()], vec![confirmed.into()], vec![]),
        "visible results after rejection, confirmation and switch"
    );
    window.destroy();
}

#[test]
#[ignore = "requires a display and a dedicated test process"]
fn custom_list_filter_tracks_selection_empty_catalog_and_account_switch() {
    use crate::model::CustomChatList;
    use std::sync::Arc;

    if let Ok(code) = std::env::var("ZAPTIDE_TEST_FILTER_LOCALE") {
        let language = match code.as_str() {
            "en" => crate::settings::Language::English,
            "pt_BR" => crate::settings::Language::PortugueseBrazil,
            "es" => crate::settings::Language::Spanish,
            "tr_TR" => crate::settings::Language::Turkish,
            _ => panic!("unsupported language"),
        };
        crate::i18n::select_catalog_for_test(
            std::path::Path::new(&std::env::var("ZAPTIDE_TEST_LOCALE_DIR").unwrap()),
            language,
        );
    }
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.CustomListFilterTest");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    if std::env::var_os("ZAPTIDE_TEST_FILTER_RTL").is_some() {
        gtk::Widget::set_default_direction(gtk::TextDirection::Rtl);
    }
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    if let Ok(theme) = std::env::var("ZAPTIDE_TEST_FILTER_THEME") {
        let scheme = match theme.as_str() {
            "light" => adw::ColorScheme::ForceLight,
            "dark" => adw::ColorScheme::ForceDark,
            _ => panic!("invalid fixture theme"),
        };
        adw::StyleManager::default().set_color_scheme(scheme);
        assert_eq!(adw::StyleManager::default().is_dark(), theme == "dark");
    }
    let notifier = app.model().notifier.clone();
    let window = app.widget().clone();
    if std::env::var_os("ZAPTIDE_TEST_FILTER_LOCALE").is_some() {
        window.set_default_size(420, 720);
    }
    if std::env::var_os("ADW_DEBUG_HIGH_CONTRAST").is_some() {
        assert!(adw::StyleManager::default().is_high_contrast());
    }
    if std::env::var_os("ZAPTIDE_TEST_WAYLAND_POINTER").is_some()
        || std::env::var_os("ZAPTIDE_TEST_MANAGER_POINTER_FIRST").is_some()
        || std::env::var_os("ZAPTIDE_TEST_FILTER_NAVIGATION").is_some()
    {
        window.fullscreen();
    }
    window.present();
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    let chats: Vec<_> = fixture_chats().into_iter().take(2).collect();
    let member = chats[0].id.clone();
    send_event(&events, &notifier, Event::Chats(chats));
    wait_until("initial unfiltered chats", || app.model().chats.len() == 2);
    assert!(app.model().custom_lists.is_none());

    let board_lists = [
        ("one", "Saturday, 8h", 1),
        ("two", "Saturday, 10h", 2),
        ("three", "Sunday, 9h", 3),
        ("four", "Friday, 14h", 4),
    ];
    send_event(
        &events,
        &notifier,
        Event::CustomLists(Some(
            board_lists
                .iter()
                .map(|(id, name, color)| CustomChatList {
                    id: (*id).into(),
                    name: Some((*name).into()),
                    color: Some(*color),
                    members: Arc::new([member.clone()].into()),
                    ..Default::default()
                })
                .collect(),
        )),
    );
    let combo = app.model().sidebar.model().list_filter_widget();
    wait_until("four list pills", || list_filter_buttons(&combo).len() == 4);
    for (index, (_, name, _)) in board_lists.iter().enumerate() {
        let button = &list_filter_buttons(&combo)[index];
        assert_eq!(button.tooltip_text().as_deref(), Some(*name));
        assert!(
            button
                .child()
                .unwrap()
                .first_child()
                .unwrap()
                .has_css_class(&format!("zaptide-list-color-{index}"))
        );
    }
    if std::env::var_os("ZAPTIDE_TEST_PRIVATE_WAYLAND").is_some() {
        let _keyboard = WaylandKeyboardGuard::new();
        if !window.is_active() {
            native_wayland_click_coordinates(800.0, 500.0);
        }
        wait_until("Wayland window is active", || window.is_active());
        let filters = find_filter_button(window.upcast_ref()).expect("filter button");
        filters.popup();
        let popover = filters.popover().unwrap();
        wait_until("filter popover mapped", || {
            popover.is_mapped() && combo.width() > 0
        });
        fn contains_manage_lists(widget: &gtk::Widget) -> bool {
            if widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text() == "Manage lists")
            {
                return true;
            }
            let mut child = widget.first_child();
            while let Some(current) = child {
                if contains_manage_lists(&current) {
                    return true;
                }
                child = current.next_sibling();
            }
            false
        }
        assert!(
            !contains_manage_lists(popover.upcast_ref()),
            "the filter popover must not contain list management"
        );
        let reference = if std::env::var_os("ZAPTIDE_TEST_ATSPI_REFERENCE").is_some() {
            let button = gtk::Button::with_label("Accessibility reference button");
            assert!(button.is_sensitive());
            let content = popover.child().unwrap().downcast::<gtk::Box>().unwrap();
            content.append(&button);
            Some(button)
        } else {
            None
        };
        wait_for_frames(&window, 3);
        let buttons = list_filter_buttons(&combo);
        let dot = buttons[0].child().unwrap().first_child().unwrap();
        assert_eq!(
            (dot.width(), dot.height()),
            (12, 12),
            "list filter indicator must be a 12px circle"
        );
        let first_category = popover
            .child()
            .unwrap()
            .first_child()
            .unwrap()
            .next_sibling()
            .unwrap()
            .first_child()
            .unwrap();
        let add = combo.last_child().unwrap();
        #[allow(deprecated)]
        for (name, widget) in [
            ("category", &first_category),
            ("list", buttons[0].upcast_ref::<gtk::Widget>()),
            ("add", &add),
        ] {
            eprintln!(
                "{name} style: {}",
                gtk::prelude::StyleContextExt::to_string(
                    &widget.style_context(),
                    gtk::StyleContextPrintFlags::SHOW_STYLE,
                )
            );
        }
        assert!(
            !first_category.has_css_class("pill"),
            "existing filter must retain the baseline button style"
        );
        assert!(
            !buttons[0].has_css_class("pill") && !add.has_css_class("circular"),
            "list controls must use the baseline button radius"
        );
        assert_eq!(
            buttons[0].height(),
            first_category.height(),
            "list and category pill heights"
        );
        assert_eq!(
            buttons[0].height(),
            add.height(),
            "list and add pill heights"
        );
        let first = buttons[0].compute_bounds(&combo).unwrap();
        let second = buttons[1].compute_bounds(&combo).unwrap();
        eprintln!(
            "filter allocation first={first:?} second={second:?} container={}x{}",
            combo.width(),
            combo.height()
        );
        if std::env::var_os("ZAPTIDE_TEST_FILTER_RTL").is_some() {
            assert_eq!(combo.direction(), gtk::TextDirection::Rtl);
            assert!(
                first.x() > second.x(),
                "RTL must lay out lists from right to left"
            );
        } else {
            assert!(
                first.x() < second.x(),
                "LTR must lay out lists from left to right"
            );
        }
        run_filter_atspi_probe(false);
        if let Some(path) = std::env::var_os("ZAPTIDE_TEST_FILTER_CAPTURE") {
            let paintable = gtk::WidgetPaintable::new(Some(&popover));
            let frame = gtk::Snapshot::new();
            paintable.snapshot(
                &frame,
                f64::from(popover.width()),
                f64::from(popover.height()),
            );
            popover
                .native()
                .unwrap()
                .renderer()
                .unwrap()
                .render_texture(frame.to_node().unwrap(), None)
                .save_to_png(path)
                .unwrap();
        }
        let open_manager_from_profile = || {
            fn find_manage(widget: &gtk::Widget) -> Option<adw::ActionRow> {
                if let Some(row) = widget.downcast_ref::<adw::ActionRow>()
                    && row.title() == "Manage lists"
                {
                    return Some(row.clone());
                }
                let mut child = widget.first_child();
                while let Some(current) = child {
                    if let Some(row) = find_manage(&current) {
                        return Some(row);
                    }
                    child = current.next_sibling();
                }
                None
            }
            popover.popdown();
            send_event(
                &events,
                &notifier,
                Event::Profile {
                    phone: Some("15550000001".into()),
                    name: Some("Synthetic profile".into()),
                },
            );
            wait_until("synthetic profile available", || {
                app.model()
                    .registry
                    .entry(app.model().active_account)
                    .is_some_and(|entry| entry.phone.is_some())
            });
            app.emit(Input::ShowProfile);
            wait_until("profile opens", || window.visible_dialog().is_some());
            let profile = window.visible_dialog().unwrap();
            let row = find_manage(profile.upcast_ref()).expect("profile management row");
            wait_until("profile row mapped", || row.is_mapped());
            assert!(row.grab_focus());
            wait_for_frames(&window, 20);
            let bounds = row.compute_bounds(&window).unwrap();
            eprintln!("profile management pointer bounds={bounds:?}");
            native_wayland_click_coordinates(
                f64::from(bounds.x() + bounds.width() / 2.0),
                f64::from(bounds.y() + bounds.height() / 2.0),
            );
            wait_until("pointer opens list manager", || {
                app.model().list_manager.is_some()
            });
            native_wayland_key(0xff1b);
            wait_until("pointer list manager closes", || {
                app.model().list_manager.is_none()
                    && window.visible_dialog().as_ref() == Some(&profile)
            });
            wait_until("profile row regains focus", || row.has_focus());
            profile.close();
            wait_until("profile closes", || window.visible_dialog().is_none());
            filters.popup();
            wait_until("filter popover reopens after manager", || {
                popover.is_mapped()
            });
        };
        if std::env::var_os("ZAPTIDE_TEST_MANAGER_POINTER_FIRST").is_some() {
            open_manager_from_profile();
        }
        if std::env::var_os("ZAPTIDE_TEST_WAYLAND_POINTER").is_some() {
            let first = list_filter_buttons(&combo).remove(0);
            native_wayland_click(&popover, &first);
            wait_until("pointer selects list", || {
                app.model().selected_custom_list.is_some()
            });
            native_wayland_click(&popover, &first);
            wait_until("pointer clears list", || {
                app.model().selected_custom_list.is_none()
            });
            let create = combo
                .last_child()
                .unwrap()
                .downcast::<gtk::Button>()
                .unwrap();
            native_wayland_click(&popover, &create);
            wait_until("pointer opens new list", || {
                app.model().list_name_dialog.is_some()
            });
            app.model()
                .list_name_dialog
                .as_ref()
                .unwrap()
                .dialog
                .close();
            wait_until("pointer list dialog closes", || {
                app.model().list_name_dialog.is_none()
            });
            filters.popup();
            wait_until("filter popover reopens", || popover.is_mapped());
            wait_for_frames(&window, 20);
            open_manager_from_profile();
        }
        let pill = list_filter_buttons(&combo).remove(0);
        assert!(pill.grab_focus());
        wait_for_frames(&window, 2);
        let capture_state = |name: &str| {
            let Ok(directory) = std::env::var("ZAPTIDE_TEST_FILTER_STATES") else {
                return;
            };
            let paintable = gtk::WidgetPaintable::new(Some(&popover));
            let snapshot = gtk::Snapshot::new();
            paintable.snapshot(
                &snapshot,
                f64::from(popover.width()),
                f64::from(popover.height()),
            );
            popover
                .native()
                .unwrap()
                .renderer()
                .unwrap()
                .render_texture(snapshot.to_node().unwrap(), None)
                .save_to_png(std::path::Path::new(&directory).join(format!("{name}.png")))
                .unwrap();
        };
        pill.set_state_flags(gtk::StateFlags::FOCUS_VISIBLE, false);
        wait_for_frames(&window, 20);
        assert!(pill.state_flags().contains(gtk::StateFlags::FOCUS_VISIBLE));
        capture_state("focus");
        pill.unset_state_flags(gtk::StateFlags::FOCUS_VISIBLE);
        pill.set_state_flags(gtk::StateFlags::PRELIGHT, false);
        wait_for_frames(&window, 3);
        capture_state("hover");
        pill.unset_state_flags(gtk::StateFlags::PRELIGHT);
        assert!(pill.has_focus());
        assert!(window.is_active());
        let controller = gtk::EventControllerKey::new();
        controller.set_propagation_phase(gtk::PropagationPhase::Capture);
        let presses = Rc::new(RefCell::new(Vec::new()));
        let releases = Rc::new(RefCell::new(Vec::new()));
        let observed = presses.clone();
        controller.connect_key_pressed(move |_, key, _, _| {
            observed.borrow_mut().push(key);
            gtk::glib::Propagation::Proceed
        });
        let observed = releases.clone();
        controller.connect_key_released(move |_, key, _, _| observed.borrow_mut().push(key));
        pill.add_controller(controller);
        native_wayland_key(0x20);
        assert!(presses.borrow().contains(&gtk::gdk::Key::space));
        assert!(releases.borrow().contains(&gtk::gdk::Key::space));
        wait_until("Wayland space selects the list", || {
            app.model().selected_custom_list.as_deref() == Some("one")
        });
        wait_for_frames(&window, 3);
        capture_state("selected");
        if std::env::var_os("ZAPTIDE_TEST_FILTER_NAVIGATION").is_some() {
            eprintln!(
                "before Tab popover mapped={} window active={}",
                popover.is_mapped(),
                window.is_active()
            );
            native_wayland_key(0xff09);
            let second = list_filter_buttons(&combo)[1].clone();
            wait_until("Tab focuses second pill", || {
                popover.root().and_then(|root| root.focus()) == Some(second.clone().upcast())
            });
            wait_for_frames(&window, 20);
            assert!(pill.is_active());
            assert!(!pill.has_focus());
            assert!(window.is_active());
            assert!(second.has_focus());
            assert!(
                second
                    .state_flags()
                    .contains(gtk::StateFlags::FOCUS_VISIBLE)
            );
            eprintln!(
                "Tab second pill state={:?} focus={} window-active={} focus-visible={}",
                second.state_flags(),
                second.has_focus(),
                window.is_active(),
                window.gets_focus_visible()
            );
            capture_state("selected-and-focus");
            for (name, key) in [
                ("Left", 0xff51),
                ("Right", 0xff53),
                ("Up", 0xff52),
                ("Down", 0xff54),
            ] {
                native_wayland_key(key);
                let focused = popover.root().and_then(|root| root.focus());
                assert!(window.is_active());
                eprintln!(
                    "arrow {name}: focused={:?} selected={:?}",
                    focused.and_then(|w| w.tooltip_text()),
                    app.model().selected_custom_list
                );
                assert_eq!(app.model().selected_custom_list.as_deref(), Some("one"));
            }
            assert!(pill.grab_focus());
            wait_for_frames(&window, 3);
        }
        run_filter_atspi_probe(true);
        if let Some(button) = reference {
            popover
                .child()
                .unwrap()
                .downcast::<gtk::Box>()
                .unwrap()
                .remove(&button);
        }
        native_wayland_key(0x20);
        wait_until("Wayland space clears the list", || {
            app.model().selected_custom_list.is_none()
        });
        native_wayland_key(0xff0d);
        assert!(presses.borrow().contains(&gtk::gdk::Key::Return));
        assert!(releases.borrow().contains(&gtk::gdk::Key::Return));
        wait_until("Wayland enter selects the list", || {
            app.model().selected_custom_list.as_deref() == Some("one")
        });
        pill.emit_clicked();
        wait_until("pointer-equivalent click clears the list", || {
            app.model().selected_custom_list.is_none()
        });
        if let Ok(language) = std::env::var("ZAPTIDE_TEST_FILTER_LOCALE") {
            let expected = match language.as_str() {
                "en" => "Manage lists",
                "pt_BR" => "Gerenciar listas",
                "es" => "Gestionar listas",
                "tr_TR" => "Listeleri yönet",
                _ => unreachable!(),
            };
            fn contains_text(widget: &gtk::Widget, text: &str) -> bool {
                if widget
                    .downcast_ref::<gtk::Label>()
                    .is_some_and(|label| label.text() == text)
                {
                    return true;
                }
                let mut child = widget.first_child();
                while let Some(current) = child {
                    if contains_text(&current, text) {
                        return true;
                    }
                    child = current.next_sibling();
                }
                false
            }
            assert!(!contains_text(popover.upcast_ref(), expected));
            assert!(
                window.width() <= 420,
                "window wider than requested: {}",
                window.width()
            );
            let lists: Vec<_> = (0..10)
                .map(|i| CustomChatList {
                    id: format!("long-{i}"),
                    name: Some(format!(
                        "Long synthetic list number {i} — extensão com descrição longa"
                    )),
                    members: Arc::default(),
                    ..Default::default()
                })
                .collect();
            send_event(&events, &notifier, Event::CustomLists(Some(lists)));
            wait_until("long list pills", || {
                list_filter_buttons(&combo).len() == 10
            });
            let pills = list_filter_buttons(&combo);
            assert!(pills[0].grab_focus());
            wait_for_frames(&window, 2);
            for (index, button) in pills.iter().enumerate().skip(1) {
                native_wayland_key(0xff09);
                wait_until(&format!("keyboard reaches list {index}"), || {
                    popover
                        .root()
                        .and_then(|root| root.focus())
                        .is_some_and(|focused| focused == *button.upcast_ref::<gtk::Widget>())
                });
            }
            let scroller = combo
                .ancestor(gtk::ScrolledWindow::static_type())
                .unwrap()
                .downcast::<gtk::ScrolledWindow>()
                .unwrap();
            let adjustment = scroller.vadjustment();
            assert!(
                adjustment.upper() > adjustment.page_size(),
                "long lists must scroll"
            );
            assert!(
                adjustment.value() > 0.0,
                "keyboard navigation must scroll to later pills"
            );
        }
        if std::env::var_os("ZAPTIDE_TEST_FILTER_COLOR_MATRIX").is_some() {
            for color in 0..9 {
                let id = format!("color-{color}");
                send_event(
                    &events,
                    &notifier,
                    Event::CustomLists(Some(vec![CustomChatList {
                        id: id.clone(),
                        name: Some("Contrast sample".into()),
                        color: if color == 8 { None } else { Some(color + 1) },
                        members: Arc::default(),
                        ..Default::default()
                    }])),
                );
                wait_until("color sample", || {
                    let buttons = list_filter_buttons(&combo);
                    buttons.len() == 1
                        && buttons[0]
                            .child()
                            .unwrap()
                            .first_child()
                            .unwrap()
                            .has_css_class(&if color == 8 {
                                "zaptide-list-neutral".to_owned()
                            } else {
                                format!("zaptide-list-color-{color}")
                            })
                });
                let button = list_filter_buttons(&combo).remove(0);
                wait_for_frames(&window, 20);
                let bounds = button.compute_bounds(&popover).unwrap();
                eprintln!(
                    "MATRIX color={color} x={} y={} width={} height={}",
                    bounds.x(),
                    bounds.y(),
                    bounds.width(),
                    bounds.height()
                );
                capture_state(&format!("matrix-{color}-normal"));
                button.emit_clicked();
                wait_until("color selection", || {
                    app.model().selected_custom_list.as_deref() == Some(id.as_str())
                });
                wait_for_frames(&window, 20);
                capture_state(&format!("matrix-{color}-selected"));
                button.emit_clicked();
                wait_until("color selection cleared", || {
                    app.model().selected_custom_list.is_none()
                });
                button.set_state_flags(gtk::StateFlags::PRELIGHT, false);
                wait_for_frames(&window, 20);
                capture_state(&format!("matrix-{color}-hover"));
                button.unset_state_flags(gtk::StateFlags::PRELIGHT);
                assert!(button.grab_focus());
                button.set_state_flags(
                    gtk::StateFlags::FOCUSED | gtk::StateFlags::FOCUS_VISIBLE,
                    false,
                );
                wait_for_frames(&window, 20);
                assert!(
                    button
                        .state_flags()
                        .contains(gtk::StateFlags::FOCUSED | gtk::StateFlags::FOCUS_VISIBLE)
                );
                capture_state(&format!("matrix-{color}-focus"));
                button.unset_state_flags(gtk::StateFlags::FOCUSED | gtk::StateFlags::FOCUS_VISIBLE);
            }
        }
        filters.popdown();
    }
    send_event(
        &events,
        &notifier,
        Event::CustomLists(Some(vec![CustomChatList {
            id: "synthetic-list".into(),
            name: Some("Synthetic List".into()),
            members: Arc::new([member.clone()].into()),
            ..Default::default()
        }])),
    );
    let combo = app.model().sidebar.model().list_filter_widget();
    assert!(
        !combo.upcast_ref::<gtk::Widget>().is::<adw::ComboRow>(),
        "list filters must use pills instead of a ComboRow"
    );
    wait_until("list choice", || {
        let buttons = list_filter_buttons(&combo);
        buttons.len() == 1 && buttons[0].tooltip_text().as_deref() == Some("Synthetic List")
    });
    let pill = list_filter_buttons(&combo).remove(0);
    assert_eq!(pill.tooltip_text().as_deref(), Some("Synthetic List"));
    assert!(!pill.is_active());
    assert_eq!(
        pill.child()
            .unwrap()
            .first_child()
            .unwrap()
            .accessible_role(),
        gtk::AccessibleRole::Presentation
    );
    assert!(
        pill.child()
            .unwrap()
            .first_child()
            .unwrap()
            .has_css_class("zaptide-list-dot")
    );
    assert!(
        pill.child()
            .unwrap()
            .first_child()
            .unwrap()
            .has_css_class("zaptide-list-neutral")
    );
    let create = combo
        .last_child()
        .unwrap()
        .downcast::<gtk::Button>()
        .unwrap();
    assert!(create.has_css_class("zaptide-list-filter-new"));
    assert!(create.is_sensitive());
    create.emit_clicked();
    wait_until("new list dialog opens from filters", || {
        app.model().list_name_dialog.is_some()
    });
    let dialog = app
        .model()
        .list_name_dialog
        .as_ref()
        .unwrap()
        .dialog
        .clone();
    dialog.close();
    wait_until("new list dialog closes", || {
        app.model().list_name_dialog.is_none()
    });
    let filters = find_filter_button(window.upcast_ref()).unwrap();
    wait_until("focus returns to filters after creating a list", || {
        filters.has_focus()
            || gtk::prelude::GtkWindowExt::focus(&window)
                .is_some_and(|focus| focus.is_ancestor(&filters))
    });
    list_filter_buttons(&combo)[0].emit_clicked();
    wait_until("list filters the sidebar", || {
        row_ids(&app.model()) == [member.clone()]
    });
    wait_until("selected list pill is accented", || {
        list_filter_buttons(&combo)[0].has_css_class("accent")
    });
    list_filter_buttons(&combo)[0].emit_clicked();
    wait_until("second click clears the list filter", || {
        app.model().selected_custom_list.is_none()
    });
    list_filter_buttons(&combo)[0].emit_clicked();
    wait_until("list filter selected again", || {
        app.model().selected_custom_list.is_some()
    });
    send_event(
        &events,
        &notifier,
        Event::CustomLists(Some(vec![CustomChatList {
            id: "synthetic-list".into(),
            name: Some("Synthetic List".into()),
            members: Arc::default(),
            ..Default::default()
        }])),
    );
    wait_until("known list without members shows no chats", || {
        app.model().chats.is_empty()
    });
    assert!(list_filter_buttons(&combo)[0].is_active());
    send_event(&events, &notifier, Event::CustomLists(Some(vec![])));
    wait_until("known empty catalogue removes the list filter", || {
        app.model().custom_lists == Some(vec![])
            && list_filter_buttons(&combo).is_empty()
            && app.model().chats.len() == 2
    });
    send_event(
        &events,
        &notifier,
        Event::CustomLists(Some(vec![CustomChatList {
            id: "synthetic-list".into(),
            name: Some("Synthetic List".into()),
            members: Arc::default(),
            ..Default::default()
        }])),
    );
    wait_until("first account list is available again", || {
        list_filter_buttons(&combo).len() == 1
    });
    let first = app.model().active_account;
    let second = {
        let mut state = app.state().get_mut();
        let model = &mut state.model;
        let id = model.registry.add();
        let mut session = super::accounts::AccountSession::detached_for_tests(id);
        session.dirs = AppDirs::under(&data.path().join("second"));
        session.dirs.ensure().unwrap();
        session.link = LinkStatus::Connected;
        session.custom_lists = Some(vec![CustomChatList {
            id: "synthetic-list".into(),
            name: Some("Second Account List".into()),
            members: Arc::default(),
            ..Default::default()
        }]);
        model.accounts.insert(id, session);
        id
    };
    app.emit(Input::SwitchAccount(second));
    wait_until("second account filter state", || {
        app.model().active_account == second
            && list_filter_buttons(&combo).first().is_some_and(|button| {
                button.tooltip_text().as_deref() == Some("Second Account List")
            })
    });
    app.emit(Input::FilterCustomList(
        first,
        Some("synthetic-list".into()),
    ));
    wait_for_frames(&window, 2);
    assert!(app.model().selected_custom_list.is_none());
    app.emit(Input::SwitchAccount(first));
    wait_until("first account list returns without stale selection", || {
        app.model().active_account == first
            && list_filter_buttons(&combo).first().is_some_and(|button| {
                !button.is_active() && button.tooltip_text().as_deref() == Some("Synthetic List")
            })
            && app.model().chats.len() == 2
    });
    send_event(&events, &notifier, Event::Link(LinkStatus::LoggedOut));
    wait_until("logout forgets the catalogue", || {
        matches!(app.model().link, LinkStatus::LoggedOut) && app.model().custom_lists.is_none()
    });
    window.destroy();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn manage_lists_deletes_only_after_confirmation_and_synced_catalogue() {
    use crate::{
        backend::Command, i18n::gettext as translated, model::CustomChatList, settings::Language,
    };

    fn find(
        widget: &gtk::Widget,
        predicate: &impl Fn(&gtk::Widget) -> bool,
    ) -> Option<gtk::Widget> {
        if !widget.is_mapped() {
            return None;
        }
        if predicate(widget) {
            return Some(widget.clone());
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(found) = find(&current, predicate) {
                return Some(found);
            }
            child = current.next_sibling();
        }
        None
    }

    let lang = std::env::var("ZAPTIDE_TEST_LIST_LANGUAGE").unwrap_or_else(|_| "en".into());
    let (language, manage, delete, count, empty, unavailable) = match lang.as_str() {
        "en" => (
            Language::English,
            "Manage lists",
            "Delete “Saturday, 8h”",
            "1 chat",
            "No custom lists",
            "Lists unavailable",
        ),
        "pt_BR" => (
            Language::PortugueseBrazil,
            "Gerenciar listas",
            "Excluir “Saturday, 8h”",
            "1 conversa",
            "Nenhuma lista personalizada",
            "Listas indisponíveis",
        ),
        "es" => (
            Language::Spanish,
            "Gestionar listas",
            "Eliminar «Saturday, 8h»",
            "1 chat",
            "No hay listas personalizadas",
            "Listas no disponibles",
        ),
        "tr_TR" => (
            Language::Turkish,
            "Listeleri yönet",
            "“Saturday, 8h” listesini sil",
            "1 sohbet",
            "Özel liste yok",
            "Listeler kullanılamıyor",
        ),
        _ => panic!("unsupported locale: {lang}"),
    };
    let catalogs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/locale");
    crate::i18n::select_catalog_for_test(&catalogs, language);
    let expected_plural = match lang.as_str() {
        "en" => ["{count} lists", "{count} list", "{count} lists"],
        "pt_BR" => ["{count} lista", "{count} lista", "{count} listas"],
        "es" => ["{count} listas", "{count} lista", "{count} listas"],
        "tr_TR" => ["{count} liste", "{count} liste", "{count} liste"],
        _ => unreachable!(),
    };
    for (count, expected) in expected_plural.into_iter().enumerate() {
        assert_eq!(
            crate::i18n::ngettext("{count} list", "{count} lists", count),
            expected
        );
    }
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.ManageListsTest");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    libadwaita::StyleManager::default().set_color_scheme(libadwaita::ColorScheme::ForceDark);
    let (mut backend, events) = Backend::detached();
    let mut commands = backend.capture_commands();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let notifier = app.model().notifier.clone();
    let window = app.widget().clone();
    window.set_default_size(960, 640);
    window.set_title(Some("ZapTide Manage Lists Fixture"));
    window.present();
    let deliver = |event| send_event(&events, &notifier, event);
    deliver(Event::Profile {
        phone: Some("15550000001".into()),
        name: Some("Synthetic profile".into()),
    });
    let chats: Vec<_> = fixture_chats().into_iter().take(2).collect();
    let member = chats[0].id.clone();
    deliver(Event::Link(LinkStatus::Connected));
    deliver(Event::Chats(chats));
    wait_until("initial rows", || app.model().chats.len() == 2);
    let catalog = |pending_delete| {
        Event::CustomLists(Some(vec![
            CustomChatList {
                id: "saturday".into(),
                name: Some("Saturday, 8h".into()),
                members: std::sync::Arc::new([member.clone()].into()),
                editable: true,
                pending_delete,
                ..Default::default()
            },
            CustomChatList {
                id: "locked".into(),
                name: Some("Locked fixture".into()),
                ..Default::default()
            },
        ]))
    };
    let lookup = |predicate: &dyn Fn(&gtk::Widget) -> bool| find(window.upcast_ref(), &predicate);
    let sees = |text: &str| {
        lookup(&|w| {
            w.downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text() == text)
        })
        .is_some()
    };
    let filters = lookup(&|w| {
        w.downcast_ref::<gtk::MenuButton>()
            .is_some_and(|button| button.has_css_class("zaptide-filter-button"))
    })
    .expect("filters button")
    .downcast::<gtk::MenuButton>()
    .unwrap();
    let capture = |name| {
        if let Some(dir) = std::env::var_os("ZAPTIDE_TEST_CAPTURE_DIR") {
            wait_for_frames(&window, 2);
            let path =
                std::path::PathBuf::from(dir).join(format!("manage-lists-{name}-{lang}.png"));
            assert!(
                std::process::Command::new("import")
                    .args(["-window", "root"])
                    .arg(path)
                    .status()
                    .unwrap()
                    .success()
            );
        }
    };
    let focus_is = |target: &gtk::Widget| {
        gtk::prelude::RootExt::focus(&window)
            .is_some_and(|widget| widget == *target || widget.is_ancestor(target))
    };
    let key = |name| native_x11_input_on(window.upcast_ref(), window.upcast_ref(), name);
    let tab_to = |target: &gtk::Widget| {
        for _ in 0..16 {
            if focus_is(target) {
                return;
            }
            key("Tab");
            wait_for_frames(&window, 2);
        }
        assert!(
            focus_is(target),
            "Tab must reach the requested control: {}",
            describe_focus(&window)
        );
    };
    let open = |capture_entry| {
        if window.visible_dialog().is_none() {
            app.emit(Input::ShowProfile);
            wait_until("profile opens", || window.visible_dialog().is_some());
        }
        let profile = window.visible_dialog().unwrap();
        wait_until("profile management row maps", || {
            find(profile.upcast_ref(), &|w| {
                w.downcast_ref::<adw::ActionRow>()
                    .is_some_and(|row| row.title() == manage)
            })
            .is_some()
        });
        let entry = find(profile.upcast_ref(), &|w| {
            w.downcast_ref::<adw::ActionRow>()
                .is_some_and(|row| row.title() == manage)
        })
        .expect("Manage lists must be reachable from the profile");
        if capture_entry {
            let row = entry.clone().downcast::<adw::ActionRow>().unwrap();
            let expected =
                crate::i18n::ngettext("{count} list", "{count} lists", 2).replace("{count}", "2");
            assert_eq!(
                row.subtitle().as_deref(),
                Some(expected.as_str()),
                "profile shows the list count"
            );
            capture("entry");
        }
        tab_to(&entry);
        key("Return");
        wait_for_frames(&window, 3);
    };
    deliver(catalog(false));
    let account = app.model().active_account;
    app.emit(Input::FilterCustomList(account, Some("saturday".into())));
    wait_until("selected list filters chats", || {
        app.model().chats.len() == 1
    });
    open(true);
    assert!(sees("Saturday, 8h"));
    assert!(sees(count));
    assert!(!sees("Locked fixture"));
    assert!(sees(&translated("New list")));
    capture("normal");
    let trash = || {
        lookup(&|w| {
            w.downcast_ref::<gtk::Button>()
                .is_some_and(|button| button.icon_name().as_deref() == Some("user-trash-symbolic"))
        })
    };
    let button = trash().expect("delete button");
    assert!(gtk::test_accessible_has_property(
        &button,
        gtk::AccessibleProperty::Label
    ));
    assert!(gtk::test_accessible_has_relation(
        &button,
        gtk::AccessibleRelation::DescribedBy
    ));
    assert_eq!(button.tooltip_text().as_deref(), Some(delete));
    tab_to(&button);
    key("Return");
    wait_for_frames(&window, 3);
    let alert = lookup(&|w| w.is::<libadwaita::AlertDialog>())
        .expect("confirmation")
        .downcast::<libadwaita::AlertDialog>()
        .unwrap();
    assert_eq!(alert.default_response().as_deref(), Some("cancel"));
    assert_eq!(alert.close_response().as_str(), "cancel");
    assert_eq!(
        alert.response_appearance("delete"),
        libadwaita::ResponseAppearance::Destructive
    );
    assert!(alert.focus().is_some_and(|widget| {
        widget
            .downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.label().as_deref() == Some(translated("Cancel").as_str()))
    }));
    capture("confirm");
    key("Escape");
    wait_for_frames(&window, 3);
    assert!(lookup(&|w| w.is::<libadwaita::AlertDialog>()).is_none());
    assert!(button.has_focus());
    assert!(
        !std::iter::from_fn(|| commands.try_recv().ok())
            .any(|c| matches!(c, Command::DeleteList { .. }))
    );
    let with_neighbor = |name: &str, pending| {
        let Event::CustomLists(Some(mut lists)) = catalog(pending) else {
            unreachable!()
        };
        lists.push(CustomChatList {
            id: "neighbor".into(),
            name: Some(name.into()),
            editable: true,
            ..Default::default()
        });
        Event::CustomLists(Some(lists))
    };
    deliver(with_neighbor("Alpha", false));
    wait_until("first list appears", || sees("Alpha"));
    let saturday_button = || {
        lookup(&|w| w.tooltip_text().as_deref() == Some(delete)).expect("Saturday delete button")
    };
    tab_to(&saturday_button());
    deliver(with_neighbor("Alpha changed", false));
    wait_until("first list refreshes", || sees("Alpha changed"));
    wait_for_frames(&window, 2);
    assert!(
        saturday_button().has_focus(),
        "updating the first row must preserve focus on the second list by ID: {}",
        describe_focus(&window)
    );
    deliver(with_neighbor("Zulu", false));
    wait_until("neighbor moves after Saturday", || sees("Zulu"));
    assert!(
        saturday_button().has_focus(),
        "focus survives a sort change"
    );
    key("Return");
    wait_for_frames(&window, 3);
    let alert = lookup(&|w| w.is::<libadwaita::AlertDialog>())
        .unwrap()
        .downcast::<libadwaita::AlertDialog>()
        .unwrap();
    let confirm_button = |alert: &libadwaita::AlertDialog| {
        let expected = match lang.as_str() {
            "en" => "Delete",
            "pt_BR" => "Excluir",
            "es" => "Eliminar",
            "tr_TR" => "Sil",
            _ => unreachable!(),
        };
        find(alert.upcast_ref(), &|w| {
            w.downcast_ref::<gtk::Button>()
                .is_some_and(|button| button.label().as_deref() == Some(expected))
        })
        .expect("localized destructive response")
    };
    let delete_button = confirm_button(&alert);
    tab_to(&delete_button);
    key("space");
    let close = || {
        lookup(&|w| w.accessible_role() == gtk::AccessibleRole::Heading && w.is_focusable())
            .expect("Lists focus anchor")
    };
    wait_until("confirmation closes and restores row focus", || {
        !alert.is_mapped() && saturday_button().has_focus()
    });
    wait_for_frames(&window, 2);
    assert_eq!(
        std::iter::from_fn(|| commands.try_recv().ok())
            .filter_map(|c| match c {
                Command::DeleteList {
                    list,
                    list_name,
                    confirmed_name,
                } => {
                    Some((list, list_name, confirmed_name))
                }
                _ => None,
            })
            .collect::<Vec<_>>(),
        [(
            "saturday".into(),
            "Saturday, 8h".into(),
            Some("Saturday, 8h".into())
        )]
    );
    let neighbor_tooltip = translated("Delete “{list}”").replace("{list}", "Zulu");
    let neighbor_button = || {
        lookup(&|w| w.tooltip_text().as_deref() == Some(neighbor_tooltip.as_str()))
            .expect("neighbor delete button")
    };
    deliver(with_neighbor("Zulu", true));
    wait_until("pending delete disables the write control", || {
        lookup(&|w| w.tooltip_text().as_deref() == Some(delete)).is_none()
    });
    assert!(
        neighbor_button().has_focus(),
        "pending deletion moves focus to the next available action"
    );
    assert_eq!(
        app.model().selected_custom_list.as_deref(),
        Some("saturday")
    );
    capture("pending");
    deliver(with_neighbor("Zulu", false));
    deliver(Event::CustomListDeletion {
        list: "saturday".into(),
        list_name: Some("Saturday, 8h".into()),
        outcome: crate::model::ListChangeOutcome::Rejected,
    });
    let error = translated("Could not delete “{list}”").replace("{list}", "Saturday, 8h");
    wait_until("write error is visible in the dialog", || {
        sees(&error) && trash().is_some_and(|button| button.is_sensitive())
    });
    assert!(
        neighbor_button().has_focus(),
        "error feedback does not steal focus"
    );
    capture("write-error");
    deliver(catalog(false));
    wait_until("neighbor is gone", || !sees("Zulu"));
    let button = saturday_button();
    tab_to(&button);
    key("Return");
    wait_until("second confirmation opens", || {
        lookup(&|w| w.is::<libadwaita::AlertDialog>()).is_some()
    });
    wait_for_frames(&window, 2);
    let alert = lookup(&|w| w.is::<libadwaita::AlertDialog>())
        .unwrap()
        .downcast::<libadwaita::AlertDialog>()
        .unwrap();
    let delete_button = confirm_button(&alert);
    tab_to(&delete_button);
    key("space");
    wait_until("second confirmation closes", || !alert.is_mapped());
    wait_for_frames(&window, 2);
    assert_eq!(
        std::iter::from_fn(|| commands.try_recv().ok())
            .filter(|c| matches!(c, Command::DeleteList { .. }))
            .count(),
        1
    );
    deliver(catalog(true));
    wait_until("last action is pending", || trash().is_none());
    assert!(
        close().has_focus(),
        "pending deletion without another row focuses the heading"
    );
    deliver(Event::CustomLists(Some(vec![])));
    deliver(Event::CustomListDeletion {
        list: "saturday".into(),
        list_name: Some("Saturday, 8h".into()),
        outcome: crate::model::ListChangeOutcome::Confirmed,
    });
    let confirmed =
        translated("“{list}” is no longer in your lists").replace("{list}", "Saturday, 8h");
    wait_until(
        "synced absence clears the filter and shows the empty state",
        || {
            sees(empty)
                && sees(&confirmed)
                && app.model().selected_custom_list.is_none()
                && app.model().chats.len() == 2
        },
    );
    assert!(close().has_focus(), "success keeps focus on Close");
    capture("empty");
    deliver(Event::CustomLists(None));
    wait_until("unavailable catalogue is not empty", || {
        sees(unavailable) && !sees(empty)
    });
    capture("unavailable");
    let retry = lookup(&|widget| {
        widget.downcast_ref::<gtk::Button>().is_some_and(|button| {
            button.label().as_deref() == Some(translated("Try again").as_str())
        })
    })
    .expect("unavailable view has retry");
    let mut take_retry = || {
        std::iter::from_fn(|| commands.try_recv().ok()).find_map(|command| match command {
            Command::RefreshCustomLists { reply } => Some(reply),
            _ => None,
        })
    };
    let checking = translated("Checking lists on this device…");
    let could_not_check = translated("Could not check lists on this device");
    let still_unavailable = translated("The lists are still unavailable on this device");
    let mut recovery_failures = Vec::new();
    tab_to(&retry);
    key("space");
    wait_until("retry has pending feedback", || sees(&checking));
    capture("retry-pending");
    let reply = take_retry().expect("local refresh command");
    key("space");
    wait_for_frames(&window, 3);
    assert!(
        take_retry().is_none(),
        "repeated activation cannot queue a read"
    );
    reply
        .try_send(crate::backend::ListRefreshOutcome::Unavailable)
        .unwrap();
    wait_until("local reread finishes", || !sees(&checking));
    assert!(sees(unavailable));
    if !sees(&still_unavailable) || sees(&could_not_check) {
        recovery_failures.push("a readable unavailable projection was reported as an I/O error");
    }
    capture("retry-final");
    assert!(retry.has_focus());
    key("space");
    wait_until("retry is pending again", || sees(&checking));
    let hung_reply = take_retry().expect("retry without a response");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(7);
    while !sees(&could_not_check) && std::time::Instant::now() < deadline {
        wait_for_frames(&window, 1);
    }
    assert!(
        sees(&could_not_check),
        "retry without a reply must time out"
    );
    assert!(hung_reply.is_closed());
    key("space");
    wait_until("retry can restart after timing out", || sees(&checking));
    let reply = take_retry().expect("retry after timeout");
    deliver(catalog(false));
    reply
        .try_send(crate::backend::ListRefreshOutcome::Synced)
        .unwrap();
    wait_until("successful local read reports its result", || {
        sees("Saturday, 8h") && sees(&translated("Checked lists on this device"))
    });
    assert!(
        saturday_button().has_focus(),
        "focus follows the available action"
    );
    let (updating, description) = match lang.as_str() {
        "en" => (
            "Updating lists…",
            "ZapTide checks this device first and requests lists from WhatsApp if needed.",
        ),
        "pt_BR" => (
            "Atualizando as listas…",
            "O ZapTide verifica este dispositivo primeiro e solicita as listas ao WhatsApp se necessário.",
        ),
        "es" => (
            "Actualizando las listas…",
            "ZapTide comprueba primero este dispositivo y solicita las listas a WhatsApp si es necesario.",
        ),
        "tr_TR" => (
            "Listeler güncelleniyor…",
            "ZapTide önce bu cihazı kontrol eder ve gerekirse listeleri WhatsApp’tan ister.",
        ),
        _ => unreachable!(),
    };
    let retry_label = translated("Try again");
    let retry_button = || {
        lookup(&|widget| {
            widget
                .downcast_ref::<gtk::Button>()
                .is_some_and(|button| button.label().as_deref() == Some(retry_label.as_str()))
        })
    };
    let progress = || {
        lookup(&|widget| {
            widget
                .downcast_ref::<libadwaita::StatusPage>()
                .is_some_and(|page| page.title() == updating)
        })
    };
    deliver(Event::CustomLists(None));
    wait_until("unavailable before automatic recovery", || {
        sees(unavailable)
    });
    tab_to(&retry_button().expect("local retry is available"));
    deliver(Event::CustomListsUpdating(true));
    wait_for_frames(&window, 4);
    let page = progress().expect("the Lists dialog must reflect automatic recovery");
    if !sees(description) {
        recovery_failures.push("the description did not distinguish waiting from requesting");
    }
    if sees(&confirmed) {
        recovery_failures.push("a stale deletion banner remained during recovery");
    }
    assert!(retry_button().is_none());
    assert!(gtk::test_accessible_has_state(
        &page,
        gtk::AccessibleState::Busy
    ));
    assert!(
        close().has_focus(),
        "removing Retry must move focus to the heading"
    );
    use super::list_manager::take_list_announcements;
    let completed = translated("Lists updated");
    take_list_announcements();
    deliver(Event::CustomListsUpdating(true));
    wait_for_frames(&window, 3);
    assert_eq!(
        progress().as_ref(),
        Some(&page),
        "identical progress must not rerender"
    );
    assert!(
        take_list_announcements().is_empty(),
        "duplicate progress was announced"
    );
    deliver(Event::CustomListsUpdating(false));
    wait_until("timeout shows unavailable again", || sees(unavailable));
    assert!(close().has_focus(), "timeout must not move focus");
    deliver(Event::CustomListsUpdating(true));
    wait_until("next progress", || sees(updating));
    take_list_announcements();
    deliver(catalog(false));
    wait_until("verified catalogue replaces progress", || {
        sees("Saturday, 8h")
    });
    deliver(catalog(false));
    wait_for_frames(&window, 3);
    if take_list_announcements() != [completed.clone()] {
        recovery_failures.push("the open Lists dialog did not announce completion exactly once");
    }
    assert!(close().has_focus(), "verified rows must not move focus");
    deliver(Event::CustomLists(None));
    wait_for_frames(&window, 3);
    if sees(updating) {
        recovery_failures
            .push("losing the final false left progress running after a verified catalogue");
    }
    deliver(Event::CustomListsUpdating(false));
    deliver(Event::CustomListsUpdating(true));
    wait_until("progress before an empty snapshot", || sees(updating));
    deliver(Event::CustomLists(Some(vec![])));
    deliver(Event::CustomListsUpdating(false));
    wait_until("verified empty catalogue replaces progress", || sees(empty));
    assert!(close().has_focus(), "empty catalogue must not move focus");
    key("Escape");
    wait_until("Lists dialog closes on Escape", || {
        window.visible_dialog().is_some() && app.model().list_manager.is_none()
    });
    assert!(!sees(unavailable));
    let profile = window.visible_dialog().unwrap();
    let entry = find(profile.upcast_ref(), &|w| {
        w.downcast_ref::<adw::ActionRow>()
            .is_some_and(|row| row.title() == manage)
    })
    .unwrap();
    wait_until("profile management regains focus", || focus_is(&entry));
    profile.close();
    wait_until("profile closes", || window.visible_dialog().is_none());
    deliver(Event::CustomLists(None));
    deliver(Event::CustomListsUpdating(true));
    wait_until("sidebar observes recovery", || app.model().lists_updating);
    tab_to(filters.upcast_ref());
    key("Return");
    let popover = filters.popover().unwrap();
    wait_until("filters show the recovery state", || {
        popover.is_mapped() && sees(updating)
    });
    assert!(!sees(empty));
    capture("filters-updating");
    let filter_control = find(popover.upcast_ref(), &|widget| {
        widget.is::<gtk::ToggleButton>() && widget.is_sensitive()
    })
    .expect("filter control in the open filters popover");
    tab_to(&filter_control);
    wait_for_frames(&window, 3);
    let popover_focus = gtk::prelude::RootExt::focus(&window);
    assert!(focus_is(&filter_control));
    take_list_announcements();
    deliver(catalog(false));
    wait_until("verified rows in the open popover", || !sees(updating));
    deliver(Event::CustomListsUpdating(false));
    deliver(catalog(false));
    wait_for_frames(&window, 3);
    if take_list_announcements() != [completed] {
        recovery_failures.push("the open popover did not announce completion exactly once");
    }
    if gtk::prelude::RootExt::focus(&window) != popover_focus {
        eprintln!("focus after filters completed: {}", describe_focus(&window));
        recovery_failures.push("popover recovery moved keyboard focus");
    }
    assert!(!sees(empty));
    key("Escape");
    wait_until("filters close", || !popover.is_mapped());
    deliver(Event::CustomLists(None));
    wait_until("sidebar receives the unavailable catalogue", || {
        app.model().custom_lists.is_none()
    });
    deliver(Event::CustomListsUpdating(true));
    wait_until("recovery is already running before opening Lists", || {
        app.model().lists_updating
    });
    open(false);
    wait_until("Lists opens directly in the progress state", || {
        progress().is_some()
    });
    let page = progress().unwrap();
    assert!(gtk::test_accessible_has_state(
        &page,
        gtk::AccessibleState::Busy
    ));
    assert!(retry_button().is_none());
    assert!(!sees(&confirmed));
    capture("updating");
    key("Escape");
    wait_until("Escape closes Lists without canceling the update", || {
        window.visible_dialog().is_some() && app.model().list_manager.is_none()
    });
    assert!(app.model().lists_updating);
    open(false);
    wait_until("reopen while still updating", || progress().is_some());
    deliver(Event::CustomListsUpdating(false));
    wait_until("the newly opened dialog leaves progress", || {
        retry_button().is_some()
    });
    let retry = lookup(&|widget| {
        widget.downcast_ref::<gtk::Button>().is_some_and(|button| {
            button.label().as_deref() == Some(translated("Try again").as_str())
        })
    })
    .unwrap();
    tab_to(&retry);
    key("space");
    wait_until("old account is checking its own catalogue", || {
        sees(&checking)
    });
    let old_reply = take_retry().expect("old account local read");
    deliver(Event::CustomListsUpdating(true));
    wait_until("the old account is updating at switch", || {
        progress().is_some()
    });
    let second = {
        let mut state = app.state().get_mut();
        let model = &mut state.model;
        let id = model.registry.add();
        model.registry.entry_mut(id).unwrap().phone = Some("15550000002".into());
        let mut session = super::accounts::AccountSession::detached_for_tests(id);
        session.dirs = AppDirs::under(&data.path().join("second"));
        session.dirs.ensure().unwrap();
        session.link = LinkStatus::Connected;
        model.accounts.insert(id, session);
        id
    };
    app.emit(Input::SwitchAccount(second));
    wait_until("dialog closes with its account", || {
        app.model().active_account == second && window.visible_dialog().is_none()
    });
    open(false);
    assert!(sees(unavailable));
    assert!(!app.model().lists_updating);
    assert!(
        old_reply
            .try_send(crate::backend::ListRefreshOutcome::Synced)
            .is_ok(),
        "simulate a late old-account reply"
    );
    wait_for_frames(&window, 3);
    assert!(!sees(&translated("Checked lists on this device")));
    window.destroy();
    assert!(
        recovery_failures.is_empty(),
        "round 2 UX regressions: {recovery_failures:?}"
    );
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn pending_first_list_does_not_block_keyboard_navigation_to_next_list() {
    fn find(
        widget: &gtk::Widget,
        predicate: &impl Fn(&gtk::Widget) -> bool,
    ) -> Option<gtk::Widget> {
        if predicate(widget) {
            return Some(widget.clone());
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(found) = find(&current, predicate) {
                return Some(found);
            }
            child = current.next_sibling();
        }
        None
    }
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.ListKeyboardTest");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let window = app.widget().clone();
    window.set_title(Some("ZapTide List Keyboard Fixture"));
    window.set_default_size(960, 640);
    window.present();
    let notifier = app.model().notifier.clone();
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    let first = crate::model::CustomChatList {
        id: "first".into(),
        name: Some("First".into()),
        editable: true,
        pending_rename: Some("Waiting".into()),
        ..Default::default()
    };
    let second = crate::model::CustomChatList {
        id: "second".into(),
        name: Some("Second".into()),
        editable: true,
        ..Default::default()
    };
    send_event(
        &events,
        &notifier,
        Event::CustomLists(Some(vec![first, second])),
    );
    wait_until("catalogue loaded", || app.model().custom_lists.is_some());
    let filters = find(window.upcast_ref(), &|w| {
        w.downcast_ref::<gtk::MenuButton>()
            .is_some_and(|b| b.has_css_class("zaptide-filter-button"))
    })
    .unwrap()
    .downcast::<gtk::MenuButton>()
    .unwrap();
    app.emit(Input::OpenListManager(
        app.model().active_account,
        filters.downgrade().into(),
    ));
    wait_until("manager visible", || window.visible_dialog().is_some());
    wait_for_frames(&window, 3);
    let dialog = window.visible_dialog().unwrap();
    let button = |tooltip: &str| {
        find(dialog.upcast_ref(), &|w| {
            w.tooltip_text().as_deref() == Some(tooltip)
        })
        .unwrap()
    };
    let first = button("Rename “First”");
    let second = button("Rename “Second”");
    assert!(!first.is_sensitive());
    assert!(second.is_sensitive());
    let close = find(dialog.upcast_ref(), &|w| {
        w.accessible_role() == gtk::AccessibleRole::Heading && w.is_focusable()
    })
    .unwrap();
    assert!(close.grab_focus());
    for _ in 0..16 {
        native_x11_input_on(window.upcast_ref(), window.upcast_ref(), "Tab");
        wait_for_frames(&window, 2);
        if second.has_focus() {
            break;
        }
    }
    assert!(
        second.has_focus(),
        "Tab must reach the second list's enabled Rename: {}",
        describe_focus(&window)
    );
    window.destroy();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn rename_list_dialog_uses_native_keyboard_and_returns_to_the_row_by_id() {
    use crate::{
        backend::Command,
        i18n::gettext as translated,
        model::{CustomChatList, ListChangeOutcome},
    };

    fn find(
        widget: &gtk::Widget,
        predicate: &impl Fn(&gtk::Widget) -> bool,
    ) -> Option<gtk::Widget> {
        if !widget.is_mapped() {
            return None;
        }
        if predicate(widget) {
            return Some(widget.clone());
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(found) = find(&current, predicate) {
                return Some(found);
            }
            child = current.next_sibling();
        }
        None
    }

    let lang = std::env::var("ZAPTIDE_TEST_LIST_LANGUAGE").unwrap_or_else(|_| "en".into());
    use crate::settings::Language;
    let (language, title, action, rename_saturday) = match lang.as_str() {
        "en" => (
            Language::English,
            "Rename list",
            "Save",
            "Rename “Saturday, 10h”",
        ),
        "pt_BR" => (
            Language::PortugueseBrazil,
            "Renomear lista",
            "Salvar",
            "Renomear “Saturday, 10h”",
        ),
        "es" => (
            Language::Spanish,
            "Cambiar nombre de la lista",
            "Guardar",
            "Renombrar «Saturday, 10h»",
        ),
        "tr_TR" => (
            Language::Turkish,
            "Listeyi yeniden adlandır",
            "Kaydet",
            "“Saturday, 10h” listesini yeniden adlandır",
        ),
        _ => panic!("unsupported locale: {lang}"),
    };
    let catalogs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/locale");
    crate::i18n::select_catalog_for_test(&catalogs, language);
    if lang != "en" {
        for msgid in [
            "Renaming…",
            "Connect to WhatsApp to rename a list.",
            "Wait for your lists to sync before renaming a list.",
            "This list is no longer available.",
            "This list changed. Close this dialog and open Rename again.",
            "Wait for this list to finish syncing.",
            "Renamed “{list}”",
            "Couldn’t rename “{list}”. Try again.",
            "Couldn’t rename “{list}”. Check that the list is available.",
        ] {
            assert_ne!(translated(msgid), msgid, "{lang} lacks {msgid:?}");
        }
    }
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.RenameListTest");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    libadwaita::StyleManager::default().set_color_scheme(libadwaita::ColorScheme::ForceDark);
    let (mut backend, events) = Backend::detached();
    let mut commands = backend.capture_commands();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let notifier = app.model().notifier.clone();
    let window = app.widget().clone();
    window.set_default_size(960, 640);
    window.set_title(Some("ZapTide Rename List Fixture"));
    window.present();
    let deliver = |event| send_event(&events, &notifier, event);
    deliver(Event::Profile {
        phone: Some("15550000001".into()),
        name: Some("Synthetic profile".into()),
    });
    let chats: Vec<_> = fixture_chats().into_iter().take(2).collect();
    let member = chats[0].id.clone();
    let catalog = |name: &str, neighbor: &str| {
        Event::CustomLists(Some(vec![
            CustomChatList {
                id: "009:opaque".into(),
                name: Some(name.into()),
                members: std::sync::Arc::new([member.clone()].into()),
                editable: true,
                ..Default::default()
            },
            CustomChatList {
                id: "neighbor".into(),
                name: Some(neighbor.into()),
                editable: true,
                ..Default::default()
            },
        ]))
    };
    deliver(Event::Link(LinkStatus::Connected));
    deliver(Event::Chats(chats));
    deliver(catalog("Saturday, 10h", "Friday, 14h"));
    wait_until("initial rows and catalogue", || {
        app.model().chats.len() == 2 && app.model().custom_lists.is_some()
    });
    let account = app.model().active_account;
    app.emit(Input::FilterCustomList(account, Some("009:opaque".into())));
    wait_until("active list filters chats", || app.model().chats.len() == 1);

    let key = |name: &str| native_x11_input_on(window.upcast_ref(), window.upcast_ref(), name);
    let tab_to = |target: &gtk::Widget| {
        for _ in 0..32 {
            if gtk::prelude::RootExt::focus(&window)
                .is_some_and(|focus| focus == *target || focus.is_ancestor(target))
            {
                return;
            }
            key("Tab");
            wait_for_frames(&window, 2);
        }
        panic!(
            "Tab cannot reach the requested control: {}",
            describe_focus(&window)
        );
    };
    let lookup = |predicate: &dyn Fn(&gtk::Widget) -> bool| find(window.upcast_ref(), &predicate);
    app.emit(Input::ShowProfile);
    wait_until("profile maps", || window.visible_dialog().is_some());
    let profile = window.visible_dialog().unwrap();
    let find_manage = || {
        find(profile.upcast_ref(), &|w| {
            w.downcast_ref::<adw::ActionRow>()
                .is_some_and(|row| row.title() == translated("Manage lists"))
        })
    };
    wait_until("profile management row maps", || find_manage().is_some());
    let manage = find_manage().unwrap();
    tab_to(&manage);
    key("Return");
    wait_until("Lists dialog maps", || {
        app.model().list_manager.is_some()
            && window.visible_dialog().is_some_and(|dialog| {
                dialog.title() == translated("Lists")
                    && find(dialog.upcast_ref(), &|w| w.is::<adw::HeaderBar>()).is_some()
            })
    });
    let manager = window.visible_dialog().unwrap();
    let header = find(manager.upcast_ref(), &|widget| {
        widget.is::<adw::HeaderBar>()
    })
    .unwrap()
    .downcast::<adw::HeaderBar>()
    .unwrap();
    assert!(header.shows_end_title_buttons());
    let pencil = || {
        let find_pencil = || {
            find(manager.upcast_ref(), &|w| {
                w.tooltip_text().as_deref() == Some(rename_saturday)
            })
        };
        wait_until("the current list has a contextual rename action", || {
            find_pencil().is_some()
        });
        find_pencil().unwrap()
    };
    let open_focused = |expected: &str| {
        key("Return");
        wait_until("Rename list is visible", || {
            window
                .visible_dialog()
                .is_some_and(|dialog| dialog.title() == title)
        });
        wait_for_frames(&window, 2);
        let dialog = window.visible_dialog().unwrap();
        let entry = find(dialog.upcast_ref(), &|w| w.is::<libadwaita::EntryRow>())
            .and_downcast::<libadwaita::EntryRow>()
            .expect("name entry");
        let button = find(dialog.upcast_ref(), &|w| {
            w.downcast_ref::<gtk::Button>()
                .is_some_and(|b| b.label().as_deref() == Some(action))
        })
        .expect("Save button");
        let editable = entry.delegate().and_downcast::<gtk::Text>().unwrap();
        assert!(
            editable.has_focus(),
            "native focus must land in the editable"
        );
        assert_eq!(
            editable.selection_bounds(),
            Some((0, expected.chars().count() as i32))
        );
        assert_eq!(entry.text(), expected);
        assert!(
            !button.is_sensitive(),
            "Save stays disabled until the name or the colour changes"
        );
        (entry, button)
    };
    let open = || {
        let pencil = pencil();
        assert!(gtk::test_accessible_has_property(
            &pencil,
            gtk::AccessibleProperty::Label
        ));
        tab_to(&pencil);
        open_focused("Saturday, 10h")
    };
    let label = |text: &str| {
        lookup(&|w| {
            w.downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text() == text)
        })
        .and_downcast::<gtk::Label>()
    };
    let type_name = |name: &str| {
        for character in name.chars() {
            let keysym = match character {
                ' ' => "space".into(),
                ',' => "comma".into(),
                'A'..='Z' => format!("Shift+{}", character.to_ascii_lowercase()),
                _ => character.to_string(),
            };
            key(&keysym);
        }
        wait_for_frames(&window, 2);
    };
    let rename = |commands: &mut tokio::sync::mpsc::UnboundedReceiver<Command>| {
        std::iter::from_fn(|| commands.try_recv().ok())
            .filter_map(|command| match command {
                command @ Command::RenameListBatch { .. } => Some(command),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let take_rename =
        |commands: &mut tokio::sync::mpsc::UnboundedReceiver<Command>, old: &str, new: &str| {
            let mut requests = rename(commands);
            assert_eq!(requests.len(), 1);
            let Command::RenameListBatch {
                batch_id,
                list,
                list_name,
                expected_name,
                name,
                color,
                results,
            } = requests.pop().unwrap()
            else {
                unreachable!()
            };
            assert_eq!(list, "009:opaque");
            assert_eq!(list_name, old);
            assert_eq!(expected_name.as_deref(), Some(old));
            assert_eq!(name, new);
            assert_eq!(color, None);
            (batch_id, results)
        };
    let settle = |(batch_id, results): (u64, tokio::sync::mpsc::UnboundedSender<_>), outcome| {
        results
            .send(crate::backend::ListBatchResult {
                batch_id,
                list: Some("009:opaque".into()),
                operation: crate::backend::ListBatchOperation::Rename,
                status: crate::backend::ListBatchStatus::Settled(outcome),
            })
            .unwrap();
    };
    let capture = |name| {
        if let Some(dir) = std::env::var_os("ZAPTIDE_TEST_CAPTURE_DIR") {
            wait_for_frames(&window, 2);
            let path = std::path::PathBuf::from(dir).join(format!("rename-{name}-{lang}.png"));
            assert!(
                std::process::Command::new("import")
                    .args(["-window", "ZapTide Rename List Fixture"])
                    .arg(path)
                    .status()
                    .unwrap()
                    .success()
            );
        }
    };

    let Event::CustomLists(Some(mut locked)) = catalog("Saturday, 10h", "Friday, 14h") else {
        unreachable!()
    };
    locked[0].pending_creation_add = true;
    deliver(Event::CustomLists(Some(locked)));
    wait_until("creation continuation disables the matching pencil", || {
        !pencil().is_sensitive()
    });
    deliver(catalog("Saturday, 10h", "Friday, 14h"));
    wait_until("settlement re-enables the pencil", || {
        pencil().is_sensitive()
    });
    let (entry, submit) = open();
    let count = label("13/25").unwrap();
    assert!(editable_described_by(&entry, &count, None));
    let spoken = translated("{count} of {max} characters")
        .replace("{count}", "13")
        .replace("{max}", "25");
    assert!(accessible_label_is(&count, &spoken));
    capture("prefilled");
    assert!(label(&translated("{count} chat selected").replace("{count}", "1")).is_some());
    let members_row = lookup(&|w| {
        w.downcast_ref::<adw::ActionRow>()
            .is_some_and(|row| row.title() == translated("Add chats and groups"))
    })
    .unwrap();
    tab_to(&members_row);
    key("Return");
    wait_until("rename selector shows the initial member", || {
        window.visible_dialog().is_some_and(|dialog| {
            dialog.title() == translated("Add chats and groups")
                && find(dialog.upcast_ref(), &|w| {
                    w.downcast_ref::<gtk::CheckButton>().is_some_and(|check| {
                        check
                            .label()
                            .is_some_and(|label| label.ends_with("Fixture 000"))
                            && check.is_active()
                    })
                })
                .is_some()
        })
    });
    let picker = window.visible_dialog().unwrap();
    let cancel = find(picker.upcast_ref(), &|w| {
        w.downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.label().as_deref() == Some(translated("Cancel").as_str()))
    })
    .unwrap();
    native_x11_input_on(window.upcast_ref(), &cancel, "click");
    wait_until("rename selector closes", || {
        window
            .visible_dialog()
            .is_some_and(|dialog| dialog.title() == title)
    });
    entry.grab_focus();
    deliver(catalog("Saturday, 10h", "Sunday, 9h"));
    wait_until("the neighbor moves after the edited list", || {
        label("Sunday, 9h").is_some()
    });
    key("Escape");
    wait_until("Escape closes the name dialog", || {
        window.visible_dialog() == Some(manager.clone())
    });
    wait_for_frames(&window, 2);
    assert!(
        pencil().has_focus(),
        "Escape returns focus to the same list after rows reorder"
    );
    assert!(rename(&mut commands).is_empty());
    assert!(!submit.is_mapped());

    open();
    key("Return");
    wait_for_frames(&window, 2);
    assert_eq!(
        window.visible_dialog().map(|dialog| dialog.title()),
        Some(title.into()),
        "Return with nothing to save must keep the dialog open"
    );
    assert!(rename(&mut commands).is_empty());
    key("Escape");
    wait_until("Escape closes the unchanged dialog", || {
        window.visible_dialog() == Some(manager.clone())
    });

    let (entry, submit) = open();
    type_name("Sunday, 9h");
    assert_eq!(entry.text(), "Sunday, 9h");
    let duplicate =
        translated("A list named “{list}” already exists.").replace("{list}", "Sunday, 9h");
    assert!(!submit.is_sensitive());
    assert!(editable_described_by(
        &entry,
        &label("10/25").unwrap(),
        Some(&label(&duplicate).unwrap())
    ));
    capture("duplicate");
    key("Return");
    wait_for_frames(&window, 2);
    assert!(rename(&mut commands).is_empty());

    key("Home");
    key("Shift+End");
    let long = "Weekend soccer team plansx";
    type_name(long);
    assert_eq!(entry.text(), long, "invalid input is never truncated");
    assert!(!submit.is_sensitive());
    assert!(label("26/25").is_some());
    key("BackSpace");
    wait_until("25 characters enables Save", || submit.is_sensitive());
    deliver(Event::Link(LinkStatus::Disconnected {
        reason: "synthetic".into(),
    }));
    wait_until("offline disables Save", || !submit.is_sensitive());
    key("Return");
    wait_for_frames(&window, 2);
    assert!(rename(&mut commands).is_empty());
    assert_eq!(entry.text(), "Weekend soccer team plans");
    deliver(Event::Link(LinkStatus::Connected));
    deliver(Event::CustomLists(None));
    wait_until("catalogue missing", || app.model().custom_lists.is_none());
    assert!(!submit.is_sensitive());
    assert_eq!(entry.text(), "Weekend soccer team plans");
    deliver(catalog("Saturday, 10h", "Sunday, 9h"));
    wait_until("the draft is usable on reconnect", || submit.is_sensitive());
    assert!(
        entry
            .delegate()
            .and_downcast::<gtk::Text>()
            .unwrap()
            .has_focus(),
        "reconnecting moved focus: {}",
        describe_focus(&window)
    );
    key("Return");
    wait_until("the application submits the rename", || {
        !submit.is_sensitive()
    });
    let first = take_rename(&mut commands, "Saturday, 10h", "Weekend soccer team plans");
    assert_eq!(window.visible_dialog().unwrap().title(), title);
    assert!(!entry.is_editable());
    let pending_catalog = |name: &str| {
        let Event::CustomLists(Some(mut lists)) = catalog("Saturday, 10h", "Sunday, 9h") else {
            unreachable!()
        };
        lists[0].pending_rename = Some(name.into());
        Event::CustomLists(Some(lists))
    };
    settle(first, ListChangeOutcome::Unavailable);
    wait_until(
        "a preflight failure lets the user edit the existing draft",
        || submit.is_sensitive(),
    );
    assert_eq!(entry.text(), "Weekend soccer team plans");
    key("Return");
    wait_until("the application submits the corrected request", || {
        !submit.is_sensitive()
    });
    let second = take_rename(&mut commands, "Saturday, 10h", "Weekend soccer team plans");
    deliver(pending_catalog("Weekend soccer team plans"));
    wait_for_frames(&window, 2);
    assert_eq!(window.visible_dialog().unwrap().title(), title);
    assert!(!submit.is_sensitive());
    key("Escape");
    wait_until("closing the pending dialog returns to the manager", || {
        window.visible_dialog() == Some(manager.clone())
    });
    let pending = translated("Renaming…");
    let row = find(manager.upcast_ref(), &|w| {
        w.downcast_ref::<libadwaita::ActionRow>()
            .is_some_and(|row| {
                row.title() == "Saturday, 10h"
                    && row
                        .subtitle()
                        .is_some_and(|subtitle| subtitle.contains(&pending))
            })
    })
    .expect("pending change keeps showing the confirmed name");
    assert!(gtk::test_accessible_has_state(
        &row,
        gtk::AccessibleState::Busy
    ));
    assert!(!pencil().is_sensitive());
    assert!(
        find(&row, &|w| w.downcast_ref::<gtk::Button>().is_some_and(
            |button| {
                button.icon_name().as_deref() == Some("user-trash-symbolic")
                    && !button.is_sensitive()
            }
        ))
        .is_some()
    );
    capture("pending");
    let close = find(manager.upcast_ref(), &|w| {
        w.accessible_role() == gtk::AccessibleRole::Heading && w.is_focusable()
    })
    .expect("manager focus anchor");
    wait_until("pending rename moves focus to the heading", || {
        close.has_focus()
    });
    let pending_focus = close.has_focus();
    deliver(catalog("Saturday, 10h", "Sunday, 9h"));
    settle(second, ListChangeOutcome::Rejected);
    let failed = batch_message(
        "Saturday, 10h",
        "The change was rejected. Check the name and color, then try again.",
        [0, 0, 0, 0],
    );
    wait_until("a failed write is visible in the Lists dialog", || {
        label(&failed).is_some()
    });
    capture("failed");
    assert_eq!(
        (pending_focus, pencil().has_focus()),
        (true, true),
        "pending must focus the heading and rejection must restore the original pencil: {}",
        describe_focus(&window)
    );

    app.emit(Input::FilterCustomList(account, Some("009:opaque".into())));
    wait_until("reselect the list after the catalogue returns", || {
        app.model().chats.len() == 1
    });
    let (_, submit) = open_focused("Saturday, 10h");
    type_name("Monday");
    key("Return");
    wait_until("the application submits the second rename", || {
        !submit.is_sensitive()
    });
    let third = take_rename(&mut commands, "Saturday, 10h", "Monday");
    deliver(pending_catalog("Monday"));
    wait_for_frames(&window, 2);
    assert_eq!(window.visible_dialog().unwrap().title(), title);
    deliver(catalog("Monday", "Sunday, 9h"));
    settle(third, ListChangeOutcome::Confirmed);
    let showing = translated("Showing list: {list}").replace("{list}", "Monday");
    wait_until(
        "the manager and active filter use the committed name",
        || window.visible_dialog() == Some(manager.clone()) && label("Monday").is_some(),
    );
    assert!(label(&showing).is_none());
    assert_eq!(
        app.model().selected_custom_list.as_deref(),
        Some("009:opaque")
    );
    assert_eq!(app.model().chats.len(), 1);
    let succeeded = batch_message("Monday", "List name and color updated.", [0, 0, 0, 0]);
    wait_until("the confirmed batch reports success", || {
        label(&succeeded).is_some()
    });

    let original = "Weekend soccer team plans";
    assert_eq!(original.chars().count(), 25);
    deliver(catalog(original, "Sunday, 9h"));
    let contextual = translated("Rename “{list}”").replace("{list}", original);
    let original_pencil = || {
        find(manager.upcast_ref(), &|w| {
            w.tooltip_text().as_deref() == Some(&contextual)
        })
    };
    wait_until("the 25-character original name is shown", || {
        original_pencil().is_some()
    });
    tab_to(&original_pencil().unwrap());
    let (_, submit) = open_focused(original);
    type_name("Draft");
    key("Return");
    wait_until("the long-name list submits", || !submit.is_sensitive());
    let fourth = take_rename(&mut commands, original, "Draft");
    let Event::CustomLists(Some(mut lists)) = catalog(original, "Sunday, 9h") else {
        unreachable!()
    };
    lists[0].pending_rename = Some("Draft".into());
    deliver(Event::CustomLists(Some(lists)));
    wait_for_frames(&window, 2);
    assert_eq!(window.visible_dialog().unwrap().title(), title);
    key("Escape");
    wait_until("the long-name rename is pending", || {
        window.visible_dialog() == Some(manager.clone())
    });
    wait_until(
        "pending long-name rename moves focus to the heading",
        || close.has_focus(),
    );
    assert!(close.has_focus());
    let other_tooltip = translated("Rename “{list}”").replace("{list}", "Sunday, 9h");
    let other_pencil = || {
        find(manager.upcast_ref(), &|w| {
            w.tooltip_text().as_deref() == Some(&other_tooltip)
        })
        .unwrap()
    };
    tab_to(&other_pencil());
    deliver(catalog(original, "Sunday, 9h"));
    settle(fourth, ListChangeOutcome::Rejected);
    let long_failure = batch_message(
        original,
        "The change was rejected. Check the name and color, then try again.",
        [0, 0, 0, 0],
    );
    wait_until("the long-name toast has an allocation", || {
        label(&long_failure).is_some_and(|l| l.width() > 0 && l.height() > 0)
    });
    wait_for_frames(&window, 2);
    assert!(
        other_pencil().has_focus(),
        "settlement must not steal focus after native Tab"
    );
    let toast = label(&long_failure).unwrap();
    assert_eq!(toast.text(), long_failure);
    let layout = toast.layout();
    assert!(!layout.is_ellipsized());
    let (ink, _) = layout.pixel_extents();
    let (x, y) = toast.layout_offsets();
    assert!(x + ink.x() >= 0 && x + ink.x() + ink.width() <= toast.width());
    assert!(
        y + ink.y() >= 0 && y + ink.y() + ink.height() <= toast.height(),
        "toast height {}, layout y {}, ink {:?}",
        toast.height(),
        y,
        ink
    );
    capture("long-original-failed");
    window.destroy();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn list_color_picker_selects_by_pointer_and_keyboard_and_sends_only_changes() {
    use crate::{
        backend::Command,
        i18n::gettext as translated,
        model::{
            CustomChatList, ListChangeOutcome,
            list_color::{LIST_COLOR_CHOICES, list_color_class, list_color_slot},
        },
        settings::Language,
    };

    fn collect(
        widget: &gtk::Widget,
        predicate: &impl Fn(&gtk::Widget) -> bool,
        found: &mut Vec<gtk::Widget>,
    ) {
        if !widget.is_mapped() {
            return;
        }
        if predicate(widget) {
            found.push(widget.clone());
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            collect(&current, predicate, found);
            child = current.next_sibling();
        }
    }
    fn find(
        widget: &gtk::Widget,
        predicate: &impl Fn(&gtk::Widget) -> bool,
    ) -> Option<gtk::Widget> {
        let mut found = Vec::new();
        collect(widget, predicate, &mut found);
        found.into_iter().next()
    }

    let lang = std::env::var("ZAPTIDE_TEST_LIST_LANGUAGE").unwrap_or_else(|_| "en".into());
    let (language, heading, names, save, create) = match lang.as_str() {
        "en" => (
            Language::English,
            "Color",
            [
                "Blue", "Yellow", "Orange", "Purple", "Lime", "Pink", "Mint", "Lavender",
            ],
            "Save",
            "Create",
        ),
        "pt_BR" => (
            Language::PortugueseBrazil,
            "Cor",
            [
                "Azul",
                "Amarelo",
                "Laranja",
                "Roxo",
                "Verde-limão",
                "Rosa",
                "Menta",
                "Lavanda",
            ],
            "Salvar",
            "Criar",
        ),
        "es" => (
            Language::Spanish,
            "Color",
            [
                "Azul", "Amarillo", "Naranja", "Morado", "Lima", "Rosa", "Menta", "Lavanda",
            ],
            "Guardar",
            "Crear",
        ),
        "tr_TR" => (
            Language::Turkish,
            "Renk",
            [
                "Mavi",
                "Sarı",
                "Turuncu",
                "Mor",
                "Limon yeşili",
                "Pembe",
                "Nane yeşili",
                "Lavanta",
            ],
            "Kaydet",
            "Oluştur",
        ),
        _ => panic!("unsupported locale: {lang}"),
    };
    let catalogs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/locale");
    crate::i18n::select_catalog_for_test(&catalogs, language);
    assert_eq!(translated("Color"), heading);
    assert_eq!(translated("Save"), save);
    assert_eq!(translated("Create"), create);
    assert_eq!(super::list_color_picker::color_names(), names);

    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.ListColorPickerTest");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    let style = libadwaita::StyleManager::default();
    style.set_color_scheme(libadwaita::ColorScheme::ForceDark);
    let (mut backend, events) = Backend::detached();
    let mut commands = backend.capture_commands();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let notifier = app.model().notifier.clone();
    let window = app.widget().clone();
    window.set_default_size(960, 640);
    window.set_title(Some("ZapTide List Color Fixture"));
    window.present();
    let deliver = |event| send_event(&events, &notifier, event);
    deliver(Event::Profile {
        phone: Some("15550000001".into()),
        name: Some("Synthetic profile".into()),
    });
    let chats: Vec<_> = fixture_chats().into_iter().take(2).collect();
    let target = "009:opaque";
    let catalog = |target_color: i32, pending: Option<(&str, &str)>| {
        let list = |id: &str, name: &str, color: i32| CustomChatList {
            id: id.into(),
            name: Some(name.into()),
            color: Some(color),
            editable: true,
            ..Default::default()
        };
        let mut lists = vec![
            list(target, "Saturday, 10h", target_color),
            list("friday", "Friday, 14h", 1),
            list("sunday", "Sunday, 9h", 5),
            list("mystery", "Mystery", 10),
        ];
        if let Some((id, name)) = pending
            && let Some(list) = lists.iter_mut().find(|list| list.id == id)
        {
            list.pending_rename = Some(name.to_owned());
        }
        Event::CustomLists(Some(lists))
    };
    deliver(Event::Link(LinkStatus::Connected));
    deliver(Event::Chats(chats));
    deliver(catalog(4, None));
    wait_until("rows and catalogue", || {
        app.model().chats.len() == 2 && app.model().custom_lists.is_some()
    });

    let key = |name: &str| {
        native_x11_input_on(window.upcast_ref(), window.upcast_ref(), name);
        wait_for_frames(&window, 2);
    };
    let click = |target: &gtk::Widget| {
        native_x11_input_on(window.upcast_ref(), target, "click");
        wait_for_frames(&window, 2);
    };
    let focus_is = |target: &gtk::Widget| {
        gtk::prelude::RootExt::focus(&window)
            .is_some_and(|focus| focus == *target || focus.is_ancestor(target))
    };
    let tab_to = |target: &gtk::Widget| {
        for _ in 0..32 {
            if focus_is(target) {
                return;
            }
            key("Tab");
            wait_for_frames(&window, 2);
        }
        panic!(
            "Tab cannot reach the control {:?} (sensitive {}): {}",
            target.tooltip_text(),
            target.is_sensitive(),
            describe_focus(&window)
        );
    };
    let tab_to_current = |locate: &dyn Fn() -> Option<gtk::Widget>| {
        for _ in 0..32 {
            let target = locate().expect("the control to focus exists");
            if focus_is(&target) {
                return;
            }
            key("Tab");
        }
        panic!("Tab cannot reach the control: {}", describe_focus(&window));
    };
    let type_name = |name: &str| {
        for character in name.chars() {
            let keysym = match character {
                ' ' => "space".into(),
                ',' => "comma".into(),
                'A'..='Z' => format!("Shift+{}", character.to_ascii_lowercase()),
                _ => character.to_string(),
            };
            key(&keysym);
        }
        wait_for_frames(&window, 2);
    };
    let capture = |name: &str| {
        if let Some(dir) = std::env::var_os("ZAPTIDE_TEST_CAPTURE_DIR") {
            wait_for_frames(&window, 3);
            let path = std::path::PathBuf::from(dir).join(format!("{name}-{lang}.png"));
            assert!(
                std::process::Command::new("import")
                    .args(["-window", "ZapTide List Color Fixture"])
                    .arg(path)
                    .status()
                    .unwrap()
                    .success()
            );
        }
    };
    let swatches = || {
        let dialog = window.visible_dialog().expect("a dialog is open");
        let mut found = Vec::new();
        collect(
            dialog.upcast_ref(),
            &|w| w.has_css_class("zaptide-list-swatch"),
            &mut found,
        );
        found
            .into_iter()
            .map(|w| w.downcast::<gtk::CheckButton>().unwrap())
            .collect::<Vec<_>>()
    };
    let active = || {
        let all = swatches();
        let chosen: Vec<_> = (0..all.len()).filter(|i| all[*i].is_active()).collect();
        assert!(chosen.len() <= 1, "more than one swatch is selected");
        chosen.first().copied()
    };
    let named_button = |text: &str| {
        let dialog = window.visible_dialog().unwrap();
        find(dialog.upcast_ref(), &|w| {
            w.downcast_ref::<gtk::Button>()
                .is_some_and(|button| button.label().as_deref() == Some(text))
        })
        .and_downcast::<gtk::Button>()
        .unwrap_or_else(|| panic!("button {text}"))
    };
    let creation_results = RefCell::new(Vec::new());
    let rename_results = RefCell::new(Vec::new());
    let creations = |commands: &mut tokio::sync::mpsc::UnboundedReceiver<Command>| {
        std::iter::from_fn(|| commands.try_recv().ok())
            .filter_map(|command| match command {
                Command::CreateListBatch {
                    batch_id,
                    name,
                    color,
                    members,
                    results,
                } => {
                    creation_results.borrow_mut().push((batch_id, results));
                    Some((name, color, members.first().cloned()))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let renames = |commands: &mut tokio::sync::mpsc::UnboundedReceiver<Command>| {
        std::iter::from_fn(|| commands.try_recv().ok())
            .filter_map(|command| match command {
                Command::RenameListBatch {
                    batch_id,
                    list,
                    expected_name,
                    name,
                    color,
                    results,
                    ..
                } => {
                    rename_results.borrow_mut().push((batch_id, results));
                    Some((list, expected_name, name, color))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    app.emit(Input::ShowProfile);
    wait_until("profile maps", || window.visible_dialog().is_some());
    let profile = window.visible_dialog().unwrap();
    let manage = {
        let title = translated("Manage lists");
        wait_until("profile row maps", || {
            find(profile.upcast_ref(), &|w| {
                w.downcast_ref::<adw::ActionRow>()
                    .is_some_and(|row| row.title() == title)
            })
            .is_some()
        });
        find(profile.upcast_ref(), &|w| {
            w.downcast_ref::<adw::ActionRow>()
                .is_some_and(|row| row.title() == title)
        })
        .unwrap()
    };
    tab_to(&manage);
    key("Return");
    wait_until("manager opens", || app.model().list_manager.is_some());
    let manager = window.visible_dialog().unwrap();
    wait_for_frames(&window, 3);

    let open_new_list = || {
        let title = translated("New list");
        tab_to_current(&|| {
            find(manager.upcast_ref(), &|w| {
                w.downcast_ref::<adw::ButtonRow>()
                    .is_some_and(|row| row.title() == title)
            })
        });
        key("Return");
        wait_until("the New list dialog opens", || {
            app.model().list_name_dialog.is_some()
                && window.visible_dialog().as_ref() != Some(&manager)
        });
        wait_for_frames(&window, 3);
    };
    let open_rename = |list_name: &str| {
        let tooltip = translated("Rename “{list}”").replace("{list}", list_name);
        tab_to_current(&|| {
            find(manager.upcast_ref(), &|w| {
                w.tooltip_text().as_deref() == Some(&tooltip)
            })
        });
        key("Return");
        wait_until("the Rename dialog opens", || {
            app.model().list_name_dialog.is_some()
                && window.visible_dialog().as_ref() != Some(&manager)
        });
        wait_for_frames(&window, 3);
    };
    let close_dialog = || {
        key("Escape");
        wait_until("the name dialog closes", || {
            window.visible_dialog() == Some(manager.clone())
        });
    };

    open_new_list();
    let all = swatches();
    assert_eq!(all.len(), 8);
    let group = all[0].parent().expect("the swatch row");
    assert_eq!(group.accessible_role(), gtk::AccessibleRole::Group);
    assert!(gtk::test_accessible_has_relation(
        &group,
        gtk::AccessibleRelation::LabelledBy
    ));
    let heading_label = find(window.visible_dialog().unwrap().upcast_ref(), &|w| {
        w.downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text() == heading)
    });
    assert!(heading_label.is_some(), "the Color heading is shown");
    for (index, swatch) in all.iter().enumerate() {
        assert_eq!(swatch.tooltip_text().as_deref(), Some(names[index]));
        assert!(gtk::test_accessible_has_property(
            swatch,
            gtk::AccessibleProperty::Label
        ));
        assert_eq!(
            swatch.accessible_role(),
            gtk::AccessibleRole::Radio,
            "{}",
            names[index]
        );
        let class = list_color_class(list_color_slot(Some(LIST_COLOR_CHOICES[index])));
        assert!(swatch.has_css_class(class), "{} uses {class}", names[index]);
    }
    assert_eq!(
        active(),
        Some(2),
        "a new list starts on the colour the worker would allocate"
    );
    assert_eq!(
        all.iter().filter(|swatch| swatch.is_focusable()).count(),
        1,
        "the group has one tab stop"
    );
    assert!(all[2].is_focusable());
    capture("new-list-default");

    let create_button = named_button(create);
    assert!(!create_button.is_sensitive());
    type_name("Weekend");
    wait_until("a valid name enables Create", || {
        create_button.is_sensitive()
    });
    tab_to(all[2].upcast_ref());
    key("Right");
    assert_eq!(active(), Some(3));
    assert!(focus_is(all[3].upcast_ref()), "{}", describe_focus(&window));
    key("Left");
    key("Left");
    assert_eq!(active(), Some(1));
    key("Home");
    assert_eq!(active(), Some(0));
    key("Left");
    assert_eq!(active(), Some(7), "arrows wrap around");
    key("End");
    key("Right");
    assert_eq!(active(), Some(0));
    key("Up");
    assert_eq!(active(), Some(7));
    key("Down");
    assert_eq!(active(), Some(0));
    key("End");
    key("Left");
    assert_eq!(active(), Some(6));
    key("Tab");
    wait_for_frames(&window, 2);
    assert!(
        !all.iter().any(|swatch| swatch.has_focus()),
        "Tab leaves the group after one stop: {}",
        describe_focus(&window)
    );
    key("Shift+Tab");
    wait_for_frames(&window, 2);
    assert!(
        focus_is(all[6].upcast_ref()),
        "Shift+Tab returns to the selected swatch: {}",
        describe_focus(&window)
    );
    assert_eq!(all.iter().filter(|swatch| swatch.is_focusable()).count(), 1);
    assert!(all[6].is_focusable());

    click(all[4].upcast_ref());
    assert_eq!(active(), Some(4));
    assert!(
        focus_is(all[4].upcast_ref()),
        "a click moves focus to the swatch: {}",
        describe_focus(&window)
    );
    key("Right");
    assert_eq!(active(), Some(5));
    capture("new-list-pink");

    click(create_button.upcast_ref());
    wait_until("the creation is requested", || {
        app.model().list_creating.is_some()
    });
    assert_eq!(
        creations(&mut commands),
        [("Weekend".into(), Some(LIST_COLOR_CHOICES[5]), None)]
    );
    let (batch_id, results) = creation_results.borrow_mut().remove(0);
    results
        .send(crate::backend::ListBatchResult {
            batch_id,
            list: Some("100".into()),
            operation: crate::backend::ListBatchOperation::Create,
            status: crate::backend::ListBatchStatus::Settled(ListChangeOutcome::Confirmed),
        })
        .unwrap();
    wait_until("the creation settles", || {
        app.model().list_creating.is_none()
    });

    open_new_list();
    type_name("Monday");
    let all = swatches();
    assert_eq!(active(), Some(2));
    click(all[6].upcast_ref());
    assert_eq!(active(), Some(6));
    click(all[2].upcast_ref());
    assert_eq!(active(), Some(2));
    let create_button = named_button(create);
    wait_until("Create is enabled", || create_button.is_sensitive());
    click(create_button.upcast_ref());
    wait_until("the second creation is requested", || {
        app.model().list_creating.is_some()
    });
    assert_eq!(
        creations(&mut commands),
        [("Monday".into(), None, None)],
        "returning to the default sends no colour"
    );
    let (batch_id, results) = creation_results.borrow_mut().remove(0);
    results
        .send(crate::backend::ListBatchResult {
            batch_id,
            list: Some("101".into()),
            operation: crate::backend::ListBatchOperation::Create,
            status: crate::backend::ListBatchStatus::Settled(ListChangeOutcome::Confirmed),
        })
        .unwrap();
    wait_until("the second creation settles", || {
        app.model().list_creating.is_none()
    });

    open_rename("Saturday, 10h");
    let all = swatches();
    assert_eq!(active(), Some(1), "the current colour is preselected");
    let save_button = named_button(save);
    assert!(
        !save_button.is_sensitive(),
        "nothing changed, nothing to save"
    );
    capture("rename-list-current");
    click(all[3].upcast_ref());
    assert!(save_button.is_sensitive(), "a colour alone enables Save");
    capture("rename-list-recoloured");
    click(all[1].upcast_ref());
    assert!(
        !save_button.is_sensitive(),
        "the original colour is not a change"
    );
    click(all[3].upcast_ref());
    assert!(save_button.is_sensitive());
    click(save_button.upcast_ref());
    wait_until("the rename is requested", || !save_button.is_sensitive());
    assert_eq!(
        renames(&mut commands),
        [(
            target.into(),
            Some("Saturday, 10h".into()),
            "Saturday, 10h".into(),
            Some(LIST_COLOR_CHOICES[3]),
        )]
    );
    deliver(catalog(4, Some((target, "Saturday, 10h"))));
    let (batch_id, results) = rename_results.borrow_mut().remove(0);
    deliver(catalog(3, None));
    results
        .send(crate::backend::ListBatchResult {
            batch_id,
            list: Some(target.into()),
            operation: crate::backend::ListBatchOperation::Rename,
            status: crate::backend::ListBatchStatus::Settled(ListChangeOutcome::Confirmed),
        })
        .unwrap();
    wait_until("the accepted rename returns to the manager", || {
        window.visible_dialog() == Some(manager.clone())
    });
    let dot_class = |list_name: &str| {
        let row = find(manager.upcast_ref(), &|w| {
            w.downcast_ref::<adw::ActionRow>()
                .is_some_and(|row| row.title() == list_name)
        })?;
        let dot = find(&row, &|w| w.has_css_class("zaptide-list-dot"))?;
        assert_eq!(dot.accessible_role(), gtk::AccessibleRole::Presentation);
        Some(
            (0..8)
                .map(|slot| list_color_class(Some(slot)))
                .find(|class| dot.has_css_class(class))
                .unwrap_or("none"),
        )
    };
    assert_eq!(
        dot_class("Friday, 14h"),
        Some("zaptide-list-color-0"),
        "the other lists keep their colour"
    );
    wait_until("the manager shows the committed colour", || {
        dot_class("Saturday, 10h") == Some("zaptide-list-color-2")
    });
    let updated = batch_message(
        "Saturday, 10h",
        "List name and color updated.",
        [0, 0, 0, 0],
    );
    wait_until("a colour-only change is not reported as a rename", || {
        find(window.upcast_ref(), &|w| {
            w.downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text() == updated)
        })
        .is_some()
    });

    open_rename("Saturday, 10h");
    assert_eq!(active(), Some(3), "the committed colour is preselected");
    assert!(!named_button(save).is_sensitive());
    close_dialog();

    open_rename("Friday, 14h");
    assert_eq!(active(), Some(0));
    type_name("Friday soccer");
    let save_button = named_button(save);
    wait_until("a new name enables Save", || save_button.is_sensitive());
    click(save_button.upcast_ref());
    wait_until("the name-only rename is requested", || {
        !save_button.is_sensitive()
    });
    assert_eq!(
        renames(&mut commands),
        [(
            "friday".into(),
            Some("Friday, 14h".into()),
            "Friday soccer".into(),
            None,
        )],
        "an unchanged colour must not be written again"
    );
    deliver(catalog(3, Some(("friday", "Friday soccer"))));
    let (batch_id, results) = rename_results.borrow_mut().remove(0);
    results
        .send(crate::backend::ListBatchResult {
            batch_id,
            list: Some("friday".into()),
            operation: crate::backend::ListBatchOperation::Rename,
            status: crate::backend::ListBatchStatus::Settled(ListChangeOutcome::Confirmed),
        })
        .unwrap();
    wait_until("the accepted rename leaves the name dialog", || {
        window.visible_dialog() == Some(manager.clone())
    });
    deliver(catalog(3, None));

    open_rename("Mystery");
    let all = swatches();
    assert_eq!(active(), None, "an unknown colour has no swatch to select");
    assert!(all[0].is_focusable());
    assert!(!named_button(save).is_sensitive());
    tab_to(all[0].upcast_ref());
    key("Right");
    assert_eq!(active(), Some(1));
    assert!(named_button(save).is_sensitive());
    close_dialog();

    for (scheme, label) in [
        (libadwaita::ColorScheme::ForceDark, "dark"),
        (libadwaita::ColorScheme::ForceLight, "light"),
    ] {
        style.set_color_scheme(scheme);
        open_new_list();
        let all = swatches();
        click(all[0].upcast_ref());
        wait_for_frames(&window, 3);
        let swatch = all[0].compute_bounds(&window).unwrap();
        let card = all[0].parent().unwrap().compute_bounds(&window).unwrap();
        let y = (swatch.y() + swatch.height() / 2.0) as usize;
        let centre = (swatch.x() + swatch.width() / 2.0) as usize;
        let best_contrast = |band: std::ops::Range<usize>| {
            let (pixels, width, _) = render_window(&window);
            let at = |x: usize| {
                let offset = (y * width + x) * 4;
                [pixels[offset + 2], pixels[offset + 1], pixels[offset]]
            };
            let background = at(card.x() as usize + 3);
            band.map(|offset| contrast(at(centre + offset), background))
                .fold(0.0_f64, f64::max)
        };
        let focus = best_contrast(18..21);
        eprintln!("focus ring contrast in {label} scheme: {focus:.2}");
        assert!(
            focus >= 3.0,
            "the focused swatch needs a 3:1 ring in the {label} scheme, got {focus:.2}"
        );
        key("Tab");
        wait_for_frames(&window, 3);
        let ratio = best_contrast(14..18);
        eprintln!("selection ring contrast in {label} scheme: {ratio:.2}");
        assert!(
            ratio >= 3.0,
            "the selected ring needs 3:1 against the card in the {label} scheme, got {ratio:.2}"
        );
        capture(&format!("new-list-{label}"));
        close_dialog();
    }
    window.destroy();
}

fn render_window(window: &impl IsA<gtk::Widget>) -> (Vec<u8>, usize, usize) {
    let (width, height) = (window.width(), window.height());
    let paintable = gtk::WidgetPaintable::new(Some(window));
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(width), f64::from(height));
    let node = snapshot.to_node().expect("window render node");
    let renderer = window
        .native()
        .and_then(|native| native.renderer())
        .expect("window renderer");
    let texture = renderer.render_texture(
        &node,
        Some(&gtk::graphene::Rect::new(
            0.0,
            0.0,
            width as f32,
            height as f32,
        )),
    );
    let stride = width as usize * 4;
    let mut data = vec![0_u8; stride * height as usize];
    texture.download(&mut data, stride);
    (data, width as usize, height as usize)
}

fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
    let luminance = |rgb: [u8; 3]| {
        let linear = |channel: u8| {
            let value = f64::from(channel) / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2])
    };
    let (high, low) = {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y), x.min(y))
    };
    (high + 0.05) / (low + 0.05)
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn new_list_dialog_creates_from_the_manager_and_the_chat_menu() {
    use crate::{
        backend::Command,
        i18n::gettext as translated,
        model::{CustomChatList, ListChangeOutcome},
        settings::Language,
    };

    fn find(
        widget: &gtk::Widget,
        predicate: &impl Fn(&gtk::Widget) -> bool,
    ) -> Option<gtk::Widget> {
        if !widget.is_mapped() {
            return None;
        }
        if predicate(widget) {
            return Some(widget.clone());
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(found) = find(&current, predicate) {
                return Some(found);
            }
            child = current.next_sibling();
        }
        None
    }

    let lang = std::env::var("ZAPTIDE_TEST_LIST_LANGUAGE").unwrap_or_else(|_| "en".into());
    let (language, manage) = match lang.as_str() {
        "en" => (Language::English, "Manage lists"),
        "pt_BR" => (Language::PortugueseBrazil, "Gerenciar listas"),
        "es" => (Language::Spanish, "Gestionar listas"),
        "tr_TR" => (Language::Turkish, "Listeleri yönet"),
        _ => panic!("unsupported locale: {lang}"),
    };
    let catalogs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/locale");
    crate::i18n::select_catalog_for_test(&catalogs, language);
    if lang != "en" {
        for msgid in [
            "New list",
            "Create",
            "Name",
            "Creating…",
            "Use {max} characters or fewer.",
            "A list named “{list}” already exists.",
            "{count} of {max} characters",
            "Connect to WhatsApp to create a list.",
            "Wait for your lists to sync before creating a list.",
            "ZapTide will try to add “{chat}” after creating the list.",
            "Couldn’t create “{list}”. Try again.",
            "Created “{list}”, but adding “{chat}” wasn’t confirmed.",
            "Created “{list}” and added “{chat}”",
            "Create a list to organize your chats. Lists from your phone appear here too.",
        ] {
            assert_ne!(translated(msgid), msgid, "{lang} lacks {msgid:?}");
        }
    }
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.NewListTest");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    libadwaita::StyleManager::default().set_color_scheme(libadwaita::ColorScheme::ForceDark);
    let (mut backend, events) = Backend::detached();
    let mut commands = backend.capture_commands();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let notifier = app.model().notifier.clone();
    let window = app.widget().clone();
    window.set_default_size(960, 640);
    window.set_title(Some("ZapTide New List Fixture"));
    window.present();
    let deliver = |event| send_event(&events, &notifier, event);
    deliver(Event::Profile {
        phone: Some("15550000001".into()),
        name: Some("Synthetic profile".into()),
    });
    let ana = "15550000002@s.whatsapp.net";
    let mut chat = crate::model::Chat::new(ana.into(), "Ana".into());
    chat.last_activity = 10;
    deliver(Event::Link(LinkStatus::Connected));
    deliver(Event::Chats(vec![chat]));
    deliver(Event::CustomLists(Some(vec![])));
    wait_until("the empty catalogue arrives", || {
        app.model().chats.len() == 1 && app.model().custom_lists.is_some()
    });
    let lookup = |predicate: &dyn Fn(&gtk::Widget) -> bool| find(window.upcast_ref(), &predicate);
    let sees = |text: &str| {
        lookup(&|w| {
            w.downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text() == text)
        })
        .is_some()
    };
    let capture = |name: &str| {
        if let Some(dir) = std::env::var_os("ZAPTIDE_TEST_CAPTURE_DIR") {
            wait_for_frames(&window, 2);
            let path = std::path::PathBuf::from(dir).join(format!("new-list-{name}-{lang}.png"));
            assert!(
                std::process::Command::new("import")
                    .args(["-window", "root"])
                    .arg(path)
                    .status()
                    .unwrap()
                    .success()
            );
        }
    };
    let focus_is = |target: &gtk::Widget| {
        gtk::prelude::RootExt::focus(&window)
            .is_some_and(|widget| widget == *target || widget.is_ancestor(target))
    };
    let key = |name| native_x11_input_on(window.upcast_ref(), window.upcast_ref(), name);
    let tab_to = |target: &gtk::Widget| {
        for _ in 0..16 {
            if focus_is(target) {
                return;
            }
            key("Tab");
            wait_for_frames(&window, 2);
        }
        assert!(
            focus_is(target),
            "Tab must reach the requested control: {}",
            describe_focus(&window)
        );
    };
    let open_manager = || {
        app.emit(Input::ShowProfile);
        wait_until("profile opens", || window.visible_dialog().is_some());
        let profile = window.visible_dialog().unwrap();
        let find_entry = || {
            find(profile.upcast_ref(), &|w| {
                w.downcast_ref::<adw::ActionRow>()
                    .is_some_and(|row| row.title() == manage)
            })
        };
        wait_until("profile management row maps", || find_entry().is_some());
        let entry =
            find_entry().expect("Manage lists must stay reachable while the catalogue is empty");
        tab_to(&entry);
        key("Return");
        wait_for_frames(&window, 3);
    };
    let new_list_label = translated("New list");
    let new_list_control = || {
        lookup(&|w| {
            (w.is::<libadwaita::ButtonRow>() || w.is::<gtk::Button>())
                && find(w, &|child| {
                    child
                        .downcast_ref::<gtk::Label>()
                        .is_some_and(|label| label.text() == new_list_label)
                })
                .is_some()
                && w.ancestor(libadwaita::Dialog::static_type()).is_some()
        })
    };
    let name_entry = || {
        let dialog = app.model().list_name_dialog.as_ref()?.dialog.clone();
        find(dialog.upcast_ref(), &|w| w.is::<libadwaita::EntryRow>()).map(|w| {
            w.downcast::<libadwaita::EntryRow>()
                .expect("name entry row")
        })
    };
    let create_button = || {
        lookup(&|w| {
            w.downcast_ref::<gtk::Button>().is_some_and(|button| {
                button.label().as_deref() == Some(translated("Create").as_str())
            })
        })
        .expect("Create button")
        .downcast::<gtk::Button>()
        .unwrap()
    };
    let batch_results = RefCell::new(Vec::new());
    let created = |commands: &mut tokio::sync::mpsc::UnboundedReceiver<Command>| {
        std::iter::from_fn(|| commands.try_recv().ok())
            .filter_map(|command| match command {
                Command::CreateListBatch {
                    batch_id,
                    name,
                    members,
                    results,
                    ..
                } => {
                    let first = members.first().cloned();
                    batch_results
                        .borrow_mut()
                        .push((batch_id, members, results));
                    Some((name, first))
                }
                _ => None,
            })
            .collect::<Vec<(String, Option<String>)>>()
    };

    let label = |text: &str| {
        lookup(&|w| {
            w.downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text() == text)
        })
        .and_downcast::<gtk::Label>()
    };
    let type_name = |name: &str| {
        for letter in name.chars() {
            let keysym = match letter {
                ' ' => "space".into(),
                ',' => "comma".into(),
                'A'..='Z' => format!("Shift+{}", letter.to_ascii_lowercase()),
                _ => letter.to_string(),
            };
            native_x11_input_on(window.upcast_ref(), window.upcast_ref(), &keysym);
        }
        wait_for_frames(&window, 2);
    };

    open_manager();
    assert!(sees(&translated("No custom lists")));
    assert!(sees(&translated(
        "Create a list to organize your chats. Lists from your phone appear here too."
    )));
    let first = new_list_control().expect("the empty state offers New list");
    assert!(first.is_sensitive());
    capture("empty");
    tab_to(&first);
    key("Return");
    wait_until("the name dialog opens", || name_entry().is_some());
    wait_for_frames(&window, 3);
    let entry = name_entry().unwrap();
    assert_eq!(entry.title().as_str(), translated("Name"));
    assert!(
        focus_is(entry.upcast_ref()),
        "the name field starts focused"
    );
    assert!(
        !create_button().is_sensitive(),
        "an empty name cannot be created"
    );
    assert!(sees("0/25"));
    assert!(!sees(
        &translated("Use {max} characters or fewer.").replace("{max}", "25")
    ));
    capture("name-empty");

    let members_row = lookup(&|w| {
        w.downcast_ref::<adw::ActionRow>()
            .is_some_and(|row| row.title() == translated("Add chats and groups"))
    })
    .expect("the name dialog offers chat selection");
    assert!(sees(&translated("No chats selected yet")));
    tab_to(&members_row);
    key("Return");
    wait_until("chat selector opens", || {
        window
            .visible_dialog()
            .is_some_and(|dialog| dialog.title() == translated("Add chats and groups"))
    });
    let picker = window.visible_dialog().unwrap();
    wait_until("selector controls map", || {
        find(picker.upcast_ref(), &|w| {
            w.downcast_ref::<gtk::Button>().is_some_and(|button| {
                button.label().as_deref() == Some(translated("Cancel").as_str())
            })
        })
        .is_some()
    });
    let cancel_picker = find(picker.upcast_ref(), &|w| {
        w.downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.label().as_deref() == Some(translated("Cancel").as_str()))
    })
    .unwrap();
    tab_to(&cancel_picker);
    key("Return");
    wait_until("chat selector closes", || {
        window
            .visible_dialog()
            .is_some_and(|dialog| dialog.title() == translated("New list"))
    });
    assert!(sees(&translated("No chats selected yet")));
    tab_to(&members_row);
    key("Return");
    wait_until("chat selector opens again", || {
        window.visible_dialog().is_some_and(|dialog| {
            dialog.title() == translated("Add chats and groups")
                && find(dialog.upcast_ref(), &|w| {
                    w.downcast_ref::<gtk::CheckButton>().is_some_and(|check| {
                        check.label().is_some_and(|label| label.ends_with("Ana"))
                    })
                })
                .is_some()
        })
    });
    let picker = window.visible_dialog().unwrap();
    let ana_check = find(picker.upcast_ref(), &|w| {
        w.downcast_ref::<gtk::CheckButton>()
            .is_some_and(|check| check.label().is_some_and(|label| label.ends_with("Ana")))
    })
    .unwrap();
    tab_to(&ana_check);
    key("space");
    let done = find(picker.upcast_ref(), &|w| {
        w.downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.label().as_deref() == Some(translated("Done").as_str()))
    })
    .unwrap();
    tab_to(&done);
    key("Return");
    wait_until("selection count updates", || {
        sees(&translated("{count} chat selected").replace("{count}", "1"))
    });
    entry.set_text("Example");
    assert!(create_button().is_sensitive());
    entry.set_text("");
    tab_to(&members_row);
    key("Return");
    wait_until("selected chat appears", || {
        window.visible_dialog().is_some_and(|dialog| {
            dialog.title() == translated("Add chats and groups")
                && find(dialog.upcast_ref(), &|w| {
                    w.downcast_ref::<gtk::CheckButton>().is_some_and(|check| {
                        check.label().is_some_and(|label| label.ends_with("Ana"))
                            && check.is_active()
                    })
                })
                .is_some()
        })
    });
    let picker = window.visible_dialog().unwrap();
    let ana_check = find(picker.upcast_ref(), &|w| {
        w.downcast_ref::<gtk::CheckButton>()
            .is_some_and(|check| check.label().is_some_and(|label| label.ends_with("Ana")))
    })
    .unwrap();
    tab_to(&ana_check);
    key("space");
    let done = find(picker.upcast_ref(), &|w| {
        w.downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.label().as_deref() == Some(translated("Done").as_str()))
    })
    .unwrap();
    tab_to(&done);
    key("Return");
    wait_until("selection count resets", || {
        sees(&translated("No chats selected yet"))
    });
    entry.grab_focus();

    let long_name = "Weekend soccer team plans";
    type_name(long_name);
    assert_eq!(entry.text(), long_name);
    wait_until("a valid name enables Create", || {
        create_button().is_sensitive()
    });
    let counter = label("25/25").expect("character counter");
    let mut regressions = Vec::new();
    if !editable_described_by(&entry, &counter, None) {
        regressions.push("the editable is not described by the counter");
    }
    let count = translated("{count} of {max} characters")
        .replace("{count}", "25")
        .replace("{max}", "25");
    if !accessible_label_is(&counter, &count) {
        regressions.push("the counter has no localized accessible label");
    }

    let disconnected = translated("Connect to WhatsApp to create a list.");
    let unavailable = translated("Wait for your lists to sync before creating a list.");
    deliver(Event::Link(LinkStatus::Disconnected {
        reason: "synthetic".into(),
    }));
    wait_until("link is down", || !app.model().link.is_connected());
    if create_button().is_sensitive() || !sees(&disconnected) {
        regressions.push("connection loss did not disable and explain Create");
    }
    capture("name-disconnected");
    key("Return");
    wait_for_frames(&window, 2);
    assert!(
        created(&mut commands).is_empty(),
        "Enter while disconnected sent a request"
    );
    deliver(Event::CustomLists(None));
    deliver(Event::Link(LinkStatus::Connected));
    wait_until("link returns without a catalogue", || {
        app.model().link.is_connected() && app.model().custom_lists.is_none()
    });
    if create_button().is_sensitive() || !sees(&unavailable) {
        regressions.push("missing catalogue did not disable and explain Create");
    }
    key("Return");
    wait_for_frames(&window, 2);
    assert!(
        created(&mut commands).is_empty(),
        "Enter without a catalogue sent a request"
    );
    assert_eq!(
        entry.text(),
        long_name,
        "temporary unavailability discarded the draft"
    );
    deliver(Event::CustomLists(Some(vec![CustomChatList {
        id: "while-offline".into(),
        name: Some(long_name.to_owned()),
        editable: true,
        ..Default::default()
    }])));
    let taken_after_sync =
        translated("A list named “{list}” already exists.").replace("{list}", long_name);
    wait_until("new catalogue makes the draft a duplicate", || {
        sees(&taken_after_sync)
    });
    assert!(!create_button().is_sensitive());
    deliver(Event::CustomLists(Some(vec![])));
    wait_until("the unchanged draft can be sent again", || {
        create_button().is_sensitive()
    });
    assert_eq!(entry.text(), long_name);
    assert!(!entry.has_css_class("error"));
    capture("name-valid");
    key("Return");
    wait_until("the creation is sent and the dialog is busy", || {
        app.model().list_creating.is_some() && !entry.is_editable()
    });
    assert_eq!(created(&mut commands), [(long_name.into(), None)]);
    wait_until("the manager shows the list being created", || {
        sees(long_name) && sees(&translated("Creating…"))
    });
    let busy = new_list_control().expect("New list stays in place while busy");
    assert!(
        !busy.is_sensitive(),
        "a second creation cannot start while one is pending"
    );
    wait_for_frames(&window, 3);
    if !window.visible_dialog().is_some_and(|dialog| {
        gtk::prelude::RootExt::focus(&window).is_some_and(|focus| focus.is_ancestor(&dialog))
    }) {
        regressions.push("focus did not remain in the name dialog while submitting");
    }
    capture("pending");

    let (batch_id, _, results) = batch_results.borrow_mut().remove(0);
    results
        .send(crate::backend::ListBatchResult {
            batch_id,
            list: None,
            operation: crate::backend::ListBatchOperation::Create,
            status: crate::backend::ListBatchStatus::Settled(ListChangeOutcome::Rejected),
        })
        .unwrap();
    let failure = batch_message(
        long_name,
        "List creation was rejected. Check the name and color, then try again.",
        [0, 0, 0, 0],
    );
    wait_until("the failure is shown and Create is available again", || {
        sees(&failure) && create_button().is_sensitive()
    });
    assert!(!sees(&translated("Creating…")));
    let failure_label = label(&failure).expect("creation failure text");
    wait_for_frames(&window, 2);
    if !failure_label.wraps()
        || failure_label.ellipsize() != gtk::pango::EllipsizeMode::None
        || failure_label.layout().is_ellipsized()
        || failure_label.layout().pixel_size().1 > failure_label.height()
    {
        regressions.push("the full write failure and next action can be ellipsized");
    }
    capture("write-error");
    assert_eq!(entry.text(), long_name);
    key("Escape");
    wait_until("closing the failed draft returns to Lists", || {
        name_entry().is_none()
    });

    let existing = CustomChatList {
        id: "saturday".into(),
        name: Some("Saturday, 8h".into()),
        editable: true,
        ..Default::default()
    };
    deliver(Event::CustomLists(Some(vec![existing.clone()])));
    wait_until("the list appears", || sees("Saturday, 8h"));
    let control = new_list_control().unwrap();
    assert!(
        !control.has_css_class("suggested-action"),
        "the populated list's New list row uses the normal foreground"
    );
    let title = find(&control, &|w| {
        w.downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text() == new_list_label)
    })
    .expect("New list title");
    let title_bounds = title.compute_bounds(&control).expect("title bounds");
    assert!(
        title_bounds.x() < 70.0,
        "New list title is aligned near the start of the row: {title_bounds:?}"
    );
    tab_to(&control);
    key("Return");
    wait_until("the name dialog opens again", || name_entry().is_some());
    wait_for_frames(&window, 3);
    let entry = name_entry().unwrap();
    entry.set_text("  saturday, 8H ");
    let taken =
        translated("A list named “{list}” already exists.").replace("{list}", "saturday, 8H");
    wait_until("a repeated name is reported", || sees(&taken));
    assert!(
        entry.has_css_class("error"),
        "the field carries the error outline"
    );
    assert!(!create_button().is_sensitive());
    if !editable_described_by(
        &entry,
        &label("12/25").expect("trimmed count"),
        label(&taken).as_ref(),
    ) {
        regressions.push("the duplicate error is not in the editable's description");
    }
    capture("name-taken");
    key("Return");
    wait_for_frames(&window, 2);
    assert!(
        created(&mut commands).is_empty(),
        "Enter must not send a repeated name"
    );
    entry.set_text("Weekend soccer practice group");
    let too_long = translated("Use {max} characters or fewer.").replace("{max}", "25");
    wait_until("a long name is reported", || {
        sees(&too_long) && sees("29/25")
    });
    assert!(!create_button().is_sensitive());
    capture("name-too-long");
    entry.set_text("");
    wait_until("clearing the name hides the message", || !sees(&too_long));
    key("Escape");
    wait_until("Escape closes only the name dialog", || {
        name_entry().is_none()
    });
    wait_for_frames(&window, 2);
    assert!(created(&mut commands).is_empty());
    assert!(new_list_control().is_some(), "the Lists dialog stays open");
    assert!(
        new_list_control().is_some_and(|button| focus_is(&button)),
        "focus returns to New list: {}",
        describe_focus(&window)
    );

    deliver(Event::CustomListCreation {
        list: "100".into(),
        list_name: "Sunday".into(),
        outcome: ListChangeOutcome::NameTaken,
        chat: None,
        added: None,
    });
    let already = translated("A list named “{list}” already exists.").replace("{list}", "Sunday");
    wait_until("the worker's duplicate answer is shown", || sees(&already));
    // libadwaita lets Escape dismiss a toast before it closes the dialog.
    key("Escape");
    wait_until("the first Escape dismisses the toast", || !sees(&already));
    assert!(window.visible_dialog().is_some());
    key("Escape");
    wait_until("the Lists dialog closes", || {
        window.visible_dialog().is_some() && app.model().list_manager.is_none()
    });
    window.visible_dialog().unwrap().close();
    wait_until("the profile closes", || window.visible_dialog().is_none());
    assert!(regressions.is_empty(), "{}", regressions.join("\n"));
    wait_for_frames(&window, 3);

    let list = app.model().chats.view.clone();
    let row = row_wrapper(&list, ana).expect("Ana's row");
    let initial_focus = describe_focus(&window);
    tab_to(&row);
    eprintln!(
        "Tab from {initial_focus} reached Ana's row: {}",
        describe_focus(&window)
    );
    let open_from_chat = || {
        let press = |keysym| {
            key(keysym);
            wait_for_frames(&window, 3);
            std::thread::sleep(Duration::from_millis(150));
            gtk::glib::MainContext::default().iteration(false);
        };
        let navigate = |expected: &str| {
            for _ in 0..12 {
                if describe_focus(&window).replace('_', "").contains(expected) {
                    press("Return");
                    return;
                }
                press("Down");
            }
            panic!(
                "keyboard cannot reach {expected}: {}",
                describe_focus(&window)
            );
        };
        press("Shift+F10");
        wait_until("the chat menu opens from the focused row", || {
            app.model().chat_row_menu.upgrade().is_some()
        });
        navigate(&translated("Add to _List").replace('_', ""));
        navigate(&translated("_New List…").replace('_', ""));
        wait_until("the name dialog opens from the chat menu", || {
            name_entry().is_some()
        });
        wait_for_frames(&window, 3);
    };
    open_from_chat();
    let hint = translated("ZapTide will try to add “{chat}” after creating the list.")
        .replace("{chat}", "Ana");
    if !sees(&hint) {
        regressions.push("the hint promises the association instead of describing the attempt");
    }
    if !editable_described_by(
        &name_entry().unwrap(),
        &label("0/25").unwrap(),
        label(&hint).as_ref(),
    ) {
        regressions.push("the chat hint is not in the editable's description");
    }
    capture("from-chat-menu");
    key("Escape");
    wait_until("Escape returns focus to Ana's row", || {
        name_entry().is_none() && focus_is(&row)
    });
    assert!(created(&mut commands).is_empty(), "Escape must not send");
    eprintln!("Escape restored focus to Ana's row without sending");
    open_from_chat();
    let entry = name_entry().unwrap();
    type_name("Monday, 9h");
    assert_eq!(entry.text(), "Monday, 9h");
    wait_until("the name is valid", || create_button().is_sensitive());
    wait_for_frames(&window, 5);
    key("Return");
    wait_until("the creation is sent and the dialog is busy", || {
        app.model().list_creating.is_some() && !entry.is_editable()
    });
    assert_eq!(
        created(&mut commands),
        [("Monday, 9h".into(), Some(ana.to_owned()))]
    );
    eprintln!("Reopening from Ana's row, typing, and pressing Enter sent one create command");
    let (batch_id, members, results) = batch_results.borrow_mut().remove(0);
    results
        .send(crate::backend::ListBatchResult {
            batch_id,
            list: Some("100".into()),
            operation: crate::backend::ListBatchOperation::Create,
            status: crate::backend::ListBatchStatus::Settled(ListChangeOutcome::Confirmed),
        })
        .unwrap();
    results
        .send(crate::backend::ListBatchResult {
            batch_id,
            list: Some("100".into()),
            operation: crate::backend::ListBatchOperation::Member {
                index: 0,
                kind: crate::model::ListChangeKind::AddChat,
                chat: members[0].clone(),
            },
            status: crate::backend::ListBatchStatus::Unconfirmed,
        })
        .unwrap();
    let done = batch_message("Monday, 9h", "List created.", [0, 0, 0, 1]);
    wait_until("one toast reports both steps", || sees(&done));
    capture("created-partial");
    assert!(regressions.is_empty(), "{}", regressions.join("\n"));
    wait_for_frames(&window, 4);
    key("Escape");
    wait_until("the results dialog closes", || {
        window.visible_dialog().is_none()
    });

    open_manager();
    let control = new_list_control().expect("New list");
    tab_to(&control);
    key("Return");
    wait_until("the dialog opens before the account changes", || {
        name_entry().is_some()
    });
    let second = {
        let mut state = app.state().get_mut();
        let model = &mut state.model;
        let id = model.registry.add();
        let mut session = super::accounts::AccountSession::detached_for_tests(id);
        session.dirs = AppDirs::under(&data.path().join("second"));
        session.dirs.ensure().unwrap();
        session.link = LinkStatus::Connected;
        model.accounts.insert(id, session);
        id
    };
    app.emit(Input::SwitchAccount(second));
    wait_until("the name dialog leaves with its account", || {
        app.model().active_account == second
            && window.visible_dialog().is_none()
            && app.model().list_name_dialog.is_none()
    });
    assert!(created(&mut commands).is_empty());
    window.destroy();
}

fn editable_described_by(
    entry: &libadwaita::EntryRow,
    counter: &gtk::Label,
    detail: Option<&gtk::Label>,
) -> bool {
    use gtk::glib::translate::{IntoGlib, ToGlibPtr, from_glib_full};

    let editable = entry
        .delegate()
        .unwrap()
        .dynamic_cast::<gtk::Accessible>()
        .unwrap();
    let relation = gtk::AccessibleRelation::DescribedBy;
    if !gtk::test_accessible_has_relation(&editable, relation) {
        return false;
    }
    let counter: *mut gtk::ffi::GtkAccessible =
        counter.upcast_ref::<gtk::Accessible>().to_glib_none().0;
    let end: *mut gtk::ffi::GtkAccessible = std::ptr::null_mut();
    // The reference list in GTK's test API is terminated by a null pointer.
    let mismatch: Option<gtk::glib::GString> = unsafe {
        from_glib_full(match detail {
            Some(detail) => {
                let detail: *mut gtk::ffi::GtkAccessible =
                    detail.upcast_ref::<gtk::Accessible>().to_glib_none().0;
                gtk::ffi::gtk_test_accessible_check_relation(
                    editable.to_glib_none().0,
                    relation.into_glib(),
                    counter,
                    detail,
                    end,
                )
            }
            None => gtk::ffi::gtk_test_accessible_check_relation(
                editable.to_glib_none().0,
                relation.into_glib(),
                counter,
                end,
            ),
        })
    };
    mismatch.is_none()
}

fn accessible_label_is(label: &gtk::Label, expected: &str) -> bool {
    use gtk::glib::translate::{IntoGlib, ToGlibPtr, from_glib_full};

    let expected = std::ffi::CString::new(expected).unwrap();
    // GTK takes a nul-terminated string for the Label property.
    let mismatch: Option<gtk::glib::GString> = unsafe {
        from_glib_full(gtk::ffi::gtk_test_accessible_check_property(
            label.upcast_ref::<gtk::Accessible>().to_glib_none().0,
            gtk::AccessibleProperty::Label.into_glib(),
            expected.as_ptr(),
        ))
    };
    mismatch.is_none()
}

#[test]
#[ignore = "requires a display and a dedicated test process; localized runs require just locale"]
fn custom_list_sidebar_distinguishes_catalog_states_without_a_summary_line() {
    use crate::{model::CustomChatList, settings::Language};
    use std::sync::Arc;

    fn find_mapped(
        widget: &gtk::Widget,
        matches: &impl Fn(&gtk::Widget) -> bool,
    ) -> Option<gtk::Widget> {
        if !widget.is_mapped() {
            return None;
        }
        if matches(widget) {
            return Some(widget.clone());
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(found) = find_mapped(&current, matches) {
                return Some(found);
            }
            child = current.next_sibling();
        }
        None
    }

    let language = match std::env::var("ZAPTIDE_TEST_LIST_LANGUAGE").as_deref() {
        Ok("en") | Err(std::env::VarError::NotPresent) => Language::English,
        Ok("pt_BR") => Language::PortugueseBrazil,
        Ok("es") => Language::Spanish,
        Ok("tr_TR") => Language::Turkish,
        other => panic!("unsupported custom-list fixture language: {other:?}"),
    };
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/locale");
    crate::i18n::select_catalog_for_test(&dir, language);

    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.CustomListSidebarTest");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let notifier = app.model().notifier.clone();
    let window = app.widget().clone();
    window.set_default_size(960, 640);
    window.present();
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    let chats: Vec<_> = fixture_chats().into_iter().take(2).collect();
    let member = chats[0].id.clone();
    send_event(&events, &notifier, Event::Chats(chats));
    let sidebar = app.model().sidebar.widget().clone();
    wait_until("unfiltered sidebar with no catalogue", || {
        sidebar.is_mapped() && app.model().custom_lists.is_none() && app.model().chats.len() == 2
    });
    let filter = find_mapped(sidebar.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::MenuButton>()
            .is_some_and(|button| button.has_css_class("zaptide-filter-button"))
    })
    .and_downcast::<gtk::MenuButton>()
    .expect("sidebar filter button");
    let popover = filter.popover().expect("sidebar filters popover");
    let contains_label = |root: &gtk::Widget, text: &str| {
        find_mapped(root, &|widget| {
            widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text() == text)
        })
        .is_some()
    };
    let mut failures = Vec::new();
    const FORBIDDEN_PLACEHOLDER: &str = "Custom lists are not available yet.";
    const CONFIRMED_EMPTY: &str = "No custom lists";
    let unknown = FORBIDDEN_PLACEHOLDER.to_owned();
    let confirmed_empty = gettext(CONFIRMED_EMPTY);
    filter.popup();
    wait_until("open filters popover", || popover.is_mapped());
    if contains_label(sidebar.upcast_ref(), &unknown)
        || contains_label(popover.upcast_ref(), &unknown)
        || contains_label(sidebar.upcast_ref(), &confirmed_empty)
        || contains_label(popover.upcast_ref(), &confirmed_empty)
    {
        failures.push("an unknown catalogue is displayed as a placeholder or as confirmed empty");
    }

    send_event(&events, &notifier, Event::CustomLists(Some(vec![])));
    wait_until("confirmed empty catalogue", || {
        app.model().custom_lists.as_ref().is_some_and(Vec::is_empty)
    });
    wait_for_frames(&window, 2);
    if !contains_label(sidebar.upcast_ref(), &confirmed_empty)
        && !contains_label(popover.upcast_ref(), &confirmed_empty)
    {
        failures.push("the confirmed empty catalogue has no distinct visible empty state");
    }
    filter.popdown();
    wait_until("closed filters popover", || !popover.is_mapped());

    const LIST_NAME: &str = "Synthetic Saturday";
    send_event(
        &events,
        &notifier,
        Event::CustomLists(Some(vec![CustomChatList {
            id: "synthetic-list".into(),
            name: Some(LIST_NAME.into()),
            members: Arc::new([member.clone()].into()),
            ..Default::default()
        }])),
    );
    let combo = app.model().sidebar.model().list_filter_widget();
    wait_until("custom list is selectable", || {
        list_filter_buttons(&combo).len() == 1
    });
    list_filter_buttons(&combo)[0].emit_clicked();
    wait_until("custom list filters the sidebar", || {
        row_ids(&app.model()) == [member.clone()]
            && filter.has_css_class("zaptide-filters-active")
            && list_filter_buttons(&combo)[0].is_active()
    });
    assert!(
        contains_label(filter.upcast_ref(), LIST_NAME),
        "the selected list must be visible on the filter control"
    );
    assert!(
        gtk::test_accessible_has_property(&filter, gtk::AccessibleProperty::Description),
        "the selected list must be exposed as an accessible description"
    );
    {
        use gtk::glib::translate::{IntoGlib, ToGlibPtr, from_glib_full};
        let expected =
            std::ffi::CString::new(gettext("List: {title}").replace("{title}", LIST_NAME)).unwrap();
        // SAFETY: GTK receives a live accessible object and a NUL-terminated string.
        let mismatch: Option<gtk::glib::GString> = unsafe {
            from_glib_full(gtk::ffi::gtk_test_accessible_check_property(
                filter.upcast_ref::<gtk::Accessible>().to_glib_none().0,
                gtk::AccessibleProperty::Description.into_glib(),
                expected.as_ptr(),
            ))
        };
        assert!(mismatch.is_none(), "filter description: {mismatch:?}");
    }

    app.emit(Input::SearchChats("no matching fixture chat".into()));
    wait_until("no matching chats", || app.model().chats.is_empty());
    wait_for_frames(&window, 2);
    let title = "No Results";
    let description = "No chats match this search or filter.";
    let translated_title = gettext(title);
    let translated_description = gettext(description);
    if language != Language::English {
        if translated_title == title {
            failures.push("the locale catalogue has no translation for No Results");
        }
        if translated_description == description {
            failures.push("the locale catalogue has no translation for the No Results description");
        }
    }
    let status = find_mapped(sidebar.upcast_ref(), &|widget| {
        widget.is::<adw::StatusPage>()
    })
    .and_downcast::<adw::StatusPage>()
    .expect("sidebar status page for a search with no matching chats");
    if status.title() != translated_title {
        failures.push("the sidebar does not render the localized No Results title");
    }
    if status.description().as_deref() != Some(translated_description.as_str()) {
        failures.push("the sidebar does not render the localized No Results description");
    }

    app.emit(Input::SearchChats(String::new()));
    wait_until("list member returns after clearing search", || {
        row_ids(&app.model()) == [member.clone()]
    });
    let list_view = app.model().chats.view.clone();
    list_view.emit_by_name::<()>("activate", &[&0u32]);
    wait_until(
        "conversation open while the custom list remains selected",
        || {
            let model = app.model();
            let transcript = model.transcript_view.widget();
            model.open_chat.active_chat.as_deref() == Some(member.as_str())
                && model.selected_custom_list.as_deref() == Some("synthetic-list")
                && transcript.is_mapped()
                && transcript.visible_child_name().as_deref() == Some("conversation")
        },
    );
    wait_for_frames(&window, 2);
    let active_label = find_mapped(window.upcast_ref(), &|widget| {
        widget.width() > 0
            && widget.height() > 0
            && !widget.is_ancestor(&list_view)
            && !widget.is_ancestor(&filter)
            && widget.ancestor(gtk::Popover::static_type()).is_none()
            && widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text().contains(LIST_NAME))
            && !matches!(
                widget.accessible_role(),
                gtk::AccessibleRole::None | gtk::AccessibleRole::Presentation
            )
            && widget.accessible_parent().is_some()
            && gtk::test_accessible_has_property(widget, gtk::AccessibleProperty::Label)
    });
    if active_label.is_some() {
        failures.push("the sidebar shows a redundant active-list summary");
    }
    window.destroy();
    assert!(
        failures.is_empty(),
        "{language:?}:\n{}",
        failures.join("\n")
    );
}

#[test]
#[ignore = "requires a private Xvfb display and GTK_A11Y=test"]
fn list_colors_follow_catalogue_and_rebind_without_stale_classes() {
    use crate::model::CustomChatList;

    fn find(
        widget: &gtk::Widget,
        predicate: &impl Fn(&gtk::Widget) -> bool,
    ) -> Option<gtk::Widget> {
        if predicate(widget) {
            return Some(widget.clone());
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(found) = find(&current, predicate) {
                return Some(found);
            }
            child = current.next_sibling();
        }
        None
    }

    fn capture(window: &impl IsA<gtk::Widget>, path: &std::path::Path) {
        let root = window.as_ref();
        let renderer = root.native().unwrap().renderer().unwrap();
        let paintable = gtk::WidgetPaintable::new(Some(root));
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(&snapshot, f64::from(root.width()), f64::from(root.height()));
        renderer
            .render_texture(snapshot.to_node().unwrap(), None)
            .save_to_png(path)
            .unwrap();
    }

    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.ListColorsFixture");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    libadwaita::StyleManager::default().set_color_scheme(libadwaita::ColorScheme::ForceDark);
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let notifier = app.model().notifier.clone();
    let window = app.widget().clone();
    window.set_default_size(960, 640);
    window.present();
    let chat = "fixture-ana@s.whatsapp.net";
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    send_event(
        &events,
        &notifier,
        Event::Chats(vec![crate::model::Chat::new(chat.into(), "Ana".into())]),
    );
    let catalogue = |color| {
        Event::CustomLists(Some(vec![CustomChatList {
            id: "list-blue".into(),
            name: Some("Saturday, 8h".into()),
            color,
            members: std::sync::Arc::new([chat.to_owned()].into()),
            editable: true,
            ..Default::default()
        }]))
    };
    send_event(&events, &notifier, catalogue(Some(1)));
    wait_until("synthetic list row", || {
        row_wrapper(&app.model().chats.view, chat).is_some()
    });
    let chip = || {
        let row = row_wrapper(&app.model().chats.view, chat).unwrap();
        find(&row, &|widget| widget.has_css_class("zaptide-list-chip"))
            .expect("list tag")
            .downcast::<gtk::Label>()
            .unwrap()
    };
    wait_until("synthetic list tag", || {
        row_wrapper(&app.model().chats.view, chat)
            .and_then(|row| find(&row, &|widget| widget.has_css_class("zaptide-list-chip")))
            .is_some()
    });
    let blue = chip();
    assert!(
        blue.has_css_class("zaptide-list-color-0"),
        "blue tag has the list color class"
    );
    let foreground = blue.color();
    assert!(
        foreground.red() > 0.4 && foreground.green() > 0.6 && foreground.blue() > 0.9,
        "forced dark theme must use the light board-01 foreground: {foreground}"
    );
    assert_eq!(blue.text().as_str(), "Saturday, 8h");
    assert_eq!(blue.tooltip_text().as_deref(), Some("Saturday, 8h"));
    assert!(accessible_label_is(&blue, "Saturday, 8h"));
    assert!(include_str!("../../data/style.css").contains("text-transform: uppercase"));
    wait_for_frames(&window, 2);
    let image_path = data.path().join("board-01-list-tag.png");
    capture(&window, &image_path);
    if let Some(dir) = std::env::var_os("ZAPTIDE_LIST_FIXTURE_SCREENSHOTS") {
        std::fs::copy(
            &image_path,
            std::path::PathBuf::from(dir).join("board-01-list-tag.png"),
        )
        .unwrap();
    }
    let image = image::open(&image_path).unwrap().to_rgba8();
    let bounds = blue.compute_bounds(&window).unwrap();
    let x = bounds.x() as u32;
    let y = bounds.y() as u32 + 3;
    let background = image.get_pixel(x - 2, y).0;
    let tinted = image.get_pixel(x + 10, y).0;
    for (channel, token) in [10_u8, 124, 255].into_iter().enumerate() {
        let expected =
            (f32::from(background[channel]) * 0.78 + f32::from(token) * 0.22).round() as i16;
        assert!(
            (i16::from(tinted[channel]) - expected).abs() <= 2,
            "tag channel {channel}: actual {}, expected {expected}",
            tinted[channel]
        );
    }
    let filters = find(window.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::MenuButton>()
            .is_some_and(|button| button.has_css_class("zaptide-filter-button"))
    })
    .unwrap()
    .downcast::<gtk::MenuButton>()
    .unwrap();
    app.emit(Input::OpenListManager(
        app.model().active_account,
        filters.downgrade().into(),
    ));
    wait_until("list manager", || app.model().list_manager.is_some());
    wait_for_frames(&window, 2);
    wait_until("list manager dot allocation", || {
        find(window.upcast_ref(), &|widget| {
            widget.is::<gtk::Image>()
                && widget.has_css_class("zaptide-list-dot")
                && widget.is_mapped()
                && widget.width() > 0
                && widget.height() > 0
        })
        .is_some()
    });
    let dot = find(window.upcast_ref(), &|widget| {
        widget.is::<gtk::Image>() && widget.has_css_class("zaptide-list-dot") && widget.is_mapped()
    })
    .expect("list manager dot");
    assert!(dot.has_css_class("zaptide-list-color-0"));
    assert_eq!((dot.width(), dot.height()), (12, 12));
    let image_path = data.path().join("board-04-list-dots.png");
    capture(&window, &image_path);
    if let Some(dir) = std::env::var_os("ZAPTIDE_LIST_FIXTURE_SCREENSHOTS") {
        std::fs::copy(
            &image_path,
            std::path::PathBuf::from(dir).join("board-04-list-dots.png"),
        )
        .unwrap();
    }
    let image = image::open(&image_path).unwrap().to_rgba8();
    let bounds = dot.compute_bounds(&window).unwrap();
    let center = image
        .get_pixel(
            (bounds.x() + bounds.width() / 2.0) as u32,
            (bounds.y() + bounds.height() / 2.0) as u32,
        )
        .0;
    for (actual, expected) in center.into_iter().zip([10_u8, 124, 255]) {
        assert!((i16::from(actual) - i16::from(expected)).abs() <= 2);
    }
    if std::env::var_os("ZAPTIDE_TEST_PRIVATE_WAYLAND").is_some() {
        native_wayland_key(0xff1b);
    } else {
        native_x11_input_on(window.upcast_ref(), window.upcast_ref(), "Escape");
    }
    wait_until("list manager closes", || app.model().list_manager.is_none());
    send_event(&events, &notifier, catalogue(Some(0)));
    wait_until("neutral list update", || {
        app.model()
            .custom_lists
            .as_ref()
            .is_some_and(|lists| lists[0].color == Some(0))
    });
    wait_until("neutral tag rebind", || {
        chip().has_css_class("zaptide-list-neutral")
    });
    let neutral = chip();
    assert!(neutral.has_css_class("zaptide-list-neutral"));
    assert!(!neutral.has_css_class("zaptide-list-color-0"));
    window.destroy();
}

#[test]
#[ignore = "requires a private Xvfb display and GTK_A11Y=test"]
fn recycled_chat_row_does_not_leak_list_tag_to_another_chat() {
    use crate::model::CustomChatList;

    fn chip(widget: &gtk::Widget) -> Option<gtk::Label> {
        if widget.has_css_class("zaptide-list-chip") {
            return widget.clone().downcast().ok();
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(label) = chip(&current) {
                return Some(label);
            }
            child = current.next_sibling();
        }
        None
    }

    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.RecycledListFixture");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let notifier = app.model().notifier.clone();
    let window = app.widget().clone();
    window.set_default_size(960, 640);
    window.present();
    let chats = fixture_chats();
    let blue_id = chats[30].id.clone();
    let neutral_ids = chats
        .iter()
        .filter(|chat| chat.id != blue_id)
        .map(|chat| chat.id.clone())
        .collect::<Vec<_>>();
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    send_event(&events, &notifier, Event::Chats(chats));
    send_event(
        &events,
        &notifier,
        Event::CustomLists(Some(vec![
            CustomChatList {
                id: "blue".into(),
                name: Some("Blue original".into()),
                color: Some(1),
                members: std::sync::Arc::new([blue_id.clone()].into()),
                editable: true,
                ..Default::default()
            },
            CustomChatList {
                id: "neutral".into(),
                name: Some("Neutral replacement".into()),
                color: None,
                members: std::sync::Arc::new(neutral_ids.iter().cloned().collect()),
                editable: true,
                ..Default::default()
            },
        ])),
    );
    let list = app.model().chats.view.clone();
    wait_until("chat list loaded", || app.model().chats.len() == 300);
    list.scroll_to(30, gtk::ListScrollFlags::NONE, None);
    wait_until("blue list tag", || {
        row_wrapper(&list, &blue_id)
            .and_then(|row| chip(&row))
            .is_some_and(|label| label.text() == "Blue original")
    });
    let original = row_wrapper(&list, &blue_id).unwrap();
    let blue = chip(&original).unwrap();
    assert!(blue.has_css_class("zaptide-list-color-0"));
    let mut reused = None;
    for position in (10..300).step_by(10) {
        list.scroll_to(position, gtk::ListScrollFlags::NONE, None);
        wait_for_frames(&window, 3);
        for id in &neutral_ids {
            if row_wrapper(&list, id).as_ref() == Some(&original) {
                reused = Some(id.clone());
                break;
            }
        }
        if reused.is_some() {
            break;
        }
    }
    let id = reused.expect("the same GtkListView row must be rebound to another chat");
    let row = row_wrapper(&list, &id).unwrap();
    assert_eq!(row, original);
    let label = chip(&row).expect("neutral chat tag");
    assert_eq!(label.text(), "Neutral replacement");
    assert_eq!(label.tooltip_text().as_deref(), Some("Neutral replacement"));
    assert!(accessible_label_is(&label, "Neutral replacement"));
    assert!(label.has_css_class("zaptide-list-neutral"));
    assert!(!label.has_css_class("zaptide-list-color-0"));
    window.destroy();
}

#[test]
#[ignore = "requires a private Xvfb display"]
fn list_tag_contrast_after_real_application_theme_transitions() {
    use crate::model::CustomChatList;

    fn find_chips(widget: &gtk::Widget, out: &mut Vec<gtk::Label>) {
        if widget.has_css_class("zaptide-list-chip") {
            out.push(widget.clone().downcast().unwrap());
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            find_chips(&current, out);
            child = current.next_sibling();
        }
    }

    fn luminance(rgb: [f64; 3]) -> f64 {
        let linear = rgb.map(|v| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2]
    }

    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.ListContrastFixture");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let window = app.widget().clone();
    window.set_default_size(960, 640);
    window.present();
    let notifier = app.model().notifier.clone();
    let chat = "fixture-contrast@s.whatsapp.net";
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    send_event(
        &events,
        &notifier,
        Event::Chats(vec![crate::model::Chat::new(
            chat.into(),
            "Contrast".into(),
        )]),
    );
    let lists = (0..9)
        .map(|slot| CustomChatList {
            id: format!("list-{slot}"),
            name: Some(format!("Tag {slot}")),
            color: (slot < 8).then_some(slot + 1),
            members: std::sync::Arc::new([chat.to_owned()].into()),
            editable: true,
            ..Default::default()
        })
        .collect();
    send_event(&events, &notifier, Event::CustomLists(Some(lists)));
    let list = app.model().chats.view.clone();
    wait_until("nine tags", || {
        let mut chips = Vec::new();
        if let Some(row) = row_wrapper(&list, chat) {
            find_chips(&row, &mut chips);
        }
        chips.len() == 9
    });
    wait_for_frames(&window, 3);
    let style = adw::StyleManager::default();
    for state in ["hover", "open"] {
        if state == "hover" {
            let row = row_wrapper(&list, chat).unwrap();
            native_x11_input_on(window.upcast_ref(), &row, "move");
            wait_until("hovered chat row", || {
                row.state_flags().contains(gtk::StateFlags::PRELIGHT)
            });
        } else {
            native_x11_input_on(window.upcast_ref(), window.upcast_ref(), "move");
            app.emit(Input::SelectChat(app.model().active_account, chat.into()));
            wait_until("open chat", || {
                app.model().open_chat.active_chat.as_deref() == Some(chat)
                    && row_wrapper(&list, chat)
                        .and_then(|row| row.first_child())
                        .is_some_and(|row| row.has_css_class("zaptide-chat-open"))
            });
        }
        for (mode, scheme) in [
            ("light", adw::ColorScheme::ForceLight),
            ("dark", adw::ColorScheme::ForceDark),
        ] {
            style.set_color_scheme(scheme);
            wait_until("window theme class", || {
                window.has_css_class("zaptide-list-light") == (mode == "light")
            });
            wait_for_frames(&window, 3);
            let mut chips = Vec::new();
            find_chips(&row_wrapper(&list, chat).unwrap(), &mut chips);
            let paintable = gtk::WidgetPaintable::new(Some(&window));
            let snapshot = gtk::Snapshot::new();
            paintable.snapshot(
                &snapshot,
                f64::from(window.width()),
                f64::from(window.height()),
            );
            let path = data.path().join(format!("{mode}.png"));
            window
                .native()
                .unwrap()
                .renderer()
                .unwrap()
                .render_texture(snapshot.to_node().unwrap(), None)
                .save_to_png(&path)
                .unwrap();
            let image = image::open(path).unwrap().to_rgba8();
            for (slot, label) in chips.iter().enumerate() {
                let bounds = label.compute_bounds(&window).unwrap();
                let pixel = image
                    .get_pixel(bounds.x() as u32 + 10, bounds.y() as u32 + 3)
                    .0;
                let bg = [pixel[0], pixel[1], pixel[2]].map(|v| f64::from(v) / 255.0);
                let fg = label.color();
                let alpha = f64::from(fg.alpha());
                let foreground = [fg.red(), fg.green(), fg.blue()].map(f64::from);
                let fg = std::array::from_fn(|i| foreground[i] * alpha + bg[i] * (1.0 - alpha));
                let a = luminance(fg);
                let b = luminance(bg);
                let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                println!(
                    "state={state} mode={mode} high_contrast={} slot={slot} fg={fg:?} bg={bg:?} contrast={contrast:.3}",
                    style.is_high_contrast()
                );
                assert!(
                    contrast >= 4.5,
                    "{state} {mode} slot {slot} contrast {contrast:.3}"
                );
            }
        }
    }
    window.destroy();
}

fn row_wrapper(list: &gtk::ListView, id: &str) -> Option<gtk::Widget> {
    fn find(widget: &gtk::Widget, id: &str) -> Option<gtk::Widget> {
        if widget.widget_name() == id && widget.has_css_class("zaptide-chat-item") {
            return widget.parent();
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(found) = find(&current, id) {
                return Some(found);
            }
            child = current.next_sibling();
        }
        None
    }
    find(list.upcast_ref(), id)
}

fn wrapper_y(list: &gtk::ListView, scroller: &gtk::ScrolledWindow, id: &str) -> Option<f32> {
    let wrapper = row_wrapper(list, id)?;
    if !wrapper.is_mapped() || wrapper.height() <= 0 {
        return None;
    }
    Some(wrapper.compute_bounds(scroller)?.y())
}

fn first_visible_row(
    list: &gtk::ListView,
    scroller: &gtk::ScrolledWindow,
    ids: &[String],
) -> Option<(String, f32)> {
    ids.iter()
        .filter_map(|id| {
            let wrapper = row_wrapper(list, id)?;
            if !wrapper.is_mapped() || wrapper.height() <= 0 {
                return None;
            }
            let bounds = wrapper.compute_bounds(scroller)?;
            (bounds.y() + bounds.height() > 0.0 && bounds.y() < scroller.height() as f32)
                .then(|| (id.clone(), bounds.y()))
        })
        .min_by(|left, right| left.1.total_cmp(&right.1))
}

fn first_model_id(list: &gtk::ListView) -> Option<String> {
    let item = list.model()?.item(0)?;
    let item = item.downcast::<gtk::glib::BoxedAnyObject>().ok()?;
    let id = item.borrow::<ChatRow>().id.clone();
    Some(id)
}

fn middle_visible_row(
    list: &gtk::ListView,
    scroller: &gtk::ScrolledWindow,
    ids: &[String],
) -> (String, f32) {
    let midpoint = scroller.height() as f32 / 2.0;
    ids.iter()
        .filter_map(|id| wrapper_y(list, scroller, id).map(|y| (id.clone(), y)))
        .filter(|(_, y)| *y > 100.0 && *y < scroller.height() as f32 - 100.0)
        .min_by(|left, right| {
            (left.1 - midpoint)
                .abs()
                .total_cmp(&(right.1 - midpoint).abs())
        })
        .expect("visible middle row")
}

fn copy_control_rows(
    control: &mut TypedListView<ChatRow, gtk::SingleSelection>,
    model: &NativeApplication,
    ids: &[String],
) {
    control.clear();
    control.extend_from_iter(ids.iter().map(|id| {
        let position = (0..model.chats.len())
            .find(|&position| model.chats.get_visible(position).unwrap().borrow().id == *id)
            .unwrap();
        let item = model.chats.get_visible(position).unwrap();
        let row = item.borrow();
        ChatRow {
            id: row.id.clone(),
            last_activity: row.last_activity,
            name: row.name.clone(),
            preview: row.preview.clone(),
            list_labels: row.list_labels.clone(),
            unread: row.unread.clone(),
            avatar: row.avatar.clone(),
            pinned: row.pinned,
            muted: row.muted,
            quiet: row.quiet,
            delivery: row.delivery,
            open: row.open,
        }
    }));
    control
        .selection_model
        .set_selected(model.chats.selection_model.selected());
}

pub(super) fn native_x11_input(window: &gtk::Window, scroller: &gtk::ScrolledWindow, action: &str) {
    native_x11_input_on(window, scroller.upcast_ref(), action);
}

fn native_x11_input_on(window: &gtk::Window, target: &gtk::Widget, action: &str) {
    assert_eq!(
        std::env::var("ZAPTIDE_TEST_PRIVATE_XVFB").as_deref(),
        Ok("1")
    );
    let mut bounds = target.compute_bounds(window).expect("target bounds");
    // Aim at the part of a partly scrolled-out row that is actually shown.
    if let Some(viewport) = target
        .ancestor(gtk::ScrolledWindow::static_type())
        .filter(|scroller| scroller != target)
        .and_then(|scroller| scroller.compute_bounds(window))
    {
        bounds = bounds.intersection(&viewport).expect("target is shown");
    }
    let x = (bounds.x() + bounds.width() / 2.0) as i32;
    let y = (bounds.y() + bounds.height() / 2.0) as i32;
    let script = r#"
import ctypes as c, sys
x = c.CDLL('libX11.so.6'); t = c.CDLL('libXtst.so.6')
x.XOpenDisplay.argtypes=[c.c_char_p]; x.XOpenDisplay.restype=c.c_void_p
x.XDefaultRootWindow.argtypes=[c.c_void_p]; x.XDefaultRootWindow.restype=c.c_ulong
x.XQueryTree.argtypes=[c.c_void_p,c.c_ulong,c.POINTER(c.c_ulong),c.POINTER(c.c_ulong),c.POINTER(c.POINTER(c.c_ulong)),c.POINTER(c.c_uint)]
x.XFetchName.argtypes=[c.c_void_p,c.c_ulong,c.POINTER(c.c_void_p)]
x.XTranslateCoordinates.argtypes=[c.c_void_p,c.c_ulong,c.c_ulong,c.c_int,c.c_int,c.POINTER(c.c_int),c.POINTER(c.c_int),c.POINTER(c.c_ulong)]
x.XStringToKeysym.argtypes=[c.c_char_p]; x.XStringToKeysym.restype=c.c_ulong
x.XKeysymToKeycode.argtypes=[c.c_void_p,c.c_ulong]; x.XKeysymToKeycode.restype=c.c_ubyte
x.XFree.argtypes=[c.c_void_p]; x.XFlush.argtypes=[c.c_void_p]
x.XSync.argtypes=[c.c_void_p,c.c_int]
x.XSetInputFocus.argtypes=[c.c_void_p,c.c_ulong,c.c_int,c.c_ulong]
t.XTestFakeMotionEvent.argtypes=[c.c_void_p,c.c_int,c.c_int,c.c_int,c.c_ulong]
t.XTestFakeButtonEvent.argtypes=[c.c_void_p,c.c_uint,c.c_int,c.c_ulong]
t.XTestFakeKeyEvent.argtypes=[c.c_void_p,c.c_uint,c.c_int,c.c_ulong]
d=x.XOpenDisplay(None)
if not d: raise RuntimeError('cannot open private display')
root=x.XDefaultRootWindow(d)
def find(w):
    name=c.c_void_p()
    if x.XFetchName(d,w,c.byref(name)) and name.value:
        value=c.string_at(name.value); x.XFree(name)
        if value == sys.argv[4].encode(): return w
    r=c.c_ulong(); p=c.c_ulong(); children=c.POINTER(c.c_ulong)(); n=c.c_uint()
    if not x.XQueryTree(d,w,c.byref(r),c.byref(p),c.byref(children),c.byref(n)): return None
    result=None
    for child in children[:n.value]:
        result=find(child)
        if result: break
    if children: x.XFree(children)
    return result
w=find(root)
if not w: raise RuntimeError('fixture window not found')
rx=c.c_int(); ry=c.c_int(); child=c.c_ulong()
if not x.XTranslateCoordinates(d,w,root,int(sys.argv[1]),int(sys.argv[2]),c.byref(rx),c.byref(ry),c.byref(child)): raise RuntimeError('cannot translate coordinates')
if not t.XTestFakeMotionEvent(d,-1,rx.value,ry.value,0): raise RuntimeError('cannot move pointer')
action=sys.argv[3]
if action == 'move':
    pass
elif action in ('wheel-down', 'wheel-up', 'click'):
    button={'wheel-down':5,'wheel-up':4,'click':1}[action]
    for pressed in (1,0):
        if not t.XTestFakeButtonEvent(d,button,pressed,0): raise RuntimeError('cannot send button')
else:
    x.XSetInputFocus(d,w,1,0)
    shifted=action.startswith('Shift+')
    key=x.XKeysymToKeycode(d,x.XStringToKeysym(action.removeprefix('Shift+').encode()))
    shift=x.XKeysymToKeycode(d,x.XStringToKeysym(b'Shift_L')) if shifted else None
    if not key or (shifted and not shift): raise RuntimeError('unknown key')
    try:
        if shift and not t.XTestFakeKeyEvent(d,shift,1,0): raise RuntimeError('cannot press shift')
        for pressed in (1,0):
            if not t.XTestFakeKeyEvent(d,key,pressed,0): raise RuntimeError('cannot send key')
    finally:
        if shift: t.XTestFakeKeyEvent(d,shift,0,0)
x.XFlush(d)
x.XSync(d,0)
"#;
    let output = std::process::Command::new("python3")
        .args([
            "-c",
            script,
            &x.to_string(),
            &y.to_string(),
            action,
            window.title().as_deref().expect("fixture title"),
        ])
        .output()
        .expect("run X11 test input");
    assert!(
        output.status.success(),
        "X11 fixture input failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn next_snapshot_y(
    bridge: &super::sidebar_coordinates::SidebarCoordinates,
    scroller: &gtk::ScrolledWindow,
    id: &str,
) -> Rc<RefCell<Option<Option<f32>>>> {
    let result = Rc::new(RefCell::new(None));
    let observed = result.clone();
    let scroller = scroller.downgrade();
    let id = id.to_owned();
    bridge.observe_snapshot(move |list| {
        if observed.borrow().is_none() {
            *observed.borrow_mut() = Some(
                scroller
                    .upgrade()
                    .and_then(|scroller| wrapper_y(list, &scroller, &id)),
            );
        }
    });
    result
}

fn assert_snapshot_y(result: &RefCell<Option<Option<f32>>>, expected: f32) {
    wait_until("first snapshot after cancellation", || {
        result.borrow().is_some()
    });
    let actual = result
        .borrow()
        .expect("snapshot observed")
        .expect("reference row materialized");
    assert!(
        (actual - expected).abs() <= 2.0,
        "first snapshot {actual} differs from native {expected}"
    );
}

fn native_cancel_reference(
    control: &mut TypedListView<ChatRow, gtk::SingleSelection>,
    control_window: &gtk::Window,
    control_scroller: &gtk::ScrolledWindow,
    app: &relm4::component::Connector<NativeApplication>,
    final_ids: &[String],
    real: &gtk::Adjustment,
    unmap: bool,
) -> (String, f32) {
    let real_value = real.value();
    let page_size = real.page_size();
    let old_ids = row_ids(&app.model());
    copy_control_rows(control, &app.model(), &old_ids);
    control_window.present();
    gtk::prelude::GtkWindowExt::set_focus(control_window, None::<&gtk::Widget>);
    wait_for_frames(control_window, 2);
    let adjustment = control_scroller.vadjustment();
    control_window.set_default_size(
        control_window.width(),
        control_window.height() + (page_size - adjustment.page_size()) as i32,
    );
    wait_for_frames(control_window, 2);
    assert_eq!(adjustment.page_size(), page_size);
    adjustment.set_value(real_value);
    wait_for_frames(control_window, 2);
    assert!((adjustment.value() - real_value).abs() <= 2.0);
    let anchor = old_ids
        .iter()
        .filter_map(|id| {
            wrapper_y(&control.view, control_scroller, id)
                .filter(|y| *y >= 0.0)
                .map(|y| (id.clone(), y))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .expect("native baseline anchor")
        .0;
    let selected = control.selection_model.selected();
    let selected_id = old_ids.get(selected as usize);
    copy_control_rows(control, &app.model(), final_ids);
    control.selection_model.set_selected(
        selected_id
            .and_then(|id| final_ids.iter().position(|item| item == id))
            .map_or(gtk::INVALID_LIST_POSITION, |position| position as u32),
    );
    let position = final_ids.iter().position(|id| id == &anchor).unwrap() as u32;
    control
        .view
        .scroll_to(position, gtk::ListScrollFlags::NONE, None);
    if unmap {
        control_window.set_visible(false);
    }
    let value = adjustment.value();
    let delta = if value + 5.0 <= adjustment.upper() - adjustment.page_size() {
        5.0
    } else {
        -5.0
    };
    adjustment.set_value(value + delta);
    control.view.scroll_to(
        0,
        gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT,
        None,
    );
    adjustment.set_value(0.0);
    let result = Rc::new(RefCell::new(None));
    let observed = result.clone();
    let view = control.view.downgrade();
    let scroller = control_scroller.downgrade();
    let ids = final_ids.to_vec();
    let clock = control_window.frame_clock().unwrap();
    let handler = clock.connect_after_paint(move |_| {
        if observed.borrow().is_none() {
            let view = view.upgrade().unwrap();
            let scroller = scroller.upgrade().unwrap();
            *observed.borrow_mut() =
                Some(first_visible_row(&view, &scroller, &ids).expect("native first painted row"));
        }
    });
    if unmap {
        control_window.present();
    }
    control_window.queue_draw();
    wait_until("native cancellation first frame", || {
        result.borrow().is_some()
    });
    clock.disconnect(handler);
    let reference = result.borrow().clone().unwrap();
    control_window.set_visible(false);
    reference
}

#[test]
#[ignore = "needs a display"]
fn quick_reply_targets_the_clicked_message_and_preserves_the_draft() {
    fn find_reply(widget: &gtk::Widget, id: &str) -> Option<gtk::Button> {
        if widget.widget_name() == id {
            fn button(widget: &gtk::Widget) -> Option<gtk::Button> {
                if widget.has_css_class("zaptide-quick-reply")
                    && widget.is_visible()
                    && let Ok(button) = widget.clone().downcast::<gtk::Button>()
                {
                    return Some(button);
                }
                let mut child = widget.first_child();
                while let Some(current) = child {
                    if let Some(found) = button(&current) {
                        return Some(found);
                    }
                    child = current.next_sibling();
                }
                None
            }
            return button(widget);
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(found) = find_reply(&current, id) {
                return Some(found);
            }
            child = current.next_sibling();
        }
        None
    }
    const CHAT: &str = "15550001001@s.whatsapp.net";
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.QuickReplyFixture");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let notifier = app.model().notifier.clone();
    let window = app.widget().clone();
    window.present();
    let account = app.model().active_account;
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    send_event(
        &events,
        &notifier,
        Event::Chats(vec![crate::model::Chat::new(
            CHAT.into(),
            "Synthetic contact".into(),
        )]),
    );
    wait_until("chat available", || !app.model().chat_snapshots.is_empty());
    app.emit(Input::SelectChat(account, CHAT.into()));
    wait_until("chat open", || {
        app.model().open_chat.active_chat.as_deref() == Some(CHAT)
    });
    let request = app.model().transcript_requests.initial;
    send_event(
        &events,
        &notifier,
        Event::Messages {
            chat: CHAT.into(),
            messages: vec![
                crate::archive::tests::message(CHAT, "first", 10, false),
                crate::archive::tests::message(CHAT, "second", 11, true),
            ],
            keep_states: Vec::new(),
            older: false,
            complete: true,
            request,
        },
    );
    wait_until("messages loaded", || {
        app.model().open_chat.message_ids.len() == 2
    });
    app.emit(Input::DraftChanged("draft kept".into()));
    wait_until("draft saved", || app.model().draft == "draft kept");
    wait_until("reply button bound", || {
        find_reply(app.model().messages.view.upcast_ref(), "second").is_some()
    });
    let button = find_reply(app.model().messages.view.upcast_ref(), "second").unwrap();
    assert!(button.is_focusable());
    button.emit_clicked();
    wait_until("reply to second", || {
        app.model()
            .open_chat
            .reply_to
            .as_ref()
            .is_some_and(|(_, id)| id == "second")
    });
    assert_eq!(app.model().draft, "draft kept");
    app.emit(Input::CancelReply);
    wait_until("reply cancelled", || {
        app.model().open_chat.reply_to.is_none()
    });
    assert_eq!(app.model().draft, "draft kept");
    app.emit(Input::ReplyTo(
        ChatTarget::new(account, CHAT),
        "first".into(),
    ));
    wait_until("reply to first", || {
        app.model()
            .open_chat
            .reply_to
            .as_ref()
            .is_some_and(|(_, id)| id == "first")
    });
    app.emit(Input::ReplyTo(
        ChatTarget::new(account, "other"),
        "second".into(),
    ));
    wait_for_frames(&window, 2);
    assert_eq!(app.model().open_chat.reply_to.as_ref().unwrap().1, "first");
    window.close();
}

#[test]
#[ignore = "needs a display"]
fn identity_merge_redirect_keeps_reply_drafts_and_staged_documents() {
    identity_merge_redirect_fixture(false, false);
}

#[test]
#[ignore = "needs a display"]
fn identity_merge_redirect_keeps_edit_and_staged_clipboard_image() {
    identity_merge_redirect_fixture(true, false);
}

#[test]
#[ignore = "needs a display"]
fn identity_merge_keeps_clipboard_after_sending_merged_documents() {
    identity_merge_redirect_fixture(false, true);
}

fn identity_merge_redirect_fixture(edit: bool, mixed_attachments: bool) {
    const ALIAS: &str = "900001@lid";
    const PHONE: &str = "15550001001@s.whatsapp.net";
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.IdentityFixture");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let notifier = app.model().notifier.clone();
    let window = app.widget().clone();
    window.present();
    let account = app.model().active_account;
    let phone = crate::model::Chat::new(PHONE.into(), "Synthetic contact".into());
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    send_event(
        &events,
        &notifier,
        Event::Chats(vec![
            phone.clone(),
            crate::model::Chat::new(ALIAS.into(), "Synthetic alias".into()),
        ]),
    );
    wait_until("both identities", || app.model().chat_snapshots.len() == 2);
    app.emit(Input::SelectChat(account, PHONE.into()));
    app.emit(Input::DraftChanged("phone draft".into()));
    wait_until("phone draft", || app.model().draft == "phone draft");
    if mixed_attachments {
        let rgba = vec![0, 0, 0, 255];
        let bytes = gtk::glib::Bytes::from_owned(rgba.clone());
        let preview =
            gtk::gdk::MemoryTexture::new(1, 1, gtk::gdk::MemoryFormat::R8g8b8a8, &bytes, 4)
                .upcast();
        app.emit(Input::ClipboardImageReady {
            chat: PHONE.into(),
            pixels: ClipboardPixels {
                width: 1,
                height: 1,
                rgba,
                preview,
            },
        });
        wait_until("phone clipboard staged", || {
            app.model().pending_clipboard_images.contains_key(PHONE)
        });
    }
    app.emit(Input::SelectChat(account, ALIAS.into()));
    wait_until("alias open", || {
        app.model().open_chat.active_chat.as_deref() == Some(ALIAS)
    });
    let old_request = app.model().transcript_requests.initial;
    send_event(
        &events,
        &notifier,
        Event::Messages {
            chat: ALIAS.into(),
            messages: vec![crate::archive::tests::message(ALIAS, "message", 10, true)],
            keep_states: Vec::new(),
            older: false,
            complete: true,
            request: old_request,
        },
    );
    wait_until("alias message", || {
        app.model()
            .open_chat
            .message_ids
            .iter()
            .any(|id| id == "message")
    });
    let staged = data.path().join("document.txt");
    if edit {
        let rgba = vec![0, 0, 0, 255];
        let bytes = gtk::glib::Bytes::from_owned(rgba.clone());
        let preview =
            gtk::gdk::MemoryTexture::new(1, 1, gtk::gdk::MemoryFormat::R8g8b8a8, &bytes, 4)
                .upcast();
        app.emit(Input::ClipboardImageReady {
            chat: ALIAS.into(),
            pixels: ClipboardPixels {
                width: 1,
                height: 1,
                rgba,
                preview,
            },
        });
        wait_until("clipboard staged", || {
            app.model().pending_clipboard_images.contains_key(ALIAS)
        });
    } else {
        std::fs::write(&staged, b"synthetic document").unwrap();
        app.emit(Input::AttachmentsPicked {
            chat: ALIAS.into(),
            paths: vec![staged.clone()],
            documents: true,
        });
        wait_until("document staged", || {
            app.model().pending_attachments.contains_key(ALIAS)
        });
    }
    app.emit(Input::DraftChanged("ordinary draft".into()));
    wait_until("ordinary draft saved", || {
        app.model().draft == "ordinary draft"
    });
    app.emit(Input::ShowMessageMenu {
        id: "message".into(),
        x: 0.0,
        y: 0.0,
        selected_text: None,
    });
    app.emit(if edit {
        Input::EditSelected
    } else {
        Input::ReplySelected
    });
    wait_until("composer context", || {
        if edit {
            app.model().open_chat.editing.is_some()
        } else {
            app.model().open_chat.reply_to.is_some()
        }
    });
    wait_for_frames(&window, 2);
    app.emit(Input::DraftChanged("alias draft".into()));
    wait_until("alias draft", || app.model().draft == "alias draft");
    send_event(
        &events,
        &notifier,
        Event::ChatIdentity {
            alias: ALIAS.into(),
            canonical: PHONE.into(),
        },
    );
    send_event(&events, &notifier, Event::Chats(vec![phone.clone()]));
    send_event(&events, &notifier, Event::RefreshTranscript);
    wait_until("identity redirected", || {
        app.model().open_chat.active_chat.as_deref() == Some(PHONE)
    });
    wait_for_frames(&window, 2);
    {
        let model = app.model();
        assert_eq!(model.draft, "alias draft\nphone draft");
        assert_eq!(
            model.composer_buffer.text(
                &model.composer_buffer.start_iter(),
                &model.composer_buffer.end_iter(),
                true
            ),
            model.draft
        );
        let context = if edit {
            &model.open_chat.editing
        } else {
            &model.open_chat.reply_to
        };
        assert_eq!(
            context.as_ref().map(|context| context.0.as_str()),
            Some(PHONE)
        );
        if edit {
            assert!(model.pending_clipboard_images.contains_key(PHONE));
            assert!(!model.pending_clipboard_images.contains_key(ALIAS));
        } else {
            assert_eq!(
                model.pending_attachments.get(PHONE).unwrap(),
                std::slice::from_ref(&staged)
            );
            assert!(
                model
                    .document_attachments
                    .contains(&(PHONE.into(), staged.clone()))
            );
        }
    }
    send_event(
        &events,
        &notifier,
        Event::Messages {
            chat: PHONE.into(),
            messages: vec![crate::archive::tests::message(PHONE, "stale", 1, false)],
            keep_states: Vec::new(),
            older: false,
            complete: true,
            request: old_request,
        },
    );
    app.emit(Input::DraftChanged("alias draft\nphone draft typed".into()));
    wait_until("typing after redirect", || {
        app.model().draft.ends_with(" typed")
    });
    assert_eq!(
        app.model().composer.draft(PHONE),
        "alias draft\nphone draft typed"
    );
    assert!(
        !app.model()
            .open_chat
            .message_ids
            .iter()
            .any(|id| id == "stale")
    );
    if edit {
        app.emit(Input::CancelEdit);
        wait_until("edit cancelled after redirect", || {
            app.model().open_chat.editing.is_none()
        });
        assert_eq!(app.model().draft, "phone draft\nordinary draft");
        let rgba = vec![0, 0, 0, 255, 255, 255, 255, 255];
        let bytes = gtk::glib::Bytes::from_owned(rgba.clone());
        let preview =
            gtk::gdk::MemoryTexture::new(2, 1, gtk::gdk::MemoryFormat::R8g8b8a8, &bytes, 8)
                .upcast();
        app.emit(Input::ClipboardImageReady {
            chat: ALIAS.into(),
            pixels: ClipboardPixels {
                width: 2,
                height: 1,
                rgba,
                preview,
            },
        });
        wait_for_frames(&window, 2);
        assert_eq!(
            app.model()
                .pending_clipboard_images
                .get(PHONE)
                .unwrap()
                .width,
            2
        );
        assert!(!app.model().pending_clipboard_images.contains_key(ALIAS));
    } else if !mixed_attachments {
        let late = data.path().join("late-document.txt");
        app.emit(Input::AttachmentsPicked {
            chat: ALIAS.into(),
            paths: vec![late.clone()],
            documents: true,
        });
        wait_for_frames(&window, 2);
        assert!(
            app.model()
                .pending_attachments
                .get(PHONE)
                .unwrap()
                .contains(&late)
        );
        assert!(!app.model().pending_attachments.contains_key(ALIAS));
    }
    if mixed_attachments {
        app.emit(Input::SendText {
            text: "alias draft\nphone draft typed".into(),
            link_preview: None,
        });
        wait_until("merged document send started", || {
            app.model().pending_send.is_some()
        });
        assert!(!app.model().pending_send.as_ref().unwrap().clipboard_image);
        assert_eq!(app.model().pending_send.as_ref().unwrap().remaining, 1);
        send_event(
            &events,
            &notifier,
            Event::AttachmentCompleted {
                chat: PHONE.into(),
                batch: 1,
                index: 0,
                total: 1,
                path: staged,
                success: true,
            },
        );
        wait_until("merged document send completed", || {
            app.model().pending_send.is_none()
        });
        assert!(app.model().pending_clipboard_images.contains_key(PHONE));
    }
    let mut locked = phone;
    locked.locked = true;
    send_event(&events, &notifier, Event::Chats(vec![locked]));
    wait_until("locked target hidden", || {
        app.model().open_chat.active_chat.is_none()
    });
    assert_eq!(
        app.model().composer.draft(PHONE),
        if mixed_attachments {
            ""
        } else if edit {
            "phone draft\nordinary draft"
        } else {
            "alias draft\nphone draft typed"
        }
    );
    window.set_visible(false);
}

#[test]
#[ignore = "requires private Xvfb, Python, X11 and XTest"]
fn native_wheel_and_keyboard_survive_backend_reorder() {
    wheel_and_keyboard_survive_backend_reorder(false);
}

#[test]
#[ignore = "requires private Xvfb, Python, X11 and XTest"]
fn animated_native_wheel_survives_backend_reorder() {
    wheel_and_keyboard_survive_backend_reorder(true);
}

fn wheel_and_keyboard_survive_backend_reorder(animations: bool) {
    let data = tempfile::tempdir().expect("private fixture directory");
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.SidebarNativeInputTest");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .expect("register test application");
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(animations);
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let notifier = app.model().notifier.clone();
    let window = app.widget().clone();
    window.set_default_size(1100, 760);
    window.set_title(Some("ZapTide Sidebar Input Fixture"));
    window.present();
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    let mut chats = fixture_chats();
    send_event(&events, &notifier, Event::Chats(chats.clone()));
    wait_until("backend chats", || app.model().chats.len() == 300);
    let list = app.model().chats.view.clone();
    let bridge = list
        .parent()
        .and_downcast::<super::sidebar_coordinates::SidebarCoordinates>()
        .unwrap();
    let scroller = bridge
        .ancestor(gtk::ScrolledWindow::static_type())
        .unwrap()
        .downcast::<gtk::ScrolledWindow>()
        .unwrap();
    wait_for_frames(&window, 2);
    wait_until("mapped sidebar", || {
        list.is_mapped() && scroller.vadjustment().upper() > scroller.vadjustment().page_size()
    });
    let adjustment = scroller.vadjustment();
    if animations {
        for action in ["wheel-down", "wheel-down", "wheel-up"] {
            let before = adjustment.value();
            native_x11_input(window.upcast_ref(), &scroller, action);
            wait_for_frames(&window, 3);
            let delta = adjustment.value() - before;
            assert!(
                delta.abs() > 0.0 && delta.abs() < adjustment.page_size(),
                "startup {action} jumped {delta}: before={before}, after={}, lower={}, upper={}, page={}",
                adjustment.value(),
                adjustment.lower(),
                adjustment.upper(),
                adjustment.page_size()
            );
        }
    }
    adjustment.set_value((adjustment.upper() - adjustment.page_size()) * 0.35);
    wait_for_frames(&window, 2);
    let scroll_events = Rc::new(RefCell::new(Vec::new()));
    let observed = scroll_events.clone();
    let controller = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    controller.connect_scroll(move |_, _, dy| {
        observed.borrow_mut().push(dy);
        gtk::glib::Propagation::Proceed
    });
    scroller.add_controller(controller);
    let mut control = TypedListView::<ChatRow, gtk::SingleSelection>::new();
    control.view.action_set_enabled("list.select-item", false);
    control.view.add_css_class("navigation-sidebar");
    control.view.add_css_class("zaptide-chat-list");
    copy_control_rows(&mut control, &app.model(), &row_ids(&app.model()));
    let control_scroller = gtk::ScrolledWindow::new();
    control_scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
    control_scroller.set_child(Some(&control.view));
    let control_window = gtk::Window::builder()
        .title("ZapTide Native Control Fixture")
        .default_width(scroller.width())
        .default_height(scroller.height())
        .child(&control_scroller)
        .build();
    control_window.present();
    wait_for_frames(&control_window, 2);
    let control_adjustment = control_scroller.vadjustment();
    wait_until("mapped native control", || {
        control.view.is_mapped() && control_adjustment.upper() > control_adjustment.page_size()
    });
    let height_correction = (control_adjustment.page_size() - adjustment.page_size()) as i32;
    control_window.set_default_size(scroller.width(), scroller.height() - height_correction);
    wait_for_frames(&control_window, 2);
    assert_eq!(control_adjustment.page_size(), adjustment.page_size());
    assert_eq!(control.view.height(), list.height());
    control_adjustment
        .set_value((control_adjustment.upper() - control_adjustment.page_size()) * 0.35);
    wait_for_frames(&control_window, 2);
    let control_events = Rc::new(RefCell::new(Vec::new()));
    let observed = control_events.clone();
    let controller = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    controller.connect_scroll(move |_, _, dy| {
        observed.borrow_mut().push(dy);
        gtk::glib::Propagation::Proceed
    });
    control_scroller.add_controller(controller);
    let native_before = control_adjustment.value();
    native_x11_input(&control_window, &control_scroller, "wheel-down");
    wait_until("native control wheel event", || {
        !control_events.borrow().is_empty()
    });
    wait_for_frames(&control_window, 3);
    let native_delta = control_adjustment.value() - native_before;
    assert!(native_delta > 0.0);
    assert_eq!(control_events.borrow().len(), 1);
    assert!(control_events.borrow()[0] > 0.0);
    control_window.set_visible(false);
    window.present();
    wait_for_frames(&window, 2);
    let real = list.vadjustment().unwrap();
    let ids = row_ids(&app.model());
    let (first_id, first_y) = middle_visible_row(&list, &scroller, &ids);
    let real_before = real.value();
    let before = adjustment.value();
    native_x11_input(window.upcast_ref(), &scroller, "wheel-down");
    wait_until("native wheel event", || !scroll_events.borrow().is_empty());
    wait_for_frames(&window, 3);
    let first_delta = adjustment.value() - before;
    let first_real_delta = real.value() - real_before;
    let first_after_y = wrapper_y(&list, &scroller, &first_id).expect("first wheel anchor");
    assert!(first_delta > 0.0, "wheel did not scroll: {first_delta}");
    assert!(
        (first_real_delta - native_delta).abs() <= 2.0,
        "candidate first wheel {first_real_delta} differs from native control {native_delta}"
    );
    assert!((first_delta - first_real_delta).abs() <= 0.01);
    assert!((f64::from(first_y - first_after_y) - first_real_delta).abs() <= 2.0);
    assert!(scroll_events.borrow().iter().all(|dy| *dy > 0.0));
    let first_events = scroll_events.borrow().len();
    assert_eq!(first_events, 1);
    assert_eq!(scroll_events.borrow()[0], control_events.borrow()[0]);
    let mut promoted = chats.remove(250);
    promoted.last_activity = 1000;
    chats.insert(0, promoted);
    let expected: Vec<_> = chats.iter().map(|chat| chat.id.clone()).collect();
    send_event(&events, &notifier, Event::Chats(chats.clone()));
    wait_until("reordered chats", || row_ids(&app.model()) == expected);
    wait_for_frames(&window, 2);
    let (second_id, second_y) = middle_visible_row(&list, &scroller, &expected);
    let real_before = real.value();
    let before = adjustment.value();
    native_x11_input(window.upcast_ref(), &scroller, "wheel-down");
    wait_until("second native wheel event", || {
        scroll_events.borrow().len() > first_events
    });
    wait_for_frames(&window, 3);
    let second_delta = adjustment.value() - before;
    let second_real_delta = real.value() - real_before;
    let second_after_y = wrapper_y(&list, &scroller, &second_id).expect("second wheel anchor");
    eprintln!(
        "native wheel: first={first_delta} second={second_delta} events={:?}",
        *scroll_events.borrow()
    );
    assert!(second_delta > 0.0 && (second_delta - first_delta).abs() <= 2.0);
    assert!(
        (second_real_delta - native_delta).abs() <= 2.0,
        "candidate second wheel {second_real_delta} differs from native control {native_delta}"
    );
    assert_eq!(scroll_events.borrow().len(), first_events + 1);
    assert_eq!(scroll_events.borrow()[1], control_events.borrow()[0]);
    assert!((second_delta - second_real_delta).abs() <= 0.01);
    assert!((f64::from(second_y - second_after_y) - second_real_delta).abs() <= 2.0);
    assert!(adjustment.value() < adjustment.upper() - adjustment.page_size() - 100.0);
    if animations {
        control_window.destroy();
        window.destroy();
        return;
    }
    let account = app.model().active_account;
    chats.reverse();
    for (index, chat) in chats.iter_mut().enumerate() {
        chat.last_activity = 1000 - index as i64;
    }
    let expected: Vec<_> = chats.iter().map(|chat| chat.id.clone()).collect();
    send_event(&events, &notifier, Event::Chats(chats.clone()));
    wait_until("pending backend reorder", || {
        row_ids(&app.model()) == expected && bridge.restore_pending()
    });
    let selected_id = expected[150].clone();
    app.emit(Input::SelectChat(account, selected_id.clone()));
    wait_until("selected chat", || {
        app.model().open_chat.active_chat.as_deref() == Some(selected_id.as_str())
    });
    wait_until("restore finishing after chat navigation", || {
        !bridge.restore_pending()
    });
    let before = adjustment.value();
    let seen = scroll_events.borrow().len();
    native_x11_input(window.upcast_ref(), &scroller, "wheel-down");
    wait_until("native wheel after navigation", || {
        scroll_events.borrow().len() > seen
    });
    wait_for_frames(&window, 3);
    assert!(
        adjustment.value() > before,
        "wheel must work after the restore"
    );
    assert!(list.grab_focus());
    native_x11_input(window.upcast_ref(), &scroller, "Down");
    wait_until("native Down selection", || {
        app.model().chats.selection_model.selected() == 151
    });
    native_x11_input(window.upcast_ref(), &scroller, "Shift+F10");
    wait_until("native keyboard context menu", || {
        app.model().chat_row_menu.upgrade().is_some()
    });
    let menu = app.model().chat_row_menu.upgrade().unwrap();
    let info_target = menu
        .menu_model()
        .and_then(|model| model.item_link(0, "section"))
        .and_then(|section| section.item_attribute_value(0, "target", None))
        .and_then(|target| target.get::<(u32, String, bool)>());
    assert_eq!(info_target, Some((account.0, expected[151].clone(), false)));
    assert_eq!(
        app.model().open_chat.active_chat.as_deref(),
        Some(selected_id.as_str())
    );
    menu.popdown();
    wait_until("native context menu closes", || menu.parent().is_none());
    native_x11_input(window.upcast_ref(), &scroller, "Up");
    wait_until("native Up selection", || {
        app.model().chats.selection_model.selected() == 150
    });
    native_x11_input(window.upcast_ref(), &scroller, "Down");
    wait_until("native Down selection again", || {
        app.model().chats.selection_model.selected() == 151
    });
    native_x11_input(window.upcast_ref(), &scroller, "Return");
    wait_until("native Enter opens chat", || {
        app.model().open_chat.active_chat.as_deref() == Some(expected[151].as_str())
    });
    wait_for_frames(&window, 2);
    assert!(list.grab_focus());
    let original_focus = gtk::prelude::GtkWindowExt::focus(&window).expect("initial focus");
    native_x11_input(window.upcast_ref(), &scroller, "Tab");
    wait_until("Tab moves focus", || {
        gtk::prelude::GtkWindowExt::focus(&window).is_some_and(|focus| focus != original_focus)
    });
    native_x11_input(window.upcast_ref(), &scroller, "Shift+Tab");
    wait_until("Shift-Tab restores focus", || {
        gtk::prelude::GtkWindowExt::focus(&window).as_ref() == Some(&original_focus)
    });
    copy_control_rows(&mut control, &app.model(), &expected);
    control_window.present();
    wait_for_frames(&control_window, 2);
    control_window.set_default_size(
        control_window.width(),
        control_window.height()
            + (scroller.vadjustment().page_size() - control_adjustment.page_size()) as i32,
    );
    wait_for_frames(&control_window, 2);
    assert_eq!(
        control_adjustment.page_size(),
        scroller.vadjustment().page_size()
    );
    control_window.set_visible(false);
    let mut keyboard_errors = Vec::new();
    for key in ["Home", "End", "Prior", "Next"] {
        control_window.present();
        control.view.scroll_to(
            150,
            gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT,
            None,
        );
        wait_for_frames(&control_window, 2);
        native_x11_input(&control_window, &control_scroller, key);
        wait_for_frames(&control_window, 3);
        let native_selected = control.selection_model.selected();
        let (native_id, native_y) = first_visible_row(&control.view, &control_scroller, &expected)
            .expect("native keyboard visible row");
        control_window.set_visible(false);
        window.present();
        list.scroll_to(
            150,
            gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT,
            None,
        );
        assert!(list.grab_focus());
        wait_for_frames(&window, 2);
        native_x11_input(window.upcast_ref(), &scroller, key);
        wait_for_frames(&window, 3);
        let selected = app.model().chats.selection_model.selected();
        let actual_y = wrapper_y(&list, &scroller, &native_id);
        if selected != native_selected || actual_y.is_none_or(|y| (y - native_y).abs() > 2.0) {
            keyboard_errors.push(format!(
                "{key}: selected {selected}/{native_selected}, y={actual_y:?}/{native_y}"
            ));
        }
    }
    adjustment.set_value((adjustment.upper() - adjustment.page_size()) * 0.35);
    wait_for_frames(&window, 2);
    chats.reverse();
    for (index, chat) in chats.iter_mut().enumerate() {
        chat.last_activity = 1000 - index as i64;
    }
    let expected: Vec<_> = chats.iter().map(|chat| chat.id.clone()).collect();
    let (swap_id, swap_y) = native_cancel_reference(
        &mut control,
        &control_window,
        &control_scroller,
        &app,
        &expected,
        &real,
        false,
    );
    window.present();
    wait_for_frames(&window, 2);
    send_event(&events, &notifier, Event::Chats(chats.clone()));
    wait_until("pending reorder before adjustment replacement", || {
        row_ids(&app.model()) == expected && bridge.restore_pending()
    });
    let old_proxy = scroller.vadjustment();
    let replacement = gtk::Adjustment::new(0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    scroller.set_vadjustment(Some(&replacement));
    assert!(!bridge.restore_pending());
    let real_before = real.value();
    let old_before = old_proxy.value();
    let old_delta = if old_before + 5.0 <= old_proxy.upper() - old_proxy.page_size() {
        5.0
    } else {
        -5.0
    };
    old_proxy.set_value(old_before + old_delta);
    assert_eq!(old_proxy.value(), old_before + old_delta);
    assert_eq!(
        real.value(),
        real_before,
        "old adjustment must be disconnected"
    );
    let proxy_before = replacement.value();
    let delta = if proxy_before + 5.0 <= replacement.upper() - replacement.page_size() {
        5.0
    } else {
        -5.0
    };
    replacement.set_value(proxy_before + delta);
    assert_eq!(replacement.value(), proxy_before + delta);
    assert_eq!(real.value(), real_before + delta);
    list.scroll_to(
        0,
        gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT,
        None,
    );
    real.set_value(0.0);
    assert_eq!(real.value(), 0.0);
    let snapshot = next_snapshot_y(&bridge, &scroller, &swap_id);
    window.queue_draw();
    assert_snapshot_y(&snapshot, swap_y);
    chats.reverse();
    for (index, chat) in chats.iter_mut().enumerate() {
        chat.last_activity = 1000 - index as i64;
    }
    let expected: Vec<_> = chats.iter().map(|chat| chat.id.clone()).collect();
    replacement
        .set_value((replacement.upper() - replacement.page_size() + replacement.lower()) / 2.0);
    wait_for_frames(&window, 2);
    let (remap_id, remap_y) = native_cancel_reference(
        &mut control,
        &control_window,
        &control_scroller,
        &app,
        &expected,
        &real,
        true,
    );
    window.present();
    wait_for_frames(&window, 2);
    send_event(&events, &notifier, Event::Chats(chats));
    wait_until("pending reorder before unmap", || {
        row_ids(&app.model()) == expected && bridge.restore_pending()
    });
    window.set_visible(false);
    wait_until("sidebar unmap", || !list.is_mapped());
    assert!(!bridge.restore_pending());
    let real_before = real.value();
    let proxy_before = replacement.value();
    let delta = if proxy_before + 5.0 <= replacement.upper() - replacement.page_size() {
        5.0
    } else {
        -5.0
    };
    replacement.set_value(proxy_before + delta);
    assert_eq!(replacement.value(), proxy_before + delta);
    assert_eq!(real.value(), real_before + delta);
    list.scroll_to(
        0,
        gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT,
        None,
    );
    real.set_value(0.0);
    assert_eq!(real.value(), 0.0);
    let snapshot = next_snapshot_y(&bridge, &scroller, &remap_id);
    window.present();
    assert_snapshot_y(&snapshot, remap_y);
    assert!(keyboard_errors.is_empty(), "{}", keyboard_errors.join("; "));
    control_window.destroy();
    window.destroy();
    drop(app);
}

#[test]
#[ignore = "requires a display and a dedicated test process"]
fn backend_reorder_preserves_the_first_snapshot_and_open_chat() {
    let data = tempfile::tempdir().expect("private fixture directory");
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.SidebarRuntimeTest");
    let application = relm4::main_application();
    application
        .register(None::<&gtk::gio::Cancellable>)
        .expect("register test application");
    gtk::Settings::default()
        .expect("GTK settings")
        .set_gtk_enable_animations(false);
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| {
        assert!(
            slot.replace(backend).is_none(),
            "test backend slot is occupied"
        );
    });
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    TEST_BACKEND.with_borrow(|slot| assert!(slot.is_none(), "fixture backend was not consumed"));
    let notifier = app.model().notifier.clone();
    let window = app.widget().clone();
    window.set_default_size(1100, 760);
    window.present();
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    wait_until("connected link", || app.model().link.is_connected());
    let mut chats = fixture_chats();
    let initial_ids: Vec<_> = chats.iter().map(|chat| chat.id.clone()).collect();
    send_event(&events, &notifier, Event::Chats(chats.clone()));
    wait_until("initial chat projection", || {
        row_ids(&app.model()) == initial_ids
    });
    let account = app.model().active_account;
    let open_id = chats[150].id.clone();
    app.emit(Input::SelectChat(account, open_id.clone()));
    wait_until("open chat", || {
        app.model().open_chat.active_chat.as_deref() == Some(open_id.as_str())
    });
    let list = app.model().chats.view.clone();
    let bridge = list
        .parent()
        .and_downcast::<super::sidebar_coordinates::SidebarCoordinates>()
        .expect("chat list coordinate bridge");
    let scroller = bridge
        .ancestor(gtk::ScrolledWindow::static_type())
        .expect("chat list scroll window")
        .downcast::<gtk::ScrolledWindow>()
        .expect("scrolled window type");
    wait_for_frames(&window, 2);
    eprintln!(
        "fixture window={}x{} list_mapped={} list_visible={} scroller_visible={} scroller={}x{} upper={} page={} linked={}",
        window.width(),
        window.height(),
        list.is_mapped(),
        list.is_visible(),
        scroller.is_visible(),
        scroller.width(),
        scroller.height(),
        scroller.vadjustment().upper(),
        scroller.vadjustment().page_size(),
        app.model().is_linked()
    );
    wait_until("mapped scrollable list", || {
        list.is_mapped()
            && scroller.height() > 0
            && scroller.vadjustment().upper() > scroller.vadjustment().page_size()
    });
    let adjustment = scroller.vadjustment();
    let scrollable = adjustment.upper() - adjustment.page_size() - adjustment.lower();
    adjustment.set_value(adjustment.lower() + scrollable * 0.35);
    wait_for_frames(&list, 2);
    let mut anchor = None;
    wait_until("visible off-top wrapper", || {
        anchor = first_visible_row(&list, &scroller, &initial_ids);
        adjustment.value() > adjustment.lower()
            && anchor.as_ref().is_some_and(|(id, _)| id != &initial_ids[0])
    });
    let (anchor_id, before_y) = anchor.expect("mapped anchor wrapper");
    let selected_before = app.model().chats.selection_model.selected();
    assert_ne!(selected_before, gtk::INVALID_LIST_POSITION);
    assert_eq!(
        app.model()
            .chats
            .get_visible(selected_before)
            .expect("selected chat")
            .borrow()
            .id,
        open_id
    );
    let mut promoted = chats.remove(250);
    promoted.last_activity = 1000;
    let promoted_id = promoted.id.clone();
    chats.insert(0, promoted);
    let expected: Vec<_> = chats.iter().map(|chat| chat.id.clone()).collect();
    let first_snapshot: Rc<RefCell<Option<Option<f32>>>> = Rc::new(RefCell::new(None));
    let observed = first_snapshot.clone();
    let observed_anchor = anchor_id.clone();
    let observed_scroller = scroller.downgrade();
    bridge.observe_snapshot(move |list| {
        if observed.borrow().is_none()
            && first_model_id(list).as_deref() == Some(promoted_id.as_str())
        {
            *observed.borrow_mut() = Some(
                observed_scroller
                    .upgrade()
                    .and_then(|scroller| wrapper_y(list, &scroller, &observed_anchor)),
            );
        }
    });
    send_event(&events, &notifier, Event::Chats(chats));
    wait_until("reordered backend projection", || {
        row_ids(&app.model()) == expected
    });
    wait_until("first snapshot after projection", || {
        first_snapshot.borrow().is_some()
    });
    let first_y = first_snapshot
        .borrow()
        .expect("snapshot observer ran")
        .expect("anchor wrapper missing from first snapshot");
    eprintln!("first snapshot: anchor={anchor_id} before={before_y} after={first_y}");
    assert!(
        (first_y - before_y).abs() <= 2.0,
        "anchor moved from {before_y} to {first_y} in first snapshot"
    );
    {
        let model = app.model();
        assert_eq!(row_ids(&model), expected);
        assert_eq!(
            model.open_chat.active_chat.as_deref(),
            Some(open_id.as_str())
        );
        for (position, id) in expected.iter().enumerate() {
            let position = u32::try_from(position).expect("fixture position fits u32");
            assert_eq!(
                model.chat_targets.borrow().get(position),
                Some((account, id.clone()))
            );
            assert_eq!(
                model
                    .chats
                    .get_visible(position)
                    .expect("projected chat row")
                    .borrow()
                    .open,
                id == &open_id
            );
        }
        let selected = model.chats.selection_model.selected();
        assert_ne!(selected, gtk::INVALID_LIST_POSITION);
        assert_eq!(
            model
                .chats
                .get_visible(selected)
                .expect("selected row after reorder")
                .borrow()
                .id,
            open_id
        );
    }
    window.destroy();
    drop(app);
}

#[test]
#[ignore = "requires a display and a dedicated test process"]
fn logout_and_account_switch_cancel_pending_restore() {
    let data = tempfile::tempdir().expect("private fixture directory");
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.SidebarLifecycleTest");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let notifier = app.model().notifier.clone();
    let window = app.widget().clone();
    window.set_default_size(1100, 760);
    window.present();
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    let mut chats = fixture_chats();
    send_event(&events, &notifier, Event::Chats(chats.clone()));
    wait_until("initial chats", || app.model().chats.len() == 300);
    let account = app.model().active_account;
    let open = chats[150].id.clone();
    app.emit(Input::SelectChat(account, open.clone()));
    wait_until("open initial chat", || {
        app.model().open_chat.active_chat.as_deref() == Some(&open)
    });
    let list = app.model().chats.view.clone();
    let bridge = list
        .parent()
        .and_downcast::<super::sidebar_coordinates::SidebarCoordinates>()
        .unwrap();
    let scroller = bridge
        .ancestor(gtk::ScrolledWindow::static_type())
        .unwrap()
        .downcast::<gtk::ScrolledWindow>()
        .unwrap();
    wait_for_frames(&window, 2);
    let adjustment = scroller.vadjustment();
    adjustment.set_value((adjustment.upper() - adjustment.page_size()) * 0.35);
    wait_for_frames(&window, 2);
    let mut promoted = chats.remove(250);
    promoted.last_activity = 1000;
    chats.insert(0, promoted);
    let expected: Vec<_> = chats.iter().map(|chat| chat.id.clone()).collect();
    send_event(&events, &notifier, Event::Chats(chats.clone()));
    wait_until("pending before logout", || {
        row_ids(&app.model()) == expected && bridge.restore_pending()
    });
    send_event(&events, &notifier, Event::Link(LinkStatus::LoggedOut));
    wait_until("logout applied", || {
        matches!(app.model().link, LinkStatus::LoggedOut)
    });
    assert!(app.model().chats.is_empty());
    assert!(app.model().open_chat.active_chat.is_none());
    assert!(!bridge.restore_pending());
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    send_event(&events, &notifier, Event::Chats(chats.clone()));
    wait_until("chats after reconnect", || {
        row_ids(&app.model()) == expected
    });
    wait_for_frames(&window, 2);
    adjustment.set_value((adjustment.upper() - adjustment.page_size()) * 0.35);
    wait_for_frames(&window, 2);
    let mut promoted = chats.remove(240);
    promoted.last_activity = 2000;
    chats.insert(0, promoted);
    let expected: Vec<_> = chats.iter().map(|chat| chat.id.clone()).collect();
    send_event(&events, &notifier, Event::Chats(chats.clone()));
    wait_until("new restore after logout", || {
        row_ids(&app.model()) == expected && bridge.restore_pending()
    });
    wait_for_frames(&window, 2);
    assert_eq!(row_ids(&app.model()), expected);
    let (new_backend, new_events) = Backend::detached();
    let (new_notifier, drain) = EventNotifier::new();
    let mut incoming = fixture_chats();
    for chat in &mut incoming {
        chat.name = format!("Second account {}", chat.name);
    }
    incoming.reverse();
    for (index, chat) in incoming.iter_mut().enumerate() {
        chat.last_activity = 1000 - index as i64;
    }
    let incoming_ids: Vec<_> = incoming.iter().map(|chat| chat.id.clone()).collect();
    let new_account;
    {
        let mut state = app.state().get_mut();
        let model = &mut state.model;
        new_account = model.registry.add();
        let entry = model.registry.entry_mut(new_account).unwrap();
        entry.linked = true;
        entry.name = Some("Synthetic account".into());
        let mut session = super::accounts::AccountSession::detached_for_tests(new_account);
        session.dirs = AppDirs::under(&data.path().join("second"));
        session.dirs.ensure().unwrap();
        session.backend = Some(new_backend);
        session.notifier = new_notifier.clone();
        session.link = LinkStatus::Connected;
        session.chat_snapshots = incoming.iter().cloned().map(Rc::new).collect();
        let sender = app.sender().clone();
        session.drain = Some(GlibEventDrain::install(
            &new_notifier,
            drain,
            gtk::glib::MainContext::default(),
            move || {
                let _ = sender.send(Input::BackendReady(new_account));
            },
        ));
        model.accounts.insert(new_account, session);
    }
    let mut promoted = chats.remove(230);
    promoted.last_activity = 3000;
    chats.insert(0, promoted);
    let expected: Vec<_> = chats.iter().map(|chat| chat.id.clone()).collect();
    send_event(&events, &notifier, Event::Chats(chats));
    wait_until("pending before account switch", || {
        row_ids(&app.model()) == expected && bridge.restore_pending()
    });
    app.emit(Input::SwitchAccount(new_account));
    wait_until("account switched", || {
        app.model().active_account == new_account
    });
    assert_eq!(row_ids(&app.model()), incoming_ids);
    assert!(app.model().open_chat.active_chat.is_none());
    assert!(
        !bridge.restore_pending(),
        "old account restore must be cancelled at switch"
    );
    wait_for_frames(&window, 2);
    assert_eq!(row_ids(&app.model()), incoming_ids);
    let mut promoted = incoming.remove(250);
    promoted.last_activity = 4000;
    incoming.insert(0, promoted);
    let incoming_ids: Vec<_> = incoming.iter().map(|chat| chat.id.clone()).collect();
    adjustment.set_value((adjustment.upper() - adjustment.page_size()) * 0.35);
    wait_for_frames(&window, 2);
    send_event(&new_events, &new_notifier, Event::Chats(incoming));
    wait_until("new account notifier and restore", || {
        row_ids(&app.model()) == incoming_ids && bridge.restore_pending()
    });
    let mut hidden_update = fixture_chats();
    hidden_update[0].name = "Old account update".into();
    send_event(&events, &notifier, Event::Chats(hidden_update));
    wait_until("old account notifier delivered to hidden session", || {
        app.model().accounts.get(&account).is_some_and(|session| {
            session
                .chat_snapshots
                .first()
                .is_some_and(|chat| chat.name == "Old account update")
        })
    });
    assert_eq!(row_ids(&app.model()), incoming_ids);
    assert!(
        bridge.restore_pending(),
        "old account callback cancelled new restore"
    );
    wait_for_frames(&window, 2);
    assert_eq!(row_ids(&app.model()), incoming_ids);
    assert_eq!(app.model().active_account, new_account);
    window.destroy();
    drop(app);
}

#[test]
#[ignore = "requires private Xvfb, Python, X11 and XTest"]
fn opening_a_chat_keeps_the_sidebar_position() {
    let data = tempfile::tempdir().expect("private fixture directory");
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.SidebarOpenTest");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .expect("register test application");
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let notifier = app.model().notifier.clone();
    let window = app.widget().clone();
    window.set_title(Some("ZapTide sidebar open fixture"));
    window.set_default_size(1100, 760);
    window.present();
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    wait_until("connected link", || app.model().link.is_connected());
    let mut chats = fixture_chats();
    for chat in chats.iter_mut().skip(90).take(60) {
        chat.unread = 3;
    }
    let ids: Vec<_> = chats.iter().map(|chat| chat.id.clone()).collect();
    send_event(&events, &notifier, Event::Chats(chats.clone()));
    wait_until("chat projection", || row_ids(&app.model()) == ids);
    let list = app.model().chats.view.clone();
    let bridge = list
        .parent()
        .and_downcast::<super::sidebar_coordinates::SidebarCoordinates>()
        .expect("chat list coordinate bridge");
    let scroller = list
        .ancestor(gtk::ScrolledWindow::static_type())
        .and_downcast::<gtk::ScrolledWindow>()
        .expect("chat list scroll window");
    wait_until("scrollable list", || {
        list.is_mapped() && scroller.vadjustment().upper() > scroller.vadjustment().page_size()
    });
    let adjustment = scroller.vadjustment();
    adjustment.set_value((adjustment.upper() - adjustment.page_size()) * 0.35);
    wait_for_frames(&window, 3);
    // (visible row to open, chat promoted to the top just before)
    let rounds = [(0, None), (3, None), (usize::MAX, None), (2, Some(250))];
    for (round, (index, promoted)) in rounds.into_iter().enumerate() {
        let mut visible: Vec<(String, f32)> = ids
            .iter()
            .filter_map(|id| {
                let y = wrapper_y(&list, &scroller, id)?;
                (y > -40.0 && y < scroller.height() as f32 - 20.0).then(|| (id.clone(), y))
            })
            .collect();
        visible.sort_by(|left, right| left.1.total_cmp(&right.1));
        let target_index = index.min(visible.len() - 1);
        let partly_hidden = target_index == 0 || target_index == visible.len() - 1;
        let (target, _) = visible[target_index].clone();
        let (reference, before_y) = visible[if target_index == 1 { 2 } else { 1 }].clone();
        if let Some(promoted) = promoted {
            // A reorder is still being restored when the chat opens.
            chats[promoted].last_activity = 10_000;
            send_event(
                &events,
                &notifier,
                Event::ChatUpdated(Box::new(chats[promoted].clone())),
            );
            // Rows recreated by the reorder are laid out in the same frame
            // that finishes the restore, so a click cannot reach them before.
            wait_until("pending restore", || bridge.restore_pending());
            app.emit(Input::SelectChat(
                app.model().active_account,
                target.clone(),
            ));
        } else {
            native_x11_input_on(
                window.upcast_ref(),
                &row_wrapper(&list, &target).expect("target row"),
                "click",
            );
        }
        wait_until("opened chat", || {
            app.model().open_chat.active_chat.as_deref() == Some(target.as_str())
        });
        wait_for_frames(&window, 3);
        // GTK scrolls a partly hidden row fully into view when it is clicked.
        let before_y = if partly_hidden {
            let after_click =
                wrapper_y(&list, &scroller, &reference).expect("reference after click");
            assert!(
                (after_click - before_y).abs() <= 64.0,
                "round {round}: bringing {target} into view moved {reference} from {before_y} to {after_click}"
            );
            after_click
        } else {
            before_y
        };
        let position = ids.iter().position(|id| id == &target).unwrap();
        chats[position].unread = 0;
        send_event(
            &events,
            &notifier,
            Event::ChatUpdated(Box::new(chats[position].clone())),
        );
        for _ in 0..12 {
            wait_for_frames(&window, 1);
            let after_y = wrapper_y(&list, &scroller, &reference);
            assert!(
                after_y.is_some_and(|y| (y - before_y).abs() <= 2.0),
                "round {round}: opening {target} moved {reference} from {before_y} to {after_y:?}"
            );
        }
    }
    window.destroy();
    drop(app);
}

fn describe_focus(window: &impl IsA<gtk::Window>) -> String {
    fn label_text(widget: &gtk::Widget) -> Option<String> {
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            return Some(label.text().to_string());
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(text) = label_text(&current) {
                return Some(text);
            }
            child = current.next_sibling();
        }
        None
    }
    let mut parts = Vec::new();
    let mut widget = gtk::prelude::RootExt::focus(window.as_ref());
    while let Some(current) = widget {
        let label = if current.type_().name() == "GtkModelButton" {
            current
                .property_value("text")
                .get::<Option<String>>()
                .ok()
                .flatten()
        } else if current.is::<super::list_menu_check::ListMenuCheck>()
            || current.is::<gtk::Button>()
        {
            label_text(&current)
        } else {
            None
        };
        parts.push(format!("{}:{:?}", current.type_().name(), label));
        widget = current.parent();
        if parts.len() > 4 {
            break;
        }
    }
    parts.join(" < ")
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn list_context_menu_matches_synthetic_board_order_and_colors() {
    use crate::model::CustomChatList;

    use std::sync::Arc;

    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.ListMenuBoardFixture");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    if std::env::var_os("ZAPTIDE_TEST_MENU_RTL").is_some() {
        gtk::Widget::set_default_direction(gtk::TextDirection::Rtl);
    }
    if std::env::var_os("ZAPTIDE_TEST_MENU_STRESS").is_some() {
        gtk::Settings::default()
            .unwrap()
            .set_gtk_xft_dpi(192 * 1024);
    }
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    let scheme = if std::env::var("ZAPTIDE_TEST_MENU_SCHEME").as_deref() == Ok("light") {
        adw::ColorScheme::ForceLight
    } else {
        adw::ColorScheme::ForceDark
    };
    adw::StyleManager::default().set_color_scheme(scheme);
    eprintln!(
        "menu high contrast: {}",
        adw::StyleManager::default().is_high_contrast()
    );
    let (mut backend, events) = Backend::detached();
    let mut commands = backend.capture_commands();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let notifier = app.model().notifier.clone();
    let window = app.widget().clone();
    window.set_title(Some("ZapTide list board fixture"));
    if std::env::var_os("ZAPTIDE_TEST_MENU_STRESS").is_some()
        || std::env::var_os("ZAPTIDE_TEST_WIDTH_DIAGNOSTIC").is_some()
    {
        window.set_default_size(360, 400);
    } else {
        window.set_default_size(960, 640);
    }
    if std::env::var_os("ZAPTIDE_TEST_WIDTH_OVERRIDE").is_some() {
        window.set_size_request(370, 480);
    }
    window.present();
    if let Ok(position) = std::env::var("ZAPTIDE_TEST_WINDOW_POSITION") {
        wait_for_frames(&window, 3);
        let (x, y) = position.split_once(',').unwrap();
        assert!(
            std::process::Command::new("xdotool")
                .args([
                    "search",
                    "--name",
                    "ZapTide list board fixture",
                    "windowmove",
                    x,
                    y,
                ])
                .status()
                .unwrap()
                .success()
        );
    }
    let chat = "15550000002@s.whatsapp.net";
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    let mut fixture_chats = vec![crate::model::Chat::new(chat.into(), "Ana".into())];
    let board_equivalent = std::env::var_os("ZAPTIDE_TEST_BOARD_EQUIVALENT").is_some();
    if board_equivalent {
        fixture_chats[0].last_activity = 100;
        for (index, name) in ["Team", "Bruno", "Camila", "Friends", "Project", "Family"]
            .into_iter()
            .enumerate()
        {
            let mut item =
                crate::model::Chat::new(format!("155500001{index:02}@s.whatsapp.net"), name.into());
            item.last_activity = 99 - index as i64;
            fixture_chats.push(item);
        }
    }
    send_event(&events, &notifier, Event::Chats(fixture_chats));
    let names = if std::env::var_os("ZAPTIDE_TEST_MENU_STRESS").is_some() {
        [
            "WWWWWWWWWWWWWWWWWWWWWWWWW",
            "A very long list name 123",
            "السبت قائمة طويلة 123456",
            "פגישה ארוכה רשימה 123456",
        ]
    } else if std::env::var_os("ZAPTIDE_TEST_MENU_RTL").is_some() {
        ["السبت 8:30", "פגישה 10:30", "قائمة 123", "רשימה 42"]
    } else {
        ["Saturday, 8h", "Saturday, 10h", "Sunday, 9h", "Friday, 14h"]
    };
    let lists = [
        ("1", names[0], 1),
        ("2", names[1], 2),
        ("3", names[2], 3),
        ("4", names[3], 4),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (id, name, color))| CustomChatList {
        id: id.into(),
        name: Some(name.into()),
        color: Some(color),
        editable: true,
        members: Arc::new(if index == 0 {
            [chat.to_owned()].into_iter().collect()
        } else {
            Default::default()
        }),
        pending: Arc::new(
            if std::env::var_os("ZAPTIDE_TEST_BUSY_LABELS").is_some() && index == 1 {
                [chat.to_owned()].into_iter().collect()
            } else {
                Default::default()
            },
        ),
        pending_removal: Arc::new(
            if std::env::var_os("ZAPTIDE_TEST_BUSY_LABELS").is_some() && index == 0 {
                [chat.to_owned()].into_iter().collect()
            } else {
                Default::default()
            },
        ),
        pending_delete: std::env::var_os("ZAPTIDE_TEST_BUSY_LABELS").is_some() && index == 2,
        ..Default::default()
    })
    .collect();
    send_event(&events, &notifier, Event::CustomLists(Some(lists)));
    wait_until("synthetic chat and lists", || {
        app.model().chats.len() == if board_equivalent { 7 } else { 1 }
            && app.model().custom_lists.is_some()
    });
    if board_equivalent {
        app.emit(Input::SelectChat(app.model().active_account, chat.into()));
        wait_until("board chat opened", || {
            app.model().open_chat.active_chat.as_deref() == Some(chat)
        });
        let messages = [
            ("one", "Hi! How are you?", false),
            ("two", "All good here!", true),
            ("three", "Great to hear!", false),
            ("four", "Deal, see you tomorrow!", true),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (id, content, from_me))| {
            let mut message =
                crate::archive::tests::message(chat, id, 1_700_000_000 + index as i64, from_me);
            message.content = crate::model::Content::text(content);
            message
        })
        .collect();
        send_event(
            &events,
            &notifier,
            Event::Messages {
                chat: chat.into(),
                messages,
                keep_states: Vec::new(),
                older: false,
                complete: true,
                request: app.model().transcript_requests.initial,
            },
        );
        wait_until("board messages loaded", || {
            app.model().open_chat.message_ids.len() == 4
        });
    }
    adw::StyleManager::default().set_color_scheme(scheme);
    wait_until("requested menu scheme", || {
        adw::StyleManager::default().is_dark() == (scheme == adw::ColorScheme::ForceDark)
    });
    eprintln!(
        "menu effective dark={} high_contrast={}",
        adw::StyleManager::default().is_dark(),
        adw::StyleManager::default().is_high_contrast()
    );
    wait_for_frames(&window, 3);
    if std::env::var_os("ZAPTIDE_TEST_WIDTH_DIAGNOSTIC").is_some() {
        fn measure(widget: &gtk::Widget, depth: usize) {
            let (minimum, natural, _, _) = widget.measure(gtk::Orientation::Horizontal, -1);
            if widget.is_mapped() && minimum >= 250 {
                eprintln!(
                    "width depth={depth} type={} minimum={minimum} natural={natural} allocated={}",
                    widget.type_().name(),
                    widget.width()
                );
            }
            let mut child = widget.first_child();
            while let Some(current) = child {
                measure(&current, depth + 1);
                child = current.next_sibling();
            }
        }
        measure(window.upcast_ref(), 0);
    }
    let row = row_wrapper(&app.model().chats.view, chat).expect("fixture row");
    assert!(row.grab_focus());
    native_x11_input_on(window.upcast_ref(), &row, "Menu");
    wait_until("context menu", || {
        app.model().chat_row_menu.upgrade().is_some()
    });
    let menu = app.model().chat_row_menu.upgrade().unwrap();
    assert!(
        menu.flags().contains(gtk::PopoverMenuFlags::NESTED),
        "board 03 requires a side-by-side submenu, not a sliding page"
    );
    for _ in 0..10 {
        if describe_focus(&window).contains("Add to List") {
            break;
        }
        native_x11_input_on(window.upcast_ref(), &row, "Down");
        wait_for_frames(&window, 2);
    }
    assert!(describe_focus(&window).contains("Add to List"));
    native_x11_input_on(window.upcast_ref(), &row, "Return");
    wait_for_frames(&window, 3);
    fn collect(widget: &gtk::Widget, rows: &mut Vec<super::list_menu_check::ListMenuCheck>) {
        if let Ok(row) = widget
            .clone()
            .downcast::<super::list_menu_check::ListMenuCheck>()
        {
            rows.push(row);
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            collect(&current, rows);
            child = current.next_sibling();
        }
    }
    let mut rows = Vec::new();
    collect(menu.upcast_ref(), &mut rows);
    assert_eq!(rows.len(), 4);
    wait_until("list rows allocated", || {
        rows.iter().all(|row| row.is_mapped() && row.width() > 0)
    });
    fn find_new(widget: &gtk::Widget) -> Option<gtk::Widget> {
        if widget.has_css_class("zaptide-list-menu-new") {
            return Some(widget.clone());
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(found) = find_new(&current) {
                return Some(found);
            }
            child = current.next_sibling();
        }
        None
    }
    let new_item = find_new(menu.upcast_ref()).expect("new list action");
    assert_eq!(
        (rows[0].width(), rows[0].height()),
        (new_item.width(), new_item.height()),
        "list actions must have equal allocations"
    );
    if let Ok(probe) = std::env::var("ZAPTIDE_TEST_ATSPI_PROBE") {
        let mut child = std::process::Command::new("python3")
            .arg(probe)
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "AT-SPI probe timed out");
            gtk::glib::MainContext::default().iteration(false);
        };
        assert!(status.success(), "AT-SPI probe failed");
    }
    if std::env::var_os("ZAPTIDE_TEST_BUSY_LABELS").is_some() {
        for (row, status) in rows.iter().zip(["removing", "adding", "deleting"]) {
            let content = row.child().unwrap();
            let mut labels = Vec::new();
            let mut child = content.first_child();
            while let Some(widget) = child {
                if let Ok(label) = widget.clone().downcast::<gtk::Label>() {
                    labels.push(label);
                }
                child = widget.next_sibling();
            }
            assert_eq!(labels.len(), 2, "{status} needs a separate status label");
            assert!(labels[1].text().contains(status));
            assert!(
                !labels[1].layout().is_ellipsized(),
                "{status} must remain visible"
            );
            assert!(
                labels[1].width() >= labels[1].layout().pixel_size().0,
                "{status} must not be clipped"
            );
            assert!(!row.is_sensitive(), "{status} must not be activatable");
        }
        assert!(rows[3].has_focus(), "keyboard skips disabled entries");
        native_x11_input_on(window.upcast_ref(), &row, "Down");
        wait_for_frames(&window, 3);
        assert!(
            describe_focus(&window).contains("New List"),
            "new-list action reachable"
        );
        window.destroy();
        return;
    }
    if std::env::var_os("ZAPTIDE_TEST_MENU_STRESS").is_some() {
        eprintln!(
            "stress dpi={} window={}x{} row={}x{}",
            gtk::Settings::default().unwrap().gtk_xft_dpi(),
            window.width(),
            window.height(),
            rows[0].width(),
            rows[0].height()
        );
        if let Ok(dir) = std::env::var("ZAPTIDE_TEST_CAPTURE_DIR") {
            let path = std::path::Path::new(&dir).join("stress-before-assert.png");
            assert!(
                std::process::Command::new("import")
                    .args(["-window", "root"])
                    .arg(path)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let monitor = gtk::gdk::Display::default()
            .unwrap()
            .monitors()
            .item(0)
            .unwrap()
            .downcast::<gtk::gdk::Monitor>()
            .unwrap();
        assert!(
            rows[0].width() <= monitor.geometry().width(),
            "list row wider than screen: {} > {}",
            rows[0].width(),
            monitor.geometry().width()
        );
    }
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(
            row.tooltip_text(),
            None,
            "menu labels must not obscure adjacent rows"
        );
        assert!(
            row.width() >= 200,
            "list menu rows need usable width; got {}",
            row.width()
        );
        assert_eq!(row.is_active(), index == 0);
        assert_eq!(row.accessible_role(), gtk::AccessibleRole::MenuItemCheckbox);
        let content = row.child().unwrap();
        assert_eq!(
            content.direction(),
            gtk::Widget::default_direction(),
            "list name content must follow the interface direction"
        );
        let indicator = row.first_child().unwrap();
        let indicator_bounds = indicator.compute_bounds(row).unwrap();
        let content_bounds = content.compute_bounds(row).unwrap();
        if gtk::Widget::default_direction() == gtk::TextDirection::Ltr {
            assert!(
                indicator_bounds.x() > content_bounds.x(),
                "indicator should follow content"
            );
        } else {
            assert!(
                indicator_bounds.x() < content_bounds.x(),
                "indicator should follow RTL content"
            );
        }
        assert!(
            indicator_bounds.width() >= 20.0 && indicator_bounds.height() >= 20.0,
            "board 03 uses a visible circular membership indicator"
        );
        if index == 1 {
            let submenu = row.ancestor(gtk::PopoverMenu::static_type()).unwrap();
            let paintable = gtk::WidgetPaintable::new(Some(&submenu));
            let snapshot = gtk::Snapshot::new();
            paintable.snapshot(
                &snapshot,
                f64::from(submenu.width()),
                f64::from(submenu.height()),
            );
            let path = data.path().join("menu-indicator.png");
            row.native()
                .unwrap()
                .renderer()
                .unwrap()
                .render_texture(
                    snapshot.to_node().unwrap(),
                    Some(&gtk::graphene::Rect::new(
                        0.0,
                        0.0,
                        submenu.width() as f32,
                        submenu.height() as f32,
                    )),
                )
                .save_to_png(&path)
                .unwrap();
            let image = image::open(path).unwrap().to_rgba8();
            let indicator_bounds = indicator.compute_bounds(&submenu).unwrap();
            let row_bounds = row.compute_bounds(&submenu).unwrap();
            let center = image
                .get_pixel(
                    (indicator_bounds.x() + indicator_bounds.width() / 2.0) as u32,
                    (indicator_bounds.y() + indicator_bounds.height() / 2.0) as u32,
                )
                .0;
            let bg = image
                .get_pixel(
                    (row_bounds.x() + 2.0) as u32,
                    (indicator_bounds.y() + indicator_bounds.height() / 2.0) as u32,
                )
                .0;
            assert_eq!(
                center[3], 255,
                "indicator must be sampled over opaque background"
            );
            assert_eq!(bg[3], 255, "background must be opaque");
            let luminance = |rgb: [u8; 4]| {
                let linear = rgb[..3]
                    .iter()
                    .map(|v| {
                        let v = f64::from(*v) / 255.0;
                        if v <= 0.04045 {
                            v / 12.92
                        } else {
                            ((v + 0.055) / 1.055).powf(2.4)
                        }
                    })
                    .collect::<Vec<_>>();
                0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2]
            };
            let a = luminance(center);
            let b = luminance(bg);
            let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
            eprintln!(
                "unchecked indicator contrast {contrast:.3}:1; center={center:?} background={bg:?}"
            );
            assert!(
                contrast >= 3.0,
                "unchecked indicator contrast {contrast:.3}:1; center={center:?} background={bg:?}"
            );
            let focused = rows[0].compute_bounds(&submenu).unwrap();
            let x = (focused.x() + focused.width() / 2.0) as u32;
            let y = focused.y() as u32;
            let samples: Vec<_> = (0..4).map(|i| image.get_pixel(x, y + i).0).collect();
            eprintln!("focus bounds={focused:?} top samples={samples:?} background={bg:?}");
            let focus = samples[1];
            let f = luminance(focus);
            let focus_contrast = (f.max(b) + 0.05) / (f.min(b) + 0.05);
            assert!(
                focus_contrast >= 3.0,
                "focus contrast {focus_contrast:.3}:1; focus={focus:?} background={bg:?}"
            );
        }
        let dot = content
            .first_child()
            .unwrap()
            .downcast::<gtk::Image>()
            .unwrap();
        assert!(dot.has_css_class(&format!("zaptide-list-color-{index}")));
        assert_eq!(dot.pixel_size(), 12);
        assert!(dot.is_mapped());
    }
    if std::env::var_os("ZAPTIDE_TEST_HOVER").is_some() {
        let submenu = rows[1].ancestor(gtk::PopoverMenu::static_type()).unwrap();
        let bounds = rows[1].compute_bounds(&submenu).unwrap();
        let sample_image = || {
            let paintable = gtk::WidgetPaintable::new(Some(&submenu));
            let snapshot = gtk::Snapshot::new();
            paintable.snapshot(
                &snapshot,
                f64::from(submenu.width()),
                f64::from(submenu.height()),
            );
            let path = data.path().join("hover-sample.png");
            rows[1]
                .native()
                .unwrap()
                .renderer()
                .unwrap()
                .render_texture(
                    snapshot.to_node().unwrap(),
                    Some(&gtk::graphene::Rect::new(
                        0.0,
                        0.0,
                        submenu.width() as f32,
                        submenu.height() as f32,
                    )),
                )
                .save_to_png(&path)
                .unwrap();
            image::open(path).unwrap().to_rgba8()
        };
        let before_image = sample_image();
        let x = (bounds.x() + 4.0) as u32;
        let y = (bounds.y() + bounds.height() / 2.0) as u32;
        let before = before_image.get_pixel(x, y).0;
        assert!(
            std::process::Command::new("xdotool")
                .args(["mousemove", "--sync", "380", "394"])
                .status()
                .unwrap()
                .success()
        );
        wait_for_frames(&window, 3);
        assert!(
            rows[1].state_flags().contains(gtk::StateFlags::PRELIGHT),
            "second entry must be hovered"
        );
        let after_image = sample_image();
        let after = after_image.get_pixel(x, y).0;
        eprintln!("hover background before={before:?} after={after:?}");
        assert_ne!(
            before, after,
            "hover must visibly change the row background"
        );
        let indicator = rows[1]
            .first_child()
            .unwrap()
            .compute_bounds(&submenu)
            .unwrap();
        let indicator = after_image
            .get_pixel(
                (indicator.x() + indicator.width() / 2.0) as u32,
                (indicator.y() + indicator.height() / 2.0) as u32,
            )
            .0;
        let luminance = |rgb: [u8; 4]| {
            let component = |v: u8| {
                let v = f64::from(v) / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * component(rgb[0]) + 0.7152 * component(rgb[1]) + 0.0722 * component(rgb[2])
        };
        let ratio = |a: [u8; 4], b: [u8; 4]| {
            let (a, b) = (luminance(a), luminance(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        };
        let contrast = ratio(indicator, after);
        eprintln!("hover unchecked indicator={indicator:?} contrast={contrast:.3}:1");
        assert!(contrast >= 3.0, "hover indicator contrast {contrast:.3}:1");
        let label = rows[1].child().unwrap().last_child().unwrap();
        let label_bounds = label.compute_bounds(&submenu).unwrap();
        let mut text_contrast: f64 = 0.0;
        for y in label_bounds.y() as u32..(label_bounds.y() + label_bounds.height()) as u32 {
            for x in label_bounds.x() as u32..(label_bounds.x() + label_bounds.width()) as u32 {
                text_contrast = text_contrast.max(ratio(after_image.get_pixel(x, y).0, after));
            }
        }
        eprintln!("hover text contrast={text_contrast:.3}:1");
        assert!(
            text_contrast >= 4.5,
            "hover text contrast {text_contrast:.3}:1"
        );
        assert!(
            std::process::Command::new("xdotool")
                .args(["mousemove", "--sync", "380", "360"])
                .status()
                .unwrap()
                .success()
        );
        wait_for_frames(&window, 3);
        assert!(rows[0].state_flags().contains(gtk::StateFlags::PRELIGHT));
        assert!(rows[0].has_focus());
        let image = sample_image();
        let row = rows[0].compute_bounds(&submenu).unwrap();
        let indicator = rows[0]
            .first_child()
            .unwrap()
            .compute_bounds(&submenu)
            .unwrap();
        let background = image
            .get_pixel(
                (row.x() + 4.0) as u32,
                (row.y() + row.height() / 2.0) as u32,
            )
            .0;
        let disk = image
            .get_pixel(
                (indicator.x() + indicator.width() / 2.0) as u32,
                (indicator.y() + 4.0) as u32,
            )
            .0;
        let focus = image
            .get_pixel((row.x() + row.width() / 2.0) as u32, row.y() as u32 + 1)
            .0;
        eprintln!(
            "hover checked disk={disk:?} background={background:?} focus={focus:?} disk contrast={:.3}:1 focus contrast={:.3}:1",
            ratio(disk, background),
            ratio(focus, background)
        );
        assert!(
            ratio(disk, background) >= 3.0,
            "hover checked disk contrast"
        );
        assert!(ratio(focus, background) >= 3.0, "hover focus contrast");
        let mut glyph_contrast: f64 = 0.0;
        for y in (indicator.y() + 5.0) as u32..(indicator.y() + indicator.height() - 5.0) as u32 {
            for x in (indicator.x() + 5.0) as u32..(indicator.x() + indicator.width() - 5.0) as u32
            {
                glyph_contrast = glyph_contrast.max(ratio(image.get_pixel(x, y).0, disk));
            }
        }
        eprintln!("hover check glyph contrast={glyph_contrast:.3}:1");
        assert!(
            glyph_contrast >= 3.0,
            "hover check glyph contrast {glyph_contrast:.3}:1"
        );
    }
    if let Ok(dir) = std::env::var("ZAPTIDE_TEST_CAPTURE_DIR") {
        let path = std::path::Path::new(&dir).join("board-03-synthetic.png");
        assert!(
            std::process::Command::new("import")
                .args(["-window", "root"])
                .arg(path)
                .status()
                .unwrap()
                .success()
        );
    }
    if let Ok(pointer_x) = std::env::var("ZAPTIDE_TEST_OVERLAP_POINTER") {
        rows[1].connect_activate(|_| eprintln!("pointer signal activate"));
        rows[1]
            .connect_toggled(|row| eprintln!("pointer signal toggled active={}", row.is_active()));
        assert!(
            std::process::Command::new("xdotool")
                .args(["mousemove", "--sync", &pointer_x, "310"])
                .status()
                .unwrap()
                .success()
        );
        wait_for_frames(&window, 3);
        eprintln!(
            "overlap pointer prelight={}",
            rows[1].state_flags().contains(gtk::StateFlags::PRELIGHT)
        );
        assert!(
            rows[1].state_flags().contains(gtk::StateFlags::PRELIGHT),
            "overlapped target receives pointer"
        );
        assert!(
            std::process::Command::new("xdotool")
                .args(["click", "1"])
                .status()
                .unwrap()
                .success()
        );
        wait_until("overlap pointer activation", || {
            while let Ok(command) = commands.try_recv() {
                if let crate::backend::Command::AddChatToList {
                    chat: actual_chat,
                    list,
                    ..
                } = command
                    && actual_chat == chat
                    && list == "2"
                {
                    return true;
                }
            }
            false
        });
        window.destroy();
        return;
    }
    if std::env::var_os("ZAPTIDE_TEST_MENU_RTL").is_some() {
        assert!(rows[0].has_focus(), "first RTL entry receives focus");
        native_x11_input_on(window.upcast_ref(), &row, "Down");
        wait_for_frames(&window, 3);
        assert!(rows[1].has_focus(), "Down reaches the second RTL entry");
        native_x11_input_on(window.upcast_ref(), &row, "Up");
        wait_for_frames(&window, 3);
        assert!(rows[0].has_focus(), "Up returns to the first RTL entry");
        native_x11_input_on(window.upcast_ref(), &row, "Down");
        wait_for_frames(&window, 3);
        native_x11_input_on(window.upcast_ref(), &row, "Return");
        wait_until("RTL list selection", || {
            while let Ok(command) = commands.try_recv() {
                if let crate::backend::Command::AddChatToList {
                    chat: actual_chat,
                    list,
                    list_name,
                } = command
                    && actual_chat == chat
                    && list == "2"
                    && list_name == names[1]
                {
                    return true;
                }
            }
            false
        });
    }
    if std::env::var_os("ZAPTIDE_TEST_MENU_STRESS").is_some() {
        for (index, expected) in rows.iter().enumerate().skip(1) {
            native_x11_input_on(window.upcast_ref(), &row, "Down");
            wait_for_frames(&window, 3);
            assert!(
                expected.has_focus(),
                "stress entry {index} reachable by keyboard"
            );
        }
        native_x11_input_on(window.upcast_ref(), &row, "Down");
        wait_for_frames(&window, 3);
        assert!(
            describe_focus(&window).contains("New List"),
            "new-list action reachable by keyboard"
        );
    }
    window.destroy();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn add_chat_to_list_real_keyboard_flow_returns_focus_and_shows_pending_state() {
    use crate::model::{CustomChatList, ListChangeOutcome};
    use crate::settings::Language;
    use std::sync::Arc;

    let language = match std::env::var("ZAPTIDE_TEST_LIST_LANGUAGE").as_deref() {
        Ok("en") | Err(std::env::VarError::NotPresent) => Language::English,
        Ok("pt_BR") => Language::PortugueseBrazil,
        Ok("es") => Language::Spanish,
        Ok("tr_TR") => Language::Turkish,
        other => panic!("unsupported fixture language: {other:?}"),
    };
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/locale");
    crate::i18n::select_catalog_for_test(&dir, language);

    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.AddToListKeyboardTest");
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
    let notifier = app.model().notifier.clone();
    let window = app.widget().clone();
    window.set_default_size(1100, 760);
    window.set_title(Some("ZapTide Add To List Fixture"));
    window.present();
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    let person = "15550000002@s.whatsapp.net";
    let group = "120363000000000001@g.us";
    let mut chats = vec![
        crate::model::Chat::new(person.into(), "Synthetic Person".into()),
        crate::model::Chat::new(group.into(), "Synthetic Group".into()),
    ];
    chats[0].last_activity = 20;
    chats[1].last_activity = 10;
    send_event(&events, &notifier, Event::Chats(chats));
    let list =
        |id: &str, name: &str, editable: bool, members: &[&str], pending: &[&str]| CustomChatList {
            id: id.into(),
            name: Some(name.into()),
            members: Arc::new(members.iter().map(|id| (*id).to_owned()).collect()),
            editable,
            pending: Arc::new(pending.iter().map(|id| (*id).to_owned()).collect()),
            ..Default::default()
        };
    let catalog = |free: &[&str], pending: &[&str]| {
        Event::CustomLists(Some(vec![
            list("saturday", "Saturday", true, free, pending),
            list("sunday", "Sunday", true, &[person], &[]),
            list("locked", "Locked", false, &[], &[]),
        ]))
    };
    send_event(&events, &notifier, catalog(&[], &[]));
    wait_until("rows", || app.model().chats.len() == 2);
    wait_for_frames(&window, 3);
    let view = app.model().chats.view.clone();
    let row_of = |id: &str| {
        let found = std::cell::RefCell::new(None);
        fn walk(widget: &gtk::Widget, id: &str, found: &std::cell::RefCell<Option<gtk::Widget>>) {
            if widget.widget_name() == id && found.borrow().is_none() {
                *found.borrow_mut() = widget.parent();
            }
            let mut child = widget.first_child();
            while let Some(current) = child {
                walk(&current, id, found);
                child = current.next_sibling();
            }
        }
        walk(view.upcast_ref(), id, &found);
        found.into_inner().expect("row")
    };
    let capture_dir = std::env::var("ZAPTIDE_TEST_CAPTURE_DIR").ok();
    let language = std::env::var("ZAPTIDE_TEST_LIST_LANGUAGE").unwrap_or_else(|_| "en".into());
    let capture = |name: &str| {
        if let Some(dir) = &capture_dir {
            let path = std::path::Path::new(dir).join(format!("{name}-{language}.png"));
            let status = std::process::Command::new("import")
                .args(["-window", "root"])
                .arg(&path)
                .status()
                .expect("import");
            assert!(status.success());
        }
    };
    let drain_removals = |commands: &mut _| {
        let commands: &mut tokio::sync::mpsc::UnboundedReceiver<crate::backend::Command> = commands;
        let mut sent = Vec::new();
        while let Ok(command) = commands.try_recv() {
            if let crate::backend::Command::RemoveChatFromList {
                chat,
                list,
                list_name,
            } = command
            {
                sent.push((chat, list, list_name));
            }
        }
        sent
    };
    let drain = |commands: &mut _| {
        let commands: &mut tokio::sync::mpsc::UnboundedReceiver<crate::backend::Command> = commands;
        let mut sent = Vec::new();
        while let Ok(command) = commands.try_recv() {
            if let crate::backend::Command::AddChatToList {
                chat,
                list,
                list_name,
            } = command
            {
                sent.push((chat, list, list_name));
            }
        }
        sent
    };
    let press = |row: &gtk::Widget, key: &str| {
        if std::env::var_os("ZAPTIDE_TEST_PRIVATE_WAYLAND").is_some() {
            native_wayland_key(match key {
                "Menu" => 0xff67,
                "Return" => 0xff0d,
                "Down" => 0xff54,
                "Tab" => 0xff09,
                "Escape" => 0xff1b,
                _ => panic!("unsupported Wayland key: {key}"),
            });
        } else {
            native_x11_input_on(window.upcast_ref(), row, key);
        }
        wait_for_frames(&window, 3);
        std::thread::sleep(Duration::from_millis(150));
        gtk::glib::MainContext::default().iteration(false);
    };

    fn shows_label(widget: &gtk::Widget, expected: &str) -> bool {
        if !widget.is_mapped() {
            return false;
        }
        if widget.is::<super::list_menu_check::ListMenuCheck>() {
            fn append_labels(widget: &gtk::Widget, text: &mut String) {
                if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                    text.push_str(&label.text());
                }
                let mut child = widget.first_child();
                while let Some(current) = child {
                    append_labels(&current, text);
                    child = current.next_sibling();
                }
            }
            let mut text = String::new();
            append_labels(widget, &mut text);
            if text == expected {
                return true;
            }
        }
        if widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text() == expected)
        {
            return true;
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if shows_label(&current, expected) {
                return true;
            }
            child = current.next_sibling();
        }
        false
    }

    fn list_entry(widget: &gtk::Widget, expected: &str) -> Option<gtk::Widget> {
        if !widget.is_mapped() {
            return None;
        }
        if widget.type_().name() == "GtkModelButton"
            && widget.property::<Option<String>>("text").as_deref() == Some(expected)
        {
            return Some(widget.clone());
        }
        if widget.is::<super::list_menu_check::ListMenuCheck>() && shows_label(widget, expected) {
            return Some(widget.clone());
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(entry) = list_entry(&current, expected) {
                return Some(entry);
            }
            child = current.next_sibling();
        }
        None
    }

    let (submenu_label, pending_label, confirmed_label, rejected_label) = match language.as_str() {
        "pt_BR" => (
            "Adicionar à lista",
            "Saturday (adicionando…)",
            "Conversa “Synthetic Group” adicionada à lista “Saturday”",
            "Não foi possível adicionar “Synthetic Person” à lista “Saturday”",
        ),
        "es" => (
            "Añadir a la lista",
            "Saturday (añadiendo…)",
            "Se añadió «Synthetic Group» a «Saturday»",
            "No se pudo añadir «Synthetic Person» a «Saturday»",
        ),
        "tr_TR" => (
            "Listeye ekle",
            "Saturday (ekleniyor…)",
            "“Synthetic Group” sohbeti “Saturday” listesine eklendi",
            "“Synthetic Person” sohbeti “Saturday” listesine eklenemedi",
        ),
        _ => (
            "Add to List",
            "Saturday (adding…)",
            "Added “Synthetic Group” to “Saturday”",
            "Could not add “Synthetic Person” to “Saturday”",
        ),
    };
    let (removing_label, removed_label, removal_rejected_label) = match language.as_str() {
        "pt_BR" => (
            "Sunday (removendo…)",
            "Conversa “Synthetic Person” removida da lista “Sunday”",
            "Não foi possível remover “Synthetic Person” da lista “Sunday”",
        ),
        "es" => (
            "Sunday (quitando…)",
            "Se quitó «Synthetic Person» de «Sunday»",
            "No se pudo quitar «Synthetic Person» de «Sunday»",
        ),
        "tr_TR" => (
            "Sunday (kaldırılıyor…)",
            "“Synthetic Person” sohbeti “Sunday” listesinden kaldırıldı",
            "“Synthetic Person” sohbeti “Sunday” listesinden kaldırılamadı",
        ),
        _ => (
            "Sunday (removing…)",
            "Removed “Synthetic Person” from “Sunday”",
            "Could not remove “Synthetic Person” from “Sunday”",
        ),
    };
    let member_label = "Sunday";
    let open_lists = |row: &gtk::Widget, parent_capture: Option<&str>| {
        assert!(row.grab_focus());
        press(row, "Menu");
        wait_until("menu", || app.model().chat_row_menu.upgrade().is_some());
        let menu = app.model().chat_row_menu.upgrade().unwrap();
        for _ in 0..8 {
            if describe_focus(&window).contains(submenu_label) {
                if let Some(name) = parent_capture {
                    capture(name);
                }
                press(row, "Return");
                return menu;
            }
            press(row, "Down");
        }
        panic!("never reached {submenu_label}");
    };

    for (chat, expected_list) in [(person, "saturday"), (group, "saturday")] {
        let row = row_of(chat);
        let menu = open_lists(&row, (chat == person).then_some("context-person"));
        let mut in_submenu = describe_focus(&window);
        let mut submenu_trail = vec![in_submenu.clone()];
        for key in ["Down", "Down", "Tab", "Tab"] {
            if in_submenu.contains("Saturday") {
                break;
            }
            press(&row, key);
            in_submenu = describe_focus(&window);
            submenu_trail.push(format!("{key}: {in_submenu}"));
        }
        capture(if chat == person {
            "menu-person"
        } else {
            "menu-group"
        });
        assert!(
            in_submenu.contains("Saturday"),
            "the submenu did not take the focus: {submenu_trail:#?}"
        );
        if chat == person {
            let member = list_entry(menu.upcast_ref(), member_label).expect("member entry");
            assert!(gtk::test_accessible_has_property(
                &member,
                gtk::AccessibleProperty::Label,
            ));
            assert!(gtk::test_accessible_has_role(
                &member,
                gtk::AccessibleRole::MenuItemCheckbox,
            ));
            assert!(
                member.property::<bool>("active"),
                "a member is marked as checked"
            );
            assert!(member.is_sensitive(), "a member can be unchecked");
        }
        press(&row, "Return");
        wait_until("menu closed", || menu.parent().is_none());
        wait_for_frames(&window, 3);
        assert_eq!(
            drain(&mut commands),
            [(
                chat.to_owned(),
                expected_list.to_owned(),
                "Saturday".to_owned()
            )]
        );
        assert_eq!(
            gtk::prelude::RootExt::focus(&window).as_ref(),
            Some(&row),
            "focus did not return to the chat row"
        );
        send_event(&events, &notifier, catalog(&[], &[chat]));
        wait_for_frames(&window, 2);
        let row = row_of(chat);
        let menu = open_lists(&row, None);
        wait_until("localized pending entry", || {
            shows_label(menu.upcast_ref(), pending_label)
        });
        let pending_entry = list_entry(menu.upcast_ref(), pending_label).expect("pending entry");
        use gtk::glib::translate::{IntoGlib, ToGlibPtr, from_glib_full};
        let expected = std::ffi::CString::new(pending_label).unwrap();
        let mismatch: Option<gtk::glib::GString> = unsafe {
            from_glib_full(gtk::ffi::gtk_test_accessible_check_property(
                pending_entry
                    .upcast_ref::<gtk::Accessible>()
                    .to_glib_none()
                    .0,
                gtk::AccessibleProperty::Label.into_glib(),
                expected.as_ptr(),
            ))
        };
        assert!(mismatch.is_none(), "pending accessible label: {mismatch:?}");
        assert!(!pending_entry.is_sensitive());
        assert!(!shows_label(window.upcast_ref(), confirmed_label));
        capture(if chat == person {
            "pending-person"
        } else {
            "pending-group"
        });
        press(&row, "Escape");
        wait_until("Escape closed menu", || menu.parent().is_none());
        assert_eq!(gtk::prelude::RootExt::focus(&window).as_ref(), Some(&row));
        assert!(drain(&mut commands).is_empty());
        if chat == person {
            send_event(&events, &notifier, catalog(&[], &[]));
            send_event(
                &events,
                &notifier,
                Event::CustomListChange {
                    kind: crate::model::ListChangeKind::AddChat,
                    chat: chat.into(),
                    list: "saturday".into(),
                    list_name: Some("Saturday".into()),
                    outcome: ListChangeOutcome::Rejected,
                },
            );
            wait_until("localized rejection toast", || {
                shows_label(window.upcast_ref(), rejected_label)
            });
            wait_for_frames(&window, 2);
            capture("rejected-person");
            continue;
        }
        send_event(&events, &notifier, catalog(&[chat], &[]));
        send_event(
            &events,
            &notifier,
            Event::CustomListChange {
                kind: crate::model::ListChangeKind::AddChat,
                chat: chat.into(),
                list: "saturday".into(),
                list_name: Some("Saturday".into()),
                outcome: ListChangeOutcome::Confirmed,
            },
        );
        wait_until("localized confirmation toast", || {
            shows_label(window.upcast_ref(), confirmed_label)
                && !shows_label(window.upcast_ref(), rejected_label)
        });
        wait_for_frames(&window, 2);
        capture("confirmed-group");
        assert!(drain(&mut commands).is_empty());
    }

    wait_until("Sunday label on the person row before removal", || {
        shows_label(&row_of(person), "Sunday")
    });
    let removal_row = row_of(person);
    let menu = open_lists(&removal_row, None);
    let mut in_submenu = describe_focus(&window);
    for key in ["Down", "Down", "Down", "Tab", "Tab"] {
        if in_submenu.contains("Saturday") {
            break;
        }
        press(&removal_row, key);
        in_submenu = describe_focus(&window);
    }
    assert!(
        in_submenu.contains("Saturday"),
        "the submenu did not take the focus: {in_submenu}"
    );
    press(&removal_row, "Down");
    assert!(
        describe_focus(&window).contains(member_label),
        "the checked list did not take the focus: {}",
        describe_focus(&window)
    );
    capture("remove-person");
    press(&removal_row, "Return");
    wait_until("removal menu closed", || menu.parent().is_none());
    wait_for_frames(&window, 3);
    assert_eq!(
        drain_removals(&mut commands),
        [(person.to_owned(), "sunday".to_owned(), "Sunday".to_owned())]
    );
    assert_eq!(
        gtk::prelude::RootExt::focus(&window).as_ref(),
        Some(&removal_row),
        "focus did not return to the chat row"
    );
    let removing = |removing: &[&str]| {
        Event::CustomLists(Some(vec![
            list("saturday", "Saturday", true, &[group], &[]),
            CustomChatList {
                pending_removal: Arc::new(removing.iter().map(|id| (*id).to_owned()).collect()),
                pending_delete: false,
                ..list("sunday", "Sunday", true, &[person], &[])
            },
            list("locked", "Locked", false, &[], &[]),
        ]))
    };
    send_event(&events, &notifier, removing(&[person]));
    wait_until("person removal pending", || {
        app.model().custom_lists.as_ref().unwrap()[1]
            .pending_removal
            .contains(person)
    });
    let menu = open_lists(&row_of(person), None);
    wait_until("localized removing entry", || {
        shows_label(menu.upcast_ref(), removing_label)
    });
    let busy = list_entry(menu.upcast_ref(), removing_label).expect("removing entry");
    assert!(!busy.is_sensitive(), "a pending removal cannot be repeated");
    assert!(
        busy.property::<bool>("active"),
        "the chat is still shown as a member until the removal is committed"
    );
    assert!(!shows_label(window.upcast_ref(), removed_label));
    capture("removing-person");
    press(&row_of(person), "Escape");
    wait_until("Escape closed removal menu", || menu.parent().is_none());
    assert!(drain_removals(&mut commands).is_empty());

    send_event(
        &events,
        &notifier,
        Event::CustomLists(Some(vec![
            list("saturday", "Saturday", true, &[group], &[]),
            list("sunday", "Sunday", true, &[], &[]),
            list("locked", "Locked", false, &[], &[]),
        ])),
    );
    send_event(
        &events,
        &notifier,
        Event::CustomListChange {
            kind: crate::model::ListChangeKind::RemoveChat,
            chat: person.into(),
            list: "sunday".into(),
            list_name: Some("Sunday".into()),
            outcome: ListChangeOutcome::Confirmed,
        },
    );
    wait_until(
        "localized removal toast and Sunday label gone from the person row",
        || {
            let row = row_of(person);
            shows_label(window.upcast_ref(), removed_label)
                && row.is_mapped()
                && !shows_label(&row, "Sunday")
        },
    );
    wait_for_frames(&window, 2);
    capture("removed-person");
    send_event(
        &events,
        &notifier,
        Event::CustomListChange {
            kind: crate::model::ListChangeKind::RemoveChat,
            chat: person.into(),
            list: "sunday".into(),
            list_name: Some("Sunday".into()),
            outcome: ListChangeOutcome::Rejected,
        },
    );
    wait_until(
        "localized removal rejection replaces the confirmation",
        || {
            shows_label(window.upcast_ref(), removal_rejected_label)
                && !shows_label(window.upcast_ref(), removed_label)
        },
    );
    wait_for_frames(&window, 2);
    capture("removal-rejected-person");

    send_event(&events, &notifier, catalog(&[group], &[person]));
    wait_until("person pending before account switch", || {
        app.model().custom_lists.as_ref().unwrap()[0]
            .pending
            .contains(person)
    });
    let menu = open_lists(&row_of(person), None);
    let first = app.model().active_account;
    let (second, mut second_commands) = {
        let mut state = app.state().get_mut();
        let model = &mut state.model;
        let id = model.registry.add();
        let mut session = super::accounts::AccountSession::detached_for_tests(id);
        session.dirs = AppDirs::under(&data.path().join("second"));
        session.dirs.ensure().unwrap();
        session.link = LinkStatus::Connected;
        session.chat_snapshots = vec![std::rc::Rc::new(crate::model::Chat::new(
            person.into(),
            "Second Account Person".into(),
        ))];
        session.custom_lists = Some(vec![list(
            "saturday",
            "Second Account List",
            true,
            &[],
            &[],
        )]);
        let commands = session.backend.as_mut().unwrap().capture_commands();
        model.accounts.insert(id, session);
        (id, commands)
    };
    app.emit(Input::SwitchAccount(second));
    wait_until("second account closes stale menu", || {
        app.model().active_account == second && menu.parent().is_none()
    });
    let stale_target =
        gtk::glib::variant::ToVariant::to_variant(&(first.0, person, "saturday", "Saturday"));
    gtk::prelude::WidgetExt::activate_action(&window, "chatrow.addtolist", Some(&stale_target))
        .unwrap();
    let _ = gtk::prelude::WidgetExt::activate_action(&menu, "listmember.m1", None);
    send_event(&events, &notifier, catalog(&[group, person], &[]));
    send_event(
        &events,
        &notifier,
        Event::CustomListChange {
            kind: crate::model::ListChangeKind::AddChat,
            chat: person.into(),
            list: "saturday".into(),
            list_name: Some("Saturday".into()),
            outcome: ListChangeOutcome::Confirmed,
        },
    );
    wait_for_frames(&window, 3);
    assert!(drain(&mut second_commands).is_empty());
    assert!(drain_removals(&mut second_commands).is_empty());
    let old_commands: Vec<_> = std::iter::from_fn(|| commands.try_recv().ok()).collect();
    assert!(
        old_commands
            .iter()
            .any(|command| matches!(command, crate::backend::Command::ForgetPendingListChanges))
    );
    assert!(
        !old_commands
            .iter()
            .any(|command| matches!(command, crate::backend::Command::AddChatToList { .. }))
    );
    assert!(
        !old_commands
            .iter()
            .any(|command| matches!(command, crate::backend::Command::RemoveChatFromList { .. }))
    );
    let state = app.model();
    let second_list = &state.custom_lists.as_ref().unwrap()[0];
    assert!(second_list.members.is_empty() && second_list.pending.is_empty());
    assert_eq!(second_list.name.as_deref(), Some("Second Account List"));
    drop(state);
    window.destroy();
}

const CHAT_ANA: &str = "15550000002@s.whatsapp.net";
const CHAT_BRUNO: &str = "15550000003@s.whatsapp.net";
const CHAT_CARLA: &str = "15550000004@s.whatsapp.net";
const CHAT_HIDDEN: &str = "15550000009@s.whatsapp.net";

const CHATS_SECTION_MSGIDS: [&str; 22] = [
    "Chats",
    "Add chats and groups",
    "Add chats",
    "Search chats and groups",
    "No chats selected yet",
    "Done",
    "List created.",
    "List creation was rejected. Check the name and color, then try again.",
    "List creation was not attempted.",
    "List creation was not confirmed.",
    "List name and color updated.",
    "The change was rejected. Check the name and color, then try again.",
    "List name and color were not changed.",
    "List name and color change was not confirmed.",
    "Chats: {counts}.",
    "“{list}”: {definition} {details}",
    "Creating…",
    "Renaming…",
    "Saving…",
    "Updated “{list}”",
    "ZapTide will try to add “{chat}” after creating the list.",
    "Unknown chat",
];

type BatchResults = tokio::sync::mpsc::UnboundedSender<crate::backend::ListBatchResult>;

#[derive(Debug)]
enum SentBatch {
    Create {
        batch_id: u64,
        name: String,
        color: Option<i32>,
        members: Vec<String>,
        results: BatchResults,
    },
    Rename {
        batch_id: u64,
        list: String,
        list_name: String,
        expected_name: Option<String>,
        name: String,
        color: Option<i32>,
        results: BatchResults,
    },
    Members {
        batch_id: u64,
        list: String,
        list_name: String,
        add: Vec<String>,
        remove: Vec<String>,
        results: BatchResults,
    },
}

fn chats_section_language() -> (String, crate::settings::Language) {
    use crate::settings::Language;
    let lang = std::env::var("ZAPTIDE_TEST_LIST_LANGUAGE").unwrap_or_else(|_| "en".into());
    let language = match lang.as_str() {
        "en" => Language::English,
        "pt_BR" => Language::PortugueseBrazil,
        "es" => Language::Spanish,
        "tr_TR" => Language::Turkish,
        _ => panic!("unsupported locale: {lang}"),
    };
    (lang, language)
}

fn translated_text(msgid: &str) -> String {
    crate::i18n::gettext(msgid)
}

fn assert_translated(lang: &str, msgid: &str) {
    let same_by_design = msgid == "“{list}”: {definition} {details}"
        || (lang == "es" && (msgid == "Chats" || msgid == "Chats: {counts}."));
    if lang != "en" && !same_by_design {
        assert_ne!(translated_text(msgid), msgid, "{lang} lacks {msgid:?}");
    }
}

fn count_texts(counts: [usize; 4]) -> Vec<String> {
    let [confirmed, failed, not_attempted, unconfirmed] = counts;
    let ngettext = crate::i18n::ngettext;
    [
        (
            confirmed,
            ngettext("{count} confirmed", "{count} confirmed", confirmed),
        ),
        (failed, ngettext("{count} failed", "{count} failed", failed)),
        (
            not_attempted,
            ngettext(
                "{count} not attempted",
                "{count} not attempted",
                not_attempted,
            ),
        ),
        (
            unconfirmed,
            ngettext("{count} unconfirmed", "{count} unconfirmed", unconfirmed),
        ),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, text)| text.replace("{count}", &count.to_string()))
    .collect()
}

fn counts_sentence(counts: [usize; 4]) -> String {
    let texts = count_texts(counts);
    if texts.is_empty() || counts == [1, 0, 0, 0] {
        return String::new();
    }
    translated_text("Chats: {counts}.").replace("{counts}", &texts.join(", "))
}

fn chat_result(msgid: &str, number: usize, name: &str) -> String {
    translated_text(msgid).replace(
        "{chat}",
        &translated_text("{label}: {name}")
            .replace(
                "{label}",
                &translated_text("Chat {number}").replace("{number}", &number.to_string()),
            )
            .replace("{name}", name),
    )
}

fn unconfirmed_add(number: usize, name: &str) -> String {
    chat_result("Adding “{chat}” was not confirmed.", number, name)
}

fn batch_message(list: &str, definition: &str, counts: [usize; 4]) -> String {
    let definition = if definition.is_empty() {
        String::new()
    } else {
        translated_text(definition)
    };
    let details = counts_sentence(counts);
    if definition.is_empty() && details.is_empty() {
        return translated_text("Updated “{list}”").replace("{list}", list);
    }
    translated_text("“{list}”: {definition} {details}")
        .replace("{definition}", &definition)
        .replace("{details}", &details)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace("{list}", list)
}

fn find_mapped(
    widget: &gtk::Widget,
    predicate: &dyn Fn(&gtk::Widget) -> bool,
) -> Option<gtk::Widget> {
    if !widget.is_mapped() {
        return None;
    }
    if predicate(widget) {
        return Some(widget.clone());
    }
    let mut child = widget.first_child();
    while let Some(current) = child {
        if let Some(found) = find_mapped(&current, predicate) {
            return Some(found);
        }
        child = current.next_sibling();
    }
    None
}

fn batch_result(
    batch_id: u64,
    list: Option<&str>,
    operation: crate::backend::ListBatchOperation,
    status: crate::backend::ListBatchStatus,
) -> crate::backend::ListBatchResult {
    crate::backend::ListBatchResult {
        batch_id,
        list: list.map(str::to_owned),
        operation,
        status,
    }
}

fn confirmed() -> crate::backend::ListBatchStatus {
    crate::backend::ListBatchStatus::Settled(crate::model::ListChangeOutcome::Confirmed)
}

fn member_operation(
    index: usize,
    kind: crate::model::ListChangeKind,
    chat: &str,
) -> crate::backend::ListBatchOperation {
    crate::backend::ListBatchOperation::Member {
        index,
        kind,
        chat: chat.to_owned(),
    }
}

struct ChatsSection {
    _relm: RelmApp<Input>,
    data: tempfile::TempDir,
    app: relm4::component::Connector<NativeApplication>,
    window: adw::ApplicationWindow,
    events: mpsc::Sender<Event>,
    notifier: EventNotifier,
    commands: tokio::sync::mpsc::UnboundedReceiver<crate::backend::Command>,
    origin: gtk::MenuButton,
}

impl ChatsSection {
    fn launch(app_id: &str) -> Self {
        let (lang, language) = chats_section_language();
        let catalogs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/locale");
        crate::i18n::select_catalog_for_test(&catalogs, language);
        for msgid in CHATS_SECTION_MSGIDS {
            assert_translated(&lang, msgid);
        }
        let data = tempfile::tempdir().unwrap();
        let relm: RelmApp<Input> = RelmApp::new(app_id);
        relm4::main_application()
            .register(None::<&gtk::gio::Cancellable>)
            .unwrap();
        gtk::Settings::default()
            .unwrap()
            .set_gtk_enable_animations(false);
        libadwaita::StyleManager::default().set_color_scheme(libadwaita::ColorScheme::ForceDark);
        let (mut backend, events) = Backend::detached();
        let commands = backend.capture_commands();
        TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
        let app = NativeApplication::builder().launch(Init {
            dirs: AppDirs::under(data.path()),
        });
        let notifier = app.model().notifier.clone();
        let window = app.widget().clone();
        window.set_default_size(960, 640);
        window.set_title(Some("ZapTide Chats Section Fixture"));
        window.present();
        let section = Self {
            _relm: relm,
            data,
            app,
            window,
            events,
            notifier,
            commands,
            origin: gtk::MenuButton::new(),
        };
        section.deliver(Event::Profile {
            phone: Some("15550000001".into()),
            name: Some("Synthetic profile".into()),
        });
        section.deliver(Event::Link(LinkStatus::Connected));
        let chats = [
            (CHAT_ANA, "Ana", 30),
            (CHAT_BRUNO, "Bruno", 20),
            (CHAT_CARLA, "Carla", 10),
        ]
        .map(|(id, name, activity)| {
            let mut chat = crate::model::Chat::new(id.into(), name.into());
            chat.last_activity = activity;
            chat
        });
        section.deliver(Event::Chats(chats.into()));
        section.deliver(Self::catalog());
        wait_until("synthetic chats and lists", || {
            section.app.model().chats.len() == 3 && section.app.model().custom_lists.is_some()
        });
        section
    }

    fn catalog() -> Event {
        Self::catalog_with_weekend(&[CHAT_ANA, CHAT_CARLA, CHAT_HIDDEN])
    }

    fn catalog_with_weekend(members: &[&str]) -> Event {
        use crate::model::CustomChatList;
        Event::CustomLists(Some(vec![
            CustomChatList {
                id: "weekend".into(),
                name: Some("Weekend".into()),
                color: Some(1),
                members: std::sync::Arc::new(members.iter().map(|id| (*id).to_owned()).collect()),
                editable: true,
                ..Default::default()
            },
            CustomChatList {
                id: "family".into(),
                name: Some("Family".into()),
                color: Some(4),
                editable: true,
                ..Default::default()
            },
        ]))
    }

    fn deliver(&self, event: Event) {
        send_event(&self.events, &self.notifier, event);
    }

    fn lookup(&self, predicate: &dyn Fn(&gtk::Widget) -> bool) -> Option<gtk::Widget> {
        find_mapped(self.window.upcast_ref(), predicate)
    }

    fn settle_ui(&self) {
        wait_for_frames(&self.window, 4);
    }

    fn sees(&self, text: &str) -> bool {
        self.lookup(&|w| {
            w.downcast_ref::<gtk::Label>().is_some_and(|label| {
                let actual = label.text();
                actual == text
                    || actual
                        .strip_prefix(text)
                        .is_some_and(|rest| rest.starts_with('\n'))
            })
        })
        .is_some()
    }

    fn batch_toast(&self) -> Option<String> {
        self.lookup(&|w| {
            w.downcast_ref::<gtk::Label>().is_some_and(|label| {
                let text = label.text();
                label.max_width_chars() == 28
                    && (text.starts_with('“')
                        || text.starts_with('«')
                        || text == translated_text("Updated “{list}”").replace("{list}", "Weekend"))
            })
        })
        .and_downcast::<gtk::Label>()
        .map(|label| label.text().to_string())
    }

    fn button(&self, msgid: &str) -> gtk::Button {
        let label = translated_text(msgid);
        self.lookup(&|w| {
            w.downcast_ref::<gtk::Button>()
                .is_some_and(|button| button.label().as_deref() == Some(label.as_str()))
        })
        .unwrap_or_else(|| panic!("no mapped {label:?} button"))
        .downcast()
        .unwrap()
    }

    fn open_manager(&self) {
        let account = self.app.model().active_account;
        self.app.emit(Input::OpenListManager(
            account,
            self.origin.downgrade().into(),
        ));
        wait_until("the Lists dialog", || {
            self.app.model().list_manager.is_some() && self.window.visible_dialog().is_some()
        });
        self.settle_ui();
    }

    fn manager_action(&self, action: list_manager::ListManagerAction, title: &str) {
        let manager = self.window.visible_dialog().expect("the Lists dialog");
        self.app
            .emit(Input::ListManagerAction(manager.downgrade().into(), action));
        let title = translated_text(title);
        wait_until("the name dialog", || {
            self.app.model().list_name_dialog.is_some()
                && self
                    .window
                    .visible_dialog()
                    .is_some_and(|dialog| dialog.title() == title)
        });
        self.settle_ui();
    }

    fn open_new_list(&self) {
        self.manager_action(list_manager::ListManagerAction::NewList, "New list");
    }

    fn open_rename(&self, list: &str) {
        self.manager_action(
            list_manager::ListManagerAction::Rename(list.into()),
            "Rename list",
        );
    }

    fn name_entry(&self) -> adw::EntryRow {
        let dialog = self
            .app
            .model()
            .list_name_dialog
            .as_ref()
            .expect("name dialog")
            .dialog
            .clone();
        find_mapped(dialog.upcast_ref(), &|w| w.is::<adw::EntryRow>())
            .and_downcast()
            .expect("name entry")
    }

    fn members_subtitle(&self) -> String {
        let title = translated_text("Add chats and groups");
        self.lookup(&|w| {
            w.downcast_ref::<adw::ActionRow>()
                .is_some_and(|row| row.title() == title)
        })
        .and_downcast::<adw::ActionRow>()
        .expect("Chats row")
        .subtitle()
        .unwrap_or_default()
        .to_string()
    }

    fn hint_for_chat(&self, name: &str) -> String {
        translated_text("ZapTide will try to add “{chat}” after creating the list.")
            .replace("{chat}", name)
    }

    fn hint_for_count(&self, count: usize) -> String {
        crate::i18n::ngettext(
            "ZapTide will try to add {count} chat after creating the list.",
            "ZapTide will try to add {count} chats after creating the list.",
            count,
        )
        .replace("{count}", &count.to_string())
    }

    fn count_text(&self, count: usize) -> String {
        crate::i18n::ngettext("{count} chat selected", "{count} chats selected", count)
            .replace("{count}", &count.to_string())
    }

    fn open_chats_picker(&self) -> adw::Dialog {
        let title = translated_text("Add chats and groups");
        let name_dialog = self.window.visible_dialog().expect("name dialog");
        let row = self
            .lookup(&|w| {
                w.downcast_ref::<adw::ActionRow>()
                    .is_some_and(|row| row.title() == title)
            })
            .expect("Chats row");
        row.emit_by_name::<()>("activated", &[]);
        let check = |name: &str| {
            let picker = self.window.visible_dialog()?;
            find_mapped(picker.upcast_ref(), &|w| {
                w.downcast_ref::<gtk::CheckButton>()
                    .is_some_and(|check| check.label().is_some_and(|label| label.ends_with(name)))
            })
            .and_downcast::<gtk::CheckButton>()
        };
        wait_until("the chat picker", || {
            self.window
                .visible_dialog()
                .is_some_and(|dialog| dialog.title() == title && dialog != name_dialog)
                && check("Ana").is_some()
        });
        self.window.visible_dialog().unwrap()
    }

    fn finish_chats_picker(&self, picker: &adw::Dialog, changes: &[(&str, bool)]) {
        let name_dialog = self
            .app
            .model()
            .list_name_dialog
            .as_ref()
            .unwrap()
            .dialog
            .clone();
        let check = |name: &str| {
            find_mapped(picker.upcast_ref(), &|w| {
                w.downcast_ref::<gtk::CheckButton>()
                    .is_some_and(|check| check.label().is_some_and(|label| label.ends_with(name)))
            })
            .and_downcast::<gtk::CheckButton>()
        };
        for (name, selected) in changes {
            check(name)
                .unwrap_or_else(|| panic!("no {name} in the picker"))
                .set_active(*selected);
        }
        let done = translated_text("Done");
        find_mapped(picker.upcast_ref(), &|w| {
            w.downcast_ref::<gtk::Button>()
                .is_some_and(|button| button.label().as_deref() == Some(done.as_str()))
        })
        .and_downcast::<gtk::Button>()
        .expect("Done")
        .emit_clicked();
        wait_until("the picker closes", || {
            self.window.visible_dialog().as_ref() == Some(&name_dialog)
        });
        self.settle_ui();
    }

    fn choose_chats(&self, changes: &[(&str, bool)]) {
        let picker = self.open_chats_picker();
        self.finish_chats_picker(&picker, changes);
    }

    fn active_color(&self) -> Option<usize> {
        super::list_color_picker::color_names()
            .iter()
            .position(|name| {
                self.lookup(&|w| {
                    w.downcast_ref::<gtk::CheckButton>().is_some_and(|button| {
                        button.is_active()
                            && button.tooltip_text().as_deref() == Some(name.as_str())
                    })
                })
                .is_some()
            })
    }

    fn close_name_dialog(&self) {
        self.app
            .model()
            .list_name_dialog
            .as_ref()
            .expect("name dialog")
            .dialog
            .close();
        self.wait_for_dialog_to_close();
    }

    fn choose_color(&self, index: usize) {
        let name = super::list_color_picker::color_names()[index].clone();
        self.lookup(&|w| {
            w.downcast_ref::<gtk::CheckButton>()
                .is_some_and(|button| button.tooltip_text().as_deref() == Some(name.as_str()))
        })
        .and_downcast::<gtk::CheckButton>()
        .expect("swatch")
        .set_active(true);
        self.settle_ui();
    }

    fn drain_batches(&mut self) -> Vec<SentBatch> {
        use crate::backend::Command;
        std::iter::from_fn(|| self.commands.try_recv().ok())
            .filter_map(|command| match command {
                Command::CreateListBatch {
                    batch_id,
                    name,
                    color,
                    members,
                    results,
                } => Some(SentBatch::Create {
                    batch_id,
                    name,
                    color,
                    members,
                    results,
                }),
                Command::RenameListBatch {
                    batch_id,
                    list,
                    list_name,
                    expected_name,
                    name,
                    color,
                    results,
                } => Some(SentBatch::Rename {
                    batch_id,
                    list,
                    list_name,
                    expected_name,
                    name,
                    color,
                    results,
                }),
                Command::EditListMembersBatch {
                    batch_id,
                    list,
                    list_name,
                    add,
                    remove,
                    results,
                } => Some(SentBatch::Members {
                    batch_id,
                    list,
                    list_name,
                    add,
                    remove,
                    results,
                }),
                _ => None,
            })
            .collect()
    }

    fn next_batch(&mut self) -> SentBatch {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let mut sent = self.drain_batches();
            if !sent.is_empty() {
                assert_eq!(sent.len(), 1, "one command at a time: {sent:?}");
                return sent.remove(0);
            }
            assert!(Instant::now() < deadline, "no list batch command was sent");
            gtk::glib::MainContext::default().iteration(false);
        }
    }

    fn assert_no_batch(&mut self) {
        self.settle_ui();
        let sent = self.drain_batches();
        assert!(sent.is_empty(), "unexpected list batch commands: {sent:?}");
    }

    fn assert_flow_cleared(&self) {
        self.wait_for_dialog_to_close();
        let model = self.app.model();
        assert!(model.list_batch_pending.is_empty());
        assert!(model.list_creating.is_none());
        assert!(model.list_name_dialog.is_none());
    }

    fn wait_for_dialog_to_close(&self) {
        wait_until("the name dialog closes", || {
            self.app.model().list_name_dialog.is_none()
        });
    }

    fn close_batch_results(&self) {
        let dialog = self.window.visible_dialog().unwrap();
        let alert = dialog
            .downcast::<adw::AlertDialog>()
            .expect("results dialog");
        self.settle_ui();
        let closed = || self.window.visible_dialog().as_ref() != Some(alert.upcast_ref());
        let deadline = Instant::now() + Duration::from_secs(10);
        while !closed() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for the results dialog closes"
            );
            native_x11_input_on(self.window.upcast_ref(), self.window.upcast_ref(), "Escape");
            let retry = Instant::now() + Duration::from_millis(500);
            while !closed() && Instant::now() < retry {
                gtk::glib::MainContext::default().iteration(false);
            }
        }
    }

    fn finish(self) {
        self.window.destroy();
        drop(self.data);
    }
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_new_list_sends_members_and_color_and_reports_success() {
    use crate::model::{ListChangeKind::AddChat, list_color::LIST_COLOR_CHOICES};

    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.ChatsCreateList");
    section.open_manager();
    section.open_new_list();
    let entry = section.name_entry();
    let create = section.button("Create");
    assert_eq!(
        section.members_subtitle(),
        translated_text("No chats selected yet")
    );

    section.choose_chats(&[("Carla", true), ("Ana", true)]);
    assert_eq!(section.members_subtitle(), section.count_text(2));
    assert!(section.sees(&section.hint_for_count(2)));
    entry.set_text("Weekend plans");
    section.choose_color(5);
    wait_until("a name enables Create", || create.is_sensitive());
    create.emit_clicked();
    let SentBatch::Create {
        batch_id,
        name,
        color,
        members,
        results,
    } = section.next_batch()
    else {
        panic!("creation must send CreateListBatch");
    };
    assert_eq!(name, "Weekend plans");
    assert_eq!(color, Some(LIST_COLOR_CHOICES[5]));
    assert_eq!(members, [CHAT_ANA, CHAT_CARLA]);
    assert!(section.app.model().list_creating.is_some());
    assert!(section.batch_toast().is_none());
    wait_until("the dialog shows it is busy", || !entry.is_editable());
    assert!(section.app.model().list_name_dialog.is_some());
    assert!(section.sees(&translated_text("Creating…")));
    assert!(!section.sees(&translated_text("Renaming…")));

    let created = Some("new-list");
    results
        .send(batch_result(
            batch_id,
            created,
            crate::backend::ListBatchOperation::Create,
            confirmed(),
        ))
        .unwrap();
    results
        .send(batch_result(
            batch_id,
            created,
            member_operation(0, AddChat, CHAT_ANA),
            confirmed(),
        ))
        .unwrap();
    section.settle_ui();
    assert!(
        section.batch_toast().is_none(),
        "one member is still unresolved"
    );
    assert!(section.app.model().list_creating.is_some());

    results
        .send(batch_result(
            batch_id,
            created,
            member_operation(1, AddChat, CHAT_CARLA),
            confirmed(),
        ))
        .unwrap();
    let success = batch_message("Weekend plans", "List created.", [2, 0, 0, 0]);
    wait_until("the success message", || section.sees(&success));
    section.wait_for_dialog_to_close();
    section.assert_flow_cleared();
    section.assert_no_batch();

    section.finish();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_rename_sends_rename_before_member_differences() {
    use crate::model::ListChangeKind::{AddChat, RemoveChat};

    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.ChatsRenameThenMembers");
    section.open_manager();
    section.open_rename("weekend");
    let entry = section.name_entry();
    assert_eq!(entry.text(), "Weekend");
    assert_eq!(section.members_subtitle(), section.count_text(3));
    entry.set_text("Weekend trip");
    section.choose_chats(&[("Ana", false), ("Bruno", true)]);
    assert_eq!(section.members_subtitle(), section.count_text(3));
    let save = section.button("Save");
    wait_until("Save is enabled", || save.is_sensitive());
    save.emit_clicked();

    let SentBatch::Rename {
        batch_id,
        list,
        list_name,
        expected_name,
        name,
        color,
        results,
    } = section.next_batch()
    else {
        panic!("the rename must be sent first");
    };
    assert_eq!(
        (list.as_str(), list_name.as_str(), expected_name.as_deref()),
        ("weekend", "Weekend", Some("Weekend"))
    );
    assert_eq!((name.as_str(), color), ("Weekend trip", None));
    wait_until("the dialog shows it is busy", || !entry.is_editable());
    assert!(section.sees(&translated_text("Renaming…")));
    section.assert_no_batch();

    results
        .send(batch_result(
            batch_id,
            Some("weekend"),
            crate::backend::ListBatchOperation::Rename,
            confirmed(),
        ))
        .unwrap();
    let SentBatch::Members {
        batch_id: member_batch,
        list,
        list_name,
        add,
        remove,
        results: member_results,
    } = section.next_batch()
    else {
        panic!("members follow a confirmed rename");
    };
    assert_eq!(member_batch, batch_id);
    assert_eq!(
        (list.as_str(), list_name.as_str()),
        ("weekend", "Weekend trip")
    );
    assert_eq!(add, [CHAT_BRUNO]);
    assert_eq!(remove, [CHAT_ANA]);
    section.assert_no_batch();
    assert!(section.batch_toast().is_none());
    assert!(
        section.app.model().list_name_dialog.is_some(),
        "the dialog stays until the members settle"
    );

    member_results
        .send(batch_result(
            batch_id,
            Some("weekend"),
            member_operation(0, AddChat, CHAT_BRUNO),
            confirmed(),
        ))
        .unwrap();
    member_results
        .send(batch_result(
            batch_id,
            Some("weekend"),
            member_operation(0, RemoveChat, CHAT_ANA),
            confirmed(),
        ))
        .unwrap();
    let success = batch_message("Weekend trip", "List name and color updated.", [2, 0, 0, 0]);
    wait_until("the success message", || section.sees(&success));
    section.wait_for_dialog_to_close();
    section.assert_flow_cleared();
    section.assert_no_batch();
    section.finish();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_members_only_edit_sends_no_rename() {
    use crate::model::ListChangeKind::{AddChat, RemoveChat};

    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.ChatsMembersOnly");
    section.open_manager();
    section.open_rename("weekend");
    let save = section.button("Save");
    assert!(!save.is_sensitive());
    section.choose_chats(&[("Carla", false), ("Bruno", true)]);
    wait_until("a selection change enables Save", || save.is_sensitive());
    save.emit_clicked();

    let SentBatch::Members {
        batch_id,
        list,
        list_name,
        add,
        remove,
        results,
    } = section.next_batch()
    else {
        panic!("a members-only edit must not rename");
    };
    assert_eq!((list.as_str(), list_name.as_str()), ("weekend", "Weekend"));
    assert_eq!(add, [CHAT_BRUNO]);
    assert_eq!(remove, [CHAT_CARLA]);
    section.assert_no_batch();
    assert!(section.batch_toast().is_none());
    assert!(section.sees(&translated_text("Saving…")));
    assert!(!section.sees(&translated_text("Renaming…")));

    results
        .send(batch_result(
            batch_id,
            Some("weekend"),
            member_operation(0, AddChat, CHAT_BRUNO),
            confirmed(),
        ))
        .unwrap();
    results
        .send(batch_result(
            batch_id,
            Some("weekend"),
            member_operation(0, RemoveChat, CHAT_CARLA),
            confirmed(),
        ))
        .unwrap();
    let details = batch_message("Weekend", "", [2, 0, 0, 0]);
    let details = details.split_once(':').unwrap().1.trim().to_owned();
    wait_until("the member result is reported", || {
        section
            .batch_toast()
            .is_some_and(|toast| toast.contains(&details))
    });
    let toast = section.batch_toast().unwrap();
    assert!(toast.contains("Weekend"));
    for definition in [
        "List name and color updated.",
        "The change was rejected. Check the name and color, then try again.",
        "List created.",
    ] {
        assert!(!toast.contains(&translated_text(definition)), "{toast}");
    }
    section.wait_for_dialog_to_close();
    section.assert_flow_cleared();
    section.assert_no_batch();
    section.finish();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_picker_changes_merge_with_catalog_during_failure_recovery() {
    use crate::{
        backend::ListBatchStatus::Settled,
        model::{
            ListChangeKind::{AddChat, RemoveChat},
            ListChangeOutcome::Rejected,
        },
    };
    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.ChatsPickerCatalogRace");
    section.open_manager();
    section.open_rename("weekend");
    section.choose_chats(&[("Carla", false)]);
    section.button("Save").emit_clicked();
    let SentBatch::Members {
        batch_id, results, ..
    } = section.next_batch()
    else {
        panic!("initial members batch");
    };
    results
        .send(batch_result(
            batch_id,
            Some("weekend"),
            member_operation(0, RemoveChat, CHAT_CARLA),
            Settled(Rejected),
        ))
        .unwrap();
    wait_until("failure is shown inline", || {
        section.sees(&batch_message("Weekend", "", [0, 1, 0, 0]))
    });
    section.close_batch_results();

    let picker = section.open_chats_picker();
    let picker_check = |name: &str| {
        find_mapped(picker.upcast_ref(), &|w| {
            w.downcast_ref::<gtk::CheckButton>()
                .is_some_and(|check| check.label().is_some_and(|label| label.ends_with(name)))
        })
        .and_downcast::<gtk::CheckButton>()
        .unwrap()
    };
    picker_check("Bruno").set_active(true);
    section.deliver(ChatsSection::catalog_with_weekend(&[
        CHAT_CARLA,
        CHAT_HIDDEN,
    ]));
    wait_until("external removal is synchronized", || {
        section
            .app
            .model()
            .custom_lists
            .as_ref()
            .is_some_and(|lists| !lists[0].members.contains(CHAT_ANA))
    });
    assert!(
        !picker_check("Ana").is_active(),
        "untouched checkbox follows catalog"
    );
    assert!(
        picker_check("Bruno").is_active(),
        "local selection is retained"
    );
    let count = find_mapped(picker.upcast_ref(), &|w| {
        w.has_css_class("zaptide-list-selection-count")
    })
    .and_downcast::<gtk::Label>()
    .unwrap();
    assert_eq!(
        count.text(),
        section.count_text(3),
        "count includes hidden members"
    );
    section.finish_chats_picker(&picker, &[]);
    assert_eq!(section.members_subtitle(), section.count_text(3));
    section.deliver(ChatsSection::catalog_with_weekend(&[CHAT_HIDDEN]));
    wait_until("catalog changes after Done", || {
        section
            .app
            .model()
            .custom_lists
            .as_ref()
            .is_some_and(|lists| !lists[0].members.contains(CHAT_CARLA))
    });
    assert_eq!(
        section.members_subtitle(),
        section.count_text(2),
        "base remains synchronized after Done"
    );
    section.button("Save").emit_clicked();
    let SentBatch::Members {
        batch_id,
        add,
        remove,
        results,
        ..
    } = section.next_batch()
    else {
        panic!("retry sends members");
    };
    assert_eq!(add, [CHAT_BRUNO], "untouched Ana must not be re-added");
    assert!(remove.is_empty(), "no unrelated removals");
    results
        .send(batch_result(
            batch_id,
            Some("weekend"),
            member_operation(0, AddChat, CHAT_BRUNO),
            Settled(Rejected),
        ))
        .unwrap();
    wait_until("retry failure is shown inline", || {
        section.sees(&batch_message("Weekend", "", [0, 1, 0, 0]))
    });
    section.close_batch_results();

    section.deliver(ChatsSection::catalog_with_weekend(&[
        CHAT_BRUNO,
        CHAT_CARLA,
        CHAT_HIDDEN,
    ]));
    wait_until("external addition is synchronized", || {
        section.members_subtitle() == section.count_text(3)
    });
    let picker = section.open_chats_picker();
    section.deliver(ChatsSection::catalog_with_weekend(&[
        CHAT_ANA,
        CHAT_BRUNO,
        CHAT_CARLA,
        CHAT_HIDDEN,
    ]));
    wait_until("Ana is externally added", || {
        section
            .app
            .model()
            .custom_lists
            .as_ref()
            .is_some_and(|lists| lists[0].members.contains(CHAT_ANA))
    });
    section.finish_chats_picker(&picker, &[("Bruno", false)]);
    assert_eq!(section.members_subtitle(), section.count_text(3));
    section.button("Save").emit_clicked();
    let SentBatch::Members {
        batch_id,
        add,
        remove,
        results,
        ..
    } = section.next_batch()
    else {
        panic!("opposite retry sends members");
    };
    assert!(add.is_empty(), "no unrelated additions");
    assert_eq!(remove, [CHAT_BRUNO], "untouched Ana must not be removed");
    results
        .send(batch_result(
            batch_id,
            Some("weekend"),
            member_operation(0, RemoveChat, CHAT_BRUNO),
            Settled(Rejected),
        ))
        .unwrap();
    wait_until("second retry failure is shown inline", || {
        section.app.model().list_batch_pending.is_empty()
    });
    section.close_batch_results();
    section.assert_no_batch();

    let picker = section.open_chats_picker();
    let ana = find_mapped(picker.upcast_ref(), &|w| {
        w.downcast_ref::<gtk::CheckButton>()
            .is_some_and(|check| check.label().is_some_and(|label| label.ends_with("Ana")))
    })
    .and_downcast::<gtk::CheckButton>()
    .unwrap();
    assert!(ana.is_active());
    section.deliver(ChatsSection::catalog_with_weekend(&[
        CHAT_BRUNO,
        CHAT_CARLA,
        CHAT_HIDDEN,
    ]));
    wait_until("Ana is removed again externally", || {
        section
            .app
            .model()
            .custom_lists
            .as_ref()
            .is_some_and(|lists| !lists[0].members.contains(CHAT_ANA))
    });
    ana.set_active(false);
    section.finish_chats_picker(&picker, &[("Ana", true)]);
    section.button("Save").emit_clicked();
    let SentBatch::Members {
        batch_id,
        add,
        remove,
        results,
        ..
    } = section.next_batch()
    else {
        panic!("an explicit choice sends members");
    };
    assert_eq!(add, [CHAT_ANA], "an explicit final selection is preserved");
    assert!(remove.is_empty());
    results
        .send(batch_result(
            batch_id,
            Some("weekend"),
            member_operation(0, AddChat, CHAT_ANA),
            Settled(Rejected),
        ))
        .unwrap();
    wait_until("explicit retry settles", || {
        section.app.model().list_batch_pending.is_empty()
    });
    section.close_batch_results();

    let picker = section.open_chats_picker();
    let stale_parent = section
        .app
        .model()
        .list_name_dialog
        .as_ref()
        .unwrap()
        .dialog
        .downgrade();
    let (second, mut commands) = {
        let mut state = section.app.state().get_mut();
        let model = &mut state.model;
        let id = model.registry.add();
        let mut session = super::accounts::AccountSession::detached_for_tests(id);
        session.dirs = AppDirs::under(&section.data.path().join("picker-second"));
        session.dirs.ensure().unwrap();
        session.link = LinkStatus::Connected;
        let commands = session.backend.as_mut().unwrap().capture_commands();
        model.accounts.insert(id, session);
        (id, commands)
    };
    section.app.emit(Input::SwitchAccount(second));
    wait_until("account switch closes stale dialogs", || {
        section.app.model().active_account == second
            && section.app.model().list_name_dialog.is_none()
    });
    let done = translated_text("Done");
    if let Some(button) = find_mapped(picker.upcast_ref(), &|w| {
        w.downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.label().as_deref() == Some(done.as_str()))
    })
    .and_downcast::<gtk::Button>()
    {
        button.emit_clicked();
    }
    section.app.emit(Input::ListNameAction(
        stale_parent.into(),
        super::list_name_dialog::ListNameAction::ApplyMembers(vec![(CHAT_ANA.into(), true)]),
    ));
    section.settle_ui();
    assert!(
        !std::iter::from_fn(|| commands.try_recv().ok()).any(|command| matches!(
            command,
            crate::backend::Command::EditListMembersBatch { .. }
                | crate::backend::Command::RenameListBatch { .. }
                | crate::backend::Command::CreateListBatch { .. }
        ))
    );
    section.assert_no_batch();
    section.finish();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_confirmed_rename_recovers_failed_members_without_renaming_again() {
    use crate::{
        backend::{ListBatchOperation::Rename, ListBatchStatus::Settled},
        model::{
            ListChangeKind::{AddChat, RemoveChat},
            ListChangeOutcome::Rejected,
            list_color::LIST_COLOR_CHOICES,
        },
    };

    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.ChatsRenameRecovery");
    section.open_manager();
    section.open_rename("weekend");
    let entry = section.name_entry();
    entry.set_text("Weekend trip");
    section.choose_color(5);
    section.choose_chats(&[("Bruno", true), ("Ana", false)]);
    section.button("Save").emit_clicked();
    let SentBatch::Rename {
        batch_id,
        color,
        results,
        ..
    } = section.next_batch()
    else {
        panic!("rename batch");
    };
    assert_eq!(color, Some(LIST_COLOR_CHOICES[5]));
    results
        .send(batch_result(batch_id, Some("weekend"), Rename, confirmed()))
        .unwrap();
    let SentBatch::Members { results, .. } = section.next_batch() else {
        panic!("members follow confirmed rename");
    };
    let Event::CustomLists(Some(mut lists)) =
        ChatsSection::catalog_with_weekend(&[CHAT_CARLA, CHAT_HIDDEN])
    else {
        unreachable!()
    };
    lists[0].name = Some("Weekend trip".into());
    lists[0].color = Some(LIST_COLOR_CHOICES[5]);
    section.deliver(Event::CustomLists(Some(lists)));
    wait_until("confirmed catalog is synchronized", || {
        section
            .app
            .model()
            .custom_lists
            .as_ref()
            .is_some_and(|lists| {
                lists[0].name.as_deref() == Some("Weekend trip")
                    && !lists[0].members.contains(CHAT_ANA)
            })
    });
    for (operation, status) in [
        (member_operation(0, AddChat, CHAT_BRUNO), Settled(Rejected)),
        (member_operation(0, RemoveChat, CHAT_ANA), confirmed()),
    ] {
        results
            .send(batch_result(batch_id, Some("weekend"), operation, status))
            .unwrap();
    }
    wait_until("the batch settles", || {
        section.app.model().list_batch_pending.is_empty()
    });
    section.settle_ui();
    assert!(
        section.app.model().list_name_dialog.is_some(),
        "a failed member must not close the dialog after a confirmed rename"
    );
    assert_eq!(entry.text(), "Weekend trip");
    assert_eq!(section.active_color(), Some(5));
    assert_eq!(section.members_subtitle(), section.count_text(2));
    let failure = batch_message("Weekend trip", "List name and color updated.", [1, 1, 0, 0]);
    assert!(section.sees(&failure));
    assert!(!section.button("Save").is_sensitive());
    section.assert_no_batch();
    section.close_batch_results();
    section.choose_chats(&[("Bruno", true)]);
    section.button("Save").emit_clicked();
    let SentBatch::Members {
        batch_id: retry,
        list_name,
        add,
        remove,
        results,
        ..
    } = section.next_batch()
    else {
        panic!("retry must not repeat the confirmed rename");
    };
    assert_ne!(retry, batch_id);
    assert_eq!(list_name, "Weekend trip");
    assert_eq!(add, [CHAT_BRUNO]);
    assert!(remove.is_empty());
    results
        .send(batch_result(
            retry,
            Some("weekend"),
            member_operation(0, AddChat, CHAT_BRUNO),
            confirmed(),
        ))
        .unwrap();
    section.assert_flow_cleared();
    section.assert_no_batch();
    section.open_rename("weekend");
    section.name_entry().set_text("Another trip");
    section.choose_chats(&[("Bruno", true), ("Carla", false)]);
    section.button("Save").emit_clicked();
    let SentBatch::Rename {
        batch_id, results, ..
    } = section.next_batch()
    else {
        panic!("second rename batch");
    };
    results
        .send(batch_result(batch_id, Some("weekend"), Rename, confirmed()))
        .unwrap();
    let SentBatch::Members { results, .. } = section.next_batch() else {
        panic!("members follow confirmed rename");
    };
    for (operation, status) in [
        (member_operation(0, AddChat, CHAT_BRUNO), Settled(Rejected)),
        (
            member_operation(0, RemoveChat, CHAT_CARLA),
            crate::backend::ListBatchStatus::Unconfirmed,
        ),
    ] {
        results
            .send(batch_result(batch_id, Some("weekend"), operation, status))
            .unwrap();
    }
    let warning = batch_message("Another trip", "List name and color updated.", [0, 1, 0, 1]);
    wait_until("an uncertain member closes with a warning", || {
        section.sees(&warning)
    });
    section.assert_flow_cleared();
    section.assert_no_batch();
    section.finish();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_partial_failure_is_honest_and_never_retried() {
    use crate::{
        backend::ListBatchStatus::{NotAttempted, Settled},
        model::{
            ListChangeKind::{AddChat, RemoveChat},
            ListChangeOutcome::Rejected,
        },
    };

    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.ChatsPartialFailure");
    section.open_manager();
    section.open_rename("weekend");
    section.choose_chats(&[("Bruno", true), ("Ana", false), ("Carla", false)]);
    let save = section.button("Save");
    wait_until("a selection change enables Save", || save.is_sensitive());
    save.emit_clicked();
    let SentBatch::Members {
        batch_id,
        add,
        remove,
        results,
        ..
    } = section.next_batch()
    else {
        panic!("members batch");
    };
    assert_eq!(
        (add.as_slice(), remove.as_slice()),
        (
            &[CHAT_BRUNO.to_owned()][..],
            &[CHAT_ANA.to_owned(), CHAT_CARLA.to_owned()][..]
        )
    );
    for (operation, status) in [
        (member_operation(0, AddChat, CHAT_BRUNO), confirmed()),
        (member_operation(0, RemoveChat, CHAT_ANA), Settled(Rejected)),
        (member_operation(1, RemoveChat, CHAT_CARLA), NotAttempted),
    ] {
        results
            .send(batch_result(batch_id, Some("weekend"), operation, status))
            .unwrap();
    }
    let details = batch_message("Weekend", "", [1, 1, 1, 0]);
    wait_until("the partial failure is reported in the dialog", || {
        section
            .lookup(&|w| {
                w.downcast_ref::<gtk::Label>()
                    .is_some_and(|label| label.text().contains(&details))
            })
            .is_some()
    });
    let result_text = [
        translated_text("Could not remove “{chat}”.").replace(
            "{chat}",
            &translated_text("Chat {number}").replace("{number}", "1"),
        ),
        translated_text("Added “{chat}”.").replace(
            "{chat}",
            &translated_text("Chat {number}").replace("{number}", "2"),
        ),
        translated_text("Removing “{chat}” was not attempted.").replace(
            "{chat}",
            &translated_text("Chat {number}").replace("{number}", "3"),
        ),
    ]
    .join("\n");
    wait_until("the read-only results are visible", || {
        section.sees(&result_text)
    });
    let results_dialog = section.window.visible_dialog().unwrap();
    assert!(
        find_mapped(results_dialog.upcast_ref(), &|widget| {
            widget.is::<gtk::CheckButton>() || widget.is::<gtk::Entry>()
        })
        .is_none()
    );
    assert!(!result_text.contains(CHAT_ANA));
    assert!(!result_text.contains(CHAT_BRUNO));
    assert!(!result_text.contains(CHAT_CARLA));
    section.close_batch_results();
    assert!(section.batch_toast().is_none(), "the dialog says it inline");
    assert!(
        section.app.model().list_name_dialog.is_some(),
        "a definitive failure keeps the dialog open"
    );
    assert!(section.name_entry().is_editable());
    for definition in ["List name and color updated.", "List created."] {
        assert!(!details.contains(&translated_text(definition)), "{details}");
    }
    section.assert_no_batch();

    section.deliver(ChatsSection::catalog_with_weekend(&[
        CHAT_ANA,
        CHAT_BRUNO,
        CHAT_CARLA,
        CHAT_HIDDEN,
    ]));
    wait_until("the selection is rebuilt from the synced list", || {
        section.members_subtitle() == section.count_text(4)
    });
    assert!(
        !save.is_sensitive(),
        "the rebuilt selection matches the list: nothing is retried by itself"
    );
    section.assert_no_batch();

    section.choose_chats(&[("Ana", false)]);
    wait_until("a new change enables Save", || save.is_sensitive());
    save.emit_clicked();
    let SentBatch::Members {
        batch_id: retry,
        add,
        remove,
        results,
        ..
    } = section.next_batch()
    else {
        panic!("a retry is a new request chosen by the person");
    };
    assert_ne!(retry, batch_id);
    assert_eq!(
        (add.as_slice(), remove.as_slice()),
        (&[][..], &[CHAT_ANA.to_owned()][..])
    );
    results
        .send(batch_result(
            retry,
            Some("weekend"),
            member_operation(0, RemoveChat, CHAT_ANA),
            confirmed(),
        ))
        .unwrap();
    let updated = batch_message("Weekend", "", [1, 0, 0, 0]);
    wait_until("the retry is reported", || {
        section.batch_toast().as_deref() == Some(updated.as_str())
    });
    section.wait_for_dialog_to_close();
    section.assert_flow_cleared();
    section.assert_no_batch();

    section.open_new_list();
    section.name_entry().set_text("Friends");
    section.choose_chats(&[("Ana", true), ("Bruno", true)]);
    section.button("Create").emit_clicked();
    let SentBatch::Create {
        batch_id, results, ..
    } = section.next_batch()
    else {
        panic!("creation batch");
    };
    for (operation, status) in [
        (crate::backend::ListBatchOperation::Create, confirmed()),
        (member_operation(0, AddChat, CHAT_ANA), Settled(Rejected)),
        (member_operation(1, AddChat, CHAT_BRUNO), NotAttempted),
    ] {
        results
            .send(batch_result(batch_id, Some("friends"), operation, status))
            .unwrap();
    }
    let partial = batch_message("Friends", "List created.", [0, 1, 1, 0]);
    wait_until("the partial creation is reported", || {
        section.sees(&partial)
    });
    assert!(
        section.sees(
            &[
                translated_text("Could not add “{chat}”.").replace(
                    "{chat}",
                    &translated_text("Chat {number}").replace("{number}", "1")
                ),
                translated_text("Adding “{chat}” was not attempted.").replace(
                    "{chat}",
                    &translated_text("Chat {number}").replace("{number}", "2")
                ),
            ]
            .join("\n")
        )
    );
    assert!(!section.sees(&batch_message("Friends", "List created.", [2, 0, 0, 0])));
    section.close_batch_results();
    section.wait_for_dialog_to_close();
    section.assert_flow_cleared();
    section.assert_no_batch();
    section.finish();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_reopens_retained_batch_results_without_sending_commands() {
    use crate::{backend::ListBatchStatus::Unconfirmed, model::ListChangeKind::AddChat};

    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.RetainedBatchResults");
    section.open_manager();
    section.open_new_list();
    section.name_entry().set_text("Friends");
    section.choose_chats(&[("Ana", true)]);
    section.button("Create").emit_clicked();
    let SentBatch::Create {
        batch_id, results, ..
    } = section.next_batch()
    else {
        panic!("creation batch");
    };
    for (operation, status) in [
        (crate::backend::ListBatchOperation::Create, confirmed()),
        (member_operation(0, AddChat, CHAT_ANA), Unconfirmed),
    ] {
        results
            .send(batch_result(batch_id, Some("friends"), operation, status))
            .unwrap();
    }
    let message = batch_message("Friends", "List created.", [0, 0, 0, 1]);
    wait_until("the partial result is shown", || section.sees(&message));
    section.close_batch_results();
    section.assert_no_batch();
    for _ in 0..2 {
        section.button("View Last Results").emit_clicked();
        wait_until("retained results are shown", || {
            section.sees(
                &translated_text("Adding “{chat}” was not confirmed.").replace(
                    "{chat}",
                    &translated_text("{label}: {name}")
                        .replace(
                            "{label}",
                            &translated_text("Chat {number}").replace("{number}", "1"),
                        )
                        .replace("{name}", "Ana"),
                ),
            )
        });
        section.close_batch_results();
        section.settle_ui();
        assert!(
            section.commands.try_recv().is_err(),
            "viewing results sent a command"
        );
    }
    section.finish();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_results_keep_original_selection_after_editor_closes() {
    use crate::{backend::ListBatchStatus::Unconfirmed, model::ListChangeKind::AddChat};

    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.RetainedSelection");
    section.open_manager();
    section.open_new_list();
    section.name_entry().set_text("Friends");
    section.choose_chats(&[("Ana", true), ("Bruno", true)]);
    section.button("Create").emit_clicked();
    let SentBatch::Create {
        batch_id, results, ..
    } = section.next_batch()
    else {
        panic!("creation batch");
    };
    section.close_name_dialog();
    for (operation, status) in [
        (crate::backend::ListBatchOperation::Create, confirmed()),
        (member_operation(0, AddChat, CHAT_ANA), Unconfirmed),
        (member_operation(1, AddChat, CHAT_BRUNO), confirmed()),
    ] {
        results
            .send(batch_result(batch_id, Some("friends"), operation, status))
            .unwrap();
    }
    let message = batch_message("Friends", "List created.", [1, 0, 0, 1]);
    wait_until("the partial result is shown", || section.sees(&message));
    section.close_batch_results();
    section.assert_no_batch();
    section.button("View Last Results").emit_clicked();
    wait_until("the original selection is identified", || {
        section.sees(&format!(
            "{}\n{}",
            unconfirmed_add(1, "Ana"),
            chat_result("Added “{chat}”.", 2, "Bruno")
        ))
    });
    section.close_batch_results();
    section.settle_ui();
    assert!(
        section.commands.try_recv().is_err(),
        "viewing results sent a command"
    );
    section.finish();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_pages_and_discards_retained_results_with_keyboard() {
    use crate::model::batch_chat_results::{BatchChatResults, Operation, Outcome};

    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.ResultsPages");
    let ids: Vec<String> = (1..=25).map(|i| format!("synthetic-{i}@lid")).collect();
    let account = section.app.model().active_account;
    let mut results = BatchChatResults::new(account, 17, ids.clone());
    results.set_presentations((1..=25).map(|i| Some(format!("Person {i}"))).collect());
    for id in &ids {
        assert!(results.record(account, 17, id, Operation::Add, Outcome::Unconfirmed));
    }
    assert!(
        section
            .app
            .state()
            .get_mut()
            .model
            .list_batch_completed
            .retain(results)
    );
    section.open_manager();
    section.assert_no_batch();
    section.button("View Last Results").emit_clicked();
    wait_until("first page", || {
        section.sees(&unconfirmed_add(1, "Person 1"))
    });
    assert!(!section.sees(&unconfirmed_add(21, "Person 21")));
    let next = section.button("Next Page");
    assert!(next.grab_focus());
    native_x11_input_on(
        section.window.upcast_ref(),
        section.window.upcast_ref(),
        "Return",
    );
    wait_until("second page", || {
        section.sees(&unconfirmed_add(21, "Person 21"))
    });
    assert!(
        section
            .lookup(&|widget| {
                widget
                    .downcast_ref::<gtk::Label>()
                    .is_some_and(|label| label.text().contains(&unconfirmed_add(25, "Person 25")))
            })
            .is_some()
    );
    section.button("Previous Page").emit_clicked();
    wait_until("first page again", || {
        section.sees(&unconfirmed_add(1, "Person 1"))
    });
    section.button("Discard Results").emit_clicked();
    wait_until("results discarded", || {
        section
            .app
            .model()
            .list_batch_completed
            .latest_with_attention(&account)
            .is_none()
    });
    section.settle_ui();
    assert!(
        section.commands.try_recv().is_err(),
        "viewing results sent a command"
    );
    section.finish();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_switch_account_closes_and_discards_retained_results() {
    use crate::model::batch_chat_results::{BatchChatResults, Operation, Outcome};

    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.ResultsAccount");
    let first = section.app.model().active_account;
    let mut results = BatchChatResults::new(first, 17, [CHAT_ANA]);
    results.set_presentations(vec![Some("Ana".into())]);
    assert!(results.record(first, 17, CHAT_ANA, Operation::Add, Outcome::Unconfirmed));
    assert!(
        section
            .app
            .state()
            .get_mut()
            .model
            .list_batch_completed
            .retain(results)
    );
    section.open_manager();
    section.button("View Last Results").emit_clicked();
    wait_until("results are visible", || {
        section.sees(&unconfirmed_add(1, "Ana"))
    });
    section.assert_no_batch();
    let second = {
        let mut state = section.app.state().get_mut();
        let model = &mut state.model;
        let id = model.registry.add();
        let mut session = super::accounts::AccountSession::detached_for_tests(id);
        session.dirs = AppDirs::under(&section.data.path().join("second"));
        session.dirs.ensure().unwrap();
        session.link = LinkStatus::Connected;
        model.accounts.insert(id, session);
        id
    };
    section.app.emit(Input::SwitchAccount(second));
    wait_until("account changed and results closed", || {
        let model = section.app.model();
        model.active_account == second
            && model.list_manager.is_none()
            && model
                .list_batch_completed
                .latest_with_attention(&first)
                .is_none()
            && section.window.visible_dialog().is_none()
    });
    let parent: gtk::Widget = section.window.clone().upcast();
    section.app.emit(Input::ListResultsAction(
        first,
        parent.downgrade().into(),
        list_manager::ListResultsAction::View(17, 0),
    ));
    section.settle_ui();
    assert!(section.window.visible_dialog().is_none());
    section.app.emit(Input::SwitchAccount(first));
    wait_until("old results stay discarded", || {
        let model = section.app.model();
        model.active_account == first
            && model
                .list_batch_completed
                .latest_with_attention(&first)
                .is_none()
    });
    section.finish();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_large_batch_limits_initial_alert_and_reopens_all_results() {
    use crate::{backend::ListBatchStatus::Unconfirmed, model::ListChangeKind::AddChat};

    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.LargeBatchPreview");
    let mut chats = vec![crate::model::Chat::new(CHAT_ANA.into(), "Ana".into())];
    let names: Vec<String> = (1..=24).map(|i| format!("Person {i:02}")).collect();
    chats.extend(names.iter().enumerate().map(|(i, name)| {
        crate::model::Chat::new(format!("synthetic-{}@lid", i + 1), name.clone())
    }));
    section.deliver(Event::Chats(chats));
    wait_until("synthetic chats", || {
        section.app.model().chat_snapshots.len() == 25
    });
    section.open_manager();
    section.open_new_list();
    section.name_entry().set_text("Large");
    let mut selection = vec![("Ana", true)];
    selection.extend(names.iter().map(|name| (name.as_str(), true)));
    section.choose_chats(&selection);
    section.button("Create").emit_clicked();
    let SentBatch::Create {
        batch_id,
        members,
        results,
        ..
    } = section.next_batch()
    else {
        panic!("creation batch");
    };
    assert_eq!(members.len(), 25);
    results
        .send(batch_result(
            batch_id,
            Some("large"),
            crate::backend::ListBatchOperation::Create,
            confirmed(),
        ))
        .unwrap();
    for (index, chat) in members.iter().enumerate() {
        results
            .send(batch_result(
                batch_id,
                Some("large"),
                member_operation(index, AddChat, chat),
                Unconfirmed,
            ))
            .unwrap();
    }
    let window = section.window.clone();
    let preview = |text: &str| {
        find_mapped(window.upcast_ref(), &|widget| {
            widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text().contains(text))
        })
        .is_some()
    };
    wait_until("omitted result count", || {
        preview(
            &crate::i18n::ngettext(
                "{count} more result. Select View Results to see all results.",
                "{count} more results. Select View Results to see all results.",
                5,
            )
            .replace("{count}", "5"),
        )
    });
    assert!(preview(
        &translated_text("Chat {number}").replace("{number}", "20")
    ));
    assert!(!preview(
        &translated_text("Chat {number}").replace("{number}", "21")
    ));
    let account = section.app.model().active_account;
    let newer_id = batch_id + 1;
    let mut newer =
        crate::model::batch_chat_results::BatchChatResults::new(account, newer_id, ["other@lid"]);
    newer.set_presentations(vec![Some("Other batch".into())]);
    assert!(newer.record(
        account,
        newer_id,
        "other@lid",
        crate::model::batch_chat_results::Operation::Add,
        crate::model::batch_chat_results::Outcome::Unconfirmed,
    ));
    assert!(
        section
            .app
            .state()
            .get_mut()
            .model
            .list_batch_completed
            .retain(newer)
    );
    section.assert_no_batch();
    section.button("View Results").emit_clicked();
    wait_until("next page available", || {
        section
            .lookup(&|widget| {
                widget.downcast_ref::<gtk::Button>().is_some_and(|button| {
                    button.label().as_deref() == Some(translated_text("Next Page").as_str())
                })
            })
            .is_some()
    });
    section.button("Next Page").emit_clicked();
    wait_until("last result on second page", || {
        preview(&translated_text("Chat {number}").replace("{number}", "25"))
    });
    assert!(!preview("Other batch"));
    section.close_batch_results();
    section.settle_ui();
    assert!(section.commands.try_recv().is_err());
    section.finish();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_preview_opens_its_own_completed_batch_after_another_finishes() {
    use crate::{backend::ListBatchStatus::Unconfirmed, model::ListChangeKind::AddChat};

    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.ConcurrentBatchPreviews");
    section.open_manager();
    section.open_new_list();
    section.name_entry().set_text("Alpha");
    section.choose_chats(&[("Ana", true)]);
    section.button("Create").emit_clicked();
    let SentBatch::Create {
        batch_id: a,
        results: a_results,
        ..
    } = section.next_batch()
    else {
        panic!("creation batch");
    };
    section.close_name_dialog();
    section.open_rename("weekend");
    section.choose_chats(&[("Bruno", true)]);
    section.button("Save").emit_clicked();
    let SentBatch::Members {
        batch_id: b,
        results: b_results,
        ..
    } = section.next_batch()
    else {
        panic!("members batch");
    };
    section.close_name_dialog();
    for (operation, status) in [
        (crate::backend::ListBatchOperation::Create, confirmed()),
        (member_operation(0, AddChat, CHAT_ANA), Unconfirmed),
    ] {
        a_results
            .send(batch_result(a, Some("alpha"), operation, status))
            .unwrap();
    }
    let a_message = batch_message("Alpha", "List created.", [0, 0, 0, 1]);
    wait_until("first preview", || section.sees(&a_message));
    b_results
        .send(batch_result(
            b,
            Some("weekend"),
            member_operation(0, AddChat, CHAT_BRUNO),
            Unconfirmed,
        ))
        .unwrap();
    let b_message = batch_message("Weekend", "", [0, 0, 0, 1]);
    wait_until("second preview", || section.sees(&b_message));
    section.close_batch_results();
    wait_until("first preview returns", || section.sees(&a_message));
    section.assert_no_batch();
    section.button("View Results").emit_clicked();
    wait_until("first batch details", || {
        section.sees(&unconfirmed_add(1, "Ana"))
    });
    assert!(!section.sees(&unconfirmed_add(2, "Bruno")));
    section.close_batch_results();
    section.settle_ui();
    assert!(section.commands.try_recv().is_err());
    section.finish();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_successful_batches_do_not_retain_results() {
    use crate::model::ListChangeKind::AddChat;

    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.SuccessfulBatchRetention");
    section.open_manager();
    let account = section.app.model().active_account;
    section.open_new_list();
    section.name_entry().set_text("Friends");
    section.choose_chats(&[("Ana", true)]);
    section.button("Create").emit_clicked();
    let SentBatch::Create {
        batch_id, results, ..
    } = section.next_batch()
    else {
        panic!("creation batch");
    };
    for operation in [
        crate::backend::ListBatchOperation::Create,
        member_operation(0, AddChat, CHAT_ANA),
    ] {
        results
            .send(batch_result(
                batch_id,
                Some("friends"),
                operation,
                confirmed(),
            ))
            .unwrap();
    }
    section.wait_for_dialog_to_close();
    assert!(
        section
            .app
            .model()
            .list_batch_completed
            .rows(&account, batch_id, 0, 1)
            .is_none()
    );
    section.open_new_list();
    section.name_entry().set_text("Empty");
    section.button("Create").emit_clicked();
    let SentBatch::Create {
        batch_id, results, ..
    } = section.next_batch()
    else {
        panic!("empty creation batch");
    };
    results
        .send(batch_result(
            batch_id,
            Some("empty"),
            crate::backend::ListBatchOperation::Create,
            confirmed(),
        ))
        .unwrap();
    section.wait_for_dialog_to_close();
    assert!(
        section
            .app
            .model()
            .list_batch_completed
            .rows(&account, batch_id, 0, 1)
            .is_none()
    );
    section.assert_no_batch();
    section.finish();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_members_edit_with_an_unconfirmed_write_closes_with_a_warning() {
    use crate::{
        backend::ListBatchStatus::{Settled, Unconfirmed},
        model::{
            ListChangeKind::{AddChat, RemoveChat},
            ListChangeOutcome::Rejected,
        },
    };

    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.ChatsMembersUnconfirmed");
    section.open_manager();
    section.open_rename("weekend");
    section.choose_chats(&[("Bruno", true), ("Ana", false)]);
    section.button("Save").emit_clicked();
    let SentBatch::Members {
        batch_id, results, ..
    } = section.next_batch()
    else {
        panic!("members batch");
    };
    for (operation, status) in [
        (member_operation(0, AddChat, CHAT_BRUNO), Settled(Rejected)),
        (member_operation(0, RemoveChat, CHAT_ANA), Unconfirmed),
    ] {
        results
            .send(batch_result(batch_id, Some("weekend"), operation, status))
            .unwrap();
    }
    let warning = batch_message("Weekend", "", [0, 1, 0, 1]);
    wait_until("the warning is shown", || section.sees(&warning));
    assert!(
        section.sees(
            &[
                translated_text("Removing “{chat}” was not confirmed.").replace(
                    "{chat}",
                    &translated_text("Chat {number}").replace("{number}", "1")
                ),
                translated_text("Could not add “{chat}”.").replace(
                    "{chat}",
                    &translated_text("Chat {number}").replace("{number}", "2")
                ),
            ]
            .join("\n")
        )
    );
    section.close_batch_results();
    section.wait_for_dialog_to_close();
    section.assert_flow_cleared();
    section.assert_no_batch();
    section.finish();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_failed_creation_keeps_the_draft_and_can_be_retried() {
    use crate::{
        backend::{
            ListBatchOperation::Create,
            ListBatchStatus::{NotAttempted, Settled},
        },
        model::{
            ListChangeKind::AddChat, ListChangeOutcome::Rejected, list_color::LIST_COLOR_CHOICES,
        },
    };

    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.ChatsFailedCreation");
    section.open_manager();
    section.open_new_list();
    let entry = section.name_entry();
    let create = section.button("Create");
    section.choose_chats(&[("Ana", true), ("Carla", true)]);
    entry.set_text("Weekend plans");
    section.choose_color(5);
    wait_until("a name enables Create", || create.is_sensitive());
    create.emit_clicked();
    let SentBatch::Create {
        batch_id, results, ..
    } = section.next_batch()
    else {
        panic!("creation batch");
    };
    wait_until("the dialog shows it is busy", || !entry.is_editable());
    assert!(!create.is_sensitive());
    assert!(section.sees(&translated_text("Creating…")));

    for (operation, status) in [
        (Create, Settled(Rejected)),
        (member_operation(0, AddChat, CHAT_ANA), NotAttempted),
        (member_operation(1, AddChat, CHAT_CARLA), NotAttempted),
    ] {
        results
            .send(batch_result(batch_id, None, operation, status))
            .unwrap();
    }
    let failure = batch_message(
        "Weekend plans",
        "List creation was rejected. Check the name and color, then try again.",
        [0, 0, 2, 0],
    );
    wait_until("the failure is reported in the dialog", || {
        section.sees(&failure)
    });
    assert!(section.batch_toast().is_none());
    assert!(section.app.model().list_name_dialog.is_some());
    assert!(section.app.model().list_creating.is_none());
    assert!(entry.is_editable());
    assert_eq!(entry.text(), "Weekend plans");
    assert_eq!(section.members_subtitle(), section.count_text(2));
    assert_eq!(section.active_color(), Some(5));
    assert!(!section.sees(&translated_text("Creating…")));
    wait_until("Create is available again", || create.is_sensitive());
    section.assert_no_batch();
    section.close_batch_results();

    create.emit_clicked();
    let SentBatch::Create {
        batch_id: retry,
        name,
        color,
        members,
        results,
    } = section.next_batch()
    else {
        panic!("a retry is a new creation");
    };
    assert_ne!(retry, batch_id);
    assert_eq!(name, "Weekend plans");
    assert_eq!(color, Some(LIST_COLOR_CHOICES[5]));
    assert_eq!(members, [CHAT_ANA, CHAT_CARLA]);
    for (operation, status) in [
        (Create, confirmed()),
        (member_operation(0, AddChat, CHAT_ANA), confirmed()),
        (member_operation(1, AddChat, CHAT_CARLA), confirmed()),
    ] {
        results
            .send(batch_result(retry, Some("plans"), operation, status))
            .unwrap();
    }
    let success = batch_message("Weekend plans", "List created.", [2, 0, 0, 0]);
    wait_until("the retry succeeds", || section.sees(&success));
    section.wait_for_dialog_to_close();
    section.assert_flow_cleared();

    section.open_new_list();
    section.name_entry().set_text("Solo");
    section.choose_chats(&[("Ana", true)]);
    section.button("Create").emit_clicked();
    let SentBatch::Create {
        batch_id, results, ..
    } = section.next_batch()
    else {
        panic!("creation batch");
    };
    for (operation, status) in [
        (Create, confirmed()),
        (member_operation(0, AddChat, CHAT_ANA), confirmed()),
    ] {
        results
            .send(batch_result(batch_id, Some("solo"), operation, status))
            .unwrap();
    }
    let plain = batch_message("Solo", "List created.", [1, 0, 0, 0]);
    assert!(!plain.chars().any(|c| c.is_ascii_digit()), "{plain}");
    wait_until("one chat is a plain sentence", || {
        section.batch_toast().as_deref() == Some(plain.as_str())
    });
    section.assert_flow_cleared();
    section.assert_no_batch();
    section.finish();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_failed_rename_cites_the_current_name_and_keeps_the_draft() {
    use crate::{
        backend::{ListBatchOperation::Rename, ListBatchStatus::Settled},
        model::ListChangeOutcome::Rejected,
    };

    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.ChatsFailedRename");
    section.open_manager();
    section.open_rename("weekend");
    let entry = section.name_entry();
    entry.set_text("Weekend trip");
    section.choose_chats(&[("Bruno", true)]);
    let save = section.button("Save");
    wait_until("Save is enabled", || save.is_sensitive());
    save.emit_clicked();
    let SentBatch::Rename {
        batch_id, results, ..
    } = section.next_batch()
    else {
        panic!("rename batch");
    };
    results
        .send(batch_result(
            batch_id,
            Some("weekend"),
            Rename,
            Settled(Rejected),
        ))
        .unwrap();
    let failure = batch_message(
        "Weekend",
        "The change was rejected. Check the name and color, then try again.",
        [0, 0, 1, 0],
    );
    wait_until("the failure names the list as it is", || {
        section.sees(&failure)
    });
    assert!(!section.sees(&failure.replace("Weekend", "Weekend trip")));
    assert!(section.app.model().list_name_dialog.is_some());
    assert_eq!(entry.text(), "Weekend trip");
    assert_eq!(section.members_subtitle(), section.count_text(4));
    wait_until("Save is available again", || save.is_sensitive());
    section.assert_no_batch();
    section.finish();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_hint_follows_the_selection() {
    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.ChatsHintFollowsSelection");
    let account = section.app.model().active_account;
    section
        .app
        .emit(Input::NewListForChat(super::ChatTarget::new(
            account, CHAT_ANA,
        )));
    wait_until("the name dialog opens from the chat", || {
        section.app.model().list_name_dialog.is_some()
            && section
                .window
                .visible_dialog()
                .is_some_and(|dialog| dialog.title() == translated_text("New list"))
    });
    section.settle_ui();
    assert!(section.sees(&section.hint_for_chat("Ana")));

    section.choose_chats(&[("Bruno", true)]);
    assert!(section.sees(&section.hint_for_count(2)));
    assert!(!section.sees(&section.hint_for_chat("Ana")));

    section.choose_chats(&[("Ana", false)]);
    assert!(section.sees(&section.hint_for_chat("Bruno")));
    assert!(!section.sees(&section.hint_for_count(2)));

    section.choose_chats(&[("Bruno", false)]);
    assert!(!section.sees(&section.hint_for_chat("Bruno")));
    assert!(!section.sees(&section.hint_for_chat("Ana")));
    assert!(!section.sees(&section.hint_for_count(2)));
    section.assert_no_batch();
    section.finish();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_unconfirmed_is_not_success_or_failure() {
    use crate::{
        backend::{
            ListBatchOperation,
            ListBatchStatus::{NotAttempted, Unconfirmed},
        },
        model::ListChangeKind::AddChat,
    };

    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.ChatsUnconfirmed");
    section.open_manager();

    section.open_new_list();
    section.name_entry().set_text("Unconfirmed member");
    section.choose_chats(&[("Ana", true), ("Bruno", true)]);
    section.button("Create").emit_clicked();
    let SentBatch::Create {
        batch_id, results, ..
    } = section.next_batch()
    else {
        panic!("creation batch");
    };
    for (operation, status) in [
        (ListBatchOperation::Create, confirmed()),
        (member_operation(0, AddChat, CHAT_ANA), confirmed()),
        (member_operation(1, AddChat, CHAT_BRUNO), Unconfirmed),
    ] {
        results
            .send(batch_result(batch_id, Some("one"), operation, status))
            .unwrap();
    }
    let message = batch_message("Unconfirmed member", "List created.", [1, 0, 0, 1]);
    wait_until("an unconfirmed member is separate from failures", || {
        section.sees(&message)
    });
    section.assert_flow_cleared();
    section.button("Close").emit_clicked();

    section.open_new_list();
    section.name_entry().set_text("Silent channel");
    section.choose_chats(&[("Ana", true)]);
    section.button("Create").emit_clicked();
    let SentBatch::Create {
        batch_id, results, ..
    } = section.next_batch()
    else {
        panic!("creation batch");
    };
    results
        .send(batch_result(
            batch_id,
            Some("two"),
            ListBatchOperation::Create,
            confirmed(),
        ))
        .unwrap();
    drop(results);
    let message = batch_message("Silent channel", "List created.", [0, 0, 0, 1]);
    wait_until("a closed channel leaves the member unconfirmed", || {
        section.sees(&message)
    });
    section.assert_flow_cleared();
    section.button("Close").emit_clicked();

    section.open_new_list();
    section.name_entry().set_text("Unconfirmed creation");
    section.choose_chats(&[("Ana", true)]);
    section.button("Create").emit_clicked();
    let SentBatch::Create {
        batch_id, results, ..
    } = section.next_batch()
    else {
        panic!("creation batch");
    };
    for (operation, status) in [
        (ListBatchOperation::Create, Unconfirmed),
        (member_operation(0, AddChat, CHAT_ANA), NotAttempted),
    ] {
        results
            .send(batch_result(batch_id, None, operation, status))
            .unwrap();
    }
    let message = batch_message(
        "Unconfirmed creation",
        "List creation was not confirmed.",
        [0, 0, 1, 0],
    );
    wait_until("an unconfirmed creation is not called failed", || {
        section.sees(&message)
    });
    section.assert_flow_cleared();
    section.button("Close").emit_clicked();

    section.open_rename("weekend");
    section.name_entry().set_text("Weekend renamed");
    section.choose_chats(&[("Bruno", true)]);
    section.button("Save").emit_clicked();
    let SentBatch::Rename {
        batch_id, results, ..
    } = section.next_batch()
    else {
        panic!("rename batch");
    };
    results
        .send(batch_result(
            batch_id,
            Some("weekend"),
            ListBatchOperation::Rename,
            Unconfirmed,
        ))
        .unwrap();
    let message = batch_message(
        "Weekend",
        "List name and color change was not confirmed.",
        [0, 0, 1, 0],
    );
    wait_until("an unconfirmed rename is reported as such", || {
        section.sees(&message)
    });
    section.wait_for_dialog_to_close();
    section.assert_flow_cleared();
    section.assert_no_batch();
    section.finish();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_ignores_late_results_after_account_switch() {
    use crate::{backend::ListBatchOperation, model::ListChangeKind::AddChat};

    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.ChatsAccountSwitch");
    section.open_manager();
    section.open_new_list();
    section.name_entry().set_text("Switching");
    section.choose_chats(&[("Ana", true)]);
    section.button("Create").emit_clicked();
    let SentBatch::Create {
        batch_id: create_batch,
        results: create_results,
        ..
    } = section.next_batch()
    else {
        panic!("creation batch");
    };
    section.close_name_dialog();

    section.open_rename("weekend");
    section.name_entry().set_text("Weekend switched");
    section.choose_chats(&[("Bruno", true)]);
    section.button("Save").emit_clicked();
    let SentBatch::Rename {
        batch_id: rename_batch,
        results: rename_results,
        ..
    } = section.next_batch()
    else {
        panic!("rename batch");
    };

    let (second, mut second_commands) = {
        let mut state = section.app.state().get_mut();
        let model = &mut state.model;
        let id = model.registry.add();
        let mut session = super::accounts::AccountSession::detached_for_tests(id);
        session.dirs = AppDirs::under(&section.data.path().join("second"));
        session.dirs.ensure().unwrap();
        session.link = LinkStatus::Connected;
        let commands = session.backend.as_mut().unwrap().capture_commands();
        model.accounts.insert(id, session);
        (id, commands)
    };
    section.app.emit(Input::SwitchAccount(second));
    wait_until("the previous account leaves the screen", || {
        let model = section.app.model();
        model.active_account == second
            && model.list_name_dialog.is_none()
            && model.list_manager.is_none()
    });
    section.assert_flow_cleared();

    create_results
        .send(batch_result(
            create_batch,
            Some("late"),
            ListBatchOperation::Create,
            confirmed(),
        ))
        .unwrap();
    create_results
        .send(batch_result(
            create_batch,
            Some("late"),
            member_operation(0, AddChat, CHAT_ANA),
            confirmed(),
        ))
        .unwrap();
    rename_results
        .send(batch_result(
            rename_batch,
            Some("weekend"),
            ListBatchOperation::Rename,
            confirmed(),
        ))
        .unwrap();
    section.settle_ui();
    assert!(section.batch_toast().is_none());
    assert!(!section.sees(&batch_message("Switching", "List created.", [1, 0, 0, 0])));
    section.assert_flow_cleared();
    section.assert_no_batch();
    let leaked = std::iter::from_fn(|| second_commands.try_recv().ok())
        .filter(|command| {
            matches!(
                command,
                crate::backend::Command::CreateListBatch { .. }
                    | crate::backend::Command::RenameListBatch { .. }
                    | crate::backend::Command::EditListMembersBatch { .. }
            )
        })
        .count();
    assert_eq!(
        leaked, 0,
        "the new account received the old batch's commands"
    );
    section.finish();
}

#[test]
#[ignore = "requires a private Xvfb display and a dedicated test process"]
fn chats_section_selection_alone_enables_save() {
    let mut section = ChatsSection::launch("dev.luminusos.ZapTide.ChatsSelectionEnablesSave");
    section.open_manager();
    section.open_rename("weekend");
    let save = section.button("Save");
    assert_eq!(section.name_entry().text(), "Weekend");
    assert!(!save.is_sensitive(), "nothing changed yet");

    section.choose_chats(&[("Bruno", true)]);
    assert!(save.is_sensitive(), "adding a chat is a change");
    section.choose_chats(&[("Bruno", false)]);
    assert!(
        !save.is_sensitive(),
        "undoing the change leaves nothing to save"
    );
    section.choose_chats(&[("Ana", false)]);
    assert!(save.is_sensitive(), "removing a chat is a change");
    section.choose_chats(&[("Ana", true)]);
    assert!(!save.is_sensitive());
    section.assert_no_batch();
    section
        .app
        .model()
        .list_name_dialog
        .as_ref()
        .unwrap()
        .dialog
        .close();
    section.wait_for_dialog_to_close();

    section.open_new_list();
    let create = section.button("Create");
    assert!(!create.is_sensitive(), "a name is always required");
    section.choose_chats(&[("Bruno", true)]);
    assert!(
        !create.is_sensitive(),
        "a selection without a name cannot create"
    );
    section.name_entry().set_text("Only a name");
    wait_until("a name enables Create", || create.is_sensitive());
    section.name_entry().set_text("");
    wait_until("clearing the name disables Create", || {
        !create.is_sensitive()
    });
    section.assert_no_batch();
    section.finish();
}

#[test]
#[ignore = "compile the catalogues with just locale first"]
fn chats_section_texts_are_translated_with_their_placeholders() {
    let (lang, language) = chats_section_language();
    let catalogs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/locale");
    crate::i18n::select_catalog_for_test(&catalogs, language);

    fn placeholders(text: &str) -> Vec<String> {
        let mut found: Vec<String> = text
            .split('{')
            .skip(1)
            .filter_map(|rest| rest.split_once('}'))
            .map(|(name, _)| format!("{{{name}}}"))
            .collect();
        found.sort();
        found
    }

    let definitions = [
        "List created.",
        "List creation was rejected. Check the name and color, then try again.",
        "List creation was not attempted.",
        "List creation was not confirmed.",
        "List name and color updated.",
        "The change was rejected. Check the name and color, then try again.",
        "List name and color were not changed.",
        "List name and color change was not confirmed.",
    ];
    for msgid in CHATS_SECTION_MSGIDS {
        assert_translated(&lang, msgid);
        assert_eq!(
            placeholders(&translated_text(msgid)),
            placeholders(msgid),
            "{lang}: {msgid:?}"
        );
    }
    let profile_label = "Manage lists: {subtitle}";
    assert_translated(&lang, profile_label);
    assert_eq!(
        placeholders(&translated_text(profile_label)),
        placeholders(profile_label),
        "{lang}: {profile_label:?}"
    );
    let mut seen = std::collections::HashSet::new();
    for msgid in definitions {
        assert!(
            seen.insert(translated_text(msgid)),
            "{lang} gives two outcomes the same text: {msgid:?}"
        );
    }
    for count in [1, 2, 5] {
        let text = crate::i18n::ngettext("{count} chat selected", "{count} chats selected", count);
        assert!(text.contains("{count}"), "{lang}: {text}");
        if lang != "en" {
            assert_ne!(text, "{count} chat selected");
            assert_ne!(text, "{count} chats selected");
        }
    }
    let one = crate::i18n::ngettext("{count} chat selected", "{count} chats selected", 1);
    let many = crate::i18n::ngettext("{count} chat selected", "{count} chats selected", 2);
    let distinguishes_one = lang != "tr_TR";
    assert_eq!(one != many, distinguishes_one, "{lang}: {one} / {many}");
}
