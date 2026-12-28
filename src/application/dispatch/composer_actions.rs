use super::*;
use crate::i18n::gettext;

impl NativeApplication {
    pub(super) fn select_message(&mut self, position: u32) {
        if self.open_chat.active_chat.is_none() {
            return;
        }
        if self.message_selection.is_some() {
            self.toggle_message_selection(position);
            return;
        }
        let Some(message) = self.open_chat.message_ids.get(position as usize) else {
            return;
        };
        self.audio.selected_voice_message = self
            .open_chat
            .message_snapshots
            .get(message)
            .and_then(|message| self.project_voice(message).map(|_| message.id.clone()));
        self.audio.selected_voice = self
            .open_chat
            .message_snapshots
            .get(message)
            .and_then(|message| self.project_voice(message));
    }

    pub(super) fn show_sticker_picker(&mut self, sender: AppSender) {
        if let Some(backend) = &self.backend {
            backend.send(crate::backend::Command::RecentStickers);
        }
        let anchor = self.composer_view.sticker_button();
        let popover = gtk::Popover::builder()
            .position(gtk::PositionType::Top)
            .css_classes(["zaptide-sticker-picker"])
            .build();
        let stop = sender.clone();
        popover.connect_closed(move |popover| {
            stop.input(Input::StopStickerPreview);
            let popover = popover.clone();
            gtk::glib::idle_add_local_once(move || popover.unparent());
        });
        let (content, stack) = sticker_picker_content(
            &self.recent_stickers,
            &self.favorite_stickers,
            &self.phone_favorite_stickers,
            &self.sticker_packs,
            &self.active_dirs.saved_sticker_dir(),
            "all",
            &dialog_action_callback(&sender),
        );
        popover.set_child(Some(&content));
        popover.set_parent(&anchor);
        popover.popup();
        self.sticker_picker = Some((popover, stack));
    }

    pub(super) fn show_mention_picker(&mut self, sender: AppSender) {
        let participants = self
            .open_chat
            .active_chat
            .as_deref()
            .and_then(|chat| self.chat_snapshots.iter().find(|known| known.id == chat))
            .map(|chat| chat.participants.to_vec())
            .unwrap_or_default();
        if participants.is_empty() {
            return;
        }
        let mut people: Vec<_> = participants
            .into_iter()
            .enumerate()
            .map(|(index, id)| {
                let name = self.participant_label(&id, index);
                let phone = crate::model::phone_of(&id).map(crate::util::phone);
                (id, name, phone)
            })
            .collect();
        people.sort_by_cached_key(|(_, name, _)| name.to_lowercase());
        show_mention_dialog(
            &self.window,
            &dialog_action_callback(&sender),
            people,
            &self.avatars,
        );
    }

    pub(super) fn insert_mention_id(&mut self, participant: String) {
        let label = self
            .open_chat
            .active_chat
            .as_deref()
            .and_then(|chat| self.chat_snapshots.iter().find(|known| known.id == chat))
            .and_then(|chat| {
                self.mention_labels(chat)
                    .into_iter()
                    .find(|candidate| candidate.id == participant)
            })
            .map(|candidate| candidate.label);
        if let Some(label) = label {
            let mut end = self.composer_buffer.end_iter();
            self.insert_mention(&mut end, &label);
            self.composer_buffer.place_cursor(&end);
            self.focus_composer();
        }
    }

    pub(super) fn select_mention(&mut self, candidate: crate::native_composer::MentionCandidate) {
        let known = self
            .open_chat
            .active_chat
            .as_deref()
            .and_then(|chat| self.chat_snapshots.iter().find(|known| known.id == chat))
            .is_some_and(|chat| chat.participants.contains(&candidate.id));
        let cursor = self.composer_buffer.iter_at_mark(
            &self
                .composer_buffer
                .mark("insert")
                .expect("insert mark exists"),
        );
        let before = self
            .composer_buffer
            .text(&self.composer_buffer.start_iter(), &cursor, true)
            .to_string();
        let after = self
            .composer_buffer
            .text(&cursor, &self.composer_buffer.end_iter(), true)
            .to_string();
        if known && let Some(query) = crate::native_composer::active_mention_query(&before) {
            let prefix = &before[..before.len() - query.len() - 1];
            let mut start = self.composer_buffer.start_iter();
            start.forward_chars(prefix.chars().count() as i32);
            let mut end = cursor;
            end.forward_chars(
                after
                    .chars()
                    .take_while(|character| !character.is_whitespace())
                    .count() as i32,
            );
            self.composer_buffer.delete(&mut start, &mut end);
            self.insert_mention(&mut start, &candidate.label);
            self.composer_buffer.place_cursor(&start);
            self.focus_composer();
        }
    }

    pub(super) fn show_forward(&mut self, sender: AppSender) {
        let mut chats: Vec<_> = self
            .chat_snapshots
            .iter()
            .filter(|chat| {
                forwardable_chat(chat)
                    && !chat.archived
                    && self.open_chat.active_chat.as_ref() != Some(&chat.id)
            })
            .cloned()
            .collect();
        chats.sort_by_key(|chat| std::cmp::Reverse(chat.last_activity));
        let summary = match self
            .message_selection
            .as_ref()
            .map(|_| self.selected_rows())
        {
            Some(1) => self
                .message_selection
                .as_ref()
                .and_then(|selection| self.open_chat.message_snapshots.get(&selection[0]))
                .map(crate::model::Message::summary)
                .unwrap_or_default(),
            Some(count) => format!("{count} messages"),
            None => self
                .selected_message()
                .map(crate::model::Message::summary)
                .unwrap_or_default(),
        };
        show_forward_dialog(
            &self.window,
            &dialog_action_callback(&sender),
            &summary,
            chats,
            &self.avatars,
        );
    }

    pub(super) fn confirm_delete(&mut self, everyone: bool, sender: AppSender) {
        let dialog = adw::AlertDialog::builder()
            .heading(gettext("Delete message?"))
            .body(if everyone {
                "Delete this message for everyone?"
            } else {
                "Delete this message for you?"
            })
            .build();
        dialog.add_response("cancel", &gettext("Cancel"));
        dialog.add_response("delete", &gettext("Delete"));
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        let input = sender.clone();
        dialog.connect_response(None, move |_, response| {
            if response == "delete" {
                input.input(Input::ConfirmDelete(everyone));
            }
        });
        dialog.present(Some(&self.window));
    }

    pub(super) fn confirm_open_chat_deletion(&self, delete_chat: bool, sender: AppSender) {
        if let Some(chat) = &self.open_chat.active_chat {
            let target = ChatTarget::new(self.active_account, chat);
            self.confirm_chat_deletion(target, delete_chat, false, sender);
        }
    }

    pub(in crate::application) fn confirm_chat_deletion(
        &self,
        target: ChatTarget,
        delete_chat: bool,
        row_action: bool,
        sender: AppSender,
    ) {
        let Some(chat) = self.targeted_chat(&target) else {
            return;
        };
        super::super::dialogs::show_chat_deletion_confirmation(
            &self.window,
            chat,
            delete_chat,
            move || {
                sender.input(if row_action {
                    Input::ConfirmRowChatDeletion(target.clone(), delete_chat)
                } else if delete_chat {
                    Input::ConfirmDeleteChat(target.clone())
                } else {
                    Input::ConfirmClearChat(target.clone())
                });
            },
        );
    }
}
