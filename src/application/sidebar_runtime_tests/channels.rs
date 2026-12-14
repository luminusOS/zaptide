use super::*;
use crate::backend::{ChannelEdit, Command};
use crate::model::{ChannelRole, Chat};
use support::widgets_of;

fn channel(id: &str, role: ChannelRole) -> Chat {
    let mut chat = Chat::new(id.into(), "City news".into());
    chat.read_only = !role.can_post();
    let info = chat.channel.as_mut().unwrap();
    info.role = role;
    info.verified = true;
    info.subscriber_count = 50;
    info.description = Some("Local updates".into());
    info.invite_code = Some("0029VaSynthetic123".into());
    chat
}

fn respond(dialog: &adw::AlertDialog, response: &str) {
    assert!(dialog.has_response(response));
    dialog.emit_by_name::<()>("response", &[&response]);
    dialog.close();
}

fn submit_editor(dialog: &adw::Dialog, creating: bool) {
    let fields = widgets_of::<adw::EntryRow>(dialog);
    let [name, description] = fields.as_slice() else {
        panic!("expected name and description");
    };
    let submit = dialog
        .default_widget()
        .unwrap()
        .downcast::<gtk::Button>()
        .unwrap();
    assert!(!submit.is_sensitive());
    if creating {
        name.set_text("  ");
        assert!(!submit.is_sensitive());
        name.set_text(" City news ");
        description.set_text(" Local updates ");
    } else {
        assert_eq!(name.text(), "City news");
        assert_eq!(description.text(), "Local updates");
        description.set_text("");
    }
    assert!(submit.is_sensitive());
    submit.emit_clicked();
}

