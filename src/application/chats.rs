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

/// Captures the displayed account and chat ID before a GTK activation is queued.
#[derive(Default)]
pub(super) struct ChatTargets {
    account: Option<crate::account::AccountId>,
    ids: Vec<String>,
    revision: u64,
}

impl ChatTargets {
    pub(super) fn sync(&mut self, account: crate::account::AccountId, ids: &[String]) {
        if self.account != Some(account) || self.ids != ids {
            self.revision = self.revision.wrapping_add(1);
        }
        self.account = Some(account);
        ids.clone_into(&mut self.ids);
    }

    pub(super) fn revision(&self) -> u64 {
        self.revision
    }

    pub(super) fn get(&self, position: u32) -> Option<(crate::account::AccountId, String)> {
        Some((self.account?, self.ids.get(position as usize)?.clone()))
    }

    pub(super) fn for_id(&self, chat: &str) -> Option<ChatTarget> {
        let account = self.account?;
        self.position(account, chat)?;
        Some(ChatTarget::new(account, chat))
    }

    pub(super) fn position(&self, account: crate::account::AccountId, chat: &str) -> Option<u32> {
        if self.account != Some(account) {
            return None;
        }
        self.ids
            .iter()
            .position(|id| id == chat)
            .map(|position| position as u32)
    }
}

fn chat_row(
    chat: &crate::model::Chat,
    avatar: Option<std::path::PathBuf>,
    open: bool,
    list_labels: Vec<ListTag>,
) -> ChatRow {
    let unread = (chat.unread != 0).then(|| chat.unread.to_string());
    let muted = chat.muted(crate::util::now());
    let delivery = chat
        .last
        .as_ref()
        .filter(|last| last.from_me)
        .map_or(crate::model::Delivery::None, |last| last.status);
    let preview = chat
        .last
        .as_ref()
        .map(|last| last.summary.clone())
        .unwrap_or_else(|| "No messages yet".into());
    ChatRow {
        id: chat.id.clone(),
        last_activity: chat.last_activity,
        name: chat.name.clone(),
        preview,
        list_labels,
        unread,
        avatar,
        pinned: chat.pinned,
        muted,
        quiet: muted || chat.archived,
        delivery,
        open,
    }
}

fn update_chat_rows(
    chats: &mut TypedListView<ChatRow, gtk::SingleSelection>,
    rows: Vec<ChatRow>,
    selected: Option<&str>,
    at_top: bool,
) {
    use super::sidebar_coordinates::RestorePlan;
    let old_len = chats.len() as usize;
    let (prefix, removed, inserted) = changed_span(old_len, &rows, |position, row| {
        chats
            .get(position as u32)
            .is_some_and(|item| *item.borrow() == *row)
    });
    // A chat whose preview, badge or avatar changed in place keeps its list
    // item. Replacing it moves GTK's scroll anchor and the focused row, which
    // a click arriving before the next allocation turns into a jump.
    if removed == inserted
        && (prefix..prefix + inserted).all(|position| {
            chats
                .get(position as u32)
                .is_some_and(|item| item.borrow().id == rows[position].id)
        })
    {
        let selected_position = selected.and_then(|id| rows.iter().position(|row| row.id == id));
        for (position, row) in rows.into_iter().enumerate().skip(prefix).take(inserted) {
            rebind_chat_row(chats, position as u32, row);
        }
        chats
            .selection_model
            .set_selected(selected_position.map_or(gtk::INVALID_LIST_POSITION, |i| i as u32));
        return;
    }
    let coordinates = chats
        .view
        .parent()
        .and_downcast::<super::sidebar_coordinates::SidebarCoordinates>();
    let changed = removed != 0 || inserted != 0;
    let destination = if changed && !at_top {
        let ids: Vec<_> = rows.iter().map(|row| row.id.clone()).collect();
        coordinates
            .as_ref()
            .map_or(RestorePlan::NoGeometry, |bridge| bridge.begin_restore(&ids))
    } else {
        if at_top
            && changed
            && let Some(bridge) = coordinates.as_ref()
        {
            bridge.cancel_restore();
        }
        RestorePlan::NoGeometry
    };
    let selected_position = selected.and_then(|id| rows.iter().position(|row| row.id == id));
    if removed + inserted > old_len.max(rows.len()) / 2 {
        chats.clear();
        chats.extend_from_iter(rows);
    } else {
        for _ in 0..removed {
            chats.remove(prefix as u32);
        }
        for (offset, row) in rows.into_iter().skip(prefix).take(inserted).enumerate() {
            chats.insert((prefix + offset) as u32, row);
        }
    }
    chats
        .selection_model
        .set_selected(selected_position.map_or(gtk::INVALID_LIST_POSITION, |i| i as u32));
    if let RestorePlan::Anchor(position) = destination {
        chats
            .view
            .scroll_to(position, gtk::ListScrollFlags::NONE, None);
    } else if (at_top || matches!(destination, RestorePlan::NoSurvivor)) && !chats.is_empty() {
        chats.view.scroll_to(0, gtk::ListScrollFlags::NONE, None);
    }
}

fn rebind_chat_row(
    chats: &TypedListView<ChatRow, gtk::SingleSelection>,
    position: u32,
    row: ChatRow,
) {
    let Some(item) = chats.get(position) else {
        return;
    };
    if *item.borrow() == row {
        return;
    }
    let id = row.id.clone();
    *item.borrow_mut() = row;
    let mut child = chats.view.first_child();
    while let Some(current) = child {
        if let Some(mut root) = current.first_child().and_downcast::<gtk::Box>()
            && root.widget_name() == id.as_str()
        {
            // relm4's list factory keeps each row's widgets under this key.
            if let Some(mut widgets) = unsafe { root.steal_data::<ChatRowWidgets>("widgets") } {
                item.borrow_mut().bind(&mut widgets, &mut root);
                unsafe { root.set_data("widgets", widgets) };
            }
            return;
        }
        child = current.next_sibling();
    }
}

impl NativeApplication {
    pub(super) fn select_chat(&mut self, position: u32) {
        // A pending sidebar restore keeps running: opening a chat does not
        // scroll the list, and cancelling would leave the rows wherever the
        // reorder's interim `scroll_to` put them.
        self.close_media_viewer();
        self.close_status_viewer();
        let Some(chat) = self.chat_ids.get(position as usize).cloned() else {
            return;
        };
        self.calls.showing_live = false;
        if self
            .split_view
            .as_ref()
            .is_some_and(adw::NavigationSplitView::is_collapsed)
        {
            self.sidebar_visible = false;
        }
        if self.open_chat.active_chat.as_deref() != Some(&chat) {
            self.cancel_portal_requests();
            self.audio.media.stop_playback();
            self.audio.playing_audio = None;
            self.audio.picker_preview_path = None;
            self.audio.waveform_queue.clear();
            if let Some(cancel) = self.audio.waveform_cancel.take() {
                cancel.store(true, std::sync::atomic::Ordering::Release);
            }
            self.audio.audio_waveforms.clear();
            self.audio.waveform_attempted.clear();
            self.audio.audio_errors.clear();
            self.audio.audio_registry.borrow_mut().clear();
            self.audio.sticker_sound_registry.borrow_mut().clear();
        }
        self.notifications.clear_chat(self.active_account, &chat);
        if let Some(previous) = self.open_chat.active_chat.as_deref() {
            if self
                .open_chat
                .editing
                .as_ref()
                .is_some_and(|(editing_chat, _)| editing_chat == previous)
            {
                self.composer.set_draft(
                    previous,
                    self.drafts.get(previous).cloned().unwrap_or_default(),
                );
            }
            self.composer.cancel_context(previous);
        }
        self.chat_projection.select(chat.clone());
        self.chats.selection_model.set_selected(position);
        self.open_chat.active_chat = Some(chat.clone());
        self.open_chat.pinned = None;
        self.mark_open_chat();
        self.open_chat.reply_to = None;
        self.open_chat.editing = None;
        self.open_chat.pending_edit = None;
        self.draft = self.composer.draft(&chat).to_owned();
        self.composer_buffer.set_text(&self.draft);
        self.messages.clear();
        self.message_target = None;
        self.message_target_selection = None;
        self.opened_unread = self
            .chat_snapshots
            .iter()
            .find(|known| known.id == chat)
            .map_or(0, |known| known.unread as usize);
        self.unread_marker = None;
        self.recent_messages_pending = false;
        self.history_complete = false;
        self.loading_older = false;
        self.open_chat.reset_messages();
        self.message_selection = None;
        self.starred.clear();
        self.open_chat.transcript.clear();
        self.open_chat.pending_transcript.clear();
        self.audio.selected_voice = None;
        self.audio.selected_voice_message = None;
        self.page_title = self
            .chat_snapshots
            .iter()
            .find(|known| known.id == chat)
            .map(|known| known.name.clone())
            .unwrap_or_else(|| "Conversation".into());
        self.status = gettext("Loading messages");
        let request = self.transcript_requests.reload();
        if let Some(backend) = &self.backend {
            backend.send(crate::backend::Command::MarkRead {
                chat: chat.clone(),
                receipts: self.settings.send_read_receipts && !self.account_receipts_off,
            });
            backend.send(crate::backend::Command::LoadChat {
                chat,
                before: None,
                request,
            });
        }
        self.focus_composer();
    }

