use super::*;
use crate::i18n::gettext;

#[cfg(test)]
mod filter_transition_tests {
    use super::ChatFilterInput;
    use crate::native_chat_list::{ArchiveFilter, ChatKindFilter, ChatListFilters, MutedFilter};

    #[test]
    fn archive_acknowledgement_rejects_other_accounts_and_stale_targets() {
        use super::{ChatTarget, archive_acknowledgement_matches};
        use crate::account::AccountId;
        let target = ChatTarget::new(AccountId(1), "one@s.whatsapp.net");
        let mut chat = crate::model::Chat::new(target.chat.clone(), "One".into());
        chat.archive_uncertainty = Some("old".into());
        assert!(archive_acknowledgement_matches(
            AccountId(1),
            &target,
            Some(&chat),
            "old",
            true
        ));
        assert!(!archive_acknowledgement_matches(
            AccountId(2),
            &target,
            Some(&chat),
            "old",
            true
        ));
        assert!(!archive_acknowledgement_matches(
            AccountId(1),
            &target,
            Some(&chat),
            "old",
            false
        ));
        assert!(!archive_acknowledgement_matches(
            AccountId(1),
            &target,
            Some(&chat),
            "new",
            true
        ));
        chat.id = "other@s.whatsapp.net".into();
        assert!(!archive_acknowledgement_matches(
            AccountId(1),
            &target,
            Some(&chat),
            "old",
            true
        ));
        chat.id = target.chat.clone();
        chat.locked = true;
        assert!(!archive_acknowledgement_matches(
            AccountId(1),
            &target,
            Some(&chat),
            "old",
            true
        ));
    }

    #[test]
    fn boolean_filter_transitions_are_independent() {
        let mut filters = ChatListFilters::default();
        ChatFilterInput::Unread(true).apply(&mut filters);
        ChatFilterInput::Pinned(true).apply(&mut filters);
        ChatFilterInput::Muted(true).apply(&mut filters);
        assert_eq!(
            filters,
            ChatListFilters {
                unread_only: true,
                pinned_only: true,
                muted: MutedFilter::Only,
                ..Default::default()
            }
        );
        ChatFilterInput::Unread(false).apply(&mut filters);
        assert_eq!(
            filters,
            ChatListFilters {
                pinned_only: true,
                muted: MutedFilter::Only,
                ..Default::default()
            }
        );
        ChatFilterInput::Pinned(false).apply(&mut filters);
        ChatFilterInput::Muted(false).apply(&mut filters);
        assert_eq!(filters, ChatListFilters::default());
    }

    #[test]
    fn kind_transitions_preserve_other_filters_and_repair_conflicting_flags() {
        let mut filters = ChatListFilters {
            unread_only: true,
            pinned_only: true,
            private_only: true,
            groups_only: true,
            archive: ArchiveFilter::Only,
            muted: MutedFilter::Only,
        };
        for (kind, private_only, groups_only) in [
            (ChatKindFilter::Private, true, false),
            (ChatKindFilter::Groups, false, true),
            (ChatKindFilter::All, false, false),
            (ChatKindFilter::All, false, false),
        ] {
            ChatFilterInput::Kind(kind).apply(&mut filters);
            assert_eq!(
                filters,
                ChatListFilters {
                    unread_only: true,
                    pinned_only: true,
                    private_only,
                    groups_only,
                    archive: ArchiveFilter::Only,
                    muted: MutedFilter::Only,
                }
            );
        }
    }
}

mod attachments;
mod backend_events;
mod composer_actions;
mod link_inputs;
mod media_actions;
mod window_dialogs;
pub(super) use backend_events::drain_hidden;
pub(super) use backend_events::poll_error_message;

impl ChatFilterInput {
    fn apply(self, filters: &mut crate::native_chat_list::ChatListFilters) {
        use crate::native_chat_list::MutedFilter;
        match self {
            Self::Unread(enabled) => filters.unread_only = enabled,
            Self::Pinned(enabled) => filters.pinned_only = enabled,
            Self::Muted(enabled) => {
                filters.muted = if enabled {
                    MutedFilter::Only
                } else {
                    MutedFilter::All
                };
            }
            Self::Kind(kind) => kind.apply(filters),
        }
    }
}

fn valid_archived_activation(
    targets: &super::chats::ChatTargets,
    account: crate::account::AccountId,
    revision: u64,
) -> bool {
    targets.revision() == revision
        && targets
            .get(0)
            .is_some_and(|(owner, id)| owner == account && id == ARCHIVED_ENTRY_ID)
}

fn row_activation_position(
    targets: &super::chats::ChatTargets,
    account: crate::account::AccountId,
    chat: &str,
    revision: u64,
    calls_tab: bool,
) -> Option<u32> {
    if calls_tab || targets.revision() != revision {
        return None;
    }
    targets.position(account, chat)
}

fn valid_chat_highlight(
    targets: &super::chats::ChatTargets,
    account: crate::account::AccountId,
    chat: &str,
    revision: u64,
) -> bool {
    targets.revision() == revision && targets.position(account, chat).is_some()
}

fn archive_acknowledgement_matches(
    active: crate::account::AccountId,
    target: &ChatTarget,
    chat: Option<&crate::model::Chat>,
    token: &str,
    visible: bool,
) -> bool {
    visible
        && active == target.account
        && chat.is_some_and(|chat| {
            chat.id == target.chat
                && !chat.locked
                && chat.archive_uncertainty.as_deref() == Some(token)
        })
}

