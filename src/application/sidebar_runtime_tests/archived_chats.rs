use super::*;
use support::widgets_of;

const ANA: &str = "5550000001@s.whatsapp.net";
const TEAM: &str = "5550000002@s.whatsapp.net";
const BRUNO: &str = "5550000003@s.whatsapp.net";
const LIA: &str = "5550000011@s.whatsapp.net";
const DIEGO: &str = "5550000012@s.whatsapp.net";
const NINA: &str = "5550000013@s.whatsapp.net";

fn chat(id: &str, name: &str, unread: u32, archived: bool, activity: i64) -> crate::model::Chat {
    let mut chat = crate::model::Chat::new(id.into(), name.into());
    chat.unread = unread;
    chat.archived = archived;
    chat.last_activity = activity;
    chat
}

fn fixture() -> Vec<crate::model::Chat> {
    vec![
        chat(ANA, "Ana", 0, false, 100),
        chat(TEAM, "Team", 3, false, 99),
        chat(BRUNO, "Bruno", 0, false, 98),
        chat("5550000004@s.whatsapp.net", "Camila", 0, false, 97),
        chat("5550000005@s.whatsapp.net", "Friends", 0, false, 96),
        chat("5550000006@s.whatsapp.net", "Project", 0, false, 95),
        chat("5550000007@s.whatsapp.net", "Family", 0, false, 94),
        chat(LIA, "Lia", 1, true, 50),
        chat(DIEGO, "Diego", 4, true, 49),
        chat(NINA, "Nina", 2, true, 48),
    ]
}

