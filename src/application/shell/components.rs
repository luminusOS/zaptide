use super::*;

impl NativeApplication {
    pub(super) fn sync_window(&self) {
        let shell = &self.shell;
        let show_chats = self.is_linked() || (self.calls.showing_live && self.calls.has_live());
        let target_page = if show_chats { "chats" } else { "link" };
        let page_stack = shell.page_stack();
        if page_stack.visible_child_name().as_deref() != Some(target_page) {
            page_stack.set_visible_child_name(target_page);
        }

        let main_split = shell.main_split_view();
        if main_split.shows_content() != !self.sidebar_visible {
            if let Some(handler) = &self.split_show_content_handler {
                gtk::glib::signal_handler_block(&main_split, handler);
            }
            main_split.set_show_content(!self.sidebar_visible);
            if let Some(handler) = &self.split_show_content_handler {
                gtk::glib::signal_handler_unblock(&main_split, handler);
            }
        }

        let content_page = if self.status_viewer.is_some() {
            "status-viewer"
        } else if self.media_viewer.is_some() {
            "media-viewer"
        } else if self.calls.showing_live && self.calls.has_live() {
            "live-call"
        } else if self.calls.tab {
            "calls"
        } else {
            "chat"
        };
        let content_stack = shell.content_stack();
        if content_stack.visible_child_name().as_deref() != Some(content_page) {
            content_stack.set_visible_child_name(content_page);
        }

        let has_active_chat = self.open_chat.active_chat.is_some();
        shell.conversation_title().set_visible(has_active_chat);
        let title = self.conversation_title();
        let avatar = shell.conversation_avatar();
        avatar.set_text(Some(&title));
        avatar.set_custom_image(self.conversation_avatar().as_ref());
        shell.conversation_name().set_label(&title);

        let subtitle = self.header_subtitle();
        let subtitle_label = shell.conversation_subtitle();
        subtitle_label.set_visible(!subtitle.is_empty());
        if subtitle_label.label().as_str() != subtitle.as_str() {
            subtitle_label.set_label(&subtitle);
        }

        shell.chat_menu_button().set_visible(has_active_chat);
        let offer_call = self.can_offer_call();
        let can_call = self.can_call();
        let video_button = shell.video_call_button();
        video_button.set_visible(offer_call);
        video_button.set_sensitive(can_call);
        let voice_button = shell.voice_call_button();
        voice_button.set_visible(offer_call);
        voice_button.set_sensitive(can_call);

        let banner = shell.connection_banner();
        if let Some(title) = connection_banner_title(&self.link) {
            if banner.title().as_str() != title.as_str() {
                banner.set_title(&title);
            }
            banner.set_revealed(true);
        } else {
            banner.set_revealed(false);
        }

        shell
            .pinned_bar()
            .set_visible(self.open_chat.pinned.is_some());
        shell.pinned_label().set_label(&self.pinned_text());

        let is_typing = self
            .open_chat
            .active_chat
            .as_ref()
            .is_some_and(|chat| self.typing.contains_key(chat));
        let typing_revealer = shell.typing_revealer();
        typing_revealer.set_visible(is_typing);
        typing_revealer.set_reveal_child(is_typing);
        let typing_avatar = shell.typing_avatar();
        typing_avatar.set_text(Some(&self.typing_name()));
        typing_avatar.set_custom_image(self.typing_avatar().as_ref());
        let typing_label = self.typing_label();
        let typing_bubble = shell.typing_bubble();
        typing_bubble.set_tooltip_text(Some(&typing_label));
        typing_bubble.update_property(&[gtk::accessible::Property::Label(&typing_label)]);

        let actions = shell.conversation_actions();
        let page = if self.message_selection.is_some() {
            "selection"
        } else if self.previewing_channel() {
            "follow"
        } else if self.selected_chat().is_some_and(|chat| !chat.can_send()) {
            "read-only"
        } else {
            "compose"
        };
        if actions.visible_child_name().as_deref() != Some(page) {
            keep_keyboard_closed(&self.window);
            actions.set_visible_child_name(page);
        }
        actions.set_visible(self.open_chat.active_chat.is_some());
        shell
            .selection_label()
            .set_label(&selection_title(self.selected_rows()));
        shell.selection_forward_button().set_sensitive(
            self.message_selection
                .as_ref()
                .is_some_and(|s| !s.is_empty()),
        );
    }

