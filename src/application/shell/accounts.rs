//! The linked accounts that are not on screen.
//!
//! The window's fields always describe the active account. Every other
//! account keeps the same data here, updated from its own backend, and trades
//! places with the window's fields when it is switched to.

use super::*;

use crate::account::{AccountId, AccountSettings};

/// One account that is not on screen. The fields from `backend` on are the
/// ones that trade places with the window's when the account is switched to.
pub(super) struct AccountSession {
    pub(super) id: AccountId,
    pub(super) dirs: AppDirs,
    pub(super) settings: AccountSettings,
    pub(super) backend: Option<Backend>,
    pub(super) notifier: EventNotifier,
    pub(super) drain: Option<GlibEventDrain>,
    pub(super) link: LinkStatus,
    pub(super) account_known: bool,
    pub(super) syncing: bool,
    pub(super) chat_snapshots: Vec<std::rc::Rc<crate::model::Chat>>,
    pub(super) custom_lists: Option<Vec<crate::model::CustomChatList>>,
    pub(super) lists_updating: bool,
    pub(super) contacts: std::collections::HashMap<String, crate::model::Contact>,
    pub(super) address_book: std::collections::HashSet<String>,
    pub(super) avatars: std::collections::HashMap<String, std::path::PathBuf>,
    pub(super) avatar_requests: std::collections::HashSet<String>,
    pub(super) drafts: std::collections::HashMap<String, String>,
    pub(super) account_receipts_off: bool,
    pub(super) sticker_packs: Vec<crate::model::StickerPack>,
    pub(super) recent_stickers: Vec<std::path::PathBuf>,
    pub(super) favorite_stickers: Vec<std::path::PathBuf>,
    pub(super) phone_favorite_stickers: Vec<std::path::PathBuf>,
    /// The latest status snapshot, so a hidden account's updates are on
    /// screen the moment it becomes active.
    pub(super) status_threads: Vec<crate::model::status::StatusThread>,
    pub(super) status_privacy: crate::model::status::StatusPrivacy,
}

impl AccountSession {
    fn new(
        id: AccountId,
        dirs: AppDirs,
        settings: AccountSettings,
        backend: Option<Backend>,
        notifier: EventNotifier,
        drain: Option<GlibEventDrain>,
    ) -> Self {
        Self {
            id,
            dirs,
            settings,
            link: if backend.is_some() {
                LinkStatus::Starting
            } else {
                LinkStatus::Failed("Couldn't start".into())
            },
            backend,
            account_known: false,
            notifier,
            drain,
            syncing: false,
            chat_snapshots: Vec::new(),
            custom_lists: None,
            lists_updating: false,
            contacts: Default::default(),
            address_book: Default::default(),
            avatars: Default::default(),
            avatar_requests: Default::default(),
            drafts: Default::default(),
            account_receipts_off: false,
            sticker_packs: Vec::new(),
            recent_stickers: Vec::new(),
            favorite_stickers: Vec::new(),
            phone_favorite_stickers: Vec::new(),
            status_threads: Vec::new(),
            status_privacy: Default::default(),
        }
    }

    #[cfg(test)]
    pub(super) fn detached_for_tests(id: AccountId) -> Self {
        let (backend, _events) = Backend::detached();
        let (notifier, _drain) = EventNotifier::new();
        Self::new(
            id,
            AppDirs::under(&std::env::temp_dir().join("zaptide-detached-account")),
            AccountSettings::default(),
            Some(backend),
            notifier,
            None,
        )
    }
}

impl AccountSession {
    /// Opens a hidden account's folders and starts its backend's thread;
    /// it connects once the window asks the backends to start.
    pub(super) fn spawn(
        base: &AppDirs,
        id: AccountId,
        current: &crate::settings::Settings,
        sender: &AppSender,
    ) -> Self {
        let dirs = base.for_account(id);
        if let Err(error) = dirs.ensure() {
            log::error!("could not prepare account {id}'s folder: {error}");
        }
        let settings = AccountSettings::load_or(&dirs.account_settings_file(), current);
        let (notifier, drain) = EventNotifier::new();
        let input = sender.clone();
        let drain = GlibEventDrain::install(
            &notifier,
            drain,
            gtk::glib::MainContext::default(),
            move || input.input(Input::BackendReady(id)),
        );
        let backend = Backend::try_spawn(dirs.clone(), notifier.clone())
            .inspect_err(|error| log::error!("account {id}'s backend could not start: {error}"))
            .ok();
        Self::new(id, dirs, settings, backend, notifier, Some(drain))
    }
}

impl NativeApplication {
    pub(super) fn spawn_hidden_accounts(&mut self, sender: &AppSender) {
        if self.legacy_layout {
            return;
        }
        let ids: Vec<AccountId> = self
            .registry
            .accounts
            .iter()
            .map(|entry| entry.id)
            .filter(|id| *id != self.active_account)
            .collect();
        for id in ids {
            let session = AccountSession::spawn(&self.base_dirs, id, &self.settings, sender);
            self.accounts.insert(id, session);
        }
    }

    pub(super) fn save_registry(&self) {
        if self.legacy_layout {
            return;
        }
        if let Err(error) = self.registry.save(&self.base_dirs.accounts_file()) {
            log::warn!("could not save the accounts file: {error}");
        }
    }

    /// Records an account's own number and name; a number means it linked.
    pub(super) fn remember_profile(
        &mut self,
        id: AccountId,
        phone: Option<String>,
        name: Option<String>,
        sender: &AppSender,
    ) {
        if let (Some(phone), Some((pending, _))) = (phone.as_deref(), self.pending_account)
            && pending == id
        {
            if let Some(existing) = duplicate_of(&self.registry, id, phone) {
                // The new link may have finished off screen, where the
                // window's own backend belongs to another account.
                let backend = if id == self.active_account {
                    self.backend.as_ref()
                } else {
                    self.accounts
                        .get(&id)
                        .and_then(|session| session.backend.as_ref())
                };
                if let Some(backend) = backend {
                    backend.send(crate::backend::Command::Unlink);
                }
                self.toast("This account is already added");
                self.cancel_add_account(existing, sender);
                return;
            }
            self.pending_account = None;
        }
        if id == self.active_account
            && let Some(phone) = phone.as_deref()
        {
            self.request_avatar(&own_jid(phone));
        }
        let Some(entry) = self.registry.entry_mut(id) else {
            return;
        };
        if record_profile(entry, phone, name) {
            self.save_registry();
        }
    }

