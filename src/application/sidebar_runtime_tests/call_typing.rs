use super::*;
use crate::application::calls::CallAction;
use crate::model::call::{CallDirection, CallPhase, CallSession};
use crate::model::status::{StatusItem, StatusThread};
use support::widgets_of;

const CHAT: &str = "15550000101@s.whatsapp.net";

#[test]
#[ignore = "needs a private Wayland display"]
fn a_call_that_interrupts_typing_is_not_answered_by_the_next_key() {
    let data = tempfile::tempdir().unwrap();
    let gtk_app = test_app("dev.luminusos.ZapTide.CallTypingFixture");
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    let (backend, events, mut commands) = Backend::detached_with_commands();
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
    let account = app.model().active_account;
    send(Event::Link(LinkStatus::Connected));
    // Every chat is a stop for Tab.
    let mut chats = vec![crate::model::Chat::new(
        CHAT.into(),
        "Synthetic caller".into(),
    )];
    chats.extend((0..30).map(|index| {
        crate::model::Chat::new(
            format!("155501{index:05}@s.whatsapp.net"),
            format!("Synthetic chat {index}"),
        )
    }));
    send(Event::Chats(chats));
    wait_until("the chats", || !app.model().chat_snapshots.is_empty());
    app.emit(Input::SelectChat(account, CHAT.into()));
    let text = app.model().composer_view.text_view().clone();
    wait_until("composer", || text.is_mapped() && window.is_active());
    let ring = |id: &str| {
        send(Event::Call(call(id)));
        wait_until("call screen", || {
            app.model().calls.live_id() == Some(id) && app.model().calls.live_view.is_mapped()
        });
        wait_for_frames(&window, 10);
    };
    let focus = || gtk::prelude::GtkWindowExt::focus(&window);
    let on_call_button = || {
        focus().is_some_and(|widget| {
            widget.is::<gtk::Button>() && widget.is_ancestor(&app.model().calls.live_view)
        })
    };
    let mut type_on = |expected: &str| {
        for key in ["space", "Return"] {
            native_wayland_input_on(window.upcast_ref(), window.upcast_ref(), key);
            wait_for_frames(&window, 5);
        }
        while let Ok(command) = commands.try_recv() {
            assert!(
                !matches!(
                    command,
                    crate::backend::Command::AnswerCall
                        | crate::backend::Command::DeclineCall
                        | crate::backend::Command::HangUpCall
                        | crate::backend::Command::EndAndAnswerWaiting
                        | crate::backend::Command::DeclineWaitingCall
                ),
                "typing in {expected} must not touch the call"
            );
        }
    };
    let end = |id: &str| {
        let mut session = call(id);
        session.phase = CallPhase::Ended(crate::model::CallOutcome::Missed);
        send(Event::Call(session));
        wait_for_frames(&window, 5);
    };

    assert!(text.grab_focus());
    ring("composer");
    assert!(!on_call_button(), "{:?}", focus());
    type_on("the composer");
    for key in ["Down", "Right", "KP_Down"] {
        native_wayland_input_on(window.upcast_ref(), window.upcast_ref(), key);
        wait_for_frames(&window, 5);
        assert!(!on_call_button(), "{key} moved on to {:?}", focus());
    }
    for action in [CallAction::Decline, CallAction::Answer] {
        native_wayland_input_on(window.upcast_ref(), window.upcast_ref(), "Tab");
        wait_for_frames(&window, 5);
        assert!(
            app.model()
                .calls
                .live_control(action)
                .is_some_and(|button| button.has_focus()),
            "Tab must reach {action:?}, not {:?}",
            focus()
        );
    }
    end("composer");
    native_wayland_input_on(window.upcast_ref(), window.upcast_ref(), "Tab");
    wait_for_frames(&window, 5);
    assert!(
        app.model()
            .calls
            .live_control(CallAction::BackToChat)
            .is_some_and(|button| button.has_focus()),
        "Tab must reach the chat again, not {:?}",
        focus()
    );

    // The next call finds the text field still hidden by the one that ended.
    app.emit(Input::SelectChat(account, CHAT.into()));
    wait_until("composer", || text.is_mapped());
    assert!(text.grab_focus());
    ring("missed");
    end("missed");
    ring("right-after");
    assert_eq!(app.model().calls.live_id(), Some("right-after"));
    assert!(!on_call_button(), "{:?}", focus());
    type_on("a composer hidden by the call before");
    end("right-after");

    // Even when all three events arrive before the window draws again.
    app.emit(Input::SelectChat(account, CHAT.into()));
    wait_until("composer", || text.is_mapped());
    assert!(text.grab_focus());
    let mut missed = call("batch-missed");
    missed.phase = CallPhase::Ended(crate::model::CallOutcome::Missed);
    for session in [call("batch-missed"), missed, call("batch-next")] {
        send(Event::Call(session));
    }
    wait_until("the next call", || {
        app.model().calls.live_id() == Some("batch-next")
    });
    wait_for_frames(&window, 10);
    assert!(!on_call_button(), "{:?}", focus());
    end("batch-next");

    // A call that waited behind the one that cut off the text moves up.
    for account in [account, crate::account::AccountId(99)] {
        app.emit(Input::SelectChat(app.model().active_account, CHAT.into()));
        wait_until("composer", || text.is_mapped());
        assert!(text.grab_focus());
        ring("first");
        let mut second = call("moves-up");
        second.chat = "15550000102@s.whatsapp.net".into();
        app.state()
            .get_mut()
            .model
            .waiting_changed(account, Some(second.clone()));
        wait_for_frames(&window, 5);
        assert!(!on_call_button(), "{:?}", focus());
        native_wayland_input_on(window.upcast_ref(), window.upcast_ref(), "Tab");
        wait_for_frames(&window, 5);
        assert!(
            [CallAction::DeclineWaiting, CallAction::EndAndAnswer]
                .into_iter()
                .filter_map(|action| app.model().calls.live_control(action))
                .any(|button| button.has_focus()),
            "Tab must reach the waiting call, not {:?}",
            focus()
        );
        end("first");
        if account == app.model().active_account {
            send(Event::CallWaiting(None));
            send(Event::Call(second.clone()));
        }
        wait_for_frames(&window, 10);
        assert_eq!(app.model().calls.live_id(), Some("moves-up"));
        assert!(!on_call_button(), "{:?}", focus());
        type_on("a composer two calls covered");
        app.state().get_mut().model.calls.forget_live();
    }

    // A dialog stays above the call and keeps what is typed into it.
    let field = gtk::Entry::new();
    let dialog = adw::Dialog::builder().child(&field).build();
    dialog.present(Some(&window));
    wait_until("dialog", || field.is_mapped());
    assert!(field.grab_focus());
    ring("dialog");
    assert!(focus().is_some_and(|widget| widget.is_ancestor(&field)));
    type_on("a dialog");
    end("dialog");
    dialog.force_close();
    wait_until("closed dialog", || !field.is_mapped());

    send(Event::Statuses(vec![status_thread()]));
    app.emit(Input::OpenStatus(CHAT.into()));
    wait_until("status viewer", || app.model().status_viewer.is_some());
    let viewer = app.model().status_viewer.clone().unwrap();
    let reply = widgets_of::<gtk::Entry>(&viewer.widget).remove(0);
    wait_until("status reply", || reply.is_mapped());
    assert!(reply.grab_focus());
    ring("status-reply");
    assert!(!on_call_button(), "{:?}", focus());
    type_on("a status reply");
    end("status-reply");

    // The search field stays visible beside a call, so typing goes on in it.
    let mut live = call("live");
    live.phase = CallPhase::Connected {
        since: crate::util::now(),
    };
    send(Event::Call(live));
    wait_for_frames(&window, 5);
    let search = widgets_of::<gtk::SearchEntry>(&window)
        .into_iter()
        .find(|entry| entry.is_mapped())
        .expect("chat search");
    assert!(search.grab_focus());
    let searching = || focus().is_some_and(|widget| widget.is_ancestor(&search));
    let mut second = call("second");
    second.chat = "15550000102@s.whatsapp.net".into();
    send(Event::CallWaiting(Some(second)));
    wait_for_frames(&window, 10);
    assert!(searching(), "{:?}", focus());
    type_on("the search");
    send(Event::CallWaiting(None));
    end("live");

    assert!(search.grab_focus());
    ring("search");
    assert!(searching(), "{:?}", focus());
    type_on("the search");
    end("search");

    // Without typing, the call still offers its answer button.
    gtk::prelude::GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
    ring("idle");
    wait_until("a focused call button", on_call_button);
    end("idle");

    // In a narrow window the call replaces the chat list and its search.
    window.set_default_size(360, 600);
    let split = app.model().shell.main_split_view();
    wait_until("a narrow window", || split.is_collapsed());
    app.emit(Input::SidebarShown(true));
    wait_until("the chat list", || search.is_mapped());
    wait_for_frames(&window, 10);
    assert!(search.grab_focus());
    ring("narrow-search");
    assert!(!on_call_button(), "{:?}", focus());
    type_on("the search of a narrow window");
    end("narrow-search");
    window.close();
}

fn call(id: &str) -> CallSession {
    CallSession::new(id.into(), CHAT.into(), CallDirection::Incoming, false, 100)
}

fn status_thread() -> StatusThread {
    StatusThread {
        sender: CHAT.into(),
        name: "Synthetic caller".into(),
        from_me: false,
        muted: false,
        items: vec![StatusItem {
            id: "status".into(),
            sender: CHAT.into(),
            sender_name: None,
            from_me: false,
            timestamp: crate::util::now(),
            content: crate::model::Content::text("Synthetic status"),
            thumbnail: None,
            background: None,
            viewed: false,
            reactions: vec![],
            viewers: vec![],
        }],
    }
}
