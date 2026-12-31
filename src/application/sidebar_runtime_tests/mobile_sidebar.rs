use super::*;
use crate::model::{
    Chat, Content,
    call::{CallEntry, CallOutcome},
    status::{StatusItem, StatusThread},
};
use std::time::{SystemTime, UNIX_EPOCH};
use support::widgets_of;

fn mapped_header(sidebar: &sidebar::Sidebar) -> adw::HeaderBar {
    widgets_of::<adw::HeaderBar>(sidebar)
        .into_iter()
        .find(|header| header.is_mapped())
        .expect("mapped sidebar header bar")
}

fn mapped_search_toggle(sidebar: &sidebar::Sidebar) -> Option<gtk::ToggleButton> {
    let tooltip = gettext("Search chats");
    widgets_of::<gtk::ToggleButton>(sidebar)
        .into_iter()
        .find(|button| button.is_mapped() && button.tooltip_text().as_deref() == Some(&tooltip))
}

fn mapped_header_new_chat_button(sidebar: &sidebar::Sidebar) -> Option<gtk::Button> {
    let tooltip = gettext("New chat");
    widgets_of::<gtk::Button>(&mapped_header(sidebar))
        .into_iter()
        .find(|button| button.is_mapped() && button.tooltip_text().as_deref() == Some(&tooltip))
}

fn mapped_mobile_fab(sidebar: &sidebar::Sidebar, tooltip: &str) -> Option<gtk::Button> {
    widgets_of::<gtk::Button>(sidebar)
        .into_iter()
        .find(|button| {
            button.is_mapped()
                && (button.has_css_class("zaptide-mobile-fab")
                    || button.has_css_class("zaptide-mobile-fab-secondary"))
                && button.tooltip_text().as_deref() == Some(tooltip)
        })
}

fn bottom_switcher_bar(sidebar: &sidebar::Sidebar) -> adw::ViewSwitcherBar {
    widgets_of::<adw::ViewSwitcherBar>(sidebar)
        .into_iter()
        .next()
        .expect("mobile bottom view switcher bar")
}

fn section_stack(sidebar: &sidebar::Sidebar) -> adw::ViewStack {
    widgets_of::<adw::ViewStack>(sidebar)
        .into_iter()
        .next()
        .expect("sidebar section stack")
}

fn switcher_tab_button(bar: &adw::ViewSwitcherBar, label: &str) -> gtk::ToggleButton {
    widgets_of::<gtk::ToggleButton>(bar)
        .into_iter()
        .find(|button| {
            widgets_of::<gtk::Label>(button)
                .into_iter()
                .any(|text| text.label() == label)
        })
        .unwrap_or_else(|| panic!("bottom switcher button for {label}"))
}