    pub(super) fn sync_components(&self, draft_empty_before: Option<(bool, bool)>) {
        if let Some((before, after)) = draft_empty_before {
            if composer_draft_state_changed(before, after) {
                self.sync_composer_view();
            }
        } else {
            self.sync_link_page();
            self.sync_transcript_view();
            self.sync_composer_view();
            self.sync_sidebar();
            let switcher = self.switcher_state();
            let elsewhere = switcher
                .rows
                .iter()
                .any(|row| Some(row.id) != switcher.active);
            self.link_switcher
                .button
                .set_visible(elsewhere && self.pending_account.is_none());
            // Nothing to remove from a first account that never linked.
            if let Some(action) = self
                .window
                .lookup_action("unlink")
                .and_then(|action| action.downcast::<gtk::gio::SimpleAction>().ok())
            {
                action.set_enabled(self.legacy_layout || !self.registry.linked_ids().is_empty());
            }
            self.link_switcher.sync(switcher.clone());
            self.account_switcher.sync(switcher);
        }
    }

    fn composer_state(&self) -> ComposerState {
        let (context_title, context_preview) = self.composer_context();
        let has_context = self.open_chat.reply_to.is_some() || self.open_chat.editing.is_some();
        let chat = self
            .open_chat
            .active_chat
            .as_deref()
            .and_then(|id| self.chat_snapshots.iter().find(|chat| chat.id == id))
            .map(std::rc::Rc::as_ref);
        let hd_offered = self.open_chat.active_chat.as_ref().is_some_and(|chat| {
            self.pending_attachments
                .get(chat)
                .into_iter()
                .flatten()
                .any(|path| {
                    let mime = mime_guess::from_path(path).first_or_octet_stream();
                    !self
                        .document_attachments
                        .contains(&(chat.clone(), path.clone()))
                        && (mime.type_() == "video"
                            || crate::media_metadata::is_photo(mime.essence_str()))
                })
        });
        ComposerState {
            hd_offered,
            hd: self
                .open_chat
                .active_chat
                .as_ref()
                .is_some_and(|chat| !self.send_standard.contains(chat)),
            active: self.open_chat.active_chat.is_some()
                && self.message_selection.is_none()
                && !self.channel_read_only(),
            recording: self.recording_active(),
            recording_blink: self.recording_blink(),
            recording_time: self.recording_time(),
            recording_send_enabled: self.pending_send.is_none() && !self.audio.voice_send_pending,
            context: has_context.then_some((context_title, context_preview)),
            attachment_count: self.pending_attachment_count(),
            attachment_paths: self
                .open_chat
                .active_chat
                .as_ref()
                .and_then(|chat| self.pending_attachments.get(chat))
                .cloned()
                .unwrap_or_default(),
            clipboard_preview: self
                .open_chat
                .active_chat
                .as_ref()
                .and_then(|chat| self.pending_clipboard_images.get(chat))
                .map(|image| image.preview.clone()),
            can_attach: self.can_attach(),
            can_poll: self.open_chat.editing.is_none()
                && self.pending_send.is_none()
                && chat.is_some_and(crate::model::Chat::can_send),
            can_mention: chat.is_some_and(|chat| !chat.participants.is_empty()),
            mention_candidates: self.mention_candidates(chat),
            editable: !self.audio.voice_send_pending
                && chat.is_some_and(crate::model::Chat::can_send),
            editing: self.open_chat.editing.is_some(),
            draft_empty: self.draft.trim().is_empty(),
            can_send_voice: !self.recording_active()
                && self.pending_send.is_none()
                && !self.audio.voice_send_pending
                && chat.is_some_and(|chat| chat.can_send() && !chat.is_channel()),
            can_send: chat.is_some_and(crate::model::Chat::can_send),
            link_previews: self.settings.link_previews,
        }
    }

    pub(super) fn sync_composer_view(&self) {
        let state = self.composer_state();
        if !self.composer_view.is_synced(&state) {
            self.composer_view.sync(state);
        }
    }

    fn mention_candidates(
        &self,
        chat: Option<&crate::model::Chat>,
    ) -> Vec<crate::native_composer::MentionCandidate> {
        let (Some(chat), Some(query)) = (
            chat,
            crate::native_composer::active_mention_query(&self.draft),
        ) else {
            return Vec::new();
        };
        let needle = query.to_lowercase();
        let mut candidates: Vec<_> = self
            .mention_labels(chat)
            .into_iter()
            .filter(|candidate| candidate.label.to_lowercase().contains(&needle))
            .collect();
        candidates.sort_by_cached_key(|candidate| candidate.label.to_lowercase());
        candidates.truncate(8);
        candidates
    }

