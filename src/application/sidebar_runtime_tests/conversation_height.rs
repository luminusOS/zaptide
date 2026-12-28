use super::*;
use crate::model::{Chat, Content, Reaction};

const CONTACT: &str = "15550000101@s.whatsapp.net";

/// A drag or a flick aims at a place it worked out from the height of the
/// conversation. If that changes on the way, the finger loses the messages.
#[test]
#[ignore = "needs a display"]
fn a_conversation_keeps_its_height_while_it_scrolls() {
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.ConversationHeightFixture");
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
    window.set_default_size(360, 640);
    window.present();
    let notifier = app.model().notifier.clone();
    let send = |event| send_event(&events, &notifier, event);
    send(Event::Link(LinkStatus::Connected));
    send(Event::Chats(vec![Chat::new(
        CONTACT.into(),
        "Maya Santos".into(),
    )]));
    wait_until("contact", || !app.model().chat_snapshots.is_empty());
    app.emit(Input::OpenChatId(CONTACT.into()));
    wait_until("conversation request", || {
        app.model().transcript_requests.initial.is_some()
    });
    let long = "Synthetic words. ".repeat(20);
    let link = format!("https://example.com/{}", "synthetic".repeat(12));
    let texts = [
        "Good morning",
        &long,
        "First line\n\nThird line after a blank one",
        "*bold* _it_ ~strike~ `é😀` ```mono```",
        "- bullet that needs more than one line to show its words\n1. first\n> quote",
        &link,
        "😀",
    ];
    let messages = (0..60)
        .map(|index| {
            let from_me = index % 4 == 0;
            let sender = if from_me { "me" } else { CONTACT };
            let id = format!("message-{index:02}");
            let mut message = tests::grouping_message(&id, sender, from_me, 1_000 + index);
            message.chat = CONTACT.into();
            message.content = Content::text(texts[index as usize % texts.len()]);
            if index % 5 == 0 {
                message.reactions = vec![Reaction {
                    sender: CONTACT.into(),
                    from_me: false,
                    emoji: "😀".into(),
                    count: None,
                }];
            }
            message
        })
        .collect();
    let request = app.model().transcript_requests.initial;
    send(Event::Messages {
        chat: CONTACT.into(),
        messages,
        keep_states: vec![],
        older: false,
        complete: true,
        request,
    });
    let view = app.model().messages.view.clone();
    let position = view.vadjustment().unwrap();
    wait_until("messages", || {
        position.value() > 0.0 && position.value() + position.page_size() >= position.upper()
    });
    wait_for_frames(&window, 10);

    let height = position.upper();
    while position.value() > 0.0 {
        let target = (position.value() - 100.0).max(0.0);
        position.set_value(target);
        wait_for_frames(&window, 3);
        assert_eq!(
            (position.upper(), position.value()),
            (height, target),
            "height and place of the conversation"
        );
    }
}
