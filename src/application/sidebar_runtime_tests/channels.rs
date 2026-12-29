use super::*;
use crate::backend::{ChannelEdit, Command};
use crate::model::{ChannelRole, Chat};
use support::{assert_in_view, widgets_of, window_controls};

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
    let gtk_app = test_app("dev.luminusos.ZapTide.ChannelActionsFixture");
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
    let verified_icon = widgets_of::<gtk::Image>(&info)
        .into_iter()
        .find(|image| image.is_visible() && image.has_css_class("accent"))
        .and_then(|image| image.icon_name())
        .expect("verified channel icon");
    assert!(
        gtk::IconTheme::for_display(&info.display()).has_icon(verified_icon.as_str()),
        "verified channel icon {verified_icon:?} must exist in the active icon theme"
    );
    let actions = widgets_of::<adw::ButtonRow>(&info);
    assert_eq!(actions.len(), 1);
    assert!(
        actions[0].has_css_class("button") && actions[0].has_css_class("destructive-action"),
        "Unfollow button row must keep AdwButtonRow's button class"
    );
    wait_for_frames(&window, 2);
    assert!(
        actions[0].height() >= 40,
        "Unfollow button row should not collapse vertically: {}px",
        actions[0].height()
    );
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

fn busy_post(chat: &str, index: i64) -> crate::model::Message {
    let mut post = tests::grouping_message(
        &format!("post-{index:02}"),
        chat,
        false,
        1_700_000_000 + index * 60,
    );
    post.chat = chat.into();
    post.reactions = (0..40)
        .map(|reaction| crate::model::Reaction {
            sender: format!("aggregate-{reaction}"),
            from_me: false,
            emoji: char::from_u32(0x1F600 + reaction).unwrap().into(),
            count: Some(1_000 + u64::from(reaction)),
        })
        .collect();
    post
}

/// Like a wheel or key press, takes over from the scroll to the latest message.
fn scroll_by_hand(adjustment: &gtk::Adjustment, value: f64) {
    motion::cancel_auto_scroll();
    adjustment.set_value(value);
}

struct OpenChannel {
    app: AppHandle,
    window: adw::ApplicationWindow,
    title: gtk::Button,
    name: gtk::Label,
    events: mpsc::Sender<Event>,
    commands: tokio::sync::mpsc::UnboundedReceiver<Command>,
    _app: adw::Application,
    data: tempfile::TempDir,
}

impl OpenChannel {
    const ID: &str = "123@newsletter";

    fn launch(app_id: &str) -> Self {
        let data = tempfile::tempdir().unwrap();
        let gtk_app = test_app(app_id);
        gtk::Settings::default()
            .unwrap()
            .set_gtk_enable_animations(false);
        let (backend, events, commands) = Backend::detached_with_commands();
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
        send_event(&events, &notifier, Event::Link(LinkStatus::Connected));
        let followed = channel(Self::ID, ChannelRole::Subscriber);
        send_event(&events, &notifier, Event::Chats(vec![followed]));
        wait_until("followed channel", || {
            !app.model().chat_snapshots.is_empty()
        });
        app.emit(Input::ShowStatus(true));
        app.emit(Input::OpenChannel(Self::ID.into()));
        wait_until("channel request", || {
            app.model().transcript_requests.initial.is_some()
        });
        let title = app.window().conversation_title();
        let name = app.window().conversation_name();
        assert!(name.is_mapped() && name.label() == "City news");
        Self {
            app,
            window,
            title,
            name,
            events,
            commands,
            _app: gtk_app,
            data,
        }
    }

    fn send(&self, event: Event) {
        send_event(&self.events, &self.app.model().notifier, event);
    }

    /// Fills the channel past one screen and waits at the latest post.
    fn send_busy_posts(&self) {
        let model = self.app.model();
        let request = model.transcript_requests.initial;
        let adjustment = model.messages.view.vadjustment().unwrap();
        drop(model);
        self.send(Event::Messages {
            chat: Self::ID.into(),
            messages: (0..20).map(|index| busy_post(Self::ID, index)).collect(),
            keep_states: vec![],
            older: false,
            complete: true,
            request,
        });
        wait_until("latest channel post", || {
            self.app.model().open_chat.message_ids.len() == 20
                && adjustment.upper() > adjustment.page_size()
                && adjustment.value() + adjustment.page_size() >= adjustment.upper() - 1.0
        });
    }
}

