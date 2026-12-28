use super::*;
use crate::i18n::gettext;

fn add_nested_menu_child(menu: &gtk::Widget, child: &impl IsA<gtk::Widget>, id: &str) -> bool {
    if let Some(popover) = menu.downcast_ref::<gtk::PopoverMenu>()
        && popover.add_child(child, id)
    {
        return true;
    }
    let mut current = menu.first_child();
    while let Some(widget) = current {
        if add_nested_menu_child(&widget, child, id) {
            return true;
        }
        current = widget.next_sibling();
    }
    false
}

impl NativeApplication {
    pub(super) fn close_chat_row_menu(&self) {
        self.chat_row_menu_target.borrow_mut().take();
        if let Some(popover) = self.chat_row_menu.upgrade() {
            self.chat_row_menu.set(None);
            popover.popdown();
        }
    }

    pub(super) fn close_chat_row_menu_for(&self, chat: &str) {
        let matches = self
            .chat_row_menu_target
            .borrow()
            .as_ref()
            .is_some_and(|target| target.chat == chat);
        if matches {
            self.close_chat_row_menu();
        }
    }

    /// Opens the menu for a pointed or focused row without opening the chat.
    pub(super) fn show_chat_row_menu(
        &self,
        target: &ChatTarget,
        x: f64,
        y: f64,
        sender: &ComponentSender<Self>,
    ) {
        let Some(known) = self.targeted_chat(target) else {
            return;
        };
        if self
            .chat_targets
            .borrow()
            .position(target.account, &target.chat)
            .is_none()
        {
            return;
        }
        self.close_chat_row_menu();
        let open = self.open_chat.active_chat.as_deref() == Some(target.chat.as_str());
        let entry = |label: String, name: &str, desired: bool| {
            let item = gtk::gio::MenuItem::new(Some(&label), None);
            item.set_action_and_target_value(
                Some(name),
                Some(&super::actions::chat_row_action_target(target, desired)),
            );
            item
        };
        let menu = gtk::gio::Menu::new();
        let section = gtk::gio::Menu::new();
        let info = if known.is_group() {
            gettext("_Group Info")
        } else {
            gettext("_Contact Info")
        };
        section.append_item(&entry(info, "chatrow.info", false));
        menu.append_section(None, &section);
        let section = gtk::gio::Menu::new();
        let pin = if known.pinned {
            gettext("Un_pin Chat")
        } else {
            gettext("_Pin Chat")
        };
        section.append_item(&entry(pin, "chatrow.pin", !known.pinned));
        let read = if known.is_unread() {
            gettext("Mark as _Read")
        } else {
            gettext("Mark as _Unread")
        };
        section.append_item(&entry(read, "chatrow.mark-read", known.is_unread()));
        let muted = known.muted(crate::util::now());
        let mute = if muted {
            gettext("_Unmute Notifications")
        } else {
            gettext("_Mute Notifications")
        };
        section.append_item(&entry(mute, "chatrow.mute", !muted));
        let archive = if known.archived {
            gettext("Un_archive Chat")
        } else {
            gettext("_Archive Chat")
        };
        section.append_item(&entry(archive, "chatrow.archive", !known.archived));
        if let Some(token) = &known.archive_uncertainty {
            let item = gtk::gio::MenuItem::new(Some(&gettext("Review Archive Status…")), None);
            item.set_action_and_target_value(
                Some("chatrow.archive-uncertainty"),
                Some(&(target.account.0, target.chat.as_str(), token.as_str()).to_variant()),
            );
            section.append_item(&item);
        }
        menu.append_section(None, &section);
        use super::lists::ListMenuAvailability;
        let availability = super::lists::list_menu_availability(
            &target.chat,
            self.link.is_connected(),
            self.custom_lists.is_some(),
            self.lists_updating,
        );
        let can_list = availability == ListMenuAvailability::Ready;
        let choices = self
            .custom_lists
            .as_deref()
            .filter(|_| can_list)
            .map(|lists| super::lists::list_choices(lists, &target.chat))
            .unwrap_or_default();
        if can_list {
            let lists = gtk::gio::Menu::new();
            let known = gtk::gio::Menu::new();
            for (index, _) in choices.iter().enumerate() {
                let item = gtk::gio::MenuItem::new(None, None);
                item.set_attribute_value("custom", Some(&format!("list-{index}").to_variant()));
                known.append_item(&item);
            }
            if known.n_items() > 0 {
                lists.append_section(None, &known);
            }
            let creation = gtk::gio::Menu::new();
            let new_list = gtk::gio::MenuItem::new(Some(&gettext("_New List…")), None);
            new_list.set_attribute_value("custom", Some(&"new-list".to_variant()));
            if self.can_create_list() {
                new_list.set_action_and_target_value(
                    Some("chatrow.newlist"),
                    Some(&(target.account.0, target.chat.as_str()).to_variant()),
                );
            } else {
                new_list.set_action_and_target_value(Some("chatrow.newlistoff"), None);
            }
            creation.append_item(&new_list);
            lists.append_section(None, &creation);
            let section = gtk::gio::Menu::new();
            section.append_submenu(Some(&gettext("Add to _List")), &lists);
            menu.append_section(None, &section);
        } else if availability != ListMenuAvailability::NotApplicable {
            let label = match availability {
                ListMenuAvailability::Updating => gettext("Add to list (updating lists…)"),
                ListMenuAvailability::Unavailable => {
                    gettext("Add to list (lists aren’t available yet)")
                }
                ListMenuAvailability::Offline => gettext("Add to list (offline)"),
                ListMenuAvailability::NotApplicable | ListMenuAvailability::Ready => unreachable!(),
            };
            let section = gtk::gio::Menu::new();
            section.append(Some(&label), Some("chatrow.listsoff"));
            menu.append_section(None, &section);
        }
        // These two work on what is on screen, so they only apply to the
        // chat that is open.
        if open {
            let section = gtk::gio::Menu::new();
            section.append_item(&entry(gettext("_Close Chat"), "chatrow.close", false));
            menu.append_section(None, &section);
            let section = gtk::gio::Menu::new();
            section.append_item(&entry(
                gettext("Copy _Transcript"),
                "chatrow.transcript",
                false,
            ));
            menu.append_section(None, &section);
        }
        let section = gtk::gio::Menu::new();
        section.append_item(&entry(gettext("Clear Chat"), "chatrow.clear", false));
        section.append_item(&entry(gettext("Delete Chat"), "chatrow.delete", false));
        menu.append_section(None, &section);
        let popover = gtk::PopoverMenu::from_model_full(&menu, gtk::PopoverMenuFlags::NESTED);
        if can_list {
            let label = gettext("_New List…").replace('_', "");
            let new_list = gtk::Button::new();
            new_list.add_css_class("flat");
            new_list.add_css_class("zaptide-list-menu-new");
            new_list.set_accessible_role(gtk::AccessibleRole::MenuItem);
            new_list.update_property(&[gtk::accessible::Property::Label(&label)]);
            new_list.set_sensitive(self.can_create_list());
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let icon = gtk::Image::from_icon_name("list-add-symbolic");
            icon.set_accessible_role(gtk::AccessibleRole::Presentation);
            content.append(&icon);
            let text = gtk::Label::new(Some(&label));
            text.set_xalign(0.0);
            content.append(&text);
            new_list.set_child(Some(&content));
            let sender = sender.clone();
            let target = target.clone();
            let popover_weak = popover.downgrade();
            new_list.connect_clicked(move |_| {
                sender.input(Input::NewListForChat(target.clone()));
                if let Some(popover) = popover_weak.upgrade() {
                    popover.popdown();
                }
            });
            assert!(add_nested_menu_child(
                popover.upcast_ref(),
                &new_list,
                "new-list"
            ));
        }
        for (index, choice) in choices.into_iter().enumerate() {
            use super::lists::ListChoiceState;
            let member = matches!(
                choice.state,
                ListChoiceState::Member
                    | ListChoiceState::Removing
                    | ListChoiceState::Deleting { member: true }
            );
            let enabled = matches!(
                choice.state,
                ListChoiceState::Available | ListChoiceState::Member
            );
            let template = match choice.state {
                ListChoiceState::Removing => gettext("{list} (removing…)"),
                ListChoiceState::Deleting { .. } => gettext("{list} (deleting…)"),
                ListChoiceState::Pending => gettext("{list} (adding…)"),
                ListChoiceState::Available | ListChoiceState::Member => "{list}".to_owned(),
            };
            let label = template.replace("{list}", &choice.label);
            let check = super::list_menu_check::ListMenuCheck::new();
            check.add_css_class("zaptide-list-menu-item");
            let direction = gtk::Widget::default_direction();
            check.set_direction(if direction == gtk::TextDirection::Rtl {
                gtk::TextDirection::Ltr
            } else {
                gtk::TextDirection::Rtl
            });
            check.set_active(member);
            check.set_sensitive(enabled);
            check.update_property(&[gtk::accessible::Property::Label(&label)]);
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            content.set_direction(direction);
            content.set_hexpand(true);
            let dot = gtk::Image::from_icon_name("media-record-symbolic");
            dot.set_pixel_size(12);
            dot.add_css_class("zaptide-list-dot");
            dot.add_css_class(crate::model::list_color::list_color_class(choice.slot));
            dot.set_accessible_role(gtk::AccessibleRole::Presentation);
            content.append(&dot);
            let (prefix, suffix) = template.split_once("{list}").unwrap_or(("", ""));
            if !prefix.is_empty() {
                content.append(&gtk::Label::new(Some(prefix)));
            }
            let text = gtk::Label::new(Some(&choice.label));
            text.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.set_max_width_chars(18);
            text.set_xalign(if direction == gtk::TextDirection::Rtl {
                1.0
            } else {
                0.0
            });
            text.set_hexpand(true);
            content.append(&text);
            if !suffix.is_empty() {
                content.append(&gtk::Label::new(Some(suffix)));
            }
            check.set_child(Some(&content));
            let sender = sender.clone();
            let target = target.clone();
            let popover_weak = popover.downgrade();
            check.connect_activate(move |_| {
                let input = if member {
                    Input::RemoveChatFromList {
                        target: target.clone(),
                        list: choice.id.clone(),
                        list_name: choice.label.clone(),
                    }
                } else {
                    Input::AddChatToList {
                        target: target.clone(),
                        list: choice.id.clone(),
                        list_name: choice.label.clone(),
                    }
                };
                sender.input(input);
                if let Some(popover) = popover_weak.upgrade() {
                    popover.popdown();
                }
            });
            let restoring = std::cell::Cell::new(false);
            check.connect_toggled(move |check| {
                if restoring.get() {
                    return;
                }
                restoring.set(true);
                check.set_active(member);
                restoring.set(false);
                check.emit_by_name::<()>("activate", &[]);
            });
            assert!(add_nested_menu_child(
                popover.upcast_ref(),
                &check,
                &format!("list-{index}")
            ));
        }
        popover.set_parent(&self.chats.view);
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::Start);
        popover.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        popover.connect_closed(|popover| {
            let popover = popover.downgrade();
            gtk::glib::idle_add_local_once(move || {
                if let Some(popover) = popover.upgrade()
                    && popover.parent().is_some()
                {
                    popover.unparent();
                }
            });
        });
        self.chat_row_menu.set(Some(&popover));
        self.chat_row_menu_target.replace(Some(target.clone()));
        crate::native_popover::fit_menu(&popover);
        popover.popup();
    }

    /// An entry of the chat list's context menu, for the chat it was opened on.
    pub(super) fn chat_row_action(
        &mut self,
        target: ChatTarget,
        action: ChatRowAction,
        sender: ComponentSender<Self>,
    ) {
        if !self.visible_targeted_chat(&target) {
            return;
        }
        let open = self.open_chat.active_chat.as_deref() == Some(target.chat.as_str());
        match action {
            ChatRowAction::Info => self.show_chat_info_of(target, sender),
            ChatRowAction::MarkRead(false) => self.mark_chat_unread(target.chat),
            ChatRowAction::MarkRead(true) => {
                self.notifications
                    .clear_chat(self.active_account, &target.chat);
                if let Some(backend) = &self.backend {
                    backend.send(crate::backend::Command::MarkRead {
                        chat: target.chat,
                        receipts: self.settings.send_read_receipts && !self.account_receipts_off,
                    });
                }
            }
            ChatRowAction::Pin(pinned) => {
                if let Some(backend) = &self.backend {
                    backend.send(crate::backend::Command::SetPinned(target.chat, pinned));
                }
            }
            ChatRowAction::Mute(muted) => {
                if let Some(backend) = &self.backend {
                    backend.send(crate::backend::Command::SetMuted(
                        target.chat,
                        muted.then_some(0),
                    ));
                }
            }
            ChatRowAction::Archive(archived) => self.archive_chat(target, archived, true, &sender),
            ChatRowAction::Close if open => self.close_chat(),
            ChatRowAction::CopyTranscript if open => self.copy_transcript(),
            ChatRowAction::Clear => self.confirm_chat_deletion(target, false, true, sender),
            ChatRowAction::Delete => self.confirm_chat_deletion(target, true, true, sender),
            ChatRowAction::Close | ChatRowAction::CopyTranscript => {}
        }
    }

    /// The result is shown only once the committed lists confirm it.
    pub(super) fn remove_chat_from_list(
        &self,
        target: ChatTarget,
        list: String,
        list_name: String,
    ) {
        if !self.can_change_chat_list(
            &target,
            &list,
            &list_name,
            super::lists::ListChoiceState::Member,
        ) {
            return;
        }
        if let Some(backend) = &self.backend {
            backend.send(crate::backend::Command::RemoveChatFromList {
                chat: target.chat,
                list,
                list_name,
            });
        }
    }

    /// The result is shown only once the committed lists confirm it.
    pub(super) fn add_chat_to_list(&self, target: ChatTarget, list: String, list_name: String) {
        if !self.can_change_chat_list(
            &target,
            &list,
            &list_name,
            super::lists::ListChoiceState::Available,
        ) {
            return;
        }
        if let Some(backend) = &self.backend {
            backend.send(crate::backend::Command::AddChatToList {
                chat: target.chat,
                list,
                list_name,
            });
        }
    }

    fn can_change_chat_list(
        &self,
        target: &ChatTarget,
        id: &str,
        name: &str,
        expected: super::lists::ListChoiceState,
    ) -> bool {
        self.visible_targeted_chat(target)
            && self.link.is_connected()
            && super::lists::can_join_list(&target.chat)
            && self.custom_lists.as_deref().is_some_and(|lists| {
                super::lists::list_choices(lists, &target.chat)
                    .iter()
                    .any(|choice| {
                        choice.id == id && choice.label == name && choice.state == expected
                    })
            })
    }
}