    /// Drains a hidden account's backend into its session.
    pub(super) fn handle_hidden_events(&mut self, id: AccountId, sender: &AppSender) {
        let (notifications, previews) = (
            self.settings.notifications,
            self.settings.notification_previews,
        );
        let Some(session) = self.accounts.get_mut(&id) else {
            return;
        };
        let events = super::dispatch::drain_hidden(session);
        let previous_settings = session.settings.clone();
        let mut profiles = Vec::new();
        let mut notices = Vec::new();
        let mut withdrawn = Vec::new();
        let mut call_events = Vec::new();
        let mut poll_errors = Vec::new();
        let mut shared_links = Vec::new();
        let mut chats_ready = false;
        let mut logged_out = false;
        for event in events {
            if let Some(error) = super::dispatch::poll_error_message(&event) {
                poll_errors.push(error);
            }
            if matches!(event, Event::Link(LinkStatus::LoggedOut)) {
                logged_out = true;
                withdrawn.extend(session.chat_snapshots.iter().map(|chat| chat.id.clone()));
            }
            if matches!(event, Event::Chats(_)) {
                chats_ready = true;
            }
            match event {
                Event::SharedLinkSaved {
                    uri,
                    request,
                    saved,
                } => shared_links.push((uri, request, saved)),
                Event::Profile { phone, name } => profiles.push((phone, name)),
                event @ (Event::Call(_)
                | Event::CallWaiting(_)
                | Event::CallVideo(_)
                | Event::CallFrames) => call_events.push(event),
                event => {
                    notices.extend(apply_hidden_event(session, event, notifications, previews))
                }
            }
        }
        if logged_out {
            self.link_ready_accounts.remove(&id);
        } else if chats_ready {
            self.link_ready_accounts.insert(id);
        }
        if session.settings != previous_settings
            && let Err(error) = session.settings.save(&session.dirs.account_settings_file())
        {
            log::warn!("could not save hidden account preferences: {error}");
        }
        for (uri, request, saved) in shared_links {
            self.shared_link_saved(id, uri, request, saved, sender);
        }
        for event in call_events {
            self.handle_call_event(id, event, sender);
        }
        for error in poll_errors {
            self.toast(&error);
        }
        for (phone, name) in profiles {
            // The switcher shows every account's picture, not only the active one's.
            if let Some(own) = phone.as_deref().map(own_jid)
                && let Some(session) = self.accounts.get_mut(&id)
                && session.avatar_requests.insert(own.clone())
                && let Some(backend) = &session.backend
            {
                backend.send(crate::backend::Command::FetchAvatar {
                    id: own,
                    full: false,
                });
            }
            self.remember_profile(id, phone, name, sender);
        }
        for chat in &withdrawn {
            self.notifications.clear_chat(id, chat);
        }
        if matches!(session_link(self, id), Some(LinkStatus::LoggedOut)) {
            self.notifications.clear_account(id);
        }
        if self.removing == Some(id)
            && (!withdrawn.is_empty()
                || matches!(session_link(self, id), Some(LinkStatus::LoggedOut)))
        {
            // Switched away before its logout arrived: finish removing it.
            self.removing = None;
            self.forget_account(id);
            self.sync_tray();
            return;
        }
        if !withdrawn.is_empty() || matches!(session_link(self, id), Some(LinkStatus::LoggedOut)) {
            notices.clear();
        }
        for notice in notices {
            let sound = self.notification_sound.request(
                self.settings.notification_sound,
                self.settings.notification_sound_interval,
            );
            if let Err(error) = self.notifications.show(
                id,
                &notice.chat,
                &notice.title,
                &notice.body,
                notice.avatar.as_deref(),
                sound,
            ) {
                log::warn!("could not show a notification: {error}");
            }
        }
        self.sync_tray();
    }

    /// What the account button and its popover show.
    pub(super) fn switcher_state(&self) -> super::account_switcher::SwitcherState {
        use super::account_switcher::{RowState, SwitcherRow, SwitcherState};
        let row_state = |backend: bool, link: &LinkStatus| {
            if !backend {
                RowState::Failed
            } else {
                match link {
                    LinkStatus::LoggedOut => RowState::SignedOut,
                    LinkStatus::AccountLocked => RowState::Locked,
                    LinkStatus::TemporarilyBanned { .. } => RowState::TemporarilyBanned,
                    _ => RowState::Ready,
                }
            }
        };
        let own_avatar = |phone: &Option<String>| {
            phone
                .as_deref()
                .and_then(|phone| self.avatars.get(&own_jid(phone)).cloned())
        };
        let hidden_avatar = |phone: &Option<String>, session: &AccountSession| {
            phone
                .as_deref()
                .and_then(|phone| session.avatars.get(&own_jid(phone)).cloned())
        };
        let rows = self
            .registry
            .accounts
            .iter()
            .filter(|entry| entry.linked)
            .map(|entry| {
                let (unread, state, avatar) = if entry.id == self.active_account {
                    (
                        unread_chat_count(&self.chat_snapshots),
                        row_state(self.backend.is_some(), &self.link),
                        own_avatar(&entry.phone),
                    )
                } else if let Some(session) = self.accounts.get(&entry.id) {
                    (
                        unread_chat_count(&session.chat_snapshots),
                        row_state(session.backend.is_some(), &session.link),
                        hidden_avatar(&entry.phone, session),
                    )
                } else {
                    (0, RowState::Failed, None)
                };
                SwitcherRow {
                    id: entry.id,
                    label: entry.label(),
                    phone: entry.phone.clone(),
                    avatar,
                    unread,
                    state,
                }
            })
            .collect();
        let active = self.registry.entry(self.active_account);
        SwitcherState {
            rows,
            active: Some(self.active_account),
            active_label: active.map(|entry| entry.label()).unwrap_or_default(),
            active_avatar: active.and_then(|entry| own_avatar(&entry.phone)),
            unread_elsewhere: self.unread_elsewhere(),
            can_add: !self.legacy_layout && self.pending_account.is_none(),
        }
    }

