use super::*;
use crate::model::{
    Content, Media, Reaction,
    status::{STATUS_TEXT_MAX_CHARS, StatusItem, StatusThread},
};
use std::time::{SystemTime, UNIX_EPOCH};
use support::{assert_in_view, widgets_of};

const CONTACT: &str = "15550000101@s.whatsapp.net";

#[test]
#[ignore = "needs a display"]
fn status_updates_fit_the_viewer_whatever_their_text() {
    let data = tempfile::tempdir().unwrap();
    let gtk_app = test_app("dev.luminusos.ZapTide.StatusTextFixture");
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
    window.present();
    let notifier = app.model().notifier.clone();
    let send = |event| send_event(&events, &notifier, event);
    send(Event::Link(LinkStatus::Connected));
    send(Event::Chats(vec![crate::model::Chat::new(
        CONTACT.into(),
        "Maya Santos".into(),
    )]));
    app.emit(Input::ShowStatus(true));
    let updates = app.model().status_ui.list.clone();
    wait_until("updates", || updates.is_mapped());

    send(Event::Statuses(vec![StatusThread {
        sender: CONTACT.into(),
        name: "Maya Santos".into(),
        from_me: false,
        muted: false,
        items: vec![update(Content::text("Hello"))],
    }]));
    wait_until("my status and recent row", || {
        let mut my_row = None;
        let mut peer_row = None;
        let mut idx = 0;
        while let Some(row) = updates.row_at_index(idx) {
            if row.widget_name() == "status-new" {
                my_row = Some(row);
            } else if row.widget_name() == format!("status-thread:{CONTACT}") {
                peer_row = Some(row);
            }
            idx += 1;
        }
        my_row.is_some() && peer_row.is_some()
    });
    wait_for_frames(&window, 3);
    let my_label = widgets_of::<gtk::Label>(&updates)
        .into_iter()
        .find(|label| label.label() == gettext("My status"))
        .expect("My status label");
    let peer_label = widgets_of::<gtk::Label>(&updates)
        .into_iter()
        .find(|label| label.label() == "Maya Santos")
        .expect("peer status label");
    let my_x = my_label.compute_bounds(&updates).unwrap().x();
    let peer_x = peer_label.compute_bounds(&updates).unwrap().x();
    assert!(
        (my_x - peer_x).abs() <= 1.0,
        "My status title should align with other status rows: my_x={my_x}, peer_x={peer_x}"
    );

    let link = format!("https://example.com/{}", "synthetic".repeat(20));
    let long = "Synthetic words. "
        .chars()
        .cycle()
        .take(STATUS_TEXT_MAX_CHARS)
        .collect::<String>();
    let cases = [
        (
            "a short text",
            "Good morning",
            update(Content::text("Good morning")),
        ),
        ("a link", &link, update(Content::text(&link))),
        ("a long text", &long, update(Content::text(&long))),
        ("a caption with a link", &link, update(photo(&link))),
        ("a long caption", &long, update(photo(&long))),
        (
            "many reactions",
            "Good morning",
            StatusItem {
                from_me: true,
                reactions: ('\u{1f600}'..'\u{1f610}').map(reaction).collect(),
                ..update(Content::text("Good morning"))
            },
        ),
    ];
    for width in [960, 360] {
        window.set_default_size(width, 640);
        wait_until("window width", || window.width() == width);
        for (name, text, item) in &cases {
            send(Event::Statuses(vec![StatusThread {
                sender: CONTACT.into(),
                name: "Maya Santos".into(),
                from_me: item.from_me,
                muted: false,
                items: vec![item.clone()],
            }]));
            app.emit(Input::OpenStatus(CONTACT.into()));
            let find = || {
                widgets_of::<gtk::Label>(&window)
                    .into_iter()
                    .find(|label| label.is_mapped() && label.label() == *text)
            };
            wait_until("status", || find().is_some());
            wait_for_frames(&window, 3);
            let label = find().unwrap();
            let viewer = app.model().status_viewer.clone().unwrap();
            let shown = format!("{name} in a {width}px window");
            assert_in_view(&window, &shown, &viewer.widget);
            let bounds = viewer.widget.compute_bounds(&window).unwrap();
            assert!(
                bounds.y() + bounds.height() <= window.height() as f32,
                "{shown} reaches {bounds:?}"
            );
            if matches!(item.content, Content::Text { .. }) {
                for arrow in widgets_of::<gtk::Button>(&viewer.widget)
                    .into_iter()
                    .filter(|button| button.has_css_class("zaptide-viewer-nav"))
                {
                    let arrow = arrow.compute_bounds(&label).unwrap();
                    assert!(
                        arrow.x() + arrow.width() <= 0.0 || arrow.x() >= label.width() as f32,
                        "{shown} runs under the arrow at {arrow:?}"
                    );
                }
            }
            if *text == "Good morning" {
                assert_eq!(label.layout().line_count(), 1, "{shown}");
            }
            if *text == long && width == 360 {
                let scroll = label
                    .ancestor(gtk::ScrolledWindow::static_type())
                    .and_downcast::<gtk::ScrolledWindow>()
                    .expect("scrolling text")
                    .vadjustment();
                assert!(scroll.upper() > scroll.page_size(), "{shown} scrolls");
                assert!(!viewer.is_paused(), "{shown} plays until it is scrolled");
                scroll.set_value(scroll.upper());
                assert!(viewer.is_paused(), "{shown} waits for its reader");
            }
            app.emit(Input::CloseStatusViewer);
            wait_until("closed status", || app.model().status_viewer.is_none());
            wait_until("updates", || updates.is_mapped());
        }
    }
}

fn update(content: Content) -> StatusItem {
    StatusItem {
        id: "status".into(),
        sender: CONTACT.into(),
        sender_name: None,
        from_me: false,
        timestamp: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64,
        content,
        thumbnail: None,
        background: None,
        viewed: false,
        reactions: vec![],
        viewers: vec![],
    }
}

fn photo(caption: &str) -> Content {
    Content::Image {
        caption: Some(caption.into()),
        media: Media {
            mime: "image/jpeg".into(),
            size: 412_000,
            width: Some(1280),
            height: Some(720),
            path: None,
            state: Default::default(),
            view_once: false,
        },
    }
}

fn reaction(emoji: char) -> Reaction {
    Reaction {
        sender: String::new(),
        from_me: false,
        emoji: emoji.into(),
        count: None,
    }
}
