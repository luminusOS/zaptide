use super::*;

impl NativeApplication {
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
        let video_info = self
            .open_chat
            .active_chat
            .as_ref()
            .and_then(|chat| self.pending_attachments.get(chat))
            .map(|paths| {
                paths
                    .iter()
                    .filter_map(|path| {
                        let chat = self.open_chat.active_chat.as_ref()?;
                        let info = self.staged_video_info.get(&(chat.clone(), path.clone()))?;
                        let base = match info.duration {
                            Some(duration) => format!(
                                "{} \u{00b7} {}",
                                crate::util::duration(duration as u32),
                                crate::util::bytes(info.size)
                            ),
                            None => crate::util::bytes(info.size),
                        };
                        let detail = match self.video_cuts.get(&(chat.clone(), path.clone())) {
                            Some(trim) => {
                                let suffix = if trim.mute {
                                    format!(" \u{00b7} {}", gettext("muted"))
                                } else {
                                    String::new()
                                };
                                format!(
                                    "{}-{}{} \u{00b7} {base}",
                                    crate::util::duration(trim.start as u32),
                                    crate::util::duration(trim.end as u32),
                                    suffix
                                )
                            }
                            None => base,
                        };
                        Some((path.clone(), (detail, info.poster.clone())))
                    })
                    .collect()
            })
            .unwrap_or_default();
        ComposerState {
            hd_offered,
            hd: self
                .open_chat
                .active_chat
                .as_ref()
                .is_some_and(|chat| self.send_hd.contains(chat)),
            video_info,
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
        if !self.composer_view.model().is_synced(&state) {
            self.composer_view.emit(ComposerViewInput::Sync(state));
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
            history_complete: self.history_complete,
            loading_older: self.loading_older,
            recent_messages_pending: self.recent_messages_pending,
        };
        let view = self.transcript_view.model();
        if !view.is_synced(&state) {
            self.transcript_view.emit(TranscriptViewInput::Sync(state));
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
        view.set_empty_list_name(list_name.as_deref());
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
        if !self.sidebar.model().is_synced(&state) {
            self.sidebar.emit(SidebarInput::Sync(state));
        }
    }

    fn sync_link_page(&self) {
        let state = LinkPageState {
            link: self.link.clone(),
            title: self.page_title.clone(),
            status: self.status.clone(),
            qr_texture: self.qr_texture.clone(),
            phone_linking: self.phone_linking,
            busy: self.link_busy(),
            can_cancel: self.pending_account.is_some(),
        };
        if !self.link_page.model().is_synced(&state) {
            self.link_page.emit(LinkPageInput::Sync(state));
        }
    }
}