    /// Opens the active account's own profile for editing.
    pub(super) fn show_profile(&mut self, sender: &AppSender) {
        let Some(entry) = self.registry.entry(self.active_account) else {
            return;
        };
        let Some(own) = entry.phone.as_deref().map(own_jid) else {
            return;
        };
        let init = super::profile_dialog::ProfileInit {
            name: entry.name.clone().unwrap_or_default(),
            picture: self.avatars.get(&own).cloned(),
            own_id: own.clone(),
            send_read_receipts: self.settings.send_read_receipts,
            send_typing: self.settings.send_typing,
            link_previews: self.settings.link_previews,
            list_count: self.custom_lists.as_ref().map(Vec::len),
            lists_updating: self.lists_updating,
        };
        let input_sender = sender.clone();
        let setting_sender = sender.clone();
        let lists_sender = sender.clone();
        let account = self.active_account;
        let dialog = super::profile_dialog::ProfileDialog::present(
            &self.window,
            init,
            move |edit| input_sender.input(Input::SaveProfile(edit)),
            move |change| setting_sender.input(Input::ApplyAccountSetting(change)),
            move |dialog, origin| {
                lists_sender.input(Input::OpenProfileListManager(
                    account,
                    dialog.downgrade().into(),
                    origin.downgrade().into(),
                ));
            },
        );
        dialog.set_lists(
            self.custom_lists.as_ref().map(Vec::len),
            self.lists_updating,
        );
        if let Some(backend) = &self.backend {
            backend.send(crate::backend::Command::ContactAbout { id: own });
        }
        self.profile_dialog = Some(dialog);
    }

    /// Links another number: a new account comes on screen with the link page.
    pub(super) fn add_account(&mut self, sender: &AppSender) {
        if self.legacy_layout || self.pending_account.is_some() {
            return;
        }
        let id = self.registry.add();
        self.save_registry();
        let mut session = AccountSession::spawn(&self.base_dirs, id, &self.settings, sender);
        if let Some(startup) = session.backend.as_mut().and_then(Backend::take_startup) {
            let _ = startup.send(());
        }
        self.accounts.insert(id, session);
        self.sync_media_retention();
        self.sync_call_devices();
        self.pending_account = Some((id, self.active_account));
        self.switch_account(id, sender);
    }

    /// Drops the account being added. While it is on screen, `to` takes its
    /// place; otherwise the account on screen stays.
    pub(super) fn cancel_add_account(&mut self, to: AccountId, sender: &AppSender) {
        self.cancel_add_account_with_restore(to, sender, true);
    }

    /// Shows the account a notification belongs to. An account still being
    /// added is given up, as off screen it would offer no link page and keep
    /// others from being added. It stays if it holds shared text.
    pub(super) fn leave_for_notified_account(&mut self, id: AccountId, sender: &AppSender) {
        let given_up = self.pending_account.is_some_and(|(pending, _)| {
            pending == self.active_account
                && !self
                    .waiting_shared_links
                    .iter()
                    .chain(&self.waiting_unsaved_shared_links)
                    .any(|(account, _)| *account == pending)
        });
        if given_up {
            self.cancel_add_account_with_restore(id, sender, false);
        } else {
            self.switch_account_with_restore(id, sender, false);
        }
    }

    fn cancel_add_account_with_restore(
        &mut self,
        to: AccountId,
        sender: &AppSender,
        restore_chat: bool,
    ) {
        let Some((pending, previous)) = self.pending_account.take() else {
            return;
        };
        if pending == self.active_account
            && matches!(
                self.link,
                LinkStatus::Connecting | LinkStatus::Connected | LinkStatus::Disconnected { .. }
            )
            && let Some(backend) = &self.backend
        {
            // The phone already lists this device.
            backend.send(crate::backend::Command::Unlink);
        }
        if pending == self.active_account {
            let to = if self.accounts.contains_key(&to) {
                to
            } else {
                previous
            };
            self.switch_account_with_restore(to, sender, restore_chat);
        }
        self.forget_account(pending);
    }

    /// Stops a hidden account's backend and deletes everything it kept here.
    pub(super) fn forget_account(&mut self, id: AccountId) {
        if id == self.active_account {
            return;
        }
        self.notifications.clear_account(id);
        self.calls.forget_account(id);
        self.sync_ring();
        let backend = self.accounts.remove(&id).and_then(|mut session| {
            if let Some(drain) = &session.drain {
                drain.close();
            }
            session.backend.take()
        });
        self.registry.remove(id);
        self.save_registry();
        // Joining waits for queued commands such as a logout; never on the
        // window's thread. Files go only once the backend let go of them.
        let base = self.base_dirs.clone();
        std::thread::spawn(move || {
            if let Some(mut backend) = backend {
                backend.shutdown();
            }
            crate::account::delete_account_data(&base, id);
        });
    }