fn spin(duration: Duration) {
    let context = gtk::glib::MainContext::default();
    let end = Instant::now() + duration;
    while Instant::now() < end {
        for _ in 0..500 {
            if !context.iteration(false) {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn settle() {
    spin(Duration::from_millis(350));
}

fn mapped_button(root: &impl IsA<gtk::Widget>, icon: &str) -> Option<gtk::Button> {
    widgets_of::<gtk::Button>(root)
        .into_iter()
        .find(|button| button.is_mapped() && button.icon_name().as_deref() == Some(icon))
}

fn mapped_label(root: &impl IsA<gtk::Widget>, text: &str) -> bool {
    widgets_of::<gtk::Label>(root)
        .into_iter()
        .any(|label| label.is_mapped() && label.label() == text)
}

/// Each top-level section of a menu as (label, action) pairs.
fn menu_sections(menu: &gtk::gio::Menu) -> Vec<Vec<(String, String)>> {
    let mut sections = Vec::new();
    for index in 0..menu.n_items() {
        let Some(section) = menu.item_link(index, "section") else {
            continue;
        };
        let mut entries = Vec::new();
        for item in 0..section.n_items() {
            let attribute = |name: &str| {
                section
                    .item_attribute_value(item, name, None)
                    .and_then(|value| value.get::<String>())
            };
            if let (Some(label), Some(action)) = (attribute("label"), attribute("action")) {
                entries.push((label, action));
            }
        }
        sections.push(entries);
    }
    sections
}

fn capture(window: &impl IsA<gtk::Widget>, name: &str) {
    let Some(folder) = std::env::var_os("ZAPTIDE_ARCHIVED_SCREENSHOTS") else {
        return;
    };
    let root = window.as_ref();
    let renderer = root.native().unwrap().renderer().unwrap();
    let paintable = gtk::WidgetPaintable::new(Some(root));
    let frame = gtk::Snapshot::new();
    paintable.snapshot(&frame, f64::from(root.width()), f64::from(root.height()));
    renderer
        .render_texture(frame.to_node().unwrap(), None)
        .save_to_png(std::path::PathBuf::from(folder).join(name))
        .unwrap();
}

fn send(events: &std::sync::mpsc::Sender<Event>, notifier: &EventNotifier, event: Event) {
    events.send(event).expect("detached backend receiver");
    crate::backend::Wake::wake(notifier);
    settle();
}

fn archive_state_of(
    app: &relm4::component::Connector<NativeApplication>,
    id: &str,
) -> Option<bool> {
    app.model()
        .chat_snapshots
        .iter()
        .find(|chat| chat.id == id)
        .map(|chat| chat.archived)
}

fn drain_commands(
    commands: &mut tokio::sync::mpsc::UnboundedReceiver<crate::backend::Command>,
) -> Vec<crate::backend::Command> {
    let mut drained = Vec::new();
    while let Ok(command) = commands.try_recv() {
        drained.push(command);
    }
    drained
}

fn archive_commands(commands: &[crate::backend::Command]) -> Vec<(String, bool)> {
    commands
        .iter()
        .filter_map(|command| match command {
            crate::backend::Command::SetArchived(id, archived) => Some((id.clone(), *archived)),
            _ => None,
        })
        .collect()
}

#[test]
fn chat_targets_never_resolve_the_archived_row() {
    let mut targets = chats::ChatTargets::default();
    let account = crate::account::AccountId::FIRST;
    targets.sync(
        account,
        &[ARCHIVED_ENTRY_ID.into(), ANA.into(), TEAM.into()],
    );
    assert_eq!(targets.get(0), Some((account, ARCHIVED_ENTRY_ID.into())));
    assert!(targets.for_id(ARCHIVED_ENTRY_ID).is_none());
    assert!(targets.position(account, ARCHIVED_ENTRY_ID).is_none());
    assert_eq!(targets.position(account, ANA), Some(1));
    assert_eq!(targets.position(account, TEAM), Some(2));
    assert_eq!(
        targets.for_id(TEAM),
        Some(ChatTarget::new(account, TEAM)),
        "chats after the archived row keep their own targets"
    );
}

#[test]
fn the_archived_row_id_cannot_be_a_chat_id() {
    assert!(!ARCHIVED_ENTRY_ID.contains('@'));
}

/// Run under a private display and session bus, as the only display test of
/// the process because it registers the application:
/// `.github/tests/run-wayland --input cargo test --lib archived_chats_flow -- --ignored`.
#[test]
#[ignore = "needs a display"]
fn archived_chats_flow() {
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.ArchivedChatsFixture");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
    let (mut backend, events) = Backend::detached();
    let mut commands = backend.capture_commands();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let window = app.widget().clone();
    window.set_default_size(960, 640);
    window.set_title(Some("ZapTide Archived Chats Fixture"));
    window.present();
    let notifier = app.model().notifier.clone();
    let account = app.model().active_account;
    let list = app.model().chats.view.clone();
    let main_ids = |archived_row: bool| {
        let mut ids: Vec<String> = archived_row
            .then(|| ARCHIVED_ENTRY_ID.to_owned())
            .into_iter()
            .collect();
        ids.extend(
            [ANA, TEAM, BRUNO]
                .into_iter()
                .map(str::to_owned)
                .chain((4..=7).map(|n| format!("555000000{n}@s.whatsapp.net"))),
        );
        ids
    };

    send(&events, &notifier, Event::Link(LinkStatus::Connected));
    send(&events, &notifier, Event::Chats(fixture()));
    wait_until("chats appear", || app.model().chats.len() == 8);
    wait_for_frames(&window, 3);
    let frame_width = 960 - window.width();
    let frame_height = 640 - window.height();
    let resize_content = |width| {
        window.set_default_size(width + frame_width, 640 + frame_height);
        wait_until("archive viewport size", || {
            window.width() == width && window.height() == 640
        });
        wait_for_frames(&window, 3);
    };
    resize_content(960);
    assert_eq!((window.width(), window.height()), (960, 640));

    let groups = widgets_of::<adw::ToggleGroup>(&window);
    assert_eq!(groups.len(), 1);
    let names: Vec<_> = (0..groups[0].n_toggles())
        .map(|index| groups[0].toggle(index).unwrap().name().to_string())
        .collect();
    assert_eq!(names, ["chats", "status", "calls"]);

    // The main list opens with the archived row, ahead of every chat.
    assert_eq!(row_ids(&app.model()), main_ids(true));
    assert_eq!(app.model().chat_ids, main_ids(true));
    {
        let model = app.model();
        let targets = model.chat_targets.borrow();
        assert!(targets.for_id(ARCHIVED_ENTRY_ID).is_none());
        assert_eq!(targets.get(0).unwrap().1, ARCHIVED_ENTRY_ID);
        assert_eq!(targets.position(account, ANA), Some(1));
    }
    let entry = row_wrapper(&list, ARCHIVED_ENTRY_ID).expect("archived row is bound");
    assert!(entry.is_mapped());
    // Three archived chats have unread messages, in 7 unread messages: the
    // pill counts chats, as the phone does.
    assert!(mapped_label(&entry, "3"));
    assert!(mapped_label(&entry, "Archived"));
    assert!(
        entry.height() <= 44,
        "the archived row is a compact row, not a chat row: {}",
        entry.height()
    );

    // Opening the first chat after the row selects that chat.
    app.emit(Input::SelectChat(account, ANA.into()));
    settle();
    assert_eq!(app.model().open_chat.active_chat.as_deref(), Some(ANA));
    assert_eq!(app.model().chats.selection_model.selected(), 1);
    assert_eq!(app.model().chat_projection.selected_id(), Some(ANA));
    wait_for_frames(&window, 3);
    capture(&window, "01-open-chat.png");

    // Header menu: the navigation entry sits alone in the last section.
    {
        let sections = menu_sections(&app.model().chat_menu);
        let last = sections.last().unwrap();
        assert_eq!(
            last,
            &[(
                "Archived Chats".to_owned(),
                "win.show-archived-chats".to_owned()
            )]
        );
        let archive = sections
            .iter()
            .flatten()
            .find(|(_, action)| action == "win.chat-archive")
            .unwrap();
        assert_eq!(archive.0.replace('_', ""), "Archive Chat");
        assert!(
            sections
                .iter()
                .flatten()
                .any(|(label, action)| action == "win.chat-mark-unread"
                    && label.replace('_', "") == "Mark as Unread")
        );
    }

    drain_commands(&mut commands);
    gtk::prelude::WidgetExt::activate_action(&window, "win.chat-mark-unread", None).unwrap();
    settle();
    assert!(app.model().open_chat.active_chat.is_none());
    assert!(
        drain_commands(&mut commands)
            .iter()
            .any(|command| matches!(command, crate::backend::Command::MarkUnread(id) if id == ANA))
    );
    let mut marked = fixture();
    marked[0].marked_unread = true;
    send(&events, &notifier, Event::Chats(marked));
    settle();
    let row = row_wrapper(&list, ANA).unwrap();
    assert!(widgets_of::<gtk::Label>(&row).iter().any(|label| {
        label.is_mapped() && label.has_css_class("reminder") && label.label().is_empty()
    }));
    let target =
        super::super::actions::chat_row_action_target(&ChatTarget::new(account, ANA), true);
    gtk::prelude::WidgetExt::activate_action(&window, "chatrow.mark-read", Some(&target)).unwrap();
    settle();
    assert!(app.model().open_chat.active_chat.is_none());
    assert!(drain_commands(&mut commands).iter().any(
        |command| matches!(command, crate::backend::Command::MarkRead { chat, .. } if chat == ANA)
    ));
    send(&events, &notifier, Event::Chats(fixture()));
    app.emit(Input::SelectChat(account, ANA.into()));
    settle();

    // Activating the row, as a click does, replaces the list.
    list.emit_by_name::<()>("activate", &[&0u32]);
    settle();
    assert!(app.model().showing_archived());
    assert_eq!(row_ids(&app.model()), [LIA, DIEGO, NINA]);
    assert_eq!(app.model().open_chat.active_chat.as_deref(), Some(ANA));
    assert_eq!(
        app.model().chats.selection_model.selected(),
        gtk::INVALID_LIST_POSITION,
        "the open chat is not in the archive, so nothing is highlighted"
    );
    assert_eq!(app.model().chat_projection.selected_id(), Some(ANA));
    wait_for_frames(&window, 3);
    assert!(
        groups[0]
            .ancestor(gtk::Box::static_type())
            .is_some_and(|picker| !picker.is_visible()),
        "the section picker gives way to the archived header"
    );
    assert!(
        widgets_of::<gtk::SearchEntry>(&window)
            .iter()
            .any(|entry| entry.is_mapped()),
        "the archive can be searched"
    );
    app.emit(Input::SearchChats("die".into()));
    settle();
    assert_eq!(row_ids(&app.model()), [DIEGO]);
    app.emit(Input::SearchChats(String::new()));
    settle();
    assert_eq!(row_ids(&app.model()), [LIA, DIEGO, NINA]);
    assert!(mapped_label(&window, "Archived"));
    let back = mapped_button(&window, "go-previous-symbolic").expect("back arrow");
    assert!(back.is_focusable());
    assert!(
        back.tooltip_text().is_none(),
        "the arrow carries no visible \"Back\" label"
    );
    {
        let sections = menu_sections(&app.model().chat_menu);
        assert!(
            sections
                .iter()
                .flatten()
                .all(|(_, action)| action != "win.show-archived-chats"),
            "the archive is already on screen"
        );
    }
    capture(&window, "08-archived-chats.png");

    // The arrow returns to the main list with the open chat selected.
    back.emit_clicked();
    settle();
    assert!(!app.model().showing_archived());
    assert_eq!(row_ids(&app.model()), main_ids(true));
    assert_eq!(app.model().chats.selection_model.selected(), 1);
    assert!(mapped_button(&window, "go-previous-symbolic").is_none());

    // The header menu reaches the same list.
    gtk::prelude::WidgetExt::activate_action(&window, "win.show-archived-chats", None).unwrap();
    settle();
    assert!(app.model().showing_archived());
    assert_eq!(row_ids(&app.model()), [LIA, DIEGO, NINA]);
    app.emit(Input::HideArchivedChats);
    settle();
    assert_eq!(row_ids(&app.model()), main_ids(true));

    // The row has no chat behind it: no menu, no open chat.
    app.emit(Input::ChatRowMenu {
        target: ChatTarget::new(account, ARCHIVED_ENTRY_ID),
        x: 10.0,
        y: 10.0,
    });
    settle();
    assert!(app.model().chat_row_menu.upgrade().is_none());
    assert_eq!(app.model().open_chat.active_chat.as_deref(), Some(ANA));

    // Search and filters hide the row; clearing them brings it back.
    app.emit(Input::SearchChats("tea".into()));
    settle();
    assert_eq!(row_ids(&app.model()), [TEAM]);
    app.emit(Input::SearchChats(String::new()));
    app.emit(Input::Filter(ChatFilterInput::Unread(true)));
    settle();
    assert_eq!(row_ids(&app.model()), [TEAM]);
    app.emit(Input::Filter(ChatFilterInput::Unread(false)));
    settle();
    assert_eq!(row_ids(&app.model()), main_ids(true));

    // Search and filters wait while the archive is open, and come back.
    let search = widgets_of::<gtk::SearchEntry>(&window)
        .into_iter()
        .find(|entry| entry.is_mapped())
        .unwrap();
    app.emit(Input::Filter(ChatFilterInput::Unread(true)));
    settle();
    search.set_text("a");
    assert_eq!(app.model().chat_projection.query(), "");
    gtk::prelude::WidgetExt::activate_action(&window, "win.show-archived-chats", None).unwrap();
    settle();
    assert_eq!(app.model().chat_projection.query(), "");
    assert!(!app.model().chat_filters.unread_only);
    assert_eq!(row_ids(&app.model()), [LIA, DIEGO, NINA]);
    app.emit(Input::HideArchivedChats);
    settle();
    assert_eq!(app.model().chat_projection.query(), "a");
    assert!(app.model().chat_filters.unread_only);
    assert_eq!(row_ids(&app.model()), [TEAM]);
    assert!(
        widgets_of::<gtk::SearchEntry>(&window)
            .iter()
            .any(|entry| entry.is_mapped() && entry.text() == "a"),
        "the search entry shows the restored query"
    );
    search.set_text("");
    app.emit(Input::Filter(ChatFilterInput::Unread(false)));
    settle();
    assert_eq!(row_ids(&app.model()), main_ids(true));

    app.emit(Input::ShowStatus(true));
    settle();
    assert!(app.model().status_ui.tab);
    assert!(!list.is_mapped());
    capture(&window, "status.png");
    gtk::prelude::WidgetExt::activate_action(&window, "win.show-archived-chats", None).unwrap();
    settle();
    assert!(!app.model().status_ui.tab);
    assert!(app.model().showing_archived());
    app.emit(Input::HideArchivedChats);
    settle();

    app.emit(Input::ShowCalls(true));
    settle();
    assert!(app.model().calls.tab);
    assert!(!list.is_mapped());
    capture(&window, "calls.png");
    gtk::prelude::WidgetExt::activate_action(&window, "win.show-archived-chats", None).unwrap();
    settle();
    assert!(!app.model().calls.tab);
    assert!(app.model().showing_archived());
    app.emit(Input::HideArchivedChats);
    settle();

    // Cancelling the confirmation changes nothing.
    drain_commands(&mut commands);
    app.emit(Input::SelectChat(account, TEAM.into()));
    settle();
    app.emit(Input::ToggleSelectedArchive);
    settle();
    let dialog = app
        .widget()
        .visible_dialog()
        .expect("archive confirmation")
        .downcast::<adw::AlertDialog>()
        .unwrap();
    assert_eq!(dialog.heading().unwrap().as_str(), "Archive Chat?");
    dialog.emit_by_name::<()>("response", &[&"cancel"]);
    dialog.close();
    settle();
    assert!(archive_commands(&drain_commands(&mut commands)).is_empty());
    assert_eq!(row_ids(&app.model()), main_ids(true));

    // Archiving the open chat keeps it open and shows it in the archive.
    app.emit(Input::SelectChat(account, ANA.into()));
    settle();
    app.emit(Input::ToggleSelectedArchive);
    settle();
    let dialog = app
        .widget()
        .visible_dialog()
        .expect("archive confirmation")
        .downcast::<adw::AlertDialog>()
        .unwrap();
    wait_for_frames(&window, 3);
    capture(&window, "10-archive-current-chat.png");
    dialog.emit_by_name::<()>("response", &[&"archive"]);
    dialog.close();
    settle();
    assert_eq!(
        archive_commands(&drain_commands(&mut commands)),
        [(ANA.to_owned(), true)]
    );
    assert!(
        !app.model().showing_archived(),
        "nothing moves before the backend reports an update"
    );
    let mut archived_ana = chat(ANA, "Ana", 0, true, 100);
    archived_ana.archived = true;
    send(
        &events,
        &notifier,
        Event::ChatUpdated(Box::new(archived_ana)),
    );
    assert_eq!(archive_state_of(&app, ANA), Some(true));
    assert!(app.model().showing_archived());
    assert_eq!(row_ids(&app.model()), [ANA, LIA, DIEGO, NINA]);
    assert_eq!(app.model().open_chat.active_chat.as_deref(), Some(ANA));
    assert_eq!(app.model().chats.selection_model.selected(), 0);
    wait_for_frames(&window, 3);
    capture(&window, "11-archived-chats-ana.png");

    // The open archived chat offers to unarchive, not to open the archive.
    {
        let sections = menu_sections(&app.model().chat_menu);
        let archive = sections
            .iter()
            .flatten()
            .find(|(_, action)| action == "win.chat-archive")
            .unwrap();
        assert_eq!(archive.0.replace('_', ""), "Unarchive Chat");
        assert!(
            sections
                .iter()
                .flatten()
                .all(|(_, action)| action != "win.show-archived-chats")
        );
    }

    // Back shows the main list without Ana, who stays open.
    app.emit(Input::HideArchivedChats);
    settle();
    let mut without_ana = main_ids(true);
    without_ana.remove(1);
    assert_eq!(row_ids(&app.model()), without_ana);
    assert_eq!(app.model().open_chat.active_chat.as_deref(), Some(ANA));
    assert_eq!(
        app.model().chats.selection_model.selected(),
        gtk::INVALID_LIST_POSITION
    );
    wait_for_frames(&window, 3);
    capture(&window, "13-chats-after-archiving-ana.png");
    let entry = row_wrapper(&list, ARCHIVED_ENTRY_ID).unwrap();
    assert!(mapped_label(&entry, "3"), "Ana has no unread messages");

    // Unarchiving from the archive returns to the main list with Ana selected.
    gtk::prelude::WidgetExt::activate_action(&window, "win.show-archived-chats", None).unwrap();
    settle();
    assert_eq!(app.model().chats.selection_model.selected(), 0);
    drain_commands(&mut commands);
    app.emit(Input::ToggleSelectedArchive);
    settle();
    assert!(
        app.widget().visible_dialog().is_none(),
        "unarchiving needs no confirmation"
    );
    assert_eq!(
        archive_commands(&drain_commands(&mut commands)),
        [(ANA.to_owned(), false)]
    );
    send(
        &events,
        &notifier,
        Event::ChatUpdated(Box::new(chat(ANA, "Ana", 0, false, 100))),
    );
    assert!(!app.model().showing_archived());
    assert_eq!(row_ids(&app.model()), main_ids(true));
    assert_eq!(app.model().chats.selection_model.selected(), 1);
    assert_eq!(app.model().open_chat.active_chat.as_deref(), Some(ANA));

    // A change made on the phone moves the list the same way.
    let mut remote = fixture();
    remote[0].archived = true;
    send(&events, &notifier, Event::Chats(remote));
    assert!(app.model().showing_archived());
    assert_eq!(row_ids(&app.model())[0], ANA);
    assert_eq!(app.model().open_chat.active_chat.as_deref(), Some(ANA));
    app.emit(Input::HideArchivedChats);
    settle();

    // Opening an archived chat and unarchiving the last ones empties the archive.
    gtk::prelude::WidgetExt::activate_action(&window, "win.show-archived-chats", None).unwrap();
    settle();
    app.emit(Input::CloseChat);
    settle();
    assert!(app.model().open_chat.active_chat.is_none());
    for (id, name, unread, activity) in [
        (ANA, "Ana", 0, 100),
        (LIA, "Lia", 1, 50),
        (DIEGO, "Diego", 4, 49),
        (NINA, "Nina", 2, 48),
    ] {
        send(
            &events,
            &notifier,
            Event::ChatUpdated(Box::new(chat(id, name, unread, false, activity))),
        );
    }
    assert!(app.model().showing_archived());
    assert!(app.model().chat_ids.is_empty());
    wait_for_frames(&window, 3);
    assert!(mapped_label(&window, "No Archived Chats"));
    capture(&window, "08-empty-archive.png");
    resize_content(360);
    capture(&window, "narrow-empty-archive.png");
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceLight);
    settle();
    wait_for_frames(&window, 3);
    capture(&window, "light-narrow-empty-archive.png");
    resize_content(960);
    capture(&window, "light-empty-archive.png");
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
    app.emit(Input::HideArchivedChats);
    settle();
    assert!(
        !row_ids(&app.model()).contains(&ARCHIVED_ENTRY_ID.to_owned()),
        "nothing archived, no row"
    );

    // Keyboard: the row is reached and opened with the keys.
    send(&events, &notifier, Event::Chats(fixture()));
    app.emit(Input::SearchChats(String::new()));
    settle();
    assert_eq!(row_ids(&app.model())[0], ARCHIVED_ENTRY_ID);
    if std::env::var("ZAPTIDE_TEST_PRIVATE_WAYLAND").as_deref() == Ok("1") {
        let entry = row_wrapper(&list, ARCHIVED_ENTRY_ID).unwrap();
        native_wayland_input_on(window.upcast_ref(), &entry, "move");
        wait_until("pointer hovers over Archived", || {
            entry.state_flags().contains(gtk::StateFlags::PRELIGHT)
        });
        assert!(!app.model().showing_archived());
        wait_for_frames(&window, 3);
        capture(&window, "hover-archived-row.png");
        assert!(list.grab_focus());
        wait_for_frames(&window, 2);
        native_wayland_input_on(window.upcast_ref(), list.upcast_ref(), "Down");
        wait_until("Down highlights the archived row", || {
            app.model().chats.selection_model.selected() == 0
        });
        send(&events, &notifier, Event::Chats(fixture()));
        assert_eq!(app.model().chats.selection_model.selected(), 0);
        wait_for_frames(&window, 3);
        assert!(row_wrapper(&list, ARCHIVED_ENTRY_ID).unwrap().has_focus());
        capture(&window, "keyboard-focus-archived-row.png");
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceLight);
        settle();
        wait_for_frames(&window, 3);
        capture(&window, "light-keyboard-focus-archived-row.png");
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
        native_wayland_input_on(window.upcast_ref(), list.upcast_ref(), "Return");
        wait_until("Return opens the archived chats", || {
            app.model().showing_archived()
        });
        assert_eq!(row_ids(&app.model()), [LIA, DIEGO, NINA]);
        app.emit(Input::HideArchivedChats);
        settle();

        // A pointer click on the row opens it as well.
        let entry = row_wrapper(&list, ARCHIVED_ENTRY_ID).unwrap();
        native_wayland_input_on(window.upcast_ref(), &entry, "click");
        wait_until("a click opens the archived chats", || {
            app.model().showing_archived()
        });
        app.emit(Input::HideArchivedChats);
        settle();
    }

    // The scroll position survives a visit to the archive.
    let many: Vec<_> = (0..80)
        .map(|index| {
            chat(
                &format!("fixture-{index:03}@s.whatsapp.net"),
                &format!("Fixture {index:03}"),
                0,
                false,
                1000 - i64::from(index),
            )
        })
        .chain([
            chat(LIA, "Lia", 1, true, 50),
            chat(NINA, "Nina", 0, true, 48),
        ])
        .collect();
    send(&events, &notifier, Event::Chats(many));
    wait_until("long list", || app.model().chats.len() == 81);
    let scroller = list
        .ancestor(gtk::ScrolledWindow::static_type())
        .and_downcast::<gtk::ScrolledWindow>()
        .unwrap();
    wait_until("scrollable", || {
        scroller.vadjustment().upper() > scroller.vadjustment().page_size() * 2.0
    });
    let at_top = first_visible_row(&list, &scroller, &row_ids(&app.model())).unwrap();
    assert_eq!(
        at_top.0, ARCHIVED_ENTRY_ID,
        "the row scrolls with the list and starts at the top"
    );
    scroller.vadjustment().set_value(1000.0);
    wait_for_frames(&window, 4);
    let scrolled = first_visible_row(&list, &scroller, &row_ids(&app.model())).unwrap();
    assert_ne!(
        scrolled.0, ARCHIVED_ENTRY_ID,
        "the row scrolled out of sight with the rows"
    );
    assert!(row_wrapper(&list, ARCHIVED_ENTRY_ID).is_none_or(|row| !row.is_mapped()));
    capture(&window, "09-chats-after-scrolling.png");
    app.emit(Input::ShowArchivedChats);
    wait_for_frames(&window, 4);
    assert_eq!(row_ids(&app.model()), [LIA, NINA]);
    app.emit(Input::HideArchivedChats);
    wait_for_frames(&window, 6);
    let restored = first_visible_row(&list, &scroller, &row_ids(&app.model())).unwrap();
    assert_eq!(restored.0, scrolled.0, "same first visible chat");
    assert!(
        (restored.1 - scrolled.1).abs() <= 2.0,
        "restored at {} instead of {}",
        restored.1,
        scrolled.1
    );
    // The proxy keeps its value across the restore and shifts its range.
    scroller
        .vadjustment()
        .set_value(scroller.vadjustment().lower());
    wait_for_frames(&window, 8);
    let top = first_visible_row(&list, &scroller, &row_ids(&app.model())).unwrap();
    assert_eq!(top.0, ARCHIVED_ENTRY_ID, "the row returns at the top");

    // At 360 pixels the list occupies the window.
    send(&events, &notifier, Event::Chats(fixture()));
    app.emit(Input::CloseChat);
    resize_content(360);
    settle();
    wait_for_frames(&window, 3);
    let entry = row_wrapper(&list, ARCHIVED_ENTRY_ID).expect("archived row at the minimum width");
    assert!(entry.is_mapped() && entry.width() >= 300);
    capture(&window, "narrow-01-chats.png");
    list.emit_by_name::<()>("activate", &[&0u32]);
    settle();
    wait_for_frames(&window, 3);
    assert_eq!(row_ids(&app.model()), [LIA, DIEGO, NINA]);
    assert!(mapped_button(&window, "go-previous-symbolic").is_some());
    capture(&window, "narrow-08-archived.png");

    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceLight);
    settle();
    wait_for_frames(&window, 3);
    capture(&window, "light-narrow-08-archived.png");
    app.emit(Input::HideArchivedChats);
    settle();
    wait_for_frames(&window, 3);
    capture(&window, "light-narrow-01-chats.png");
    resize_content(960);
    app.emit(Input::SelectChat(account, ANA.into()));
    settle();
    wait_for_frames(&window, 3);
    capture(&window, "light-01-open-chat.png");
    app.emit(Input::ShowArchivedChats);
    settle();
    wait_for_frames(&window, 3);
    assert_eq!(row_ids(&app.model()), [LIA, DIEGO, NINA]);
    capture(&window, "light-08-archived.png");
    window.destroy();
}