    pub(super) fn reset_chat_filters(&mut self, archived: bool) {
        self.chat_filters = crate::native_chat_list::ChatListFilters {
            archive: if archived {
                crate::native_chat_list::ArchiveFilter::Only
            } else {
                crate::native_chat_list::ArchiveFilter::Exclude
            },
            ..Default::default()
        };
        self.chat_projection.set_query("");
        self.search_resets += 1;
        self.chat_projection.set_filters(self.chat_filters);
        self.set_custom_list_filter(None);
    }

    pub(super) fn set_custom_list_filter(&mut self, id: Option<String>) {
        let selected = id.and_then(|id| {
            self.custom_lists
                .as_ref()?
                .iter()
                .find(|list| list.id == id)
        });
        self.selected_custom_list = selected.map(|list| list.id.clone());
        self.chat_projection
            .set_list_members(selected.map(|list| list.members.clone()));
    }

    /// Unread chats in the accounts that are not on screen.
    pub(super) fn unread_elsewhere(&self) -> usize {
        self.accounts
            .values()
            .map(|session| super::accounts::unread_chat_count(&session.chat_snapshots))
            .sum()
    }

    /// Sends the tray what changed: window visibility, unread chats that are
    /// not muted or archived, and whether notifications are on.
    pub(super) fn sync_tray(&mut self) {
        let state = crate::native_tray::TrayState {
            unread_chats: super::accounts::unread_chat_count(&self.chat_snapshots)
                + self.unread_elsewhere(),
            notifications: self.settings.notifications,
        };
        if state == self.tray_state {
            return;
        }
        if let Some(tray) = &self.tray {
            tray.update(state.clone());
        }
        if crate::portal::sandboxed() {
            crate::native_background::set_status(
                &crate::native_tray::unread_label(state.unread_chats)
                    .unwrap_or_else(|| "No unread chats".into()),
            );
        }
        self.tray_state = state;
    }

    /// Relabels the chat menu for the open chat. Rebuilt only when a label
    /// changes, so an open menu is left alone by unrelated updates.
    pub(super) fn sync_chat_menu(&mut self) {
        let state = self.selected_chat().map(|chat| {
            (
                chat.is_group(),
                chat.pinned,
                chat.muted(crate::util::now()),
                chat.archived,
            )
        });
        if state == self.chat_menu_state {
            return;
        }
        self.chat_menu_state = state;
        self.chat_menu.remove_all();
        let Some((group, pinned, muted, archived)) = state else {
            return;
        };
        let section = gtk::gio::Menu::new();
        let info = if group {
            gettext("_Group Info")
        } else {
            gettext("_Contact Info")
        };
        section.append(Some(&info), Some("win.chat-info"));
        self.chat_menu.append_section(None, &section);
        let section = gtk::gio::Menu::new();
        let pin = if pinned {
            gettext("Un_pin Chat")
        } else {
            gettext("_Pin Chat")
        };
        section.append(Some(&pin), Some("win.chat-pin"));
        let mute = if muted {
            gettext("_Unmute Notifications")
        } else {
            gettext("_Mute Notifications")
        };
        section.append(Some(&mute), Some("win.chat-mute"));
        let archive = if archived {
            gettext("Un_archive Chat")
        } else {
            gettext("_Archive Chat")
        };
        section.append(Some(&archive), Some("win.chat-archive"));
        self.chat_menu.append_section(None, &section);
        let section = gtk::gio::Menu::new();
        section.append(Some(&gettext("_Close Chat")), Some("win.chat-close"));
        self.chat_menu.append_section(None, &section);
        let section = gtk::gio::Menu::new();
        section.append(
            Some(&gettext("Copy _Transcript")),
            Some("win.copy-transcript"),
        );
        self.chat_menu.append_section(None, &section);
        let section = gtk::gio::Menu::new();
        section.append(Some(&gettext("Clear Chat")), Some("win.chat-clear"));
        section.append(Some(&gettext("Delete Chat")), Some("win.chat-delete"));
        self.chat_menu.append_section(None, &section);
    }

    pub(super) fn targeted_chat(
        &self,
        target: &ChatTarget,
    ) -> Option<&std::rc::Rc<crate::model::Chat>> {
        if self.active_account != target.account {
            return None;
        }
        self.chat_snapshots
            .iter()
            .find(|chat| chat.id == target.chat)
    }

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