    /// The account being removed has logged out: show another one and
    /// delete it, or keep the last one, reset, on the link page.
    pub(super) fn finish_removal(&mut self, sender: &AppSender) {
        let Some(removed) = self.removing.take() else {
            return;
        };
        let works = |id: AccountId| {
            self.accounts.get(&id).is_some_and(|session| {
                session.backend.is_some() && !matches!(session.link, LinkStatus::LoggedOut)
            })
        };
        match next_account_after_removal(&self.registry, removed, works) {
            Some(next) => {
                self.switch_account(next, sender);
                self.forget_account(removed);
            }
            None => {
                if self.backend.is_none() {
                    // Nothing holds its files open: delete them as promised.
                    crate::account::delete_account_data(&self.base_dirs, removed);
                }
                if let Some(entry) = self.registry.entry_mut(removed) {
                    entry.linked = false;
                    entry.name = None;
                    entry.phone = None;
                }
                self.save_registry();
            }
        }
    }

    /// Puts another linked account on screen.
    pub(super) fn switch_account(&mut self, id: AccountId, sender: &AppSender) {
        self.switch_account_with_restore(id, sender, true);
    }

    pub(super) fn switch_account_with_restore(
        &mut self,
        id: AccountId,
        sender: &AppSender,
        restore_chat: bool,
    ) {
        if id == self.active_account {
            return;
        }
        let Some(mut session) = self.accounts.remove(&id) else {
            return;
        };
        if let Some((_, account, phone, text)) = self.link_lookup.take() {
            self.link_lookup_inflight = false;
            let mut uri = url::Url::parse("whatsapp://send").expect("static URL");
            uri.query_pairs_mut().append_pair("phone", &phone);
            if let Some(text) = text {
                uri.query_pairs_mut().append_pair("text", &text);
            }
            self.waiting_shared_links
                .push_back((account, uri.to_string()));
        }
        if self.save_settings().is_err() {
            log::warn!("could not save account {}'s settings", self.active_account);
        }
        self.close_media_viewer();
        self.close_status_viewer();
        self.leave_screen();
        if let Some(bridge) = self
            .chats
            .view
            .parent()
            .and_downcast::<super::sidebar_coordinates::SidebarCoordinates>()
        {
            bridge.reset_account_geometry();
        }
        std::mem::swap(&mut self.backend, &mut session.backend);
        if let Some(backend) = &session.backend {
            backend.send(crate::backend::Command::ForgetPendingListChanges);
        }
        // The account leaving the screen goes offline; `update` reports the new one.
        // One in a call stays online until the call ends: `call_changed` then
        // takes it offline.
        if !self.calls.is_busy_for(self.active_account)
            && let Some(backend) = &session.backend
        {
            backend.send(crate::backend::Command::SetOnline(false));
        }
        self.presence_watch.reported = None;
        std::mem::swap(&mut self.notifier, &mut session.notifier);
        std::mem::swap(&mut self.active_drain, &mut session.drain);
        std::mem::swap(&mut self.active_dirs, &mut session.dirs);
        std::mem::swap(&mut self.link, &mut session.link);
        std::mem::swap(&mut self.account_known, &mut session.account_known);
        std::mem::swap(&mut self.syncing, &mut session.syncing);
        std::mem::swap(&mut self.chat_snapshots, &mut session.chat_snapshots);
        std::mem::swap(&mut self.custom_lists, &mut session.custom_lists);
        std::mem::swap(&mut self.lists_updating, &mut session.lists_updating);
        std::mem::swap(&mut self.contacts, &mut session.contacts);
        std::mem::swap(&mut self.address_book, &mut session.address_book);
        std::mem::swap(&mut self.avatars, &mut session.avatars);
        std::mem::swap(&mut self.avatar_requests, &mut session.avatar_requests);
        std::mem::swap(&mut self.drafts, &mut session.drafts);
        std::mem::swap(
            &mut self.account_receipts_off,
            &mut session.account_receipts_off,
        );
        std::mem::swap(&mut self.sticker_packs, &mut session.sticker_packs);
        std::mem::swap(&mut self.recent_stickers, &mut session.recent_stickers);
        std::mem::swap(&mut self.favorite_stickers, &mut session.favorite_stickers);
        std::mem::swap(
            &mut self.phone_favorite_stickers,
            &mut session.phone_favorite_stickers,
        );
        std::mem::swap(&mut self.status_threads, &mut session.status_threads);
        std::mem::swap(&mut self.status_privacy, &mut session.status_privacy);
        AVATAR_TEXTURES.with_borrow_mut(|cache| {
            AVATAR_TEXTURE_REFERENCES.with_borrow_mut(|references| {
                move_avatar_references(cache, references, &session.avatars, &self.avatars)
            })
        });
        self.composer = composer_with_drafts(&self.drafts);
        // `session` now holds the account that left the screen.
        let incoming_settings = std::mem::replace(
            &mut session.settings,
            AccountSettings::from_settings(&self.settings),
        );
        incoming_settings.apply_to(&mut self.settings);
        session.id = self.active_account;
        self.accounts.insert(session.id, session);
        self.active_account = id;
        self.process_waiting_shared_links(sender);
        self.show_unsaved_link(sender);
        self.list_batch_completed.switch_account(id);
        self.registry.active = Some(id);
        self.save_registry();

        self.qr_texture = match &self.link {
            LinkStatus::Unlinked { qr: Some(qr), .. } => qr_texture(qr),
            _ => None,
        };
        (self.link_page_title, self.status) = link_page(&self.link);
        let chats = std::mem::take(&mut self.chat_snapshots);
        self.reset_shared_chats(chats);
        self.flush_chats();
        self.reload_calls();
        let threads = std::mem::take(&mut self.status_threads);
        self.reset_statuses(threads);
        self.refresh_sticker_picker(sender);
        if restore_chat && let Some(chat) = self.settings.last_chat.clone() {
            self.handle_input(Input::OpenChatId(chat), sender.clone());
        }
        self.apply_runtime_settings();
        self.sync_tray();
    }

