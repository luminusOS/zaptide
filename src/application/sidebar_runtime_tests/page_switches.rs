use super::*;
use crate::model::call::{CallEntry, CallOutcome};

#[test]
#[ignore = "needs a display"]
fn queued_page_switches_settle_on_the_last_one() {
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.PageSwitchFixture");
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
    window.present();
    let notifier = app.model().notifier.clone();
    let send = |event| send_event(&events, &notifier, event);
    send(Event::Link(LinkStatus::Connected));
    send(Event::Calls {
        entries: vec![CallEntry {
            chat: "15550000101@s.whatsapp.net".into(),
            id: "call".into(),
            video: false,
            outgoing: false,
            outcome: CallOutcome::Missed,
            seconds: None,
            timestamp: 100,
        }],
        seen_at: 100,
    });
    wait_until("calls", || !app.model().calls.is_empty());
    let split = app.widgets().main_split_view.clone();
    let switches = Rc::new(Cell::new(0));
    let counted = switches.clone();
    split.connect_show_content_notify(move |_| {
        counted.set(counted.get() + 1);
        // Pages that undo each other never hand control back to the test.
        assert!(
            counted.get() <= 2,
            "queued page switches undo each other without end"
        );
    });
    for (width, collapsed) in [(960, false), (360, true)] {
        switches.set(0);
        window.set_default_size(width, 640);
        wait_until("window width", || window.width() == width);
        wait_until("layout", || split.is_collapsed() == collapsed);
        app.emit(Input::ShowCalls(true));
        wait_for_frames(&window, 3);
        app.emit(Input::SelectCall(0));
        wait_until("call details", || split.shows_content());
        wait_for_frames(&window, 3);

        switches.set(0);
        app.emit(Input::ShowCalls(true));
        app.emit(Input::SelectCall(0));
        wait_until("the list and the details", || switches.get() == 2);
        wait_for_frames(&window, 3);
        assert!(split.shows_content(), "the last switch wins");
        assert!(!app.model().sidebar_visible);
    }

    // The model has to hear of the back button, or its next update would
    // bring the details back.
    switches.set(0);
    split
        .activate_action("navigation.pop", None)
        .expect("back action");
    wait_until("back to the list", || app.model().sidebar_visible);
    app.emit(Input::SearchChats(String::new()));
    wait_for_frames(&window, 3);
    assert!(!split.shows_content(), "the list stays open");
}