#[test]
#[ignore = "needs a display"]
fn busy_channel_posts_keep_the_header_and_jump_button_in_view() {
    let fixture = OpenChannel::launch("dev.luminusos.ZapTide.ChannelLayoutFixture");
    let OpenChannel {
        app, window, title, ..
    } = &fixture;
    fixture.send_busy_posts();
    let adjustment = app.model().messages.view.vadjustment().unwrap();
    let at_end = || adjustment.value() + adjustment.page_size() >= adjustment.upper() - 1.0;
    let header = title
        .ancestor(adw::HeaderBar::static_type())
        .expect("conversation header");
    let menu = widgets_of::<gtk::MenuButton>(&header)
        .into_iter()
        .find(|button| button.is_mapped())
        .expect("chat menu");
    let jump = widgets_of::<gtk::Button>(window)
        .into_iter()
        .find(|button| button.has_css_class("zaptide-jump-button"))
        .expect("jump button");
    for width in [960, 360] {
        window.set_default_size(width, 640);
        wait_until("window width", || window.width() == width);
        wait_for_frames(window, 3);
        wait_until("latest post", at_end);
        assert!(!jump.is_visible(), "nothing to jump to at {width}px");
        scroll_by_hand(&adjustment, 0.0);
        wait_until("jump button", || jump.is_mapped());
        wait_for_frames(window, 3);
        assert_in_view(window, "title", title);
        assert_in_view(window, "chat menu", &menu);
        assert_in_view(window, "window controls", &window_controls(&header));
        assert_in_view(window, "jump button", &jump);
        jump.emit_clicked();
        wait_until("back at the latest post", || at_end() && !jump.is_visible());
    }
}

#[test]
#[ignore = "needs a display"]
fn a_crowded_post_opens_its_other_reactions_and_holds_them_still() {
    let mut fixture = OpenChannel::launch("dev.luminusos.ZapTide.OtherReactionsFixture");
    let view = fixture.app.model().messages.view.clone();
    let adjustment = view.vadjustment().unwrap();
    let mut post = busy_post(OpenChannel::ID, 19);
    fixture.send_busy_posts();
    let more = || {
        widgets_of::<gtk::MenuButton>(&view)
            .into_iter()
            .rfind(|button| button.is_mapped() && button.has_css_class("zaptide-reaction-more"))
            .expect("more reactions")
    };
    let chips = |root: &gtk::Widget| {
        widgets_of::<gtk::Button>(root)
            .into_iter()
            .filter(|button| button.has_css_class("zaptide-reaction-chip"))
            .collect::<Vec<_>>()
    };
    let label = |chip: &gtk::Button| chip.label().unwrap().to_string();
    let open = |more: &gtk::MenuButton| {
        more.popup();
        wait_until("other reactions", || {
            more.popover().is_some_and(|popover| popover.is_mapped())
        });
        more.popover().unwrap()
    };
    let last = more();
    let shown = last.parent().unwrap();
    assert_eq!(widgets_of::<gtk::Label>(&last)[0].label(), "+33");
    assert_eq!(chips(&shown).len(), 7);
    assert_eq!(label(&chips(&shown)[0]), "\u{1F627} 1039");

    let popover = open(&last);
    let others = chips(popover.upcast_ref());
    assert_eq!(others.len(), 33);
    assert_eq!(label(&others[0]), "\u{1F620} 1032");

    // An open channel keeps sending counts while the reader picks.
    post.reactions[0].count = Some(9_000);
    fixture.send(Event::MessageUpdated(Box::new(post.clone())));
    wait_until("live count", || {
        chips(&shown).first().map(label).as_deref() == Some("\u{1F600} 9000")
    });
    wait_for_frames(&fixture.window, 3);
    assert!(popover.is_mapped());
    assert_eq!(chips(popover.upcast_ref()), others);

    others[0].emit_clicked();
    let commands = &mut fixture.commands;
    wait_until("reaction", || {
        std::iter::from_fn(|| commands.try_recv().ok()).any(|command| {
            matches!(command, Command::React { chat, message, emoji }
                if chat == OpenChannel::ID && message == post.id && emoji == "\u{1F620}")
        })
    });
    wait_until("closed reactions", || !popover.is_mapped());

    let popover = open(&last);
    assert_eq!(label(&chips(popover.upcast_ref())[0]), "\u{1F621} 1033");
    scroll_by_hand(&adjustment, 0.0);
    wait_for_frames(&fixture.window, 3);
    assert!(!popover.is_mapped());

    scroll_by_hand(&adjustment, adjustment.upper());
    wait_for_frames(&fixture.window, 3);
    let last = more();
    let shown = last.parent().unwrap();
    let popover = open(&last);
    post.reactions.clear();
    fixture.send(Event::MessageUpdated(Box::new(post)));
    wait_until("no reactions", || !shown.is_visible());
    assert!(!popover.is_mapped() && last.parent().is_none());
}

