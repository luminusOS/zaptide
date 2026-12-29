use super::*;
use support::{assert_in_view, widgets_of, window_controls};

#[test]
#[ignore = "needs a display"]
fn the_header_shows_who_the_conversation_is_with() {
    let data = tempfile::tempdir().unwrap();
    let photo = data.path().join("photo.png");
    image::RgbaImage::from_pixel(32, 32, image::Rgba([110, 130, 150, 255]))
        .save(&photo)
        .unwrap();
    let gtk_app = test_app("dev.luminusos.ZapTide.ConversationHeaderFixture");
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
    let contact = "15550000101@s.whatsapp.net";
    let group = "120363000000000001@g.us";
    send(Event::Link(LinkStatus::Connected));
    send(Event::Chats(vec![
        crate::model::Chat::new(contact.into(), "Maya Santos".into()),
        crate::model::Chat::new(group.into(), "Friends".into()),
    ]));
    send(Event::Avatar {
        id: contact.into(),
        full: false,
        path: Some(photo),
    });
    send(Event::Presence {
        id: contact.into(),
        online: true,
        last_seen: None,
    });
    wait_until("contact is online", || {
        app.model().presence.contains_key(contact)
    });
    let (title, avatar, name, subtitle) = {
        let window = app.window();
        (
            window.conversation_title(),
            window.conversation_avatar(),
            window.conversation_name(),
            window.conversation_subtitle(),
        )
    };
    let header = title.ancestor(adw::HeaderBar::static_type()).unwrap();
    wait_for_frames(&window, 3);
    assert!(!title.get_visible(), "no conversation is open");
    let empty_height = header.height();

    app.emit(Input::OpenChatId(contact.into()));
    wait_until("contact", || name.label() == "Maya Santos");
    assert_eq!(subtitle.label(), gettext("Online"));
    assert!(avatar.custom_image().is_some());
    wait_for_frames(&window, 3);
    let photo_bounds = avatar.compute_bounds(&header).unwrap();
    let name_bounds = name.compute_bounds(&header).unwrap();
    assert!(photo_bounds.x() < 12.0, "photo starts at {photo_bounds:?}");
    let gap = name_bounds.x() - photo_bounds.x() - photo_bounds.width();
    assert!((0.0..12.0).contains(&gap), "name is {gap}px from the photo");
    assert_eq!(header.height(), empty_height);

    assert!(title.grab_focus() && title.activate());
    wait_until("contact details", || window.visible_dialog().is_some());
    window.visible_dialog().unwrap().force_close();
    wait_until("closed details", || window.visible_dialog().is_none());

    app.emit(Input::OpenChatId(group.into()));
    wait_until("group", || name.label() == "Friends");
    send(Event::Messages {
        chat: group.into(),
        messages: vec![],
        keep_states: Vec::new(),
        older: false,
        complete: true,
        request: None,
    });
    wait_for_frames(&window, 2);
    assert!(
        subtitle.label().is_empty() && !subtitle.get_visible(),
        "loaded conversation without presence must not show status noise: {:?}",
        subtitle.label()
    );
    assert_eq!(avatar.text().as_deref(), Some("Friends"));
    assert!(avatar.custom_image().is_none(), "photo of the last contact");
    let long_name = "Friends from\nschool ".repeat(12);
    send(Event::ChatUpdated(Box::new(crate::model::Chat::new(
        group.into(),
        long_name.clone(),
    ))));
    wait_until("long name", || name.label() == long_name);
    let menu = widgets_of::<gtk::MenuButton>(&header)
        .into_iter()
        .find(|button| button.is_mapped())
        .expect("chat menu");
    for width in [960, 360] {
        window.set_default_size(width, 640);
        wait_until("window width", || window.width() == width);
        wait_for_frames(&window, 3);
        assert_in_view(&window, "photo and name", &title);
        assert_in_view(&window, "chat menu", &menu);
        assert_in_view(&window, "window controls", &window_controls(&header));
        assert_eq!(header.height(), empty_height, "at {width}px");
    }
}