    /// Inserts `@label ` with the mention highlighted in the accent colour.
    pub(super) fn insert_mention(&self, at: &mut gtk::TextIter, label: &str) {
        let buffer = &self.composer_buffer;
        let tag = buffer.tag_table().lookup("mention").unwrap_or_else(|| {
            let tag = buffer
                .create_tag(Some("mention"), &[("weight", &700)])
                .expect("mention tag is new");
            let style = adw::StyleManager::default();
            let recolor = tag.clone();
            let paint = move |style: &adw::StyleManager| {
                recolor.set_foreground_rgba(Some(
                    &style.accent_color().to_standalone_rgba(style.is_dark()),
                ));
            };
            paint(&style);
            style.connect_dark_notify(paint.clone());
            style.connect_accent_color_notify(paint);
            tag
        });
        buffer.insert_with_tags(at, &format!("@{label}"), &[&tag]);
        buffer.insert(at, " ");
    }

    /// Visible mention label per participant. Duplicate names get the phone
    /// appended so each label resolves to one person when sending.
    pub(super) fn mention_labels(
        &self,
        chat: &crate::model::Chat,
    ) -> Vec<crate::native_composer::MentionCandidate> {
        let mut candidates: Vec<_> = chat
            .participants
            .iter()
            .enumerate()
            .map(|(index, id)| crate::native_composer::MentionCandidate {
                id: id.clone(),
                label: self.participant_label(id, index),
                avatar: self.avatars.get(id).cloned(),
            })
            .collect();
        let duplicated: Vec<bool> = candidates
            .iter()
            .map(|candidate| {
                candidates
                    .iter()
                    .filter(|other| other.label == candidate.label)
                    .count()
                    > 1
            })
            .collect();
        for (candidate, duplicated) in candidates.iter_mut().zip(duplicated) {
            if duplicated {
                let phone = crate::model::phone_of(&candidate.id)
                    .map(crate::util::phone)
                    .unwrap_or_else(|| candidate.id.clone());
                candidate.label = format!("{} ({phone})", candidate.label);
            }
        }
        candidates
    }

    fn sync_transcript_view(&self) {
        let state = TranscriptState {
            request_epoch: self.transcript_requests.next,
            active: self.open_chat.active_chat.is_some(),
            has_messages: !self.open_chat.message_ids.is_empty(),
            history_complete: self.older_messages_exhausted(),
            loading_older: self.loading_older,
            recent_messages_pending: self.recent_messages_pending,
        };
        if !self.transcript_view.is_synced(&state) {
            self.transcript_view.sync(state);
        }
        let list_name = self
            .selected_custom_list
            .as_ref()
            .filter(|_| !state.active)
            .and_then(|id| {
                self.custom_lists
                    .as_ref()?
                    .iter()
                    .find(|list| &list.id == id)
            })
            .map(|list| sidebar::list_display_name(list.name.as_deref()));
        self.transcript_view
            .set_empty_list_name(list_name.as_deref());
    }

    pub(super) fn sync_sidebar(&self) {
        let state = SidebarState {
            search_resets: self.search_resets,
            search_text: self.chat_projection.query().to_owned(),
            filters: self.chat_filters,
            list_account: Some(self.active_account),
            custom_lists: self.custom_lists.as_ref().map(|lists| {
                lists
                    .iter()
                    .map(|list| {
                        (
                            list.id.clone(),
                            list.name.clone(),
                            crate::model::list_color::list_color_slot(list.color),
                        )
                    })
                    .collect()
            }),
            list_creation_unavailable: self.list_creation_unavailable(None),
            lists_updating: self.lists_updating,
            selected_list: self.selected_custom_list.clone(),
            selected_list_empty: self.chat_projection.list_filter_is_empty(),
            archived: self.showing_archived(),
            status: self.status_ui.tab,
            status_unseen: self.status_ui.unseen() + self.channel_unread_count(),
            calls: self.calls.tab,
            calls_unseen: self.calls.unseen(),
            calls_empty: self.calls.is_empty(),
            live_call: self.calls.in_call(),
            refreshing: self.refreshing(),
            empty: self.chat_ids.is_empty(),
            empty_icon: self.chat_list_empty_icon(),
            empty_title: self.chat_list_empty_title(),
            empty_description: self.chat_list_empty_description(),
        };
        if !self.sidebar.is_synced(&state) {
            self.sidebar.sync(state);
        }
    }

    fn sync_link_page(&self) {
        let state = LinkPageState {
            link: self.link.clone(),
            title: self.link_page_title.clone(),
            status: self.status.clone(),
            qr_texture: self.qr_texture.clone(),
            phone_linking: self.phone_linking,
            busy: self.link_busy(),
            can_cancel: self.pending_account.is_some(),
        };
        if !self.link_page.is_synced(&state) {
            self.link_page.sync(state);
        }
    }
}