impl NativeApplication {
    pub(super) fn handle_input(&mut self, input: Input, sender: AppSender) {
        match input {
            Input::WindowActivated => {
                self.read_open_chat();
                if self.calls.showing_live {
                    self.call_tick();
                }
            }
            Input::WindowMapped => {
                gtk::glib::idle_add_local_once(move || sender.input(Input::StartBackend));
            }
            Input::SidebarShown(shown) => self.sidebar_visible = shown,
            // Collapsing keeps an open conversation on screen; widening resets.
            Input::SplitCollapsed(collapsed) => {
                self.sidebar_visible = !collapsed
                    || (!self.calls.showing_live && self.open_chat.active_chat.is_none());
                self.sync_translucent_sidebar();
            }
            Input::ShowPreferences => self.show_preferences(sender),
            Input::ShowProfile => self.show_profile(&sender),
            Input::SaveProfile(edit) => {
                if let Some(backend) = &self.backend {
                    backend.send(crate::backend::Command::EditProfile(edit));
                } else if let Some(dialog) = &self.profile_dialog {
                    dialog.saved(Some(&gettext("Not connected to WhatsApp")));
                }
            }
            Input::OpenThemesFolder => self.prepare_themes_folder(&sender),
            Input::ThemesFolderPrepared(success) => {
                if success {
                    self.launch_themes_folder(&sender);
                } else {
                    self.status = gettext("Could not open themes folder");
                    self.toast(&gettext("Could not open themes folder"));
                }
            }
            Input::ThemesFolderFinished(success) => {
                self.status = if success {
                    "Opened themes folder".into()
                } else {
                    "Could not open themes folder".into()
                };
                if !success {
                    self.toast(&gettext("Could not open themes folder"));
                }
            }
            Input::ChooseDownloadDirectory => self.choose_download_directory(&sender),
            Input::DownloadDirectoryChosen(path) => self.download_directory_chosen(path),
            Input::ShowAbout => self.show_about(),
            Input::ShowShortcuts => self.show_shortcuts(),
            Input::ApplyPreferences => self.apply_preferences(),
            Input::ApplyAccountSetting(change) => {
                self.apply_preference_change(change);
                self.apply_runtime_settings();
            }
            Input::StartBackend => self.start_backend(),
            Input::BackendReady(account) => {
                backend_events::handle_backend_ready(self, account, sender)
            }
            Input::SwitchAccount(account) => {
                if self
                    .pending_account
                    .is_some_and(|(pending, _)| pending == self.active_account)
                {
                    self.cancel_add_account(account, &sender);
                } else {
                    self.switch_account(account, &sender);
                }
            }
            Input::AddAccount => self.add_account(&sender),
            Input::CancelAddAccount => {
                if let Some((_, previous)) = self.pending_account {
                    self.cancel_add_account(previous, &sender);
                }
            }
            Input::ConfirmRemoveAccount if self.pending_account.is_some() => {
                // An account still being added is simply dropped.
                if let Some((_, previous)) = self.pending_account {
                    self.cancel_add_account(previous, &sender);
                }
            }
            Input::ConfirmRemoveAccount => {
                let name = self
                    .registry
                    .entry(self.active_account)
                    .map_or_else(|| "this account".to_owned(), |entry| entry.label());
                show_remove_account_confirmation(
                    &self.window,
                    &name,
                    &dialog_action_callback(&sender),
                );
            }
            Input::ActivateArchived(account, revision) => {
                let targets = self.chat_targets.borrow();
                let valid = valid_archived_activation(&targets, account, revision);
                drop(targets);
                if account == self.active_account
                    && valid
                    && !self.showing_archived()
                    && !self.calls.tab
                    && !self.status_ui.tab
                {
                    self.sidebar_visible = true;
                    self.show_archived_chats();
                }
            }
            Input::ActivateChat(account, chat, revision) => {
                let position = if account == self.active_account {
                    row_activation_position(
                        &self.chat_targets.borrow(),
                        account,
                        &chat,
                        revision,
                        self.calls.tab || self.status_ui.tab,
                    )
                } else {
                    None
                };
                if let Some(position) = position {
                    self.select_chat(position);
                }
            }
            Input::SelectChat(account, chat) => {
                let position = self.chat_targets.borrow().position(account, &chat);
                if let Some(position) = position {
                    self.select_chat(position);
                }
            }
            Input::ScrollToRecentMessages => {
                self.recent_messages_pending = 0;
                scroll_to_end(&self.messages.view);
            }
            Input::TranscriptAtEnd => self.recent_messages_pending = 0,
            Input::HighlightChat(account, chat, revision) => {
                let targets = self.chat_targets.borrow();
                if account == self.active_account
                    && valid_chat_highlight(&targets, account, &chat, revision)
                {
                    self.chat_projection.select(chat);
                }
            }
            Input::LoadOlder(epoch) => {
                if epoch == self.transcript_requests.next {
                    self.load_older();
                }
            }
            Input::OpenAccountChat(account, chat) => {
                // The account may be gone by the time its notification is used.
                if self.accounts.contains_key(&account) {
                    self.leave_for_notified_account(account, &sender);
                }
                // A stale notification must never open the same ID in another account.
                if account == self.active_account {
                    self.handle_input(Input::OpenChatId(chat), sender);
                }
            }
            Input::OpenChatId(chat) if crate::model::is_channel_id(&chat) => {
                // Channels are listed in the Updates tab, not among chats.
                self.window.present();
                self.calls.tab = false;
                self.show_channel(chat);
            }
            Input::OpenChatId(chat) => {
                self.window.present();
                self.chat_targets
                    .borrow_mut()
                    .switch_tab(&mut self.calls.tab, false);
                if self.status_ui.tab {
                    self.show_status_tab(false);
                }
                let archived = self
                    .chat_snapshots
                    .iter()
                    .any(|known| known.id == chat && known.archived);
                if archived {
                    self.show_archived_chats();
                } else {
                    self.hide_archived_chats();
                }
                self.sync_chat_projection();
                if !self.chat_ids.contains(&chat) {
                    let main_list = self.main_list.take();
                    self.reset_chat_filters(archived);
                    self.main_list = main_list;
                    self.sync_chat_projection();
                }
                if let Some(position) = self.chat_ids.iter().position(|id| id == &chat) {
                    self.select_chat(position as u32);
                }
            }
            Input::OpenExternalWhatsAppLink(uri) => {
                self.open_external_whatsapp_link(uri, &sender);
            }
            Input::ShowSavedSharedLinks => self.request_saved_shared_links(&sender),
            Input::UnsavedLinkResponse(account, uri, response) => {
                self.unsaved_link_response(account, uri, response, &sender);
            }
            Input::SharedLinkSaveTimedOut(account, request) => {
                self.shared_link_save_timed_out(account, request, &sender);
            }
            Input::OpenSavedSharedLink(account, uri) => {
                self.open_saved_shared_link(account, uri, &sender);
            }
            Input::RemoveSavedSharedLink(account, index, uri) => {
                self.remove_saved_shared_link(account, index, uri);
            }
            Input::SavedLinkDialogClosed => self.saved_link_dialog_open = false,
            Input::LinkLookupResponse(account, request, response) => {
                self.handle_link_lookup_response(account, request, response, &sender);
            }
            Input::LinkLookupTimedOut(account, request) => {
                self.handle_link_lookup_timed_out(account, request, &sender);
            }
            Input::OpenWhatsAppLink(uri) => self.open_whatsapp_link(uri, sender),
            Input::ReviewLinkText => self.review_link_text(&sender),
            Input::LinkTextResponse(account, response) => {
                self.handle_link_text_response(account, response, &sender);
            }
            Input::LinkRecipientChosen(account, chat) => {
                self.handle_link_recipient_chosen(account, chat, &sender);
            }
            Input::LinkPickerClosed => self.handle_link_picker_closed(&sender),
            Input::SearchChats(query) => {
                self.chat_projection.set_query(query);
                self.sync_chat_projection();
            }
            Input::FocusChatSearch => self.focus_chat_search(),
            Input::Filter(filter) => {
                filter.apply(&mut self.chat_filters);
                self.chat_projection.set_filters(self.chat_filters);
                self.sync_chat_projection();
            }
            Input::FilterCustomList(account, id) => {
                if account == self.active_account
                    && id.as_ref().is_none_or(|id| {
                        self.custom_lists
                            .as_ref()
                            .is_some_and(|lists| lists.iter().any(|list| &list.id == id))
                    })
                {
                    self.set_custom_list_filter(id);
                    self.sync_chat_projection();
                }
            }
            Input::ShowCalls(on) => self.show_calls_tab(on),
            Input::ShowStatus(on) => self.show_status_tab(on),
            Input::OpenStatus(thread) => self.open_status(thread),
            Input::CloseStatusViewer => self.close_status_viewer(),
            Input::NextStatusThread => self.next_status_thread(),
            Input::PreviousStatusThread => self.previous_status_thread(),
            Input::NewStatus => self.new_status(),
            Input::NewStatusMedia => self.new_status_media(),
            Input::OpenChannel(chat) => self.open_channel(chat),
            Input::ShowFollowChannel => self.show_follow_channel(&sender),
            Input::PreviewChannelInvite(invite) => self.preview_channel_invite(invite),
            Input::ShowCreateChannel => self.show_channel_editor(None, &sender),
            Input::ShowEditChannel(chat) => self.show_channel_editor(Some(chat), &sender),
            Input::SubmitChannel(chat, edit) => self.submit_channel(chat, edit),
            Input::ChannelMenu(chat, x, y) => self.show_channel_menu(chat, x, y, &sender),
            Input::ShowChannelInfo(chat) => self.show_channel_info(chat, &sender),
            Input::FollowChannel(chat) => self.follow_channel(chat),
            Input::ConfirmUnfollowChannel(chat) => self.confirm_unfollow_channel(chat, &sender),
            Input::UnfollowChannel(chat) => self.unfollow_channel(chat),
            Input::ConfirmDeleteChannel(chat) => self.confirm_delete_channel(chat, &sender),
            Input::DeleteChannel(chat) => self.delete_channel(chat),
            Input::SetChannelMuted(chat, muted) => self.set_channel_muted(chat, muted),
            Input::SetChannelPinned(chat, pinned) => {
                if let Some(backend) = &self.backend {
                    backend.send(crate::backend::Command::SetPinned(chat, pinned));
                }
            }
            Input::FollowOpenChannel => self.follow_open_channel(),
            Input::PostStatus(post) => self.post_status(post),
            Input::SetStatusPrivacy(privacy) => self.set_status_privacy(privacy),
            Input::ReactStatus { sender, id, emoji } => self.react_status(sender, id, emoji),
            Input::ReplyStatus { sender, id, text } => self.reply_status(sender, id, text),
            Input::DeleteStatus { id, .. } => self.delete_status(id),
            Input::RevokeStatus { id } => self.revoke_status(id),
            Input::MuteStatus { sender, muted } => self.mute_status(sender, muted),
            Input::MarkStatusViewed { sender, id } => self.mark_status_viewed(sender, id),
            Input::FetchStatusMedia { sender, id } => self.fetch_status_media(sender, id),
            Input::ShowArchivedChats => {
                self.sidebar_visible = true;
                self.show_archived_chats();
            }
            Input::HideArchivedChats => self.hide_archived_chats(),
            Input::SelectCall(index) => self.select_call(index),
            Input::OpenCallChat => {
                if let Some(chat) = self.selected_call_chat() {
                    self.handle_input(Input::OpenChatId(chat), sender);
                }
            }
            Input::CallBack => self.call_back(),
            Input::StartCall { video } => self.start_call(video),
            Input::CallAction(action) => self.call_action(action, &sender),
            Input::ShowLiveCall => self.show_live_call(),
            Input::CallChoice(account, call, choice) => self.call_choice(account, &call, choice),
            Input::CallTick => self.call_tick(),
            #[cfg(test)]
            Input::TestCall(session) => self.handle_call_event(
                self.active_account,
                crate::backend::Event::Call(session),
                &sender,
            ),
            Input::MarkSelectedUnread => {
                if let Some(chat) = self.selected_chat().filter(|chat| !chat.is_channel()) {
                    self.mark_chat_unread(chat.id.clone());
                }
            }
            Input::ToggleSelectedPin => {
                if let Some(chat) = self.selected_chat().cloned()
                    && let Some(backend) = &self.backend
                {
                    backend.send(crate::backend::Command::SetPinned(chat.id, !chat.pinned));
                }
            }
            Input::ToggleSelectedArchive => {
                if let Some(chat) = self.selected_chat() {
                    let target = ChatTarget::new(self.active_account, &chat.id);
                    self.archive_chat(target, !chat.archived, false, &sender);
                }
            }
            Input::SetChatArchived(target, archived) => self.set_chat_archived(target, archived),
            Input::SetRowChatArchived(target, archived) => {
                if self.visible_targeted_chat(&target) {
                    self.set_chat_archived(target, archived);
                }
            }
            Input::ToggleSelectedMute => {
                if let Some(chat) = self.selected_chat().cloned()
                    && let Some(backend) = &self.backend
                {
                    let muted = chat.muted(crate::util::now());
                    backend.send(crate::backend::Command::SetMuted(
                        chat.id,
                        (!muted).then_some(0),
                    ));
                }
            }
            Input::Reconnect => {
                if let Some(backend) = &self.backend {
                    backend.send(crate::backend::Command::Reconnect);
                    self.status = gettext("Reconnecting to WhatsApp");
                }
            }
            Input::Resumed => self.resumed(sender),
            Input::ClockFormatChanged(format) => self.clock_format_changed(format),
            Input::ResumeSettled => self.resuming = false,
            Input::UnlinkConfirmed => {
                if !self.legacy_layout {
                    self.removing = Some(self.active_account);
                    if self.backend.is_none() {
                        // Nothing to unlink: the account never started.
                        self.finish_removal(&sender);
                        return;
                    }
                }
                if let Some(backend) = &self.backend {
                    backend.send(crate::backend::Command::Unlink);
                    self.status = gettext("Unlinking this computer");
                } else {
                    self.status = gettext("Backend unavailable");
                }
            }
            Input::ShowChatInfo => self.show_chat_info(sender),
            Input::ShowNewChat => show_new_chat_dialog(
                &self.window,
                &dialog_action_callback(&sender),
                new_chat_contacts(&self.contacts),
                self.registry
                    .entry(self.active_account)
                    .and_then(|entry| entry.phone.as_deref())
                    .and_then(contact_country_for_account),
            ),
            Input::StartChat { id, name } => {
                if !self.chat_snapshots.iter().any(|chat| chat.id == id) {
                    self.apply_chat_changes(vec![ChatChange::Update(Box::new(
                        crate::model::Chat::new(id.clone(), name),
                    ))]);
                }
                sender.input(Input::OpenChatId(id));
            }
            Input::Tray(action) => self.handle_tray_action(action, sender),
            Input::WindowVisibilityChanged => {
                if let Some(viewer) = &self.status_viewer {
                    viewer.set_hidden(!self.window.is_visible() || self.window.is_suspended());
                }
            }
            Input::PresenceChanged => {}
            Input::PresenceDue(due) => self.presence_watch.woke(due),
            Input::TogglePhoneLinking => {
                // Leaving a requested or shown code goes back to the QR code.
                if self.pairing_requested() || self.pair_code().is_some() {
                    self.phone_linking = false;
                    if let Some(backend) = &self.backend {
                        backend.send(crate::backend::Command::CancelPhonePairing);
                    }
                } else {
                    self.phone_linking = !self.phone_linking;
                }
            }
            Input::CopyPairCode => {
                if let Some(code) = self.pair_code().map(str::to_owned) {
                    crate::native_portals::NativePortals::write_clipboard_text(
                        &self.window.clipboard(),
                        &code,
                    );
                    self.toast(&gettext("Code copied"));
                }
            }
            Input::CopyLogs => self.copy_logs(),
            Input::ReportIssue => self.report_issue(&sender),
            Input::ReportIssueFinished(success) => {
                if !success {
                    self.toast(&gettext("Could not open link"));
                }
            }
            Input::CopyCode(code) => {
                crate::native_portals::NativePortals::write_clipboard_text(
                    &self.window.clipboard(),
                    &code,
                );
                self.toast(&gettext("Code copied"));
            }
            Input::FlushChats => {
                self.chats_flush_scheduled = false;
                self.flush_chats();
            }
            Input::PairWithPhone(phone) => {
                let Some(digits) = normalized_phone(&phone) else {
                    self.status = gettext("Enter valid phone number with country code");
                    self.toast(&gettext("Enter valid phone number with country code"));
                    return;
                };
                if let Some(backend) = &self.backend {
                    backend.send(crate::backend::Command::PairWithPhone(digits));
                    self.status = gettext("Requesting a pairing code from WhatsApp");
                } else {
                    self.status = gettext("Backend unavailable");
                }
            }
            Input::NewContact { phone, name } => self.new_contact(phone, name, sender),
            Input::ShowMessageMenu {
                id,
                x,
                y,
                selected_text,
            } => self.show_message_menu(id, x, y, selected_text, &sender),
            Input::SelectMessage(position) => self.select_message(position),
            Input::OpenQuoted => {
                if let Some(message) = self.selected_message().cloned() {
                    self.open_quoted(message);
                }
            }
            Input::DownloadHd(messages) => self.download_hd(&messages),
            Input::OpenQuotedOf(id) => {
                if let Some(message) = self.open_chat.message_snapshots.get(&id).cloned() {
                    self.open_quoted(message);
                }
            }
            Input::ReplySelected => self.reply_selected(),
            Input::ReplyTo(target, id) => self.reply_to_message(target, id),
            Input::EditSelected => self.edit_selected(),
            Input::CancelReply => self.cancel_reply(),
            Input::CancelEdit => self.cancel_edit(),
            Input::DraftChanged(text) => self.draft_changed(text, &sender),
            Input::ClearTyping(chat) => {
                if self
                    .typing_until
                    .get(&chat)
                    .is_some_and(|until| *until <= std::time::Instant::now())
                {
                    self.typing.remove(&chat);
                    self.typing_until.remove(&chat);
                }
            }
            Input::StopComposing(chat) => {
                if self
                    .composing_until
                    .get(&chat)
                    .is_some_and(|until| *until <= std::time::Instant::now())
                {
                    self.composing_until.remove(&chat);
                    if self.settings.send_typing
                        && let Some(backend) = &self.backend
                    {
                        backend.send(crate::backend::Command::Composing {
                            chat,
                            composing: false,
                        });
                    }
                }
            }
            Input::InsertEmoji(emoji) => {
                self.composer_buffer.insert_at_cursor(&emoji);
            }
            Input::ShowStickerPicker => self.show_sticker_picker(sender),
            Input::ShowPollCreator => {
                show_poll_dialog(&self.window, &dialog_action_callback(&sender))
            }
            Input::ShowContactPicker => self.show_contact_picker(&sender),
            Input::ImportContact(target) => self.import_contact(target, &sender),
            Input::ContactFileReady { target, result } => {
                self.contact_file_ready(target, result, &sender)
            }
            Input::SendContact { target, contact } => self.share_contact(target, contact),
            Input::ContactActionFinished(result) => match result {
                Ok(()) => self.toast(&gettext("Contact opened")),
                Err(error) => {
                    self.status = error.clone();
                    self.toast(&error);
                }
            },
            Input::SendSticker(path) => {
                self.stop_sticker_preview();
                if let Some((popover, _)) = self.sticker_picker.take() {
                    popover.popdown();
                }
                if let (Some(chat), Some(backend)) = (&self.open_chat.active_chat, &self.backend) {
                    backend.send(crate::backend::Command::SendSticker {
                        chat: chat.clone(),
                        path,
                    });
                }
            }
            Input::PreviewStickerSound(path) => {
                self.preview_sticker_sound(&path, &sender);
            }
            Input::StopStickerPreview => {
                self.stop_sticker_preview();
            }
            Input::RemoveSticker(path) => {
                if let Some(backend) = &self.backend {
                    backend.send(crate::backend::Command::RemoveSticker(path));
                }
            }
            Input::UnstarSticker(path) => {
                if let Some(backend) = &self.backend {
                    backend.send(crate::backend::Command::UnstarSticker(path));
                }
            }
            Input::InsertMention => self.show_mention_picker(sender),
            Input::InsertMentionId(participant) => self.insert_mention_id(participant),
            Input::SelectMention(candidate) => self.select_mention(candidate),
            Input::PasteClipboardImage => self.paste_clipboard_image(&sender),
            Input::AttachDropped(paths) => attachments::attach_dropped(self, paths),
            Input::ClipboardImageReady { chat, pixels } => {
                self.stage_clipboard_image(chat, pixels);
                self.offer_composer();
            }
            Input::OpenSelectedUri => self.open_selected_uri(&sender),
            Input::PortalUriFinished(success) => {
                self.status = if success {
                    "Link opened".into()
                } else {
                    "Could not open link".into()
                };
            }
            Input::SaveSelectedAttachment => self.save_selected_attachment(&sender),
            Input::ShowSelectedInFolder => {
                if let Some(path) = self
                    .selected_message()
                    .and_then(|message| message.content.media())
                    .and_then(|media| media.path.clone())
                {
                    crate::native_media_widgets::show_in_folder(&self.window, &path);
                }
            }
            Input::SaveAttachmentFinished(success) => {
                self.status = if success {
                    "Attachment saved".into()
                } else {
                    "Could not save attachment".into()
                };
                if !success {
                    self.toast(&gettext("Could not save attachment"));
                }
            }
            Input::PortalActionFinished(error) => {
                self.status = error;
                self.toast(&gettext("Clipboard or portal action failed"));
            }
            Input::PickAttachments { gallery } => {
                attachments::pick_attachments(self, gallery, &sender)
            }
            Input::AttachmentsPicked {
                chat,
                paths,
                documents,
            } => attachments::attachments_picked(self, chat, paths, documents),
            Input::ClearAttachments => attachments::clear_attachments(self),
            Input::RemoveAttachment(path) => attachments::remove_attachment(self, &path),
            Input::SetSendHd(hd) => {
                if let Some(chat) = self.open_chat.active_chat.clone() {
                    if hd {
                        self.send_standard.remove(&chat);
                    } else {
                        self.send_standard.insert(chat);
                    }
                }
            }
            Input::CopyTranscript => self.copy_transcript(),
            Input::CopySelectedText => {
                let selected_text = self.message_target_selection.take();
                if let Some(text) = self
                    .selected_message()
                    .and_then(|message| selected_text.or_else(|| message_text(message)))
                {
                    crate::native_portals::NativePortals::write_clipboard_text(
                        &self.window.clipboard(),
                        &text,
                    );
                    self.toast(&gettext("Copied"));
                }
            }
            Input::CloseMediaViewer => self.close_media_viewer(),
            Input::CopySelectedImage => {
                if let Some(path) = self.selected_message().and_then(copy_image_path) {
                    crate::native_media_widgets::copy_image(
                        path.to_path_buf(),
                        &self.window.clipboard(),
                    );
                }
            }
            Input::ActivateVoice => self.activate_voice(&sender),
            Input::CycleVoiceSpeed => self.cycle_voice_speed(),
            Input::SeekVoice(fraction) => self.seek_voice(fraction, &sender),
            Input::AudioControl { id, intent } => self.audio_control(&id, intent, &sender),
            Input::AudioWaveformReady { chat, id, bars } => {
                self.waveform_ready(chat, id, bars, &sender);
            }
            Input::MediaAction(action) => self.handle_media_action(action, sender),
            Input::AccountMediaAction(account, action) => {
                if account == self.active_account {
                    self.handle_media_action(action, sender);
                }
            }
            Input::ActivateSelectedAttachment => {
                if let Some(id) = self.selected_message_id() {
                    self.activate_attachment(&id);
                }
            }
            Input::ReactSelected(emoji) => self.react_selected(emoji),
            Input::ReactTo { id, emoji } => {
                self.message_target = Some(id);
                self.message_target_selection = None;
                self.react_selected(emoji);
            }
            Input::ShowForward => self.show_forward(sender),
            Input::ForwardSelected(destination) => self.forward_selected(destination),
            Input::StartSelection => {
                let position = self.selected_message_id().and_then(|id| {
                    self.open_chat
                        .message_ids
                        .iter()
                        .position(|known| *known == id)
                });
                self.message_selection = Some(Vec::new());
                match position {
                    Some(position) => self.toggle_message_selection(position as u32),
                    None => self.rebuild_message_rows(false),
                }
            }
            Input::CancelSelection => {
                if self.message_selection.take().is_some() {
                    self.rebuild_message_rows(false);
                    self.offer_composer();
                }
            }
            Input::EscapePressed => {
                if self.status_viewer.is_some() {
                    self.close_status_viewer();
                } else if self.media_viewer.is_some() {
                    self.close_media_viewer();
                } else {
                    self.press_escape();
                }
            }
            Input::CloseChat => self.close_chat(),
            Input::ToggleSelectedStar => self.toggle_selected_star(),
            Input::ToggleSelectedKeep => self.toggle_selected_keep(),
            Input::ShowFullAvatar(id, preview) => self.request_full_avatar(id, preview),
            Input::ChatRowMenu { target, x, y } => self.show_chat_row_menu(&target, x, y, &sender),
            Input::ChatRowAction(target, action) => self.chat_row_action(target, action, sender),
            Input::ReviewArchiveUncertainty(target, token) => {
                if archive_acknowledgement_matches(
                    self.active_account,
                    &target,
                    self.targeted_chat(&target).map(|chat| chat.as_ref()),
                    &token,
                    self.visible_targeted_chat(&target),
                ) {
                    let dialog = adw::AlertDialog::builder()
                        .heading(gettext("Archive Status Uncertain"))
                        .body(gettext("The archive status of this chat may differ on your other devices. Acknowledging this warning does not synchronize the chat."))
                        .body_use_markup(false)
                        .build();
                    dialog.add_response("cancel", &gettext("Cancel"));
                    dialog.add_response("acknowledge", &gettext("Acknowledge"));
                    dialog.set_close_response("cancel");
                    let sender = sender.clone();
                    dialog.connect_response(Some("acknowledge"), move |_, _| {
                        sender.input(Input::AcknowledgeArchiveUncertainty(
                            target.clone(),
                            token.clone(),
                        ));
                    });
                    dialog.present(Some(&self.window));
                }
            }
            Input::AcknowledgeArchiveUncertainty(target, token) => {
                if archive_acknowledgement_matches(
                    self.active_account,
                    &target,
                    self.targeted_chat(&target).map(|chat| chat.as_ref()),
                    &token,
                    self.visible_targeted_chat(&target),
                ) && let Some(backend) = &self.backend
                {
                    backend.send(crate::backend::Command::AcknowledgeArchiveUncertainty {
                        chat: target.chat,
                        token,
                    });
                }
            }
            Input::AddChatToList {
                target,
                list,
                list_name,
            } => self.add_chat_to_list(target, list, list_name),
            Input::RemoveChatFromList {
                target,
                list,
                list_name,
            } => self.remove_chat_from_list(target, list, list_name),
            Input::NewListForChat(target) => {
                if self.visible_targeted_chat(&target)
                    && super::lists::can_join_list(&target.chat)
                    && self.can_create_list()
                {
                    self.open_list_name_dialog(Some(target), &sender);
                }
            }
            Input::ListNameAction(dialog, action) => {
                if let Some(dialog) = dialog.upgrade() {
                    self.handle_list_name_action(dialog, action, &sender);
                }
            }
            Input::ListBatchEvent(account, id, phase, result) => {
                self.handle_list_batch_event(account, id, phase, result, &sender);
            }
            Input::ListResultsAction(account, parent, action) => {
                if let Some(parent) = parent.upgrade() {
                    self.handle_list_results_action(account, &parent, action, &sender);
                }
            }
            Input::OpenListManager(account, button) => {
                if let Some(button) = button.upgrade() {
                    self.open_list_manager(account, button.upcast(), &sender);
                }
            }
            Input::OpenProfileListManager(account, profile, origin) => {
                if let (Some(profile), Some(origin)) = (profile.upgrade(), origin.upgrade())
                    && self
                        .profile_dialog
                        .as_ref()
                        .is_some_and(|dialog| dialog.is_dialog(&profile))
                    && self.window.visible_dialog().as_ref() == Some(&profile)
                {
                    self.open_list_manager(account, origin, &sender);
                }
            }
            Input::NewListFromFilters(account, button) => {
                if account == self.active_account
                    && self.can_create_list()
                    && let Some(button) = button.upgrade()
                {
                    button.popdown();
                    self.open_list_name_dialog(None, &sender);
                    if let Some(dialog) = &self.list_name_dialog {
                        let origin = button.downgrade();
                        dialog.dialog.connect_closed(move |_| {
                            if let Some(button) = origin.upgrade() {
                                button.grab_focus();
                            }
                        });
                    }
                }
            }
            Input::ListManagerAction(dialog, action) => {
                if let Some(dialog) = dialog.upgrade() {
                    self.handle_list_manager_action(dialog, action, &sender);
                }
            }
            Input::PinSelected(seconds) => self.pin_selected(seconds),
            Input::UnpinSelected => self.unpin_selected(),
            Input::JumpToPinned => self.jump_to_pinned(),
            Input::SetDisappearing(target, seconds) => self.set_disappearing(target, seconds),
            Input::ShowStarred(target) => {
                if self.targeted_chat(&target).is_some() {
                    self.show_starred(target.chat);
                }
            }
            Input::OpenStarred { target, id } => {
                if self.targeted_chat(&target).is_some() {
                    if self.open_chat.active_chat.as_deref() != Some(&target.chat) {
                        self.handle_input(Input::OpenChatId(target.chat.clone()), sender);
                    }
                    self.open_starred(target.chat, id);
                }
            }
            Input::DeleteSelected(everyone) => self.confirm_delete(everyone, sender),
            Input::ConfirmDelete(everyone) => self.delete_selected(everyone),
            Input::ClearSelectedChat => self.confirm_open_chat_deletion(false, sender),
            Input::ConfirmClearChat(target) => {
                self.send_chat_deletion(target, false);
            }
            Input::DeleteSelectedChat => self.confirm_open_chat_deletion(true, sender),
            Input::ConfirmDeleteChat(target) => {
                self.send_chat_deletion(target, true);
            }
            Input::ConfirmRowChatDeletion(target, delete_chat) => {
                if self.visible_targeted_chat(&target) {
                    self.send_chat_deletion(target, delete_chat);
                }
            }
            Input::VoteOption(choice) => {
                self.poll_choice = choice;
                self.vote_selected();
            }
            Input::CreatePoll(draft) => self.create_poll(draft),
            Input::Recording(intent) => {
                self.recording_action(intent);
                self.audio
                    .recording_meter
                    .set_levels(&self.audio.media.recent_recording_levels(crate::voice::BARS));
                self.schedule_voice_poll(&sender);
            }
            Input::PollVoice => {
                self.poll_voice(&sender);
            }
            Input::SendText { text, link_preview } => self.send_text(text, link_preview),
            Input::Close => {
                self.close_media_viewer();
                // A hidden window must not keep playing or mark updates seen.
                self.close_status_viewer();
                self.cancel_portal_requests();
                self.finish_close(sender);
            }
            Input::Quit => {
                self.close_media_viewer();
                self.close_status_viewer();
                self.cancel_portal_requests();
                self.request_shutdown(sender);
            }
            Input::ShutdownComplete => {
                self.status = gettext("Shutdown complete");
                if self.waiting_unsaved_shared_links.is_empty() {
                    self.app.quit();
                } else {
                    self.shutdown_started = false;
                    self.window.present();
                    self.show_unsaved_link(&sender);
                }
            }
        }
    }
}