#[test]
#[ignore = "needs a display"]
fn mobile_sidebar_moves_sections_to_bottom_bar_and_collapses_search() {
    let data = tempfile::tempdir().unwrap();
    let gtk_app = test_app("dev.luminusos.ZapTide.MobileSidebarFixture");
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

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let notifier = app.model().notifier.clone();
    let send = |event| send_event(&events, &notifier, event);
    let mut archived = Chat::new(
        "15550000109@s.whatsapp.net".into(),
        "Archived Friend".into(),
    );
    archived.archived = true;
    let mut active = Chat::new("15550000101@s.whatsapp.net".into(), "Maya Santos".into());
    active.unread = 2;
    let mut channel = Chat::new(
        "120363999000000001@newsletter".into(),
        "LuminusOS News".into(),
    );
    channel.kind = crate::model::ChatKind::Broadcast;
    channel.unread = 1;
    send(Event::Link(LinkStatus::Connected));
    send(Event::Chats(vec![active, archived, channel]));
    send(Event::Statuses(vec![StatusThread {
        sender: "15550000101@s.whatsapp.net".into(),
        name: "Maya Santos".into(),
        from_me: false,
        muted: false,
        items: vec![StatusItem {
            id: "s1".into(),
            sender: "15550000101@s.whatsapp.net".into(),
            sender_name: None,
            from_me: false,
            timestamp: now,
            content: Content::text("Hello"),
            thumbnail: None,
            background: None,
            viewed: false,
            reactions: vec![],
            viewers: vec![],
        }],
    }]));
    send(Event::Calls {
        entries: vec![CallEntry {
            chat: "15550000101@s.whatsapp.net".into(),
            id: "c1".into(),
            video: false,
            outgoing: false,
            outcome: CallOutcome::Missed,
            seconds: None,
            timestamp: now,
        }],
        seen_at: 0,
    });
    wait_until("linked sidebar with data", || {
        app.model().is_linked()
            && !app.model().chats.is_empty()
            && app.model().status_ui.unseen() == 1
            && app.model().calls.unseen() == 1
    });

    let sidebar = app.model().sidebar.clone();
    let search_entry = sidebar.search_entry();
    let section_group = sidebar.chat_section();
    let bottom_bar = bottom_switcher_bar(&sidebar);
    let stack = section_stack(&sidebar);

    for width in [960, 560, 360, 960] {
        let phone = width <= 480;
        window.set_default_size(width, 640);
        wait_until("window width", || window.width() == width);
        wait_for_frames(&window, 3);

        assert_eq!(section_group.is_mapped(), !phone, "top tabs at {width}px");
        assert_eq!(bottom_bar.reveals(), phone, "bottom bar at {width}px");
        assert_eq!(
            mapped_header(&sidebar).shows_title(),
            phone,
            "header title at {width}px"
        );
        assert_eq!(
            search_entry.is_mapped(),
            !phone,
            "search entry mapped at {width}px"
        );
        assert_eq!(
            mapped_search_toggle(&sidebar).is_some(),
            phone,
            "header search button at {width}px"
        );
        assert_eq!(
            mapped_header_new_chat_button(&sidebar).is_some(),
            !phone,
            "header new chat button at {width}px"
        );
        assert_eq!(
            mapped_mobile_fab(&sidebar, &gettext("New chat")).is_some(),
            phone,
            "floating new chat button at {width}px"
        );
        assert!(
            mapped_mobile_fab(&sidebar, &gettext("Photo or video")).is_none(),
            "floating photo status button hidden on Chats at {width}px"
        );
        assert!(
            mapped_mobile_fab(&sidebar, &gettext("New status")).is_none(),
            "floating text status button hidden on Chats at {width}px"
        );
    }

    // Switch to mobile layout and exercise every mobile sidebar interaction.
    window.set_default_size(360, 640);
    wait_until("phone width", || {
        window.width() == 360 && bottom_bar.reveals()
    });
    wait_for_frames(&window, 3);

    // Unseen badges mirror to the ViewStack pages shown by Adw.ViewSwitcherBar.
    assert_eq!(
        stack
            .page(&stack.child_by_name("status").unwrap())
            .badge_number(),
        2
    );
    assert_eq!(
        stack
            .page(&stack.child_by_name("calls").unwrap())
            .badge_number(),
        1
    );

    let title_text = || {
        mapped_header(&sidebar)
            .title_widget()
            .and_downcast::<adw::WindowTitle>()
            .unwrap()
            .title()
            .to_string()
    };
    assert_eq!(title_text(), gettext("Chats"));

    // Toggle search open, verify search entry and filters appear, then activate Unread filter.
    let toggle = mapped_search_toggle(&sidebar).expect("mobile search toggle");
    assert!(!toggle.is_active());
    toggle.set_active(true);
    wait_until("search revealed", || {
        search_entry.is_mapped() && toggle.is_active()
    });
    let filter_button = find_filter_button(sidebar.upcast_ref()).expect("filters button");
    assert!(filter_button.is_mapped());
    app.emit(Input::Filter(ChatFilterInput::Unread(true)));
    wait_until("unread filter active", || {
        app.model().chat_filters.unread_only
    });

    // Close search while filter remains active: search button indicates active filters.
    toggle.set_active(false);
    wait_until("search collapsed", || !search_entry.is_mapped());
    assert!(
        toggle.has_css_class("zaptide-filters-active"),
        "collapsed search toggle should indicate active filters"
    );
    app.emit(Input::Filter(ChatFilterInput::Unread(false)));
    wait_until("unread filter cleared", || {
        !app.model().chat_filters.unread_only && !toggle.has_css_class("zaptide-filters-active")
    });

    // Escape (stop-search) clears text and collapses the mobile search bar.
    toggle.set_active(true);
    wait_until("search reopened", || search_entry.is_mapped());
    search_entry.set_text("Maya");
    search_entry.emit_by_name::<()>("stop-search", &[]);
    wait_until("escape closes mobile search", || {
        !search_entry.is_mapped() && search_entry.text().is_empty()
    });

    // Floating New chat button on mobile Chats opens the new chat dialog.
    let new_chat_fab = mapped_mobile_fab(&sidebar, &gettext("New chat")).expect("new chat fab");
    new_chat_fab.emit_clicked();
    wait_until("new chat dialog", || window.visible_dialog().is_some());
    window.visible_dialog().unwrap().force_close();
    wait_until("new chat dialog closed", || {
        window.visible_dialog().is_none()
    });

    // Switch sections via the bottom Adw.ViewSwitcherBar tabs.
    switcher_tab_button(&bottom_bar, &gettext("Updates")).emit_clicked();
    wait_until("updates tab active", || app.model().status_ui.tab);
    wait_for_frames(&window, 3);
    assert_eq!(title_text(), gettext("Updates"));
    assert!(mapped_search_toggle(&sidebar).is_none());
    assert!(mapped_header_new_chat_button(&sidebar).is_none());
    assert!(mapped_mobile_fab(&sidebar, &gettext("New chat")).is_none());

    let updates_list = app.model().status_ui.list.clone();
    let label_x = |text: &str| {
        widgets_of::<gtk::Label>(&updates_list)
            .into_iter()
            .find(|label| label.is_mapped() && label.label() == text)
            .and_then(|label| label.compute_bounds(&updates_list))
            .map(|bounds| bounds.x())
            .unwrap_or_else(|| panic!("mapped updates label {text}"))
    };
    let status_heading_x = label_x(&crate::i18n::pgettext("updates section", "Status"));
    let channels_heading_x = label_x(&gettext("Channels"));
    let status_text_x = label_x("Maya Santos");
    let my_status_text_x = label_x(&gettext("My status"));
    let channel_text_x = label_x("LuminusOS News");
    assert!(
        (status_heading_x - channels_heading_x).abs() <= 1.0,
        "section headings misaligned: Status={status_heading_x}, Channels={channels_heading_x}"
    );
    assert!(
        (status_text_x - my_status_text_x).abs() <= 1.0,
        "status rows misaligned: Maya Santos={status_text_x}, My status={my_status_text_x}"
    );
    assert!(
        (status_text_x - channel_text_x).abs() <= 1.0,
        "channel row misaligned with status rows: status={status_text_x}, channel={channel_text_x}"
    );
    let status_media_fab =
        mapped_mobile_fab(&sidebar, &gettext("Photo or video")).expect("media status fab");
    status_media_fab.emit_clicked();
    wait_until("status media composer", || {
        window.visible_dialog().is_some()
    });
    let status_dialog = window.visible_dialog().unwrap();
    let composer_stack = widgets_of::<adw::ViewStack>(&status_dialog)
        .into_iter()
        .next()
        .expect("status composer view stack");
    assert_eq!(
        composer_stack.visible_child_name().as_deref(),
        Some("media")
    );
    status_dialog.force_close();
    wait_until("status composer closed", || {
        window.visible_dialog().is_none()
    });

    let status_text_fab =
        mapped_mobile_fab(&sidebar, &gettext("New status")).expect("text status fab");
    status_text_fab.emit_clicked();
    wait_until("status text composer", || window.visible_dialog().is_some());
    let status_dialog = window.visible_dialog().unwrap();
    let composer_stack = widgets_of::<adw::ViewStack>(&status_dialog)
        .into_iter()
        .next()
        .expect("status composer view stack");
    assert_eq!(composer_stack.visible_child_name().as_deref(), Some("text"));
    status_dialog.force_close();
    wait_until("status text composer closed", || {
        window.visible_dialog().is_none()
    });

    switcher_tab_button(&bottom_bar, &gettext("Calls")).emit_clicked();
    wait_until("calls tab active", || app.model().calls.tab);
    wait_for_frames(&window, 3);
    assert_eq!(title_text(), gettext("Calls"));
    assert!(mapped_search_toggle(&sidebar).is_none());
    assert!(mapped_header_new_chat_button(&sidebar).is_none());
    assert!(mapped_mobile_fab(&sidebar, &gettext("New chat")).is_none());
    assert!(mapped_mobile_fab(&sidebar, &gettext("Photo or video")).is_none());
    assert!(mapped_mobile_fab(&sidebar, &gettext("New status")).is_none());

    switcher_tab_button(&bottom_bar, &gettext("Chats")).emit_clicked();
    wait_until("back to chats tab", || {
        !app.model().calls.tab && !app.model().status_ui.tab
    });
    wait_for_frames(&window, 3);
    assert_eq!(title_text(), gettext("Chats"));
    assert!(mapped_search_toggle(&sidebar).is_some());
    assert!(mapped_header_new_chat_button(&sidebar).is_none());
    assert!(mapped_mobile_fab(&sidebar, &gettext("New chat")).is_some());
    assert!(mapped_mobile_fab(&sidebar, &gettext("Photo or video")).is_none());
    assert!(mapped_mobile_fab(&sidebar, &gettext("New status")).is_none());

    // Archived chats hide the bottom switcher bar and floating actions, keeping collapsible search.
    app.emit(Input::ShowArchivedChats);
    wait_until("archived shown", || app.model().showing_archived());
    wait_for_frames(&window, 3);
    assert!(!bottom_bar.reveals());
    assert!(mapped_mobile_fab(&sidebar, &gettext("New chat")).is_none());
    assert!(mapped_mobile_fab(&sidebar, &gettext("Photo or video")).is_none());
    assert!(mapped_mobile_fab(&sidebar, &gettext("New status")).is_none());
    assert!(!search_entry.is_mapped());
    let archived_toggle = mapped_search_toggle(&sidebar).expect("archived search toggle");
    archived_toggle.set_active(true);
    wait_until("archived search revealed", || search_entry.is_mapped());
    archived_toggle.set_active(false);
    wait_until("archived search collapsed", || !search_entry.is_mapped());

    app.emit(Input::HideArchivedChats);
    wait_until("back from archived", || {
        !app.model().showing_archived() && bottom_bar.reveals()
    });
    window.destroy();
}
