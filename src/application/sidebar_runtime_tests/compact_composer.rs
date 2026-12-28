use super::*;
use support::{assert_in_view, widgets_of};

const CONTACT: &str = "15550000101@s.whatsapp.net";

fn names<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    names.into_iter().map(gettext).collect()
}

/// The buttons and the text field beside each other, by their tooltips.
fn controls(composer: &gtk::Box) -> Vec<String> {
    widgets_of::<gtk::Widget>(&composer.last_child().unwrap())
        .iter()
        .filter(|widget| widget.is_mapped())
        .filter_map(|widget| widget.tooltip_text())
        .map(Into::into)
        .collect()
}

fn open_attachments(composer: &gtk::Box) -> gtk::Popover {
    let attach = widgets_of::<gtk::MenuButton>(composer)
        .into_iter()
        .find(|button| button.tooltip_text().as_deref() == Some(&gettext("Attach")))
        .expect("attach button");
    attach.popup();
    let menu = attach.popover().unwrap();
    wait_until("attachment menu", || menu.is_mapped());
    menu
}

fn tiles(menu: &gtk::Popover) -> Vec<gtk::Button> {
    widgets_of::<gtk::Button>(menu)
        .into_iter()
        .filter(|tile| tile.is_mapped())
        .collect()
}

fn label(tile: &gtk::Button) -> String {
    widgets_of::<gtk::Label>(tile)[0].label().into()
}

fn choose(composer: &gtk::Box, name: &str) {
    let menu = open_attachments(composer);
    let name = gettext(name);
    let tile = tiles(&menu)
        .into_iter()
        .find(|tile| label(tile) == name)
        .unwrap_or_else(|| panic!("{name} is not in the attachment menu"));
    tile.emit_clicked();
    wait_until("closed attachment menu", || !menu.is_mapped());
}

#[test]
#[ignore = "needs a display"]
fn a_phone_finds_emoji_and_stickers_in_the_attachment_menu() {
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.CompactComposerFixture");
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
    let send = |event| send_event(&events, &notifier, event);
    send(Event::Link(LinkStatus::Connected));
    send(Event::Chats(vec![crate::model::Chat::new(
        CONTACT.into(),
        "Maya Santos".into(),
    )]));
    wait_until("contact", || {
        app.model().is_linked() && !app.model().chat_snapshots.is_empty()
    });
    app.emit(Input::OpenChatId(CONTACT.into()));
    let composer = app.model().composer_view.widget().clone();
    let text = app.model().composer_view.model().text_view();
    wait_until("conversation", || text.is_mapped());

    let buttons = ["Attach", "Emoji", "Sticker", "Write a message"];
    let attachments = ["Gallery", "Files", "Poll", "Mention", "Contact"];
    let ends = ["Record voice message", "Send"];
    for width in [960, 560, 360, 960] {
        let phone = width == 360;
        window.set_default_size(width, 640);
        wait_until("window width", || window.width() == width);
        wait_for_frames(&window, 3);
        let shown = buttons
            .into_iter()
            .filter(|name| !phone || !["Emoji", "Sticker"].contains(name));
        assert_eq!(
            controls(&composer),
            names(shown.chain(ends)),
            "at {width}px"
        );
        assert!(
            text.width() * 2 >= window.width() || !phone,
            "the text gets {}px of {width}",
            text.width()
        );
        let menu = open_attachments(&composer);
        let moved = ["Emoji", "Sticker"].into_iter().filter(|_| phone);
        assert_eq!(
            tiles(&menu).iter().map(label).collect::<Vec<_>>(),
            names(moved.chain(attachments)),
            "at {width}px"
        );
        menu.popdown();
        wait_until("closed attachment menu", || !menu.is_mapped());
    }

    window.set_default_size(360, 640);
    wait_until("phone width", || window.width() == 360);
    wait_for_frames(&window, 3);
    choose(&composer, "Emoji");
    let search = || {
        widgets_of::<gtk::SearchEntry>(&composer)
            .into_iter()
            .find(gtk::prelude::WidgetExt::is_mapped)
    };
    wait_until("emoji picker", || search().is_some());
    let search = search().unwrap();
    let picker = search.ancestor(gtk::Popover::static_type()).unwrap();
    search.set_text("pizza");
    search.emit_by_name::<()>("search-changed", &[]);
    search.emit_by_name::<()>("activate", &[]);
    wait_until("emoji in the draft", || {
        app.model().composer_buffer.char_count() > 0
    });
    wait_until("text field", || {
        text.is_focus() && picker.parent().is_none()
    });

    choose(&composer, "Sticker");
    wait_until("stickers", || {
        app.model()
            .sticker_picker
            .as_ref()
            .is_some_and(|(stickers, _)| stickers.is_mapped())
    });
    let (stickers, _) = app.model().sticker_picker.clone().unwrap();
    assert_in_view(&window, "sticker button", &stickers.parent().unwrap());
    stickers.popdown();
    wait_until("closed stickers", || stickers.parent().is_none());
}
