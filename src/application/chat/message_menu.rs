use super::*;

/// Express a row-local click in the list's coordinates without sending GTK objects across threads.
pub(super) fn message_menu_position(
    row: &gtk::Widget,
    x: f64,
    y: f64,
) -> Option<gtk::graphene::Point> {
    let list = row.ancestor(gtk::ListView::static_type())?;
    row.compute_point(&list, &gtk::graphene::Point::new(x as f32, y as f32))
}

impl NativeApplication {
    /// Scrolls to a message and selects it: the row takes focus, with its
    /// ring forced visible, and becomes the target of reply/copy actions.
    pub(super) fn scroll_message_into_view(&mut self, id: &str) {
        let Some(position) = self
            .open_chat
            .message_ids
            .iter()
            .position(|message| message == id)
        else {
            return;
        };
        self.message_target = Some(id.to_owned());
        self.message_target_selection = None;
        if let Some(window) = self.messages.view.root().and_downcast::<gtk::Window>() {
            window.set_focus_visible(true);
        }
        motion::place_row(
            &self.messages.view,
            position as u32,
            id.to_owned(),
            motion::RowPlace::UpperThird,
            gtk::ListScrollFlags::FOCUS,
            |root| {
                root.add_css_class("zaptide-message-flash");
                gtk::glib::timeout_add_local_once(
                    std::time::Duration::from_millis(1800),
                    move || root.remove_css_class("zaptide-message-flash"),
                );
            },
        );
    }

    pub(super) fn show_message_menu(
        &mut self,
        id: String,
        x: f32,
        y: f32,
        selected_text: Option<String>,
        sender: &AppSender,
    ) {
        reaction_drawer::dismiss();
        // Selection mode acts on the picked set, not one message.
        if self.message_selection.is_some() {
            return;
        }
        if !self.open_chat.message_ids.contains(&id) {
            return;
        }
        let Some(parent) = self.message_menu.parent() else {
            return;
        };
        let Some(point) = self
            .messages
            .view
            .compute_point(&parent, &gtk::graphene::Point::new(x, y))
        else {
            return;
        };
        self.message_target = Some(id);
        self.message_target_selection = selected_text;
        let rect = gtk::gdk::Rectangle::new(point.x() as i32, point.y() as i32, 1, 1);
        self.message_menu
            .set_menu_model(Some(&self.message_menu_model()));
        let current = self.selected_message().and_then(|message| {
            message
                .reactions
                .iter()
                .find(|reaction| reaction.from_me)
                .map(|reaction| reaction.emoji.clone())
        });
        self.message_menu.add_child(
            &reaction_bar(&self.message_menu, &parent, rect, current, sender),
            "reactions",
        );
        self.message_menu.set_pointing_to(Some(&rect));
        crate::native_popover::fit_menu(&self.message_menu);
        reaction_drawer::suspend();
        self.message_menu.popup();
    }

    pub(super) fn present_media_viewer(
        &mut self,
        page: crate::native_media_widgets::viewer::MediaViewer,
        messages: Vec<String>,
    ) {
        self.media_viewer_host.append(&page.widget);
        self.sidebar_visible = false;
        self.media_viewer = Some(page);
        self.media_viewer_messages = messages;
        let host = self.media_viewer_host.downgrade();
        gtk::glib::idle_add_local_once(move || {
            if let Some(host) = host.upgrade() {
                host.child_focus(gtk::DirectionType::TabForward);
            }
        });
    }

    pub(super) fn close_media_viewer(&mut self) {
        if self.media_viewer.take().is_none() {
            return;
        }
        self.media_viewer_messages.clear();
        while let Some(child) = self.media_viewer_host.first_child() {
            self.media_viewer_host.remove(&child);
        }
        self.offer_composer();
    }