    pub(super) fn visible_targeted_chat(&self, target: &ChatTarget) -> bool {
        self.targeted_chat(target).is_some()
            && self
                .chat_targets
                .borrow()
                .position(target.account, &target.chat)
                .is_some()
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

    pub(super) fn archive_chat(
        &self,
        target: ChatTarget,
        archived: bool,
        row_action: bool,
        sender: &ComponentSender<Self>,
    ) {
        let Some(chat) = self.targeted_chat(&target) else {
            return;
        };
        if archived {
            let sender = sender.clone();
            show_archive_confirmation(&self.window, chat, move || {
                sender.input(if row_action {
                    Input::SetRowChatArchived(target.clone(), true)
                } else {
                    Input::SetChatArchived(target.clone(), true)
                });
            });
        } else {
            self.set_chat_archived(target, false);
        }
    }

    pub(super) fn set_chat_archived(&self, target: ChatTarget, archived: bool) {
        if self.targeted_chat(&target).is_some()
            && let Some(backend) = &self.backend
        {
            backend.send(crate::backend::Command::SetArchived(target.chat, archived));
        }
    }

    pub(super) fn request_full_avatar(&mut self, id: String, preview: dialogs::AvatarPreview) {
        if !self.owns_avatar_preview(&preview) {
            return;
        }
        self.avatar_preview_request = self.avatar_preview_request.wrapping_add(1);
        let request = self.avatar_preview_request;
        if !self
            .backend
            .as_ref()
            .is_some_and(|backend| backend.send_avatar_preview(id, request))
        {
            preview.finish(None);
        }
        self.full_avatar = Some(preview);
    }

    pub(super) fn full_avatar_loaded(&self, request: u64, path: Option<std::path::PathBuf>) {
        if request == self.avatar_preview_request
            && let Some(preview) = &self.full_avatar
            && self.owns_avatar_preview(preview)
        {
            preview.finish(path);
        }
    }

    fn owns_avatar_preview(&self, preview: &dialogs::AvatarPreview) -> bool {
        self.info_dialog
            .upgrade()
            .filter(|dialog| self.window.visible_dialog().as_ref() == Some(dialog))
            .is_some_and(|dialog| preview.belongs_to(&dialog))
    }

    pub(super) fn close_chat_info(&mut self) {
        if let Some(preview) = self.full_avatar.take() {
            preview.cancel();
        }
        if let Some(dialog) = self.info_dialog.upgrade() {
            dialog.force_close();
        }
        self.info_dialog.set(None);
        self.info_about = None;
    }

    /// Archived chats with unread messages, as counted on the phone.
    pub(super) fn archived_unread_count(&self) -> usize {
        self.chat_snapshots
            .iter()
            .filter(|chat| chat.archived && !chat.locked && chat.unread > 0)
            .count()
    }

    pub(super) fn showing_archived(&self) -> bool {
        self.chat_filters.archive == crate::native_chat_list::ArchiveFilter::Only
    }

    fn leaves_section(&self, chat: &crate::model::Chat) -> bool {
        chat.locked || chat.archived != self.showing_archived()
    }

    /// Whether a search or filter pill, rather than an empty section, hides chats.
    fn chat_list_narrowed(&self) -> bool {
        let filters = self.chat_filters;
        !self.chat_projection.query().is_empty()
            || self.chat_projection.has_list_filter()
            || filters.unread_only
            || filters.pinned_only
            || filters.private_only
            || filters.groups_only
            || filters.muted == crate::native_chat_list::MutedFilter::Only
    }

    pub(super) fn chat_list_empty_title(&self) -> String {
        match (!self.chat_list_narrowed(), self.showing_archived()) {
            (false, _) => gettext("No Results"),
            (true, true) => gettext("No Archived Chats"),
            (true, false) => gettext("No Chats Yet"),
        }
    }

    pub(super) fn chat_list_empty_description(&self) -> String {
        match (!self.chat_list_narrowed(), self.showing_archived()) {
            (false, _) => gettext("No chats match this search or filter."),
            (true, true) => gettext("Archived conversations appear here."),
            (true, false) => gettext("Conversations appear here as WhatsApp syncs."),
        }
    }

    pub(super) fn selected_chat(&self) -> Option<&crate::model::Chat> {
        // The projection refreshes on a throttled flush and hides filtered-out
        // chats, so it can still name the previous chat right after opening one.
        self.open_chat
            .active_chat
            .as_ref()
            .and_then(|id| self.chat_snapshots.iter().find(|chat| &chat.id == id))
            .map(std::rc::Rc::as_ref)
    }

    pub(super) fn apply_chat_changes(&mut self, changes: Vec<ChatChange>) {
        for change in changes {
            match change {
                ChatChange::Snapshot(chats) => self.reset_chats(chats),
                ChatChange::Update(chat) => {
                    self.request_avatar(&chat.id);
                    self.update_chat(chat)
                }
                ChatChange::Remove(id) => self.remove_chat(&id),
            }
        }
    }

    fn remove_chat(&mut self, id: &str) {
        if let Some(index) = self.chat_snapshots.iter().position(|known| known.id == id) {
            self.chat_snapshots.remove(index);
            self.chats_dirty = true;
        }
        if self.open_chat.active_chat.as_deref() == Some(id) {
            self.clear_active_chat();
        }
    }

    fn reset_chats(&mut self, chats: Vec<crate::model::Chat>) {
        self.reset_shared_chats(chats.into_iter().map(std::rc::Rc::new).collect());
    }

    pub(super) fn reset_shared_chats(&mut self, chats: Vec<std::rc::Rc<crate::model::Chat>>) {
        for chat in &chats {
            self.request_avatar(&chat.id);
        }
        self.chat_snapshots = chats;
        self.chats_dirty = true;
        if self.open_chat.active_chat.as_deref().is_some_and(|id| {
            self.chat_snapshots
                .iter()
                .find(|chat| chat.id == id)
                .is_none_or(|chat| self.leaves_section(chat))
        }) {
            self.clear_active_chat();
        }
    }

    fn update_chat(&mut self, chat: crate::model::Chat) {
        if let Some(index) = self
            .chat_snapshots
            .iter()
            .position(|known| known.id == chat.id)
        {
            self.chat_snapshots.remove(index);
        }
        let index = self
            .chat_snapshots
            .partition_point(|known| known.last_activity >= chat.last_activity);
        if self.leaves_section(&chat) && self.open_chat.active_chat.as_deref() == Some(&chat.id) {
            self.clear_active_chat();
        }
        self.chat_snapshots.insert(index, std::rc::Rc::new(chat));
        self.chats_dirty = true;
    }

    /// Rebuilds the chat list widget from the snapshots, once per burst of
    /// backend changes. History sync sends thousands of chat and avatar
    /// updates; rebuilding per event froze the interface.
    pub(super) fn flush_chats(&mut self) {
        if self.chats_dirty {
            self.sync_chat_projection();
        }
    }

    /// Messages arriving in the chat on screen are read as they come in,
    /// but only while the window has focus, as on the phone.
    pub(super) fn read_open_chat(&self) {
        if !self.window.is_active() {
            return;
        }
        let Some(chat) = self.open_chat.active_chat.as_deref() else {
            return;
        };
        if self
            .chat_snapshots
            .iter()
            .any(|known| known.id == chat && known.unread > 0)
            && let Some(backend) = &self.backend
        {
            backend.send(crate::backend::Command::MarkRead {
                chat: chat.to_owned(),
                receipts: self.settings.send_read_receipts && !self.account_receipts_off,
            });
        }
    }

    pub(super) fn send_chat_deletion(&self, target: ChatTarget, delete_chat: bool) {
        // The confirmation may come from the chat list's menu, for a chat
        // that is not open; it only has to still be in the list.
        if self.targeted_chat(&target).is_none() {
            return;
        }
        if let Some(backend) = &self.backend {
            let command = if delete_chat {
                crate::backend::Command::DeleteChat(target.chat)
            } else {
                crate::backend::Command::ClearChat(target.chat)
            };
            backend.send(command);
        }
    }

    /// Moves the open-chat mark without rebuilding the list: rows between
    /// the old and new open chat would be recreated, losing scroll and focus.
    pub(super) fn mark_open_chat(&self) {
        let open = self.open_chat.active_chat.as_deref();
        for (position, id) in self.chat_ids.iter().enumerate() {
            if let Some(item) = self.chats.get(position as u32) {
                let is_open = open == Some(id.as_str());
                if item.borrow().open != is_open {
                    item.borrow_mut().open = is_open;
                }
            }
        }
        let mut row = self.chats.view.first_child();
        while let Some(current) = row {
            if let Some(root) = current.first_child() {
                if open == Some(root.widget_name().as_str()) {
                    root.add_css_class("zaptide-chat-open");
                } else {
                    root.remove_css_class("zaptide-chat-open");
                }
            }
            row = current.next_sibling();
        }
    }

    pub(super) fn sync_chat_projection(&mut self) {
        // New activity inserts rows above the visible ones, and the list keeps
        // its anchor on the old first row; stay pinned to the newest chat.
        let at_top = self
            .chats
            .view
            .parent()
            .and_downcast::<super::sidebar_coordinates::SidebarCoordinates>()
            .is_none_or(|bridge| bridge.at_top());
        if std::mem::take(&mut self.chats_dirty) {
            self.chat_projection
                .replace_shared_snapshot(self.chat_snapshots.iter().cloned());
            self.chat_projection.set_filters(self.chat_filters);
        }
        let selected = self.chat_projection.selected_id().map(str::to_owned);
        let list_labels: Vec<_> = self
            .custom_lists
            .iter()
            .flatten()
            .filter(|list| self.selected_custom_list.as_ref() != Some(&list.id))
            .map(|list| {
                (
                    ListTag {
                        name: sidebar::list_display_name(list.name.as_deref()),
                        slot: crate::model::list_color::list_color_slot(list.color),
                    },
                    &list.members,
                )
            })
            .collect();
        self.chat_ids.clear();
        let mut rows = Vec::new();
        for chat in self.chat_projection.visible() {
            self.chat_ids.push(chat.id.clone());
            let open = self.open_chat.active_chat.as_deref() == Some(chat.id.as_str());
            let labels = list_labels
                .iter()
                .filter(|(_, members)| members.contains(&chat.id))
                .map(|(label, _)| label.clone())
                .collect();
            rows.push(chat_row(
                chat,
                self.avatars.get(&chat.id).cloned(),
                open,
                labels,
            ));
        }
        self.chat_targets
            .borrow_mut()
            .sync(self.active_account, &self.chat_ids);
        let invalid_menu = self
            .chat_row_menu_target
            .borrow()
            .as_ref()
            .is_some_and(|target| !self.visible_targeted_chat(target));
        if invalid_menu {
            self.close_chat_row_menu();
        }
        update_chat_rows(&mut self.chats, rows, selected.as_deref(), at_top);
    }
}

#[cfg(test)]
mod account_selection_tests {
    use super::*;

