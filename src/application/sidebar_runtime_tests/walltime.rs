use super::*;

#[test]
#[ignore = "requires a private Wayland session and synthetic input"]
fn synthetic_ui_events_walltime() {
    assert_eq!(
        std::env::var("ZAPTIDE_TEST_PRIVATE_WAYLAND").as_deref(),
        Ok("1"),
        "run with .github/tests/run-wayland --input"
    );
    let data = tempfile::tempdir().expect("private fixture directory");
    let _relm: RelmApp<Input> = RelmApp::new("org.luminusos.ZapTide.WalltimeFixture");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .expect("register fixture");
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let notifier = app.model().notifier.clone();
    let window = app.widget().clone();
    assert_eq!(
        gtk::gdk::Display::default().unwrap().type_().name(),
        "GdkWaylandDisplay"
    );
    assert_eq!(gtk::gdk::Display::default().unwrap().name(), "zaptide-test");
    window.set_title(Some("ZapTide walltime fixture"));
    window.set_default_size(1100, 760);
    window.present();
    wait_until("fixture mapped", || window.is_mapped());
    crate::wayland_input(&["focus", "ZapTide walltime fixture"]);
    wait_until("fixture active", || window.is_active());
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    wait_until("connected link", || app.model().link.is_connected());
    let chats = fixture_chats();
    let ids: Vec<_> = chats.iter().map(|chat| chat.id.clone()).collect();
    let start = Instant::now();
    send_event(&events, &notifier, Event::Chats(chats));
    wait_until("chat list populated", || row_ids(&app.model()) == ids);
    wait_for_frames(&window, 2);
    println!(
        "walltime_chat_list_300_through_two_ticks_ns {}",
        start.elapsed().as_nanos()
    );

    let list = app.model().chats.view.clone();
    wait_until("chat rows mapped", || {
        row_wrapper(&list, &ids[0]).is_some_and(|row| row.is_mapped())
            && row_wrapper(&list, &ids[1]).is_some_and(|row| row.is_mapped())
    });
    let event_start = Rc::new(Cell::new(None::<Instant>));
    let observed_start = event_start.clone();
    let controller = gtk::EventControllerLegacy::new();
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    controller.connect_event(move |_, event| {
        if event.event_type() == gtk::gdk::EventType::ButtonPress && observed_start.get().is_none()
        {
            observed_start.set(Some(Instant::now()));
        }
        gtk::glib::Propagation::Proceed
    });
    window.add_controller(controller);
    let double_click_time = gtk::Settings::default()
        .expect("GTK settings")
        .property::<i32>("gtk-double-click-time");
    let between_clicks = Duration::from_millis(u64::try_from(double_click_time).unwrap() + 100);
    for round in 0..12 {
        if round > 0 {
            std::thread::sleep(between_clicks);
        }
        let id = &ids[round % 2];
        let row = row_wrapper(&list, id).expect("visible chat row");
        event_start.set(None);
        native_wayland_input_on(window.upcast_ref(), &row, "click");
        wait_until("chat selected", || {
            app.model().open_chat.active_chat.as_deref() == Some(id.as_str())
        });
        let start = event_start.get().expect("pointer press reached GTK");
        wait_for_frames(&window, 2);
        println!(
            "walltime_select_empty_chat_through_two_ticks_ns {}",
            start.elapsed().as_nanos()
        );
    }
    let chat = &ids[1];
    let mut messages: Vec<_> = (0..60)
        .map(|index| {
            let mut message = tests::grouping_message(
                &format!("walltime-history-{index}"),
                "Synthetic sender",
                index % 2 == 0,
                1_700_000_000 + index * 60,
            );
            message.chat = chat.clone();
            message
        })
        .collect();
    let photo = data.path().join("fixture.png");
    image::RgbaImage::from_pixel(640, 480, image::Rgba([20, 120, 200, 255]))
        .save(&photo)
        .unwrap();
    let last = messages.last_mut().unwrap();
    last.content = crate::model::Content::Image {
        caption: None,
        media: crate::model::Media {
            mime: "image/png".into(),
            size: photo.metadata().unwrap().len(),
            width: Some(640),
            height: Some(480),
            path: Some(photo.clone()),
            state: crate::model::MediaState::Idle,
            view_once: false,
        },
    };
    let photo_id = last.id.clone();
    let request = app.model().transcript_requests.initial;
    let start = Instant::now();
    send_event(
        &events,
        &notifier,
        Event::Messages {
            chat: chat.clone(),
            messages,
            keep_states: Vec::new(),
            older: false,
            complete: true,
            request,
        },
    );
    wait_until("history applied", || {
        app.model().open_chat.message_ids.len() == 60
    });
    wait_for_frames(&window, 2);
    println!(
        "walltime_apply_synthetic_history_60_through_two_ticks_ns {}",
        start.elapsed().as_nanos()
    );
    let viewer = app.model().media_viewer_host.clone();
    let action = crate::native_media::NativeMediaAction::ViewPhotos {
        chat: chat.clone(),
        messages: vec![photo_id],
        start: 0,
    };
    let start = Instant::now();
    app.emit(Input::MediaAction(action));
    wait_until("photo loaded", || {
        find_mapped(viewer.upcast_ref(), &|widget| {
            widget.is::<gtk::Button>()
                && widget.tooltip_text().as_deref() == Some("Copy Image")
                && widget.is_sensitive()
        })
        .is_some()
    });
    wait_for_frames(&window, 2);
    println!(
        "walltime_photo_action_to_copy_ready_and_two_ticks_ns {}",
        start.elapsed().as_nanos()
    );
    assert!(crate::media_retention::is_held(&photo));
    let back = find_mapped(viewer.upcast_ref(), &|widget| {
        widget.is::<gtk::Button>() && widget.tooltip_text().as_deref() == Some("Back")
    })
    .expect("mapped viewer back button");
    native_wayland_input_on(window.upcast_ref(), &back, "click");
    wait_until("viewer closed and file released", || {
        app.model().media_viewer.is_none() && !crate::media_retention::is_held(&photo)
    });
    wait_until("composer focus restored", || {
        app.model().composer_view.model().text_view().has_focus()
    });
    let search = find_mapped(window.upcast_ref(), &|widget| {
        widget.is::<gtk::SearchEntry>()
    })
    .expect("mapped search entry")
    .downcast::<gtk::SearchEntry>()
    .unwrap();
    native_wayland_input_on(window.upcast_ref(), search.upcast_ref(), "click");
    wait_until("search focused", || {
        gtk::prelude::GtkWindowExt::focus(&window).is_some_and(|focused| {
            focused == *search.upcast_ref::<gtk::Widget>() || focused.is_ancestor(&search)
        })
    });
    let final_key = Rc::new(Cell::new(None::<Instant>));
    let observed_final_key = final_key.clone();
    let key_count = Rc::new(Cell::new(0));
    let observed_key_count = key_count.clone();
    let keyboard = gtk::EventControllerLegacy::new();
    keyboard.set_propagation_phase(gtk::PropagationPhase::Capture);
    keyboard.connect_event(move |_, event| {
        if event.event_type() == gtk::gdk::EventType::KeyPress {
            let count = observed_key_count.get() + 1;
            observed_key_count.set(count);
            if count == 11
                && event
                    .downcast_ref::<gtk::gdk::KeyEvent>()
                    .is_some_and(|key| key.keyval() == gtk::gdk::Key::_3)
            {
                observed_final_key.set(Some(Instant::now()));
            }
        }
        gtk::glib::Propagation::Proceed
    });
    search.add_controller(keyboard);
    let mut expected_text = String::new();
    for (key, character) in [
        ("f", 'f'),
        ("i", 'i'),
        ("x", 'x'),
        ("t", 't'),
        ("u", 'u'),
        ("r", 'r'),
        ("e", 'e'),
        ("space", ' '),
        ("1", '1'),
        ("2", '2'),
        ("3", '3'),
    ] {
        crate::wayland_input(&[key, "ZapTide walltime fixture"]);
        expected_text.push(character);
        wait_until("search key applied", || search.text() == expected_text);
    }
    let start = final_key.get().expect("final key press reached GTK");
    wait_until("search applied", || {
        row_ids(&app.model()) == vec![ids[123].clone()]
    });
    wait_until("matching row mapped", || {
        row_wrapper(&list, &ids[123]).is_some_and(|row| row.is_mapped())
    });
    wait_for_frames(&window, 2);
    println!(
        "walltime_filter_300_final_native_key_to_mapped_row_and_two_ticks_ns {}",
        start.elapsed().as_nanos()
    );
    window.destroy();
    drop(app);
}