#[test]
#[ignore = "needs a display"]
fn an_open_channel_keeps_its_name_in_the_header_across_reconnects() {
    let fixture = OpenChannel::launch("dev.luminusos.ZapTide.ChannelTitleFixture");
    let OpenChannel { app, name, .. } = &fixture;
    fixture.send(Event::Link(LinkStatus::Disconnected {
        reason: "synthetic".into(),
    }));
    wait_until("link is down", || !app.model().link.is_connected());
    assert_eq!(name.label(), "City news");
    fixture.send(Event::Link(LinkStatus::Connected));
    wait_until("link is back", || app.model().link.is_connected());
    assert_eq!(name.label(), "City news");
    let mut renamed = channel(OpenChannel::ID, ChannelRole::Subscriber);
    renamed.name = "Town news".into();
    fixture.send(Event::ChatUpdated(Box::new(renamed)));
    wait_until("renamed channel", || name.label() == "Town news");
}

#[test]
#[ignore = "needs a display"]
fn wide_messages_keep_the_header_in_view_in_narrow_windows() {
    use crate::model::{Content, LinkPreview, Media, PollState, SystemEvent};
    let fixture = OpenChannel::launch("dev.luminusos.ZapTide.WideMessagesFixture");
    let OpenChannel {
        app,
        window,
        title,
        name,
        ..
    } = &fixture;
    // An avatar stands beside every message of a group, the widest rows.
    let group = "120363000000000001@g.us";
    fixture.send(Event::ChatUpdated(Box::new(Chat::new(
        group.into(),
        "Friends".into(),
    ))));
    wait_until("group", || {
        app.model()
            .chat_snapshots
            .iter()
            .any(|chat| chat.id == group)
    });
    let account = app.model().active_account;
    app.emit(Input::ShowStatus(false));
    app.emit(Input::SelectChat(account, group.into()));
    wait_until("open group", || {
        app.model().open_chat.active_chat.as_deref() == Some(group)
    });
    let media = Media {
        mime: "application/octet-stream".into(),
        size: 412_000,
        width: Some(1280),
        height: Some(720),
        path: None,
        state: Default::default(),
        view_once: false,
    };
    let picture = fixture.data.path().join("picture.png");
    image::RgbaImage::from_pixel(320, 320, image::Rgba([110, 130, 150, 255]))
        .save(&picture)
        .unwrap();
    let downloaded = Media {
        path: Some(picture.clone()),
        ..media.clone()
    };
    let photo = Content::Image {
        caption: None,
        media: media.clone(),
    };
    let unbroken = "Synthetic".repeat(12);
    let contents = [
        ("photo", photo.clone()),
        (
            "video",
            Content::Video {
                caption: None,
                media: media.clone(),
                seconds: Some(75),
                gif: false,
            },
        ),
        ("album", photo.clone()),
        ("album-second", photo.clone()),
        ("album-third", photo),
        (
            "voice",
            Content::Audio {
                media: media.clone(),
                seconds: Some(3_700),
                voice_note: true,
                waveform: vec![40; 64],
            },
        ),
        (
            "sent-audio",
            Content::Audio {
                media,
                seconds: Some(3_700),
                voice_note: false,
                waveform: vec![],
            },
        ),
        (
            "document",
            Content::Document {
                media: downloaded.clone(),
                file_name: format!("{unbroken}.pdf"),
                caption: None,
                pages: None,
            },
        ),
        (
            "sticker",
            Content::Sticker {
                media: downloaded,
                animated: false,
                audio: None,
            },
        ),
        (
            "link",
            Content::Text {
                text: unbroken.clone(),
                preview: Some(LinkPreview {
                    url: "https://example.com/".into(),
                    title: Some(unbroken.clone()),
                    description: Some(unbroken.clone()),
                    thumbnail: None,
                }),
            },
        ),
        (
            "poll",
            Content::Poll {
                question: unbroken.clone(),
                options: vec![unbroken.clone(), "No".into()],
                state: PollState {
                    selectable: 2,
                    counts: vec![1_250, 2],
                    voters: 1_252,
                    can_vote: true,
                    ..Default::default()
                },
            },
        ),
        (
            "location",
            Content::Location {
                latitude: -23.5,
                longitude: -46.6,
                name: Some(unbroken.clone()),
                address: Some(unbroken.clone()),
            },
        ),
        (
            "pin",
            Content::System {
                event: SystemEvent::Pinned,
            },
        ),
    ];
    let messages: Vec<_> = contents
        .into_iter()
        .enumerate()
        .map(|(index, (id, content))| {
            let mut message =
                tests::grouping_message(id, &unbroken, false, 1_700_000_000 + index as i64);
            message.chat = group.into();
            message.content = content;
            message.from_me = id == "sent-audio";
            message.thumbnail =
                matches!(id, "link" | "location").then(|| std::fs::read(&picture).unwrap());
            message
        })
        .collect();
    let count = messages.len();
    let request = app.model().transcript_requests.initial;
    fixture.send(Event::Messages {
        chat: group.into(),
        messages,
        keep_states: vec![],
        older: false,
        complete: true,
        request,
    });
    wait_until("group messages", || {
        app.model().open_chat.message_ids.len() == count
    });
    let view = app.model().messages.view.clone();
    let rows = || {
        widgets_of::<gtk::Box>(&view)
            .into_iter()
            .filter(|row| row.has_css_class("zaptide-message-item"))
    };
    let row = |id: &str| rows().find(|row| row.widget_name() == id);
    let photo = || {
        row("photo")
            .and_then(|row| widgets_of::<gtk::Picture>(&row).pop())
            .filter(|photo| photo.is_mapped() && photo.height() == 169)
    };
    for id in ["link", "location"] {
        wait_until("decoded thumbnail", || {
            row(id).is_some_and(|row| {
                widgets_of::<gtk::Image>(&row).iter().any(|image| {
                    image.has_css_class("zaptide-link-thumbnail") && image.is_visible()
                })
            })
        });
    }
    assert_eq!(name.label(), "Friends");
    let header = title
        .ancestor(adw::HeaderBar::static_type())
        .expect("group header");
    let adjustment = view.vadjustment().unwrap();
    // The last two are the narrowest beside the chat list and the narrowest
    // the window gets, when a phone maximizes it.
    window.set_width_request(MIN_MAXIMIZED_WIDTH);
    for (width, whole_photo) in [(960, true), (641, false), (MIN_MAXIMIZED_WIDTH, false)] {
        window.set_default_size(width, 640);
        wait_until("window width", || window.width() == width);
        wait_for_frames(window, 3);
        let widest = rows()
            .max_by_key(|row| row.measure(gtk::Orientation::Horizontal, -1).0)
            .expect("message rows")
            .widget_name();
        assert_in_view(window, &format!("messages, {widest} the widest,"), &view);
        assert_in_view(window, "window controls", &window_controls(&header));
        scroll_by_hand(&adjustment, 0.0);
        wait_until("photo", || photo().is_some());
        let shown = photo().unwrap().width();
        assert_eq!(
            shown == 300,
            whole_photo,
            "photo is {shown}px wide in a {width}px window"
        );
    }
}