    /// Clears everything on screen that belongs to the open conversation, so
    /// nothing of one account shows or acts in another.
    pub(super) fn leave_screen(&mut self) {
        if let Some((_, account, phone, text)) = self.link_lookup.take() {
            let mut uri = url::Url::parse("whatsapp://send").expect("static URL");
            uri.query_pairs_mut().append_pair("phone", &phone);
            if let Some(text) = text {
                uri.query_pairs_mut().append_pair("text", &text);
            }
            self.waiting_shared_links
                .push_back((account, uri.to_string()));
            self.link_lookup_inflight = false;
        }
        self.dismiss_list_change_toast();
        self.list_batch_completed.clear();
        self.list_manager = None;
        self.list_name_dialog = None;
        self.list_batch_pending.clear();
        self.list_creating = None;
        self.close_chat_row_menu();
        self.channel_ui.reset();
        self.close_media_viewer();
        self.close_status_viewer();
        // Pickers answer by chat id only; an answer must not land in another account.
        self.cancel_portal_requests();
        // Stacked dialogs close one at a time.
        for _ in 0..8 {
            let Some(dialog) = self.window.visible_dialog() else {
                break;
            };
            dialog.force_close();
        }
        for window in gtk::Window::list_toplevels() {
            if let Ok(window) = window.downcast::<gtk::Window>()
                && window.transient_for().as_ref() == Some(self.window.upcast_ref())
            {
                window.close();
            }
        }
        self.preferences = None;
        if self.settings.send_typing
            && let Some(backend) = &self.backend
        {
            for chat in self.composing_until.keys() {
                backend.send(crate::backend::Command::Composing {
                    chat: chat.clone(),
                    composing: false,
                });
            }
        }
        self.contact_share_generation = self.contact_share_generation.wrapping_add(1);
        self.reset_open_chat_state();
        self.transcript_requests.initial = None;
        self.transcript_requests.older = None;
        self.chat_ids.clear();
        self.reset_chat_filters(false);
        self.open_chat.reset_messages();
        self.messages.clear();
        self.presence.clear();
        self.typing.clear();
        self.typing_until.clear();
        self.composing_until.clear();
        self.composer = crate::native_composer::NativeComposerState::default();
        self.composer_buffer.set_text("");
        self.draft.clear();
        self.open_chat.editing = None;
        self.open_chat.reply_to = None;
        self.open_chat.pending_edit = None;
        self.pending_composer_request = None;
        self.pending_send = None;
        self.audio.voice_send_pending = false;
        self.audio.played_voice.clear();
        self.pending_attachments.clear();
        self.document_attachments.clear();
        self.send_standard.clear();
        self.uploads.clear();
        self.pending_clipboard_images.clear();
        self.audio.selected_voice = None;
        self.audio.selected_voice_message = None;
        self.pending_quote_navigation = None;
        self.message_selection = None;
        self.message_target = None;
        self.message_target_selection = None;
        self.close_chat_info();
        self.history_complete = false;
        self.loading_older = false;
        self.recent_messages_pending = 0;
        self.open_chat.transcript.clear();
        self.open_chat.pending_transcript.clear();
        self.message_menu.popdown();
        if let Some((picker, _)) = self.sticker_picker.take() {
            picker.popdown();
        }
    }
}

/// A composer holding an account's saved drafts, so opening its chats
/// restores what was typed before the switch.
pub(super) fn composer_with_drafts(
    drafts: &std::collections::HashMap<String, String>,
) -> crate::native_composer::NativeComposerState {
    let mut composer = crate::native_composer::NativeComposerState::default();
    for (chat, draft) in drafts {
        composer.set_draft(chat, draft.clone());
    }
    composer
}

/// Moves picture-texture references from the account leaving the screen to
/// the one arriving, so the arriving account's pictures load and the leaving
/// one's textures are released.
fn move_avatar_references<T>(
    cache: &mut std::collections::HashMap<std::path::PathBuf, T>,
    references: &mut std::collections::HashMap<std::path::PathBuf, usize>,
    outgoing: &std::collections::HashMap<String, std::path::PathBuf>,
    incoming: &std::collections::HashMap<String, std::path::PathBuf>,
) {
    for path in incoming.values() {
        update_avatar_texture_references(cache, references, None, Some(path.clone()));
    }
    for path in outgoing.values() {
        update_avatar_texture_references(cache, references, Some(path.clone()), None);
    }
}

/// A suspend kills the socket of every linked account, not only the one on screen.
pub(super) fn reconnects_after_resume(link: &LinkStatus) -> bool {
    matches!(
        link,
        LinkStatus::Connecting | LinkStatus::Connected | LinkStatus::Disconnected { .. }
    )
}

fn session_link(app: &NativeApplication, id: AccountId) -> Option<&LinkStatus> {
    app.accounts.get(&id).map(|session| &session.link)
}

/// Another account already linked to `phone`, when `id` links to it again.
pub(super) fn duplicate_of(
    registry: &crate::account::Registry,
    id: AccountId,
    phone: &str,
) -> Option<AccountId> {
    registry
        .accounts
        .iter()
        .find(|entry| entry.id != id && entry.linked && entry.phone.as_deref() == Some(phone))
        .map(|entry| entry.id)
}

/// The linked account to show once `removed` is gone, if any is left,
/// preferring one that works over a signed-out or failed one.
pub(super) fn next_account_after_removal(
    registry: &crate::account::Registry,
    removed: AccountId,
    works: impl Fn(AccountId) -> bool,
) -> Option<AccountId> {
    let others: Vec<AccountId> = registry
        .linked_ids()
        .into_iter()
        .filter(|id| *id != removed)
        .collect();
    others
        .iter()
        .copied()
        .find(|id| works(*id))
        .or_else(|| others.first().copied())
}

/// Stores what an account says about itself; true if anything changed. A
/// logout says nothing, but the number stays known so linking it again is
/// recognised as the same account.
pub(super) fn record_profile(
    entry: &mut crate::account::AccountEntry,
    phone: Option<String>,
    name: Option<String>,
) -> bool {
    let phone = phone.or_else(|| entry.phone.clone());
    let linked = entry.linked || phone.is_some();
    if entry.phone == phone && entry.name == name && entry.linked == linked {
        return false;
    }
    entry.phone = phone;
    entry.name = name;
    entry.linked = linked;
    true
}