#[test]
#[ignore = "needs a display"]
fn channel_invites_and_management_respect_membership() {
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.ChannelActionsFixture");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    let (backend, events, mut commands) = Backend::detached_with_commands();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let window = app.widget().clone();
    window.set_default_size(960, 640);
    window.present();
    let notifier = app.model().notifier.clone();
    let send = |event| send_event(&events, &notifier, event);
    let list = app.model().status_ui.list.clone();
    let row = |name: &str| {
        (0..)
            .map_while(|i| list.row_at_index(i))
            .find(|row| row.widget_name() == name)
    };
    let activate = |name: &str| {
        wait_until(name, || row(name).is_some());
        list.emit_by_name::<()>("row-activated", &[&row(name).unwrap()]);
    };
    let dialog = || {
        wait_until("channel dialog", || window.visible_dialog().is_some());
        window.visible_dialog().unwrap()
    };
    let closed = || wait_until("dialog closed", || window.visible_dialog().is_none());
    let mut expect = |description, predicate: &dyn Fn(&Command) -> bool| {
        wait_until(description, || {
            std::iter::from_fn(|| commands.try_recv().ok()).any(|cmd| predicate(&cmd))
        });
    };
    send(Event::Link(LinkStatus::Connected));
    send(Event::Chats(vec![]));
    app.emit(Input::ShowStatus(true));
    wait_until("Updates", || list.is_mapped());
    activate("channel-follow-link");
    let invite = dialog().downcast::<adw::AlertDialog>().unwrap();
    let entry = invite
        .extra_child()
        .unwrap()
        .downcast::<gtk::Entry>()
        .unwrap();
    entry.set_text("https://example.org/channel/0029VaSynthetic123");
    assert!(!invite.is_response_enabled("open"));
    let link = "https://whatsapp.com/channel/0029VaSynthetic123";
    entry.set_text(link);
    assert!(invite.is_response_enabled("open"));
    respond(&invite, "open");
    closed();
    let request = Cell::new(0);
    expect("invite lookup", &|cmd| match cmd {
        Command::PreviewChannelInvite {
            invite,
            request: token,
        } if invite == link => {
            request.set(*token);
            true
        }
        _ => false,
    });
    let id = "123@newsletter";
    let preview = Box::new(channel(id, ChannelRole::Guest));
    send(Event::ChatUpdated(preview.clone()));
    send(Event::ChannelInvitePreview {
        request: request.get(),
        result: Ok(preview),
    });
    wait_until("channel preview", || app.model().previewing_channel());
    assert!(row("channel-row:123@newsletter").is_none());
    app.emit(Input::FollowOpenChannel);
    expect(
        "follow",
        &|cmd| matches!(cmd, Command::FollowChannel { chat } if chat == id),
    );
    send(Event::ChatUpdated(Box::new(channel(
        id,
        ChannelRole::Subscriber,
    ))));
    send(Event::ChannelFollowed {
        chat: id.into(),
        error: None,
    });
    activate("channel-row:123@newsletter");
    assert!(app.model().channel_read_only());
    assert!(!app.model().previewing_channel());
    let menu = |chat: &str| {
        app.emit(Input::ChannelMenu(chat.into(), 12.0, 20.0));
        let mapped = || {
            widgets_of::<gtk::PopoverMenu>(&list)
                .into_iter()
                .find(|menu| menu.is_mapped())
        };
        wait_until("channel menu", || mapped().is_some());
        mapped().unwrap()
    };
    let subscriber = menu(id);
    assert!(subscriber.activate_action("channel.delete", None).is_err());
    subscriber.activate_action("channel.info", None).unwrap();
    subscriber.popdown();
    let info = dialog();
    let actions = widgets_of::<adw::ButtonRow>(&info);
    assert_eq!(actions.len(), 1);
    widgets_of::<adw::SwitchRow>(&info)[0].set_active(true);
    expect(
        "mute",
        &|cmd| matches!(cmd, Command::SetMuted(chat, Some(0)) if chat == id),
    );
    actions[0].emit_by_name::<()>("activated", &[]);
    wait_until("unfollow confirmation", || {
        window
            .visible_dialog()
            .is_some_and(|d| d.is::<adw::AlertDialog>())
    });
    respond(&dialog().downcast().unwrap(), "unfollow");
    closed();
    expect(
        "unfollow",
        &|cmd| matches!(cmd, Command::UnfollowChannel { chat } if chat == id),
    );
    send(Event::ChatDeleted(id.into()));
    send(Event::ChannelUnfollowed {
        chat: id.into(),
        error: None,
    });
    activate("channel-create");
    submit_editor(&dialog(), true);
    closed();
    expect(
        "create",
        &|cmd| matches!(cmd, Command::CreateChannel { name, description: Some(description), picture: None } if name == "City news" && description == "Local updates"),
    );
    let owned = "456@newsletter";
    send(Event::ChatUpdated(Box::new(channel(
        owned,
        ChannelRole::Owner,
    ))));
    send(Event::ChannelCreated {
        result: Ok(owned.into()),
    });
    wait_until("own channel", || {
        app.model().open_chat.active_chat.as_deref() == Some(owned)
            && row("channel-row:456@newsletter").is_some()
    });
    assert!(!app.model().channel_read_only());
    app.emit(Input::ShowEditChannel(owned.into()));
    submit_editor(&dialog(), false);
    closed();
    expect(
        "clear description only",
        &|cmd| matches!(cmd, Command::UpdateChannel { chat, edit } if chat == owned && *edit == ChannelEdit { description: Some(String::new()), ..Default::default() }),
    );
    send(Event::ChannelUpdated {
        chat: owned.into(),
        error: Some("Not connected to WhatsApp.".into()),
    });
    wait_until("offline feedback", || {
        app.model().status == sanitized_error_feedback("Not connected")
    });
    let owner = menu(owned);
    assert!(owner.activate_action("channel.unfollow", None).is_err());
    owner.activate_action("channel.delete", None).unwrap();
    owner.popdown();
    respond(&dialog().downcast().unwrap(), "delete");
    closed();
    expect(
        "delete",
        &|cmd| matches!(cmd, Command::DeleteChannel { chat } if chat == owned),
    );
    send(Event::ChatDeleted(owned.into()));
    send(Event::ChannelDeleted {
        chat: owned.into(),
        error: None,
    });
    wait_until("empty channels", || {
        row("channel-create").is_some()
            && row("channel-row:456@newsletter").is_none()
            && app.model().open_chat.active_chat.is_none()
    });
}