#[cfg(test)]
mod archived_navigation_regressions {
    use super::*;
    use crate::account::AccountId;
    use crate::application::chats::ChatTargets;

    #[test]
    fn archived_highlight_preserves_open_chat_selection() {
        let mut targets = ChatTargets::default();
        let account = AccountId::FIRST;
        targets.sync(account, &[ARCHIVED_ENTRY_ID.into(), "chat".into()]);
        let mut projection = crate::native_chat_list::ChatListProjection::default();
        projection.replace_snapshot([crate::model::Chat::new("chat".into(), "Chat".into())]);
        projection.select("chat");
        if valid_chat_highlight(&targets, account, ARCHIVED_ENTRY_ID, targets.revision()) {
            projection.select(ARCHIVED_ENTRY_ID);
        }
        assert_eq!(projection.selected_id(), Some("chat"));
    }

    #[test]
    fn stale_archive_activation_is_rejected_after_navigation_and_account_change() {
        let mut targets = ChatTargets::default();
        let a = AccountId::FIRST;
        let b = AccountId(2);
        let entry = vec![ARCHIVED_ENTRY_ID.into(), "chat".into()];
        targets.sync(a, &entry);
        let revision = targets.revision();
        assert!(valid_archived_activation(&targets, a, revision));
        targets.sync(a, &["chat".into()]);
        assert!(!valid_archived_activation(&targets, a, revision));
        targets.sync(a, &entry);
        assert!(!valid_archived_activation(&targets, a, revision));
        let revision = targets.revision();
        targets.sync(b, &entry);
        assert!(!valid_archived_activation(&targets, a, revision));
    }

