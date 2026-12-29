use super::*;

#[test]
#[ignore = "needs a display"]
fn search_shortcut_reaches_the_field_from_every_page() {
    let data = tempfile::tempdir().unwrap();
    let gtk_app = test_app("dev.luminusos.ZapTide.SearchShortcutFixture");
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
    let search = app.model().sidebar.search_entry();
    let focused = || {
        gtk::prelude::GtkWindowExt::focus(&window)
            .is_some_and(|focus| focus.is_mapped() && focus.is_ancestor(&search))
    };
    let shortcut = || {
        gtk::prelude::WidgetExt::activate_action(&window, "win.search-chats", None)
            .expect("search action");
    };

    // Without a linked account there is no chat list to search.
    wait_for_frames(&window, 3);
    shortcut();
    wait_for_frames(&window, 3);
    assert!(!focused());

    let notifier = app.model().notifier.clone();
    let chats = fixture_chats();
    let chat = chats[0].id.clone();
    send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
    send_event(&events, &notifier, Event::Chats(chats));
    wait_until("chats", || !app.model().chats.is_empty());

    let split = app.window().main_split_view();
    for (width, collapsed) in [(960, false), (360, true)] {
        window.set_default_size(width, 640);
        wait_until("layout", || {
            window.width() == width && split.is_collapsed() == collapsed
        });
        for page in [
            Input::OpenChatId(chat.clone()),
            Input::ShowCalls(true),
            Input::ShowStatus(true),
            Input::ShowArchivedChats,
        ] {
            app.emit(page);
            wait_for_frames(&window, 3);
            // The composer keeps the focus it takes when a chat opens.
            if focused() {
                gtk::prelude::GtkWindowExt::set_focus(&window, gtk::Widget::NONE);
            }
            assert!(!focused());
            shortcut();
            wait_until("search focus", focused);
            wait_for_frames(&window, 20);
            assert!(focused(), "the page switch takes the focus back");
            assert!(!split.is_collapsed() || !split.shows_content());
            assert!(!app.model().calls.tab && !app.model().status_ui.tab);
        }
        assert!(
            app.model().showing_archived(),
            "the archive is searched in place"
        );
        app.emit(Input::HideArchivedChats);
        wait_until("main list", || !app.model().showing_archived());
    }

    gtk::prelude::GtkWindowExt::set_focus(&window, gtk::Widget::NONE);
    app.emit(Input::ShowAbout);
    wait_until("dialog", || window.visible_dialog().is_some());
    shortcut();
    wait_for_frames(&window, 3);
    assert!(!focused(), "the dialog keeps the focus");
    window.destroy();
}