    /// Actions for the right-clicked message, grouped as GNOME menus are.
    pub(super) fn message_menu_model(&self) -> gtk::gio::Menu {
        let menu = gtk::gio::Menu::new();
        let Some(message) = self.selected_message() else {
            return menu;
        };
        if matches!(message.content, crate::model::Content::System { .. }) {
            // A line about the chat has nothing to reply to, copy or forward.
            let delete = gtk::gio::Menu::new();
            delete.append(Some(&gettext("Delete for Me")), Some("message.delete"));
            menu.append_section(None, &delete);
            return menu;
        }
        let open = gtk::gio::Menu::new();
        if self.attachment_action_available() {
            let downloaded = message
                .content
                .media()
                .is_some_and(|media| media.path.is_some());
            open.append(
                Some(&if downloaded {
                    gettext("Open Attachment")
                } else {
                    gettext("Download Attachment")
                }),
                Some("message.attachment"),
            );
            if downloaded {
                open.append(Some(&gettext("Show in Folder")), Some("message.folder"));
                open.append(Some(&gettext("Save Attachment…")), Some("message.save"));
            }
        }
        if matches!(
            &message.content,
            crate::model::Content::Text {
                preview: Some(_),
                ..
            }
        ) {
            open.append(Some(&gettext("Open Link")), Some("message.open-link"));
        }
        if message.quoted.is_some() {
            open.append(
                Some(&gettext("Go to Quoted Message")),
                Some("message.quoted"),
            );
        }
        let reactions = gtk::gio::Menu::new();
        let item = gtk::gio::MenuItem::new(None, None);
        item.set_attribute_value("custom", Some(&"reactions".to_variant()));
        reactions.append_item(&item);
        let respond = gtk::gio::Menu::new();
        if copy_image_path(message).is_some() {
            respond.append(Some(&gettext("Copy Image")), Some("message.copy-image"));
        }
        if message_text(message).is_some() {
            respond.append(Some(&gettext("Copy Text")), Some("message.copy"));
        }
        // Channel posts take no replies, and forwarding their unencrypted
        // media as ordinary messages is not supported.
        let channel = crate::model::is_channel_id(&message.chat);
        if !channel {
            respond.append(Some(&gettext("Reply")), Some("message.reply"));
        }
        if self.open_chat.editable_messages.contains_key(&message.id) {
            respond.append(Some(&gettext("Edit")), Some("message.edit"));
        }
        if !channel {
            respond.append(Some(&gettext("Forward…")), Some("message.forward"));
        }
        let star = if self.starred.contains(&message.id) {
            gettext("Unstar")
        } else {
            gettext("Star")
        };
        respond.append(Some(&star), Some("message.star"));
        if self.keep_offered(message) {
            let keep = if self.open_chat.kept.contains(&message.id) {
                gettext("Unkeep")
            } else {
                gettext("Keep")
            };
            respond.append(Some(&keep), Some("message.keep"));
        }
        if !channel && pins::can_pin(message) {
            if self.is_pinned(&message.id) {
                respond.append(Some(&gettext("Unpin")), Some("message.unpin"));
            } else {
                let durations = gtk::gio::Menu::new();
                for seconds in pins::PIN_CHOICES {
                    let item =
                        gtk::gio::MenuItem::new(Some(&pins::pin_choice_label(seconds)), None);
                    item.set_action_and_target_value(
                        Some("message.pin"),
                        Some(&seconds.to_variant()),
                    );
                    durations.append_item(&item);
                }
                respond.append_submenu(Some(&gettext("Pin")), &durations);
            }
        }
        respond.append(Some(&gettext("Select")), Some("message.select"));
        let vote = gtk::gio::Menu::new();
        if self.selected_poll_can_vote() {
            for (index, option) in self
                .selected_poll_options()
                .unwrap_or_default()
                .iter()
                .enumerate()
            {
                let item = gtk::gio::MenuItem::new(
                    Some(&gettext("Vote: {option}").replace("{option}", option)),
                    None,
                );
                item.set_action_and_target_value(
                    Some("message.vote"),
                    Some(&(index as u32).to_variant()),
                );
                vote.append_item(&item);
            }
        }
        let delete = gtk::gio::Menu::new();
        delete.append(Some(&gettext("Delete for Me")), Some("message.delete"));
        if message.from_me {
            delete.append(
                Some(&gettext("Delete for Everyone")),
                Some("message.delete-everyone"),
            );
        }
        for section in [reactions, open, respond, vote, delete] {
            if section.n_items() > 0 {
                menu.append_section(None, &section);
            }
        }
        menu
    }
}