/// The WhatsApp id of a formatted phone number, for our own picture.
pub(super) fn own_jid(phone: &str) -> String {
    let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
    format!("{digits}@s.whatsapp.net")
}

/// A notification a hidden account wants shown.
#[derive(Debug, PartialEq)]
pub(super) struct Notice {
    pub(super) chat: String,
    pub(super) title: String,
    pub(super) body: String,
    pub(super) avatar: Option<std::path::PathBuf>,
}

/// Unarchived, unmuted, unlocked chats with unread messages, as the tray counts them.
pub(super) fn unread_chat_count(chats: &[std::rc::Rc<crate::model::Chat>]) -> usize {
    let now = crate::util::now();
    chats
        .iter()
        .filter(|chat| {
            !chat.is_channel()
                && chat.is_unread()
                && !chat.archived
                && !chat.locked
                && !chat.muted(now)
        })
        .count()
}

/// The title and body of a message notification.
pub(super) fn notice_text(
    known: Option<&crate::model::Chat>,
    message: &crate::model::Message,
    previews: bool,
    contacts: &std::collections::HashMap<String, crate::model::Contact>,
) -> (String, String) {
    let sender = || contact_sender_label(message.sender_name.as_deref(), &message.sender, contacts);
    let title = match known {
        Some(chat) if chat.is_group() || chat.is_channel() => chat.name.clone(),
        _ => contacts
            .get(&message.chat)
            .and_then(crate::model::Contact::label)
            .unwrap_or_else(|| known.map_or_else(&sender, |known| known.name.clone())),
    };
    let summary = || {
        crate::safety::display_mentions(
            &message.summary(),
            &super::mention_labels(message, contacts),
        )
    };
    let body = if !previews {
        "New message".to_owned()
    } else if known.is_some_and(crate::model::Chat::is_group) {
        format!("{}: {}", sender(), summary())
    } else {
        summary()
    };
    (title, body)
}