    #[test]
    #[ignore = "requires an isolated graphical process"]
    fn filtered_chat_rejects_stale_menu_archive_confirmation() {
        use relm4::ComponentController;

        fn settle() {
            let context = gtk::glib::MainContext::default();
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(300);
            while std::time::Instant::now() < deadline {
                context.iteration(false);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }

        let data = tempfile::tempdir().unwrap();
        let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.FilteredArchiveFixture");
        relm4::main_application()
            .register(None::<&gtk::gio::Cancellable>)
            .unwrap();
        let (mut backend, events) = Backend::detached();
        let mut commands = backend.capture_commands();
        TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
        let app = NativeApplication::builder().launch(Init {
            dirs: AppDirs::under(data.path()),
        });
        app.widget().present();
        let chat = "15550000002@s.whatsapp.net";
        events
            .send(Event::Chats(vec![crate::model::Chat::new(
                chat.into(),
                "Target".into(),
            )]))
            .unwrap();
        crate::backend::Wake::wake(&app.model().notifier);
        settle();
        let target = ChatTarget::new(app.model().active_account, chat);
        app.emit(Input::ChatRowAction(
            target.clone(),
            ChatRowAction::Archive(true),
        ));
        settle();
        let dialog = app
            .widget()
            .visible_dialog()
            .expect("archive confirmation opened")
            .downcast::<adw::AlertDialog>()
            .unwrap();
        app.emit(Input::SearchChats("no matching fixture".into()));
        settle();
        dialog.emit_by_name::<()>("response", &[&"archive"]);
        settle();
        while let Ok(command) = commands.try_recv() {
            assert!(
                !matches!(command, crate::backend::Command::SetArchived(_, _)),
                "a stale menu confirmation must not archive a filtered chat"
            );
        }
        dialog.close();
        settle();
        for action in [ChatRowAction::Clear, ChatRowAction::Delete] {
            app.emit(Input::SearchChats(String::new()));
            settle();
            app.emit(Input::ChatRowAction(target.clone(), action));
            settle();
            let dialog = app
                .widget()
                .visible_dialog()
                .expect("deletion confirmation opened")
                .downcast::<adw::AlertDialog>()
                .unwrap();
            app.emit(Input::SearchChats("no matching fixture".into()));
            settle();
            dialog.emit_by_name::<()>("response", &[&"confirm"]);
            settle();
            while let Ok(command) = commands.try_recv() {
                assert!(
                    !matches!(
                        command,
                        crate::backend::Command::ClearChat(_)
                            | crate::backend::Command::DeleteChat(_)
                    ),
                    "a stale menu confirmation must not clear or delete a filtered chat"
                );
            }
            dialog.close();
            settle();
        }
        app.widget().destroy();
    }

    #[test]
    #[ignore = "requires an isolated graphical process"]
    fn filtered_chat_closes_menu_and_rejects_stale_non_list_action() {
        use relm4::ComponentController;

        fn settle() {
            let context = gtk::glib::MainContext::default();
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(300);
            while std::time::Instant::now() < deadline {
                context.iteration(false);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }

        let data = tempfile::tempdir().unwrap();
        let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.FilteredMenuFixture");
        relm4::main_application()
            .register(None::<&gtk::gio::Cancellable>)
            .unwrap();
        let (mut backend, events) = Backend::detached();
        let mut commands = backend.capture_commands();
        TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
        let app = NativeApplication::builder().launch(Init {
            dirs: AppDirs::under(data.path()),
        });
        app.widget().present();
        let chat = "15550000002@s.whatsapp.net";
        events
            .send(Event::Chats(vec![crate::model::Chat::new(
                chat.into(),
                "Target".into(),
            )]))
            .unwrap();
        crate::backend::Wake::wake(&app.model().notifier);
        settle();
        let target = ChatTarget::new(app.model().active_account, chat);
        app.emit(Input::ChatRowMenu {
            target: target.clone(),
            x: 40.0,
            y: 40.0,
        });
        settle();
        let menu = app.model().chat_row_menu.upgrade().expect("menu opened");
        assert!(menu.is_visible());
        app.emit(Input::SearchChats("no matching fixture".into()));
        settle();
        assert!(
            app.model()
                .chat_targets
                .borrow()
                .position(target.account, chat)
                .is_none()
        );
        let menu_visible_after_filter = menu.is_visible();
        let retained_target_after_filter = app.model().chat_row_menu_target.borrow().is_some();
        app.emit(Input::ChatRowAction(target, ChatRowAction::Pin(true)));
        settle();
        let mut stale_pin = false;
        while let Ok(command) = commands.try_recv() {
            stale_pin |= matches!(command, crate::backend::Command::SetPinned(_, _));
        }
        assert!(
            !stale_pin && !menu_visible_after_filter && !retained_target_after_filter,
            "filtered target: stale_pin={stale_pin}, menu_visible={menu_visible_after_filter}, target_retained={retained_target_after_filter}"
        );
        app.widget().destroy();
    }

    #[test]
    #[ignore = "requires an isolated graphical process"]
    fn unrelated_chat_update_keeps_menu_open_until_target_is_removed() {
        use relm4::ComponentController;
        fn settle() {
            let context = gtk::glib::MainContext::default();
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(300);
            while std::time::Instant::now() < deadline {
                context.iteration(false);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        let data = tempfile::tempdir().unwrap();
        let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.MenuUpdateFixture");
        relm4::main_application()
            .register(None::<&gtk::gio::Cancellable>)
            .unwrap();
        let (backend, events) = Backend::detached();
        TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
        let app = NativeApplication::builder().launch(Init {
            dirs: AppDirs::under(data.path()),
        });
        app.widget().present();
        let target = "15550000002@s.whatsapp.net";
        let other = "15550000003@s.whatsapp.net";
        events
            .send(Event::Chats(vec![
                crate::model::Chat::new(target.into(), "Target".into()),
                crate::model::Chat::new(other.into(), "Other".into()),
            ]))
            .unwrap();
        crate::backend::Wake::wake(&app.model().notifier);
        settle();
        app.emit(Input::ChatRowMenu {
            target: ChatTarget::new(app.model().active_account, target),
            x: 40.0,
            y: 40.0,
        });
        settle();
        let menu = app.model().chat_row_menu.upgrade().expect("menu opened");
        events
            .send(Event::ChatUpdated(Box::new(crate::model::Chat::new(
                other.into(),
                "Updated".into(),
            ))))
            .unwrap();
        crate::backend::Wake::wake(&app.model().notifier);
        settle();
        assert!(
            menu.is_visible(),
            "updating another chat must not close the target menu"
        );
        events.send(Event::ChatDeleted(target.into())).unwrap();
        crate::backend::Wake::wake(&app.model().notifier);
        settle();
        assert!(
            !menu.is_visible(),
            "removing the target must close its menu"
        );
        app.widget().destroy();
    }

    #[test]
    #[ignore = "requires an isolated graphical process"]
    fn filtered_out_chat_rejects_stale_list_actions() {
        use crate::model::CustomChatList;
        use relm4::ComponentController;
        use std::sync::Arc;
        fn settle() {
            let context = gtk::glib::MainContext::default();
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(300);
            while std::time::Instant::now() < deadline {
                context.iteration(false);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        let data = tempfile::tempdir().unwrap();
        let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.FilteredListFixture");
        relm4::main_application()
            .register(None::<&gtk::gio::Cancellable>)
            .unwrap();
        let (mut backend, events) = Backend::detached();
        let mut commands = backend.capture_commands();
        TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
        let app = NativeApplication::builder().launch(Init {
            dirs: AppDirs::under(data.path()),
        });
        app.widget().present();
        let chat = "15550000002@s.whatsapp.net";
        let list = |id: &str, name: &str, member: bool| CustomChatList {
            id: id.into(),
            name: Some(name.into()),
            editable: true,
            members: Arc::new(if member {
                [chat.to_owned()].into_iter().collect()
            } else {
                Default::default()
            }),
            ..Default::default()
        };
        events.send(Event::Link(LinkStatus::Connected)).unwrap();
        events
            .send(Event::Chats(vec![crate::model::Chat::new(
                chat.into(),
                "Target".into(),
            )]))
            .unwrap();
        events
            .send(Event::CustomLists(Some(vec![
                list("free", "Free", false),
                list("member", "Member", true),
            ])))
            .unwrap();
        crate::backend::Wake::wake(&app.model().notifier);
        settle();
        let target = ChatTarget::new(app.model().active_account, chat);
        app.emit(Input::NewListForChat(target.clone()));
        settle();
        let dialog = app.widget().visible_dialog().expect("create dialog opened");
        app.emit(Input::SearchChats("no matching fixture".into()));
        settle();
        assert!(
            app.model()
                .chat_targets
                .borrow()
                .position(target.account, chat)
                .is_none()
        );
        app.emit(Input::ListNameAction(
            dialog.downgrade().into(),
            super::super::list_name_dialog::ListNameAction::Submit {
                name: "Filtered list".into(),
                color: None,
            },
        ));
        settle();
        while let Ok(command) = commands.try_recv() {
            assert!(
                !matches!(command, crate::backend::Command::CreateList { .. }),
                "a chat filtered out while the dialog is open must not be submitted"
            );
        }
        dialog.close();
        settle();
        app.emit(Input::AddChatToList {
            target: target.clone(),
            list: "free".into(),
            list_name: "Free".into(),
        });
        app.emit(Input::RemoveChatFromList {
            target: target.clone(),
            list: "member".into(),
            list_name: "Member".into(),
        });
        settle();
        while let Ok(command) = commands.try_recv() {
            assert!(
                !matches!(
                    command,
                    crate::backend::Command::AddChatToList { .. }
                        | crate::backend::Command::RemoveChatFromList { .. }
                ),
                "stale list action sent a command"
            );
        }
        app.emit(Input::NewListForChat(target));
        settle();
        assert!(
            app.widget().visible_dialog().is_none(),
            "stale create action must not open a dialog"
        );
        app.widget().destroy();
    }

    #[test]
    #[ignore = "requires an isolated graphical process"]
    fn unavailable_lists_keep_a_disabled_menu_item() {
        use relm4::ComponentController;

        fn settle() {
            let context = gtk::glib::MainContext::default();
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
            while std::time::Instant::now() < deadline {
                context.iteration(false);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }

        let data = tempfile::tempdir().unwrap();
        let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.UnavailableListsFixture");
        relm4::main_application()
            .register(None::<&gtk::gio::Cancellable>)
            .unwrap();
        let (backend, events) = Backend::detached();
        TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
        let app = NativeApplication::builder().launch(Init {
            dirs: AppDirs::under(data.path()),
        });
        app.widget().present();
        let chat = "15550000002@s.whatsapp.net";
        events.send(Event::AccountKnown(true)).unwrap();
        events.send(Event::Link(LinkStatus::Connected)).unwrap();
        events
            .send(Event::Chats(vec![crate::model::Chat::new(
                chat.into(),
                "Synthetic chat".into(),
            )]))
            .unwrap();
        crate::backend::Wake::wake(&app.model().notifier);
        settle();
        app.emit(Input::ChatRowMenu {
            target: ChatTarget::new(app.model().active_account, chat),
            x: 40.0,
            y: 40.0,
        });
        settle();
        let menu = app.model().chat_row_menu.upgrade().expect("menu");
        let model = menu.menu_model().unwrap();
        let entries: Vec<_> = (0..model.n_items())
            .filter_map(|i| model.item_link(i, "section"))
            .flat_map(|section| {
                (0..section.n_items())
                    .filter_map(|i| {
                        let label = section
                            .item_attribute_value(i, "label", None)?
                            .str()?
                            .to_owned();
                        let action = section
                            .item_attribute_value(i, "action", None)?
                            .str()?
                            .to_owned();
                        Some((label, action))
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        assert!(
            entries.iter().any(|(label, action)| label
                == "Add to list (lists aren’t available yet)"
                && action == "chatrow.listsoff"),
            "unavailable lists must remain visible with a disabled explanation: {entries:?}"
        );
        if let Ok(probe) = std::env::var("ZAPTIDE_TEST_UNAVAILABLE_ATSPI_PROBE") {
            for (event, expected) in [
                (None, "Add to list (lists aren’t available yet)"),
                (
                    Some(Event::CustomListsUpdating(true)),
                    "Add to list (updating lists…)",
                ),
                (
                    Some(Event::Link(LinkStatus::Disconnected {
                        reason: String::new(),
                    })),
                    "Add to list (offline)",
                ),
            ] {
                if let Some(event) = event {
                    events.send(event).unwrap();
                    crate::backend::Wake::wake(&app.model().notifier);
                    settle();
                    app.emit(Input::ChatRowMenu {
                        target: ChatTarget::new(app.model().active_account, chat),
                        x: 40.0,
                        y: 40.0,
                    });
                    settle();
                }
                assert!(
                    app.model()
                        .chat_row_menu
                        .upgrade()
                        .is_some_and(|menu| menu.is_visible()),
                    "menu did not reopen for {expected}"
                );
                let mut child = std::process::Command::new("python3")
                    .arg(&probe)
                    .arg(expected)
                    .spawn()
                    .unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                let status = loop {
                    if let Some(status) = child.try_wait().unwrap() {
                        break status;
                    }
                    assert!(
                        std::time::Instant::now() < deadline,
                        "AT-SPI probe timed out"
                    );
                    gtk::glib::MainContext::default().iteration(false);
                };
                assert!(status.success(), "AT-SPI state probe failed for {expected}");
            }
        }
        app.widget().destroy();
    }

    #[test]
    #[ignore = "requires an isolated graphical process"]
    fn add_to_list_offers_editable_lists_and_sends_one_command() {
        use crate::model::CustomChatList;
        use relm4::ComponentController;
        use std::sync::Arc;

        fn settle() {
            let context = gtk::glib::MainContext::default();
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
            while std::time::Instant::now() < deadline {
                context.iteration(false);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }

        let data = tempfile::tempdir().unwrap();
        let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.AddToListFixture");
        relm4::main_application()
            .register(None::<&gtk::gio::Cancellable>)
            .unwrap();
        let (mut backend, events) = Backend::detached();
        let mut commands = backend.capture_commands();
        TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
        let app = NativeApplication::builder().launch(Init {
            dirs: AppDirs::under(data.path()),
        });
        let window = app.widget();
        gtk::Settings::default()
            .unwrap()
            .set_gtk_enable_animations(false);
        window.set_default_size(1100, 760);
        window.present();
        settle();
        let chat = "15550000002@s.whatsapp.net";
        let list = |id: &str, name: &str, editable: bool, members: &[&str]| CustomChatList {
            id: id.into(),
            name: Some(name.into()),
            members: Arc::new(members.iter().map(|id| (*id).to_owned()).collect()),
            editable,
            ..Default::default()
        };
        events.send(Event::Link(LinkStatus::Connected)).unwrap();
        events
            .send(Event::Chats(vec![crate::model::Chat::new(
                chat.into(),
                "Synthetic B".into(),
            )]))
            .unwrap();
        events
            .send(Event::CustomLists(Some(vec![
                list("free", "Saturday", true, &[]),
                list("in", "Sunday", true, &[chat]),
                list("locked", "Locked", false, &[]),
            ])))
            .unwrap();
        crate::backend::Wake::wake(&app.model().notifier);
        let account = app.model().active_account;
        settle();
        app.emit(Input::ChatRowMenu {
            target: ChatTarget::new(account, chat),
            x: 40.0,
            y: 40.0,
        });
        settle();
        let menu = app.model().chat_row_menu.upgrade().expect("menu");
        let model = menu.menu_model().unwrap();
        let submenu = (0..model.n_items())
            .find_map(|i| {
                let section = model.item_link(i, "section")?;
                (0..section.n_items()).find_map(|i| section.item_link(i, "submenu"))
            })
            .expect("Add to list submenu");
        let flattened: Vec<_> = (0..submenu.n_items())
            .filter_map(|i| submenu.item_link(i, "section"))
            .collect();
        assert!(
            flattened[0]
                .item_attribute_value(0, "custom", None)
                .is_some(),
            "list entries must use a custom slot for both the colored dot and check"
        );
        let entries: Vec<_> = flattened
            .iter()
            .flat_map(|section| (0..section.n_items()).map(move |i| (section, i)))
            .map(|(section, i)| {
                let text = |name| {
                    section
                        .item_attribute_value(i, name, None)
                        .and_then(|value| value.str().map(str::to_owned))
                };
                (text("label"), text("action"), text("role"))
            })
            .collect();
        assert_eq!(
            entries,
            [
                (None, None, None),
                (None, None, None),
                (
                    Some("_New List…".into()),
                    Some("chatrow.newlist".into()),
                    None
                ),
            ],
            "the new-list entry comes last, in its own section"
        );
        assert_eq!(flattened.len(), 2);
        fn checks(
            widget: &gtk::Widget,
            found: &mut Vec<super::super::list_menu_check::ListMenuCheck>,
        ) {
            if let Ok(check) = widget
                .clone()
                .downcast::<super::super::list_menu_check::ListMenuCheck>()
            {
                found.push(check);
            }
            let mut child = widget.first_child();
            while let Some(current) = child {
                checks(&current, found);
                child = current.next_sibling();
            }
        }
        let mut rows = Vec::new();
        checks(menu.upcast_ref(), &mut rows);
        assert_eq!(rows.len(), 2);
        assert!(!rows[0].is_active());
        assert!(rows[1].is_active());
        assert_eq!(
            rows[0].accessible_role(),
            gtk::AccessibleRole::MenuItemCheckbox
        );
        rows[0].emit_by_name::<()>("activate", &[]);
        assert!(
            !rows[0].is_active(),
            "activation must not optimistically change membership"
        );
        settle();
        app.emit(Input::ChatRowMenu {
            target: ChatTarget::new(account, chat),
            x: 40.0,
            y: 40.0,
        });
        settle();
        let menu = app.model().chat_row_menu.upgrade().expect("reopened menu");
        let mut rows = Vec::new();
        checks(menu.upcast_ref(), &mut rows);
        rows[1].emit_by_name::<()>("activate", &[]);
        assert!(rows[1].is_active(), "removal is not confirmed yet");
        settle();
        events.send(Event::CustomLists(Some(vec![]))).unwrap();
        crate::backend::Wake::wake(&app.model().notifier);
        settle();
        assert_eq!(app.model().custom_lists, Some(vec![]));
        let stale = (account.0, chat, "free", "Saturday").to_variant();
        gtk::prelude::WidgetExt::activate_action(window, "chatrow.addtolist", Some(&stale))
            .unwrap();
        settle();
        let mut requests = Vec::new();
        let mut removals = Vec::new();
        while let Ok(command) = commands.try_recv() {
            match command {
                crate::backend::Command::AddChatToList {
                    chat,
                    list,
                    list_name,
                } => requests.push((chat, list, list_name)),
                crate::backend::Command::RemoveChatFromList {
                    chat,
                    list,
                    list_name,
                } => removals.push((chat, list, list_name)),
                _ => {}
            }
        }
        assert_eq!(
            requests,
            [(chat.to_owned(), "free".to_owned(), "Saturday".to_owned())]
        );
        assert_eq!(
            removals,
            [(chat.to_owned(), "in".to_owned(), "Sunday".to_owned())]
        );
    }

    #[test]
    #[ignore = "requires an isolated graphical process"]
    fn sidebar_menu_actions_keep_the_target_chat_and_account() {
        use relm4::ComponentController;

        fn find_widget<W: IsA<gtk::Widget>>(
            widget: &gtk::Widget,
            predicate: &impl Fn(&W) -> bool,
        ) -> Option<W> {
            if let Ok(widget) = widget.clone().downcast::<W>()
                && predicate(&widget)
            {
                return Some(widget);
            }
            let mut child = widget.first_child();
            while let Some(current) = child {
                if let Some(found) = find_widget(&current, predicate) {
                    return Some(found);
                }
                child = current.next_sibling();
            }
            None
        }

        fn menu_target(menu: &gtk::PopoverMenu, name: &str) -> Option<gtk::glib::Variant> {
            let menu = menu.menu_model().unwrap();
            (0..menu.n_items()).find_map(|index| {
                let section = menu.item_link(index, "section")?;
                (0..section.n_items()).find_map(|index| {
                    let action = section.item_attribute_value(index, "action", None)?;
                    (action.str() == Some(name))
                        .then(|| section.item_attribute_value(index, "target", None))
                        .flatten()
                })
            })
        }

        fn respond(dialog: &adw::AlertDialog, label: &str) {
            find_widget(dialog.upcast_ref(), &|button: &gtk::Button| {
                button.label().as_deref() == Some(label)
            })
            .unwrap()
            .emit_clicked();
        }

        fn settle() {
            let context = gtk::glib::MainContext::default();
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
            while std::time::Instant::now() < deadline {
                context.iteration(false);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }

        fn wait_until(predicate: impl Fn() -> bool, label: &str) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !predicate() {
                assert!(std::time::Instant::now() < deadline, "{label}");
                settle();
            }
        }

        let data = tempfile::tempdir().unwrap();
        let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.SidebarTimerFixture");
        relm4::main_application()
            .register(None::<&gtk::gio::Cancellable>)
            .unwrap();
        let (mut backend, events) = Backend::detached();
        let mut commands = backend.capture_commands();
        TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
        let app = NativeApplication::builder().launch(Init {
            dirs: AppDirs::under(data.path()),
        });
        let window = app.widget();
        let activate = |name, target: &gtk::glib::Variant| {
            gtk::prelude::WidgetExt::activate_action(window, name, Some(target)).unwrap();
        };
        gtk::Settings::default()
            .unwrap()
            .set_gtk_enable_animations(false);
        window.set_default_size(1100, 760);
        window.present();
        settle();
        let open = "15550000001@s.whatsapp.net";
        let target = "15550000002@s.whatsapp.net";
        events.send(Event::Link(LinkStatus::Connected)).unwrap();
        events
            .send(Event::Chats(vec![
                crate::model::Chat::new(open.into(), "Synthetic A".into()),
                crate::model::Chat::new(target.into(), "Synthetic B".into()),
            ]))
            .unwrap();
        crate::backend::Wake::wake(&app.model().notifier);
        let account = app.model().active_account;
        wait_until(
            || {
                app.model()
                    .chat_targets
                    .borrow()
                    .position(account, open)
                    .is_some()
            },
            "fixture A was not projected into the sidebar",
        );
        app.emit(Input::SelectChat(account, open.into()));
        wait_until(
            || app.model().open_chat.active_chat.as_deref() == Some(open),
            "selecting fixture A did not open it",
        );
        let list = app.model().chats.view.clone();
        let row_for = |id| {
            find_widget(list.upcast_ref(), &|widget: &gtk::Widget| {
                widget.widget_name() == id
            })
            .unwrap()
            .parent()
            .unwrap()
        };
        let controllers = list.observe_controllers();
        let gesture = (0..controllers.n_items())
            .filter_map(|i| controllers.item(i)?.downcast::<gtk::GestureClick>().ok())
            .find(|gesture| gesture.button() == 3)
            .unwrap();
        let key_controller_at = |phase| {
            (0..controllers.n_items())
                .filter_map(|i| {
                    controllers
                        .item(i)?
                        .downcast::<gtk::EventControllerKey>()
                        .ok()
                })
                .find(|controller| controller.propagation_phase() == phase)
                .unwrap()
        };
        let key_controller = key_controller_at(gtk::PropagationPhase::Bubble);
        let press = |controller: &gtk::EventControllerKey, key, modifiers| {
            assert!(controller.emit_by_name::<bool>("key-pressed", &[&key, &0u32, &modifiers]));
        };
        let open_menu = |row: &gtk::Widget, key, modifiers| {
            assert!(row.grab_focus());
            press(&key_controller, key, modifiers);
            settle();
            app.model().chat_row_menu.upgrade().expect("sidebar popup")
        };
        let row = row_for(target);
        let bounds = row.compute_bounds(&list).unwrap();
        gesture.emit_by_name::<()>(
            "pressed",
            &[
                &1i32,
                &f64::from(bounds.x() + bounds.width() / 2.0),
                &f64::from(bounds.y() + bounds.height() / 2.0),
            ],
        );
        settle();
        let menu = app.model().chat_row_menu.upgrade().expect("pointer popup");
        let pointer_info = menu_target(&menu, "chatrow.info").unwrap();
        menu.popdown();
        settle();
        let menu = open_menu(&row, gtk::gdk::Key::Menu, gtk::gdk::ModifierType::empty());
        assert!(menu_target(&menu, "chatrow.close").is_none());
        assert!(menu_target(&menu, "chatrow.transcript").is_none());
        menu.popdown();
        settle();
        assert!(menu.parent().is_none());
        let open_row = row_for(open);
        assert!(open_row.grab_focus());
        let key_navigation = key_controller_at(gtk::PropagationPhase::Capture);
        press(
            &key_navigation,
            gtk::gdk::Key::Down,
            gtk::gdk::ModifierType::empty(),
        );
        assert_eq!(
            app.model()
                .chat_targets
                .borrow()
                .get(app.model().chats.selection_model.selected()),
            Some((account, target.to_owned())),
            "Down must highlight B"
        );
        press(
            &key_controller,
            gtk::gdk::Key::F10,
            gtk::gdk::ModifierType::SHIFT_MASK,
        );
        settle();
        let menu = app.model().chat_row_menu.upgrade().expect("sidebar popup");
        let info_target = menu_target(&menu, "chatrow.info").unwrap();
        assert_eq!(pointer_info, info_target);
        let bounds = row.compute_bounds(&list).unwrap();
        let (has_anchor, anchor) = menu.pointing_to();
        assert!(has_anchor);
        assert_eq!(anchor.x(), (bounds.x() + bounds.width() / 2.0) as i32);
        assert_eq!(anchor.y(), (bounds.y() + bounds.height() / 2.0) as i32);
        assert_eq!(app.model().open_chat.active_chat.as_deref(), Some(open));
        let pin_target = menu_target(&menu, "chatrow.pin").unwrap();
        let mute_target = menu_target(&menu, "chatrow.mute").unwrap();
        let archive_target = menu_target(&menu, "chatrow.archive").unwrap();
        let clear_target = menu_target(&menu, "chatrow.clear").unwrap();
        let delete_target = menu_target(&menu, "chatrow.delete").unwrap();
        menu.popdown();
        activate("chatrow.info", &info_target);
        settle();
        let dialog = window.visible_dialog().expect("contact info for B");
        let timer =
            find_widget(dialog.upcast_ref(), &|_: &adw::ComboRow| true).expect("direct chat timer");
        timer.set_selected(1);
        settle();
        let mut requests = Vec::new();
        while let Ok(command) = commands.try_recv() {
            if let crate::backend::Command::SetDisappearing { chat, seconds } = command {
                requests.push((chat, seconds));
            }
        }
        assert_eq!(
            requests,
            [(target.to_owned(), crate::model::TIMER_CHOICES[1])]
        );
        assert_eq!(app.model().open_chat.active_chat.as_deref(), Some(open));
        let starred = find_widget(dialog.upcast_ref(), &|row: &adw::ActionRow| {
            row.title() == gettext("Starred Messages")
        })
        .unwrap();
        starred.emit_by_name::<()>("activated", &[]);
        settle();
        assert!(
            matches!(commands.try_recv().unwrap(), crate::backend::Command::LoadStarred(id) if id == target)
        );

        activate("chatrow.archive", &archive_target);
        settle();
        let archive = window
            .visible_dialog()
            .and_downcast::<adw::AlertDialog>()
            .unwrap();
        {
            let mut state = app.state().get_mut();
            let chat = state
                .model
                .chat_snapshots
                .iter_mut()
                .find(|chat| chat.id == target)
                .unwrap();
            let chat = std::rc::Rc::make_mut(chat);
            chat.pinned = true;
            chat.muted_until = Some(0);
            chat.archived = true;
        }
        activate("chatrow.pin", &pin_target);
        activate("chatrow.mute", &mute_target);
        respond(&archive, &gettext("Archive"));
        settle();
        assert!(
            matches!(commands.try_recv().unwrap(), crate::backend::Command::SetPinned(id, true) if id == target)
        );
        assert!(
            matches!(commands.try_recv().unwrap(), crate::backend::Command::SetMuted(id, Some(0)) if id == target)
        );
        assert!(
            matches!(commands.try_recv().unwrap(), crate::backend::Command::SetArchived(id, true) if id == target)
        );

        for (action, parameter, label) in [
            ("chatrow.clear", &clear_target, gettext("Clear")),
            ("chatrow.delete", &delete_target, gettext("Delete")),
        ] {
            activate(action, parameter);
            settle();
            let dialog = window
                .visible_dialog()
                .and_downcast::<adw::AlertDialog>()
                .unwrap();
            assert!(dialog.body().starts_with("Synthetic B\n"));
            assert_eq!(
                dialog.response_appearance("confirm"),
                adw::ResponseAppearance::Destructive
            );
            assert!(
                commands.try_recv().is_err(),
                "confirmation must precede dispatch"
            );
            respond(&dialog, &label);
            settle();
            match (action, commands.try_recv().unwrap()) {
                ("chatrow.clear", crate::backend::Command::ClearChat(id))
                | ("chatrow.delete", crate::backend::Command::DeleteChat(id)) => {
                    assert_eq!(id, target)
                }
                (_, other) => panic!("unexpected command: {other:?}"),
            }
        }

        let menu = open_menu(
            &row_for(open),
            gtk::gdk::Key::Menu,
            gtk::gdk::ModifierType::empty(),
        );
        let close = menu_target(&menu, "chatrow.close").unwrap();
        let transcript = menu_target(&menu, "chatrow.transcript").unwrap();
        menu.popdown();
        app.emit(Input::SelectChat(account, target.into()));
        wait_until(
            || app.model().open_chat.active_chat.as_deref() == Some(target),
            "selecting fixture B did not open it",
        );
        app.state().get_mut().model.open_chat.transcript =
            vec![crate::native_transcript::TranscriptRow {
                header: String::new(),
                text: "Synthetic B transcript".into(),
            }];
        activate("chatrow.transcript", &transcript);
        activate("chatrow.close", &close);
        settle();
        assert_eq!(app.model().open_chat.active_chat.as_deref(), Some(target));
        assert_ne!(app.model().status, gettext("Transcript copied"));

        let old_menu = open_menu(
            &row_for(open),
            gtk::gdk::Key::Menu,
            gtk::gdk::ModifierType::empty(),
        );
        let other_account = app.state().get_mut().model.registry.add();
        let mut session = super::super::accounts::AccountSession::detached_for_tests(other_account);
        session.dirs = crate::paths::AppDirs::under(data.path()).for_account(other_account);
        session.dirs.ensure().unwrap();
        session.link = LinkStatus::Connected;
        session.chat_snapshots = app.model().chat_snapshots.clone();
        let mut other_commands = session.backend.as_mut().unwrap().capture_commands();
        app.state()
            .get_mut()
            .model
            .accounts
            .insert(other_account, session);
        app.emit(Input::SwitchAccount(other_account));
        settle();
        assert_eq!(app.model().active_account, other_account);
        assert!(
            old_menu.parent().is_none(),
            "account switch dismisses popup"
        );
        while other_commands.try_recv().is_ok() {}
        activate("chatrow.pin", &pin_target);
        timer.set_selected(2);
        app.emit(Input::ConfirmDeleteChat(ChatTarget::new(account, target)));
        settle();
        assert!(
            other_commands.try_recv().is_err(),
            "same chat ID in another account must not receive stale commands"
        );
        window.destroy();
    }

    #[derive(Default)]
    struct ReorderCase {
        remove_anchor: bool,
        repeat: bool,
        remove_all: bool,
        input: bool,
        lose_target: bool,
        no_geometry: bool,
        early_restore: bool,
        delayed_attempts: u32,
    }

    fn verify_reordered_chat_rows(case: ReorderCase) {
        let ReorderCase {
            remove_anchor,
            repeat,
            remove_all,
            input,
            lose_target,
            no_geometry,
            early_restore,
            delayed_attempts,
        } = case;
        gtk::init().unwrap();
        adw::init().unwrap();
        let mut chats: TypedListView<ChatRow, gtk::SingleSelection> = TypedListView::new();
        let row = |index: usize| ChatRow {
            id: format!("synthetic-{index}"),
            last_activity: index as i64,
            name: format!("Chat {index}"),
            preview: "Synthetic preview".into(),
            list_labels: Vec::new(),
            unread: None,
            avatar: None,
            pinned: false,
            muted: false,
            quiet: false,
            delivery: crate::model::Delivery::None,
            open: false,
        };
        chats.extend_from_iter((0..300).map(row));
        let bridge = super::super::sidebar_coordinates::SidebarCoordinates::new(&chats.view);
        let scrolled = gtk::ScrolledWindow::new();
        scrolled.set_child(Some(&bridge));
        let window = gtk::Window::builder()
            .default_width(320)
            .default_height(400)
            .child(&scrolled)
            .build();
        window.present();
        let context = gtk::glib::MainContext::default();
        let settle = || {
            for _ in 0..100 {
                while context.pending() {
                    context.iteration(false);
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };
        settle();
        chats.view.scroll_to(130, gtk::ListScrollFlags::NONE, None);
        settle();
        if no_geometry {
            chats.selection_model.set_selected(123);
            settle();
        }
        let visible = || {
            let mut result = Vec::new();
            let mut item = chats.view.first_child();
            while let Some(current) = item {
                if let Some(root) = current.first_child()
                    && current.is_mapped()
                    && let Some(bounds) = root.compute_bounds(&chats.view)
                    && bounds.y() >= 0.0
                    && bounds.y() < chats.view.height() as f32
                {
                    result.push((root.widget_name().to_string(), bounds.y()));
                }
                item = current.next_sibling();
            }
            result
        };
        let visible = visible();
        let removed_id = remove_anchor.then(|| visible[0].0.clone());
        let (id, before) = visible[usize::from(remove_anchor)].clone();
        let proxy = scrolled.vadjustment();
        let original_proxy = proxy.value();
        if input {
            proxy.set_value(proxy.value() + 5.0);
        }
        let accepted_before_commit = proxy.value() - original_proxy;
        if input {
            assert_eq!(accepted_before_commit, 5.0);
        }
        let proxy_before = proxy.value();
        let snapshots = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let observed = snapshots.clone();
        let observed_id = id.clone();
        let weak_bridge = bridge.downgrade();
        bridge.observe_snapshot(move |view| {
            let mut item = view.first_child();
            let mut y = None;
            while let Some(current) = item {
                if current.is_mapped()
                    && let Some(root) = current.first_child()
                    && root.widget_name() == observed_id
                    && let Some(bounds) = root.compute_bounds(view)
                {
                    y = Some(bounds.y());
                    break;
                }
                item = current.next_sibling();
            }
            observed
                .borrow_mut()
                .push((y, weak_bridge.upgrade().unwrap().restore_pending()));
        });
        if no_geometry {
            bridge.forget_geometry();
        }
        if delayed_attempts > 0 {
            bridge.delay_materialization(delayed_attempts);
        }
        let indices: Vec<_> = if no_geometry {
            (0..300).collect()
        } else {
            (0..300).rev().collect()
        };
        let mut rows: Vec<_> = indices
            .into_iter()
            .map(row)
            .filter(|row| removed_id.as_ref() != Some(&row.id))
            .collect();
        if no_geometry {
            rows[299].preview = "Updated synthetic preview".into();
            bridge.queue_draw();
        }
        let selected = rows.iter_mut().find(|row| row.id == id).unwrap();
        selected.open = !no_geometry;
        update_chat_rows(&mut chats, rows, Some(&id), false);
        if early_restore {
            chats.view.scroll_to(0, gtk::ListScrollFlags::NONE, None);
            chats.view.queue_allocate();
            chats
                .view
                .allocate(chats.view.width(), chats.view.height(), -1, None);
            bridge.attempt_restore_before_layout(&chats.view);
            assert!(
                bridge.restore_pending(),
                "existing but unmaterialized anchor must remain pending"
            );
        }
        if repeat {
            let rows: Vec<_> = (0..300)
                .rev()
                .map(|i| {
                    let mut item = row(i);
                    item.open = item.id == id;
                    item
                })
                .collect();
            update_chat_rows(&mut chats, rows, Some(&id), false);
        }
        assert_eq!(
            scrolled.vadjustment().value().to_bits(),
            proxy_before.to_bits()
        );
        let before_second_input = proxy.value();
        if input {
            proxy.set_value(proxy.value() + 5.0);
        }
        let expected_proxy = proxy.value();
        let accepted_after_commit = expected_proxy - before_second_input;
        if input {
            assert_eq!(accepted_after_commit, 5.0);
        }
        let expected_y = before - (accepted_before_commit + accepted_after_commit) as f32;
        assert!(snapshots.borrow().is_empty());
        assert_eq!(
            chats.get(0).unwrap().borrow().id,
            if no_geometry {
                "synthetic-0"
            } else {
                "synthetic-299"
            }
        );
        let selected = chats.selection_model.selected();
        assert_eq!(chats.get(selected).unwrap().borrow().id, id);
        assert_eq!(chats.get(selected).unwrap().borrow().open, !no_geometry);
        if remove_all {
            let rows = (0..300)
                .map(|i| {
                    let mut item = row(i);
                    item.id = format!("replacement-{i}");
                    item
                })
                .collect();
            if lose_target {
                chats.clear();
                chats.extend_from_iter(rows);
            } else {
                update_chat_rows(&mut chats, rows, None, false);
            }
            assert_eq!(chats.get(0).unwrap().borrow().id, "replacement-0");
            assert!(snapshots.borrow().is_empty());
            settle();
            let (old_anchor, pending) = snapshots.borrow().first().copied().unwrap();
            assert_eq!(old_anchor, None);
            assert!(!pending);
            let proxy = scrolled.vadjustment();
            let real = chats.view.vadjustment().unwrap();
            assert_eq!(real.value(), real.lower());
            proxy.set_value(proxy.value() + 100.0);
            assert!(real.value() > real.lower());
            window.close();
            return;
        }
        settle();
        if delayed_attempts > 0 {
            assert_eq!(bridge.materialization_attempts(), 3);
            assert!(!bridge.restore_pending());
            window.close();
            return;
        }
        assert_eq!(
            scrolled.vadjustment().value().to_bits(),
            expected_proxy.to_bits()
        );
        let (first_snapshot, pending) = snapshots.borrow().first().copied().unwrap();
        assert!(!pending, "first snapshot must not paint a pending restore");
        assert!(
            first_snapshot.is_some_and(|y| (y - expected_y).abs() <= 2.0),
            "{id}: expected={expected_y}, first snapshot={first_snapshot:?}"
        );
        let mut item = chats.view.first_child();
        let mut after = None;
        while let Some(current) = item {
            if let Some(root) = current.first_child()
                && current.is_mapped()
                && root.widget_name() == id
                && let Some(bounds) = root.compute_bounds(&chats.view)
            {
                after = Some(bounds.y());
                break;
            }
            item = current.next_sibling();
        }
        assert!(
            after.is_some_and(|y| (y - expected_y).abs() <= 2.0),
            "{id}: expected={expected_y}, after={after:?}"
        );
        window.close();
    }

    #[test]
    #[ignore = "requires a display and a separate GTK process"]
    fn reordered_chat_rows_keep_visible_anchor() {
        verify_reordered_chat_rows(ReorderCase::default());
    }

    #[test]
    #[ignore = "requires a display and a separate GTK process"]
    fn removed_anchor_uses_visible_survivor() {
        verify_reordered_chat_rows(ReorderCase {
            remove_anchor: true,
            ..Default::default()
        });
    }

    #[test]
    #[ignore = "requires a display and a separate GTK process"]
    fn unchanged_update_keeps_pending_restore() {
        verify_reordered_chat_rows(ReorderCase {
            repeat: true,
            ..Default::default()
        });
    }

    #[test]
    #[ignore = "requires a display and a separate GTK process"]
    fn chained_removal_falls_back_before_first_snapshot() {
        verify_reordered_chat_rows(ReorderCase {
            remove_all: true,
            ..Default::default()
        });
    }

    #[test]
    #[ignore = "requires a display and a separate GTK process"]
    fn proxy_input_before_and_after_commit_is_preserved() {
        verify_reordered_chat_rows(ReorderCase {
            input: true,
            ..Default::default()
        });
    }

    #[test]
    #[ignore = "requires a display and a separate GTK process"]
    fn missing_materialized_target_falls_back_before_snapshot() {
        verify_reordered_chat_rows(ReorderCase {
            remove_all: true,
            lose_target: true,
            ..Default::default()
        });
    }

    #[test]
    #[ignore = "requires a display and a separate GTK process"]
    fn missing_geometry_does_not_force_top() {
        verify_reordered_chat_rows(ReorderCase {
            no_geometry: true,
            ..Default::default()
        });
    }

    #[test]
    #[ignore = "requires a display and a separate GTK process"]
    fn existing_unmaterialized_anchor_is_retried() {
        verify_reordered_chat_rows(ReorderCase {
            early_restore: true,
            ..Default::default()
        });
    }

    #[test]
    #[ignore = "requires a display and a separate GTK process"]
    fn artificial_materialization_exhaustion_cancels_restore() {
        verify_reordered_chat_rows(ReorderCase {
            delayed_attempts: 4,
            ..Default::default()
        });
    }

    #[test]
    fn queued_selection_is_rejected_after_an_account_switch() {
        let mut targets = ChatTargets::default();
        targets.sync(crate::account::AccountId(1), &["shared".into()]);
        let (account, chat) = targets.get(0).unwrap();
        targets.sync(crate::account::AccountId(2), &["shared".into()]);
        assert_eq!(targets.position(account, &chat), None);
    }

    #[test]
    fn queued_selection_follows_chat_identity_after_rows_reorder() {
        let mut targets = ChatTargets::default();
        let account = crate::account::AccountId(1);
        targets.sync(account, &["one".into(), "two".into()]);
        let (_, chat) = targets.get(0).unwrap();
        targets.sync(account, &["two".into(), "one".into()]);
        assert_eq!(targets.position(account, &chat), Some(1));
        assert_eq!(targets.get(99), None);
        targets.sync(account, &["two".into()]);
        assert_eq!(targets.position(account, &chat), None);
    }
}