    #[test]
    fn archive_activation_before_calls_round_trip_is_rejected() {
        let mut targets = ChatTargets::default();
        let account = AccountId::FIRST;
        targets.sync(account, &[ARCHIVED_ENTRY_ID.into(), "chat".into()]);
        let mut calls_tab = false;
        let queued_revision = targets.revision();
        targets.switch_tab(&mut calls_tab, false);
        assert!(valid_archived_activation(
            &targets,
            account,
            queued_revision
        ));
        targets.switch_tab(&mut calls_tab, true);
        assert!(calls_tab);
        assert!(!valid_archived_activation(
            &targets,
            account,
            queued_revision
        ));
        targets.switch_tab(&mut calls_tab, false);
        assert!(!calls_tab);
        assert!(!valid_archived_activation(
            &targets,
            account,
            queued_revision
        ));
        assert!(valid_archived_activation(
            &targets,
            account,
            targets.revision()
        ));
    }

    #[test]
    fn row_activation_rejects_calls_round_trip_and_removed_then_restored_chat() {
        let mut targets = ChatTargets::default();
        let account = AccountId::FIRST;
        let ids = vec!["first".into(), "second".into()];
        targets.sync(account, &ids);
        let revision = targets.revision();
        assert_eq!(
            row_activation_position(&targets, account, "first", revision, false),
            Some(0)
        );
        assert_eq!(
            row_activation_position(&targets, account, "first", revision, true),
            None
        );
        let mut calls_tab = false;
        targets.switch_tab(&mut calls_tab, true);
        targets.switch_tab(&mut calls_tab, false);
        assert_eq!(
            row_activation_position(&targets, account, "first", revision, calls_tab),
            None
        );
        let revision = targets.revision();
        targets.invalidate();
        targets.sync(account, &ids);
        assert_eq!(
            row_activation_position(&targets, account, "first", revision, false),
            None
        );
        let revision = targets.revision();
        targets.sync(account, &["second".into()]);
        targets.sync(account, &ids);
        assert_eq!(
            row_activation_position(&targets, account, "first", revision, false),
            None
        );
        assert_eq!(
            row_activation_position(&targets, account, "first", targets.revision(), false),
            Some(0)
        );
        assert_eq!(
            row_activation_position(&targets, AccountId(2), "first", targets.revision(), false),
            None
        );
    }

    #[test]
    fn stale_highlight_cannot_select_reordered_or_other_account_chat() {
        let mut targets = ChatTargets::default();
        let a = AccountId::FIRST;
        targets.sync(a, &["first".into(), "second".into()]);
        let revision = targets.revision();
        assert!(valid_chat_highlight(&targets, a, "first", revision));
        targets.sync(a, &["second".into(), "first".into()]);
        assert!(!valid_chat_highlight(&targets, a, "first", revision));
        let revision = targets.revision();
        targets.sync(AccountId(2), &["second".into(), "first".into()]);
        assert!(!valid_chat_highlight(&targets, a, "first", revision));
    }
}