/// Keeps a hidden account's data current. Nothing here may touch the screen
/// or send anything: a hidden account never marks messages read.
pub(super) fn apply_hidden_event(
    session: &mut AccountSession,
    event: Event,
    notifications: bool,
    previews: bool,
) -> Option<Notice> {
    match event {
        Event::Link(link) => {
            if matches!(link, LinkStatus::LoggedOut) {
                session.account_known = false;
                session.chat_snapshots.clear();
                session.custom_lists = None;
                session.lists_updating = false;
                session.contacts.clear();
                session.address_book.clear();
                session.avatars.clear();
                session.avatar_requests.clear();
                session.drafts.clear();
                session.account_receipts_off = false;
                session.sticker_packs.clear();
                session.recent_stickers.clear();
                session.favorite_stickers.clear();
                session.phone_favorite_stickers.clear();
                session.status_threads.clear();
                session.status_privacy = Default::default();
            }
            session.link = link;
        }

        Event::AccountKnown(known) => session.account_known = known,

        Event::Syncing(syncing) => session.syncing = syncing,
        Event::Chats(chats) => {
            session.chat_snapshots = chats.into_iter().map(std::rc::Rc::new).collect()
        }
        Event::CustomLists(lists) => session.custom_lists = lists,
        Event::CustomListsUpdating(updating) => session.lists_updating = updating,
        Event::ChatIdentity { alias, canonical } => {
            session.contacts.remove(&alias);
            if let Some(draft) = session.drafts.remove(&alias) {
                let stored = session.drafts.entry(canonical).or_default();
                if stored.is_empty() {
                    *stored = draft;
                } else if *stored != draft && !draft.is_empty() {
                    stored.push('\n');
                    stored.push_str(&draft);
                }
            }
        }
        Event::ChatUpdated(chat) => {
            session.chat_snapshots.retain(|known| known.id != chat.id);
            let index = session
                .chat_snapshots
                .partition_point(|known| known.last_activity >= chat.last_activity);
            session
                .chat_snapshots
                .insert(index, std::rc::Rc::new(*chat));
        }
        Event::Contacts(contacts) => {
            if contacts.is_empty() {
                session.contacts.clear();
            }
            session.contacts.extend(
                contacts
                    .into_iter()
                    .map(|contact| (contact.id.clone(), contact)),
            );
        }
        Event::Avatar {
            id,
            full: false,
            path,
        } => match path {
            Some(path) => {
                session.avatars.insert(id, path);
            }
            None => {
                session.avatars.remove(&id);
            }
        },
        Event::ReceiptsPrivacy { disabled } => session.account_receipts_off = disabled,
        Event::LinkPreviewsChanged(enabled) => session.settings.link_previews = enabled,
        Event::Statuses(threads) => session.status_threads = threads,
        Event::AddressBook(changes) => {
            super::status_tab::apply_address_book(&mut session.address_book, changes)
        }
        Event::StatusPrivacy(privacy) => session.status_privacy = privacy,
        Event::Stickers {
            saved,
            packs,
            recent,
            favorites,
        } => {
            session.favorite_stickers = saved;
            session.sticker_packs = packs;
            session.recent_stickers = recent;
            session.phone_favorite_stickers = favorites;
        }

        Event::Incoming { chat, message } => {
            let known = session
                .chat_snapshots
                .iter()
                .find(|known| known.id == chat)
                .map(std::rc::Rc::as_ref);

            // Not on screen, so no chat counts as open.
            if notification_should_show(notifications, false, None, &chat, known) {
                let (title, body) = notice_text(known, &message, previews, &session.contacts);
                return Some(Notice {
                    avatar: session.avatars.get(&chat).cloned(),
                    chat,
                    title,
                    body,
                });
            }
        }
        _ => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(chat: &str, text: &str) -> Box<crate::model::Message> {
        Box::new(crate::model::Message {
            id: "message".into(),
            chat: chat.into(),
            sender: "alice@s.whatsapp.net".into(),
            sender_name: Some("Alice".into()),
            from_me: false,
            timestamp: 1,
            content: crate::model::Content::text(text),
            status: crate::model::Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        })
    }

    fn unread_chat(id: &str, name: &str) -> crate::model::Chat {
        let mut chat = crate::model::Chat::new(id.into(), name.into());
        chat.unread = 1;
        chat
    }

    #[test]
    fn hidden_account_messages_are_dropped() {
        let mut session = AccountSession::detached_for_tests(AccountId(2));
        let notice = apply_hidden_event(
            &mut session,
            Event::Messages {
                chat: "chat".into(),
                messages: vec![*message("chat", "Hello")],
                keep_states: Vec::new(),
                older: false,
                complete: true,
                request: Some(7),
            },
            true,
            true,
        );
        assert!(notice.is_none());
        assert!(session.chat_snapshots.is_empty());
    }

    #[test]
    fn hidden_account_incoming_message_notifies_and_counts_unread() {
        let mut session = AccountSession::detached_for_tests(AccountId(2));
        apply_hidden_event(
            &mut session,
            Event::Chats(vec![unread_chat("chat", "Alice")]),
            true,
            true,
        );
        assert_eq!(unread_chat_count(&session.chat_snapshots), 1);
        let notice = apply_hidden_event(
            &mut session,
            Event::Incoming {
                chat: "chat".into(),
                message: message("chat", "Hello"),
            },
            true,
            true,
        )
        .expect("a hidden account still notifies");
        assert_eq!(notice.chat, "chat");
        assert_eq!(notice.title, "Alice");
        assert_eq!(notice.body, "Hello");
    }

    #[test]
    fn hidden_account_respects_locked_chats_and_hidden_previews() {
        let mut session = AccountSession::detached_for_tests(AccountId(2));
        let mut locked = unread_chat("locked", "Bob");
        locked.locked = true;
        apply_hidden_event(
            &mut session,
            Event::Chats(vec![locked, unread_chat("chat", "Alice")]),
            true,
            true,
        );
        let incoming = |chat: &str| Event::Incoming {
            chat: chat.into(),
            message: message(chat, "Hello"),
        };
        assert!(apply_hidden_event(&mut session, incoming("locked"), true, true).is_none());
        assert!(apply_hidden_event(&mut session, incoming("chat"), false, true).is_none());
        let hidden = apply_hidden_event(&mut session, incoming("chat"), true, false).unwrap();
        assert_eq!(hidden.body, "New message");
    }

    #[test]
    fn notifications_name_the_kind_and_stay_generic_without_previews() {
        use crate::model::{Content, unsupported};
        let kinds = [
            (
                Content::Unsupported {
                    what: unsupported::ANIMATED_STICKER.into(),
                },
                "Animated sticker",
            ),
            (
                Content::Sticker {
                    media: crate::model::Media {
                        mime: "image/webp".into(),
                        size: 1,
                        width: None,
                        height: None,
                        path: None,
                        state: Default::default(),
                        view_once: false,
                    },
                    animated: false,
                    audio: None,
                },
                "Sticker",
            ),
            (
                Content::Unsupported {
                    what: unsupported::GENERIC.into(),
                },
                "Unsupported message",
            ),
        ];
        let group = crate::model::Chat::new("room@g.us".into(), "Room".into());
        for (content, preview) in kinds {
            let mut message = message("chat", "unused");
            message.content = content;
            assert_eq!(
                notice_text(None, &message, true, &Default::default()).1,
                preview
            );
            assert_eq!(
                notice_text(None, &message, false, &Default::default()).1,
                "New message"
            );
            assert_eq!(
                notice_text(Some(&group), &message, false, &Default::default()).1,
                "New message"
            );
            assert_eq!(
                notice_text(Some(&group), &message, true, &Default::default()).1,
                format!("Alice: {preview}")
            );
        }
    }

    #[test]
    fn switching_carries_each_account_s_drafts_into_the_composer() {
        let drafts = std::collections::HashMap::from([("chat".to_owned(), "see you".to_owned())]);
        assert_eq!(composer_with_drafts(&drafts).draft("chat"), "see you");
    }

    #[test]
    fn avatar_references_follow_the_account_on_screen() {
        let shared = std::path::PathBuf::from("/synthetic/shared.jpg");
        let outgoing_only = std::path::PathBuf::from("/synthetic/outgoing.jpg");
        let incoming_only = std::path::PathBuf::from("/synthetic/incoming.jpg");
        let mut cache =
            std::collections::HashMap::from([(shared.clone(), ()), (outgoing_only.clone(), ())]);
        let mut references =
            std::collections::HashMap::from([(shared.clone(), 1), (outgoing_only.clone(), 1)]);
        let outgoing = std::collections::HashMap::from([
            ("a".to_owned(), shared.clone()),
            ("b".to_owned(), outgoing_only.clone()),
        ]);
        let incoming = std::collections::HashMap::from([
            ("a".to_owned(), shared.clone()),
            ("c".to_owned(), incoming_only.clone()),
        ]);
        move_avatar_references(&mut cache, &mut references, &outgoing, &incoming);
        assert_eq!(references.get(&shared), Some(&1));
        assert_eq!(references.get(&incoming_only), Some(&1));
        assert!(!references.contains_key(&outgoing_only));
        assert!(!cache.contains_key(&outgoing_only));
    }

    #[test]
    fn only_linked_accounts_reconnect_after_resume() {
        assert!(reconnects_after_resume(&LinkStatus::Connected));
        assert!(reconnects_after_resume(&LinkStatus::Connecting));
        assert!(!reconnects_after_resume(&LinkStatus::LoggedOut));
        assert!(!reconnects_after_resume(&LinkStatus::AccountLocked));
        assert!(!reconnects_after_resume(&LinkStatus::TemporarilyBanned {
            reason: crate::backend::BanReason::Other,
            until: None,
        }));
        assert!(!reconnects_after_resume(&LinkStatus::Starting));
    }

    #[test]
    fn a_hidden_account_that_logs_out_forgets_its_data() {
        let mut session = AccountSession::detached_for_tests(AccountId(2));
        apply_hidden_event(&mut session, Event::AccountKnown(true), true, true);
        assert!(session.account_known);
        apply_hidden_event(
            &mut session,
            Event::Chats(vec![unread_chat("chat", "Alice")]),
            true,
            true,
        );
        session.drafts.insert("chat".into(), "draft".into());
        session
            .avatars
            .insert("chat".into(), "/synthetic/a.jpg".into());
        apply_hidden_event(&mut session, Event::Link(LinkStatus::LoggedOut), true, true);
        assert!(!session.account_known);
        assert!(session.chat_snapshots.is_empty());
        assert!(session.drafts.is_empty());
        assert!(session.avatars.is_empty());
    }

    #[test]
    fn phone_preview_setting_updates_a_hidden_account() {
        let mut session = AccountSession::detached_for_tests(AccountId(2));
        session.settings.link_previews = true;
        apply_hidden_event(
            &mut session,
            Event::LinkPreviewsChanged(false),
            false,
            false,
        );
        assert!(!session.settings.link_previews);
    }

    fn linked(registry: &mut crate::account::Registry, phone: &str) -> AccountId {
        let id = registry.add();
        let entry = registry.entry_mut(id).unwrap();
        entry.phone = Some(phone.into());
        entry.linked = true;
        id
    }

    #[test]
    fn duplicate_phone_is_detected() {
        let mut registry = crate::account::Registry::default();
        let first = linked(&mut registry, "+1 555 0100");
        let pending = registry.add();
        assert_eq!(duplicate_of(&registry, pending, "+1 555 0100"), Some(first));
        assert_eq!(duplicate_of(&registry, pending, "+1 555 0199"), None);
        assert_eq!(
            duplicate_of(&registry, first, "+1 555 0100"),
            None,
            "an account is not its own duplicate"
        );
    }

    #[test]
    fn remove_active_account_moves_to_another_linked_one() {
        let mut registry = crate::account::Registry::default();
        let first = linked(&mut registry, "+1 555 0100");
        let second = linked(&mut registry, "+1 555 0199");
        registry.add();
        assert_eq!(
            next_account_after_removal(&registry, second, |_| true),
            Some(first)
        );
        assert_eq!(
            next_account_after_removal(&registry, first, |_| true),
            Some(second)
        );
    }

    #[test]
    fn removal_prefers_an_account_that_works() {
        let mut registry = crate::account::Registry::default();
        let removed = linked(&mut registry, "+1 555 0100");
        let signed_out = linked(&mut registry, "+1 555 0101");
        let ready = linked(&mut registry, "+1 555 0102");
        assert_eq!(
            next_account_after_removal(&registry, removed, |id| id == ready),
            Some(ready)
        );
        assert_eq!(
            next_account_after_removal(&registry, removed, |_| false),
            Some(signed_out),
            "a signed-out account is still better than none"
        );
    }

    #[test]
    fn a_logout_keeps_the_known_number_for_duplicate_checks() {
        let mut entry = crate::account::AccountEntry {
            id: AccountId(1),
            name: Some("Alice".into()),
            phone: Some("+1 555 0100".into()),
            linked: true,
        };
        assert!(record_profile(&mut entry, None, None));
        assert_eq!(entry.phone.as_deref(), Some("+1 555 0100"));
        assert_eq!(entry.name, None);
        assert!(!record_profile(&mut entry, None, None));
    }

    #[test]
    fn remove_last_account_leaves_none() {
        let mut registry = crate::account::Registry::default();
        let only = linked(&mut registry, "+1 555 0100");
        registry.add();
        assert_eq!(next_account_after_removal(&registry, only, |_| true), None);
    }

    #[test]
    fn hidden_account_keeps_its_chat_list_and_contacts_current() {
        let mut session = AccountSession::detached_for_tests(AccountId(2));
        apply_hidden_event(
            &mut session,
            Event::Chats(vec![crate::model::Chat::new("a".into(), "A".into())]),
            true,
            true,
        );
        apply_hidden_event(
            &mut session,
            Event::ChatUpdated(Box::new(unread_chat("a", "A"))),
            true,
            true,
        );
        assert_eq!(session.chat_snapshots.len(), 1);
        assert_eq!(unread_chat_count(&session.chat_snapshots), 1);
        apply_hidden_event(&mut session, Event::Link(LinkStatus::LoggedOut), true, true);
        assert!(matches!(session.link, LinkStatus::LoggedOut));
    }

    #[test]
    fn hidden_account_lock_and_temporary_ban_preserve_cached_chats() {
        for status in [
            LinkStatus::AccountLocked,
            LinkStatus::TemporarilyBanned {
                reason: crate::backend::BanReason::SentToTooManyPeople,
                until: Some(1_800_000_000),
            },
        ] {
            let mut session = AccountSession::detached_for_tests(AccountId(2));
            session.account_known = true;
            session
                .chat_snapshots
                .push(std::rc::Rc::new(crate::model::Chat::new(
                    "alice@s.whatsapp.net".into(),
                    "Alice".into(),
                )));
            session
                .drafts
                .insert("alice@s.whatsapp.net".into(), "draft".into());
            apply_hidden_event(&mut session, Event::Link(status.clone()), true, true);
            assert_eq!(session.link, status);
            assert!(session.account_known);
            assert_eq!(session.chat_snapshots.len(), 1);
            assert_eq!(
                session
                    .drafts
                    .get("alice@s.whatsapp.net")
                    .map(String::as_str),
                Some("draft")
            );
        }
    }
}
