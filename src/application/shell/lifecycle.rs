use super::*;

pub(super) fn older_history_button() -> gtk::Button {
    let builder = runtime::ui_builder("rows/older-history-button");
    let button: gtk::Button = runtime::ui_object(&builder, "button");
    let label: gtk::Label = runtime::ui_object(&builder, "label");
    label.set_label(&gettext("Load older messages"));
    set_older_button_available(&button, false, false);
    button
}

pub(super) fn set_older_button_available(button: &gtk::Button, available: bool, loading: bool) {
    if !available
        && button.has_focus()
        && let Some(scroller) = button.ancestor(gtk::ScrolledWindow::static_type())
    {
        scroller.set_focusable(true);
        scroller.grab_focus();
    }
    button.set_sensitive(available);
    if let Some(stack) = button
        .child()
        .and_then(|child| child.first_child())
        .and_downcast::<gtk::Stack>()
    {
        stack.set_visible_child_name(if loading { "loading" } else { "ready" });
    }
    let label = if loading {
        gettext("Loading older messages…")
    } else {
        gettext("Load older messages")
    };
    button.set_tooltip_text(Some(&label));
    button.update_property(&[gtk::accessible::Property::Label(&label)]);
    button.update_state(&[gtk::accessible::State::Busy(loading)]);
}

pub(super) fn install_list_theme_classes(window: &adw::ApplicationWindow) {
    fn update(style: &adw::StyleManager, window: &adw::ApplicationWindow) {
        for (class, enabled) in [
            ("zaptide-list-light", !style.is_dark()),
            ("zaptide-list-high-contrast", style.is_high_contrast()),
        ] {
            if enabled {
                window.add_css_class(class);
            } else {
                window.remove_css_class(class);
            }
        }
    }
    let style = adw::StyleManager::default();
    update(&style, window);
    let weak = window.downgrade();
    let dark = style.connect_dark_notify(move |style| {
        if let Some(window) = weak.upgrade() {
            update(style, &window);
        }
    });
    let weak = window.downgrade();
    let contrast = style.connect_high_contrast_notify(move |style| {
        if let Some(window) = weak.upgrade() {
            update(style, &window);
        }
    });
    let handlers = std::cell::RefCell::new(Some((dark, contrast)));
    window.connect_destroy(move |_| {
        if let Some((dark, contrast)) = handlers.borrow_mut().take() {
            style.disconnect(dark);
            style.disconnect(contrast);
        }
    });
}

pub(super) fn apply_theme(settings: &crate::settings::Settings, theme_provider: &gtk::CssProvider) {
    let palette = settings.cached_palette();
    let scheme = palette.map_or_else(
        || match settings.theme {
            crate::settings::ThemeChoice::Dark => adw::ColorScheme::ForceDark,
            crate::settings::ThemeChoice::Light => adw::ColorScheme::ForceLight,
            crate::settings::ThemeChoice::System => adw::ColorScheme::Default,
        },
        |palette| {
            if palette.dark {
                adw::ColorScheme::ForceDark
            } else {
                adw::ColorScheme::ForceLight
            }
        },
    );
    adw::StyleManager::default().set_color_scheme(scheme);
    let mut css = include_str!("../../../data/theme-defaults.css").to_owned();
    if let Some(palette) = palette {
        css.push_str(&crate::native_theme::css_for_palette(&palette));
    }
    css.push_str(include_str!("../../../data/style.css"));
    theme_provider.load_from_string(&css);
}

/// Hides the headers of `pages` and `section` while the on-screen keyboard leaves
/// `window` no taller than [`TYPING_ONLY_HEIGHT`].
///
/// A breakpoint would take the whole content off screen for a frame. That is
/// enough for the text field to lose the focus, and for the keyboard to close.
pub(super) fn make_room_for_typing(
    window: &adw::ApplicationWindow,
    pages: [&adw::ToolbarView; 3],
    section: &impl IsA<gtk::Widget>,
) {
    let pages = pages.map(|page| page.downgrade());
    let section = section.downgrade();
    window.connect_realize(move |window| {
        let Some(surface) = window.surface() else {
            return;
        };
        let (window, pages, section) = (window.downgrade(), pages.clone(), section.clone());
        surface.connect_height_notify(move |surface| {
            let typing_only = surface.height() <= TYPING_ONLY_HEIGHT;
            for page in pages.iter().filter_map(|page| page.upgrade()) {
                // Over the content, the headers take no room while they slide away.
                page.set_extend_content_to_top_edge(typing_only);
                page.set_reveal_top_bars(!typing_only);
                page.set_extend_content_to_bottom_edge(typing_only);
                page.set_reveal_bottom_bars(!typing_only);
            }
            if let Some(section) = section.upgrade() {
                section.set_visible(!typing_only);
            }
            if let Some(window) = window.upgrade() {
                if typing_only {
                    window.add_css_class("zaptide-typing-only");
                } else {
                    window.remove_css_class("zaptide-typing-only");
                }
            }
        });
    });
}

/// Shows plain `text` as a toast; for callbacks that only hold the window.
pub(super) fn show_toast(window: &adw::ApplicationWindow, text: &str) {
    add_window_toast(
        window,
        adw::Toast::builder().title(text).use_markup(false).build(),
    );
}

pub(super) fn add_window_toast(window: &adw::ApplicationWindow, toast: adw::Toast) {
    if let Some(child) = window.content()
        && let Ok(overlay) = child.downcast::<adw::ToastOverlay>()
    {
        overlay.add_toast(toast);
    }
}

impl NativeApplication {
    pub(super) fn refresh_message_row(&mut self, id: &str) {
        if self.open_chat.message_ids.iter().any(|known| known == id) {
            self.rebuild_message_rows(false);
        }
    }

    pub(super) fn create_poll(&mut self, draft: crate::model::PollDraft) {
        let Some(chat) = self.open_chat.active_chat.clone() else {
            return;
        };
        let Ok(draft) = draft.validated() else {
            self.status = gettext("Enter a question and two different poll options");
            return;
        };
        let action = crate::native_actions::create_poll(chat, draft);
        if let crate::model::Action::CreatePoll { chat, draft } = action
            && let Some(backend) = &self.backend
        {
            backend.send(crate::backend::Command::CreatePoll { chat, draft });
            self.status = gettext("Creating poll");
        }
    }

    pub(super) fn request_avatar(&mut self, id: &str) {
        if self.avatar_requests.insert(id.to_owned())
            && let Some(backend) = &self.backend
        {
            backend.send(crate::backend::Command::FetchAvatar {
                id: id.to_owned(),
                full: false,
            });
        }
    }

    /// Rebuilds the open picker from the latest own and saved stickers.
    pub(super) fn refresh_sticker_picker(&mut self, sender: &AppSender) {
        let Some((popover, stack)) = &self.sticker_picker else {
            return;
        };
        if !popover.is_visible() {
            self.sticker_picker = None;
            return;
        }
        let scroll = |stack: &gtk::Stack| {
            stack
                .visible_child()
                .and_downcast::<gtk::ScrolledWindow>()
                .map(|scroller| scroller.vadjustment())
        };
        let offset = scroll(stack).map(|adjustment| adjustment.value());
        let page = stack
            .visible_child_name()
            .map_or_else(|| "all".to_owned(), |name| name.to_string());
        let had_focus = popover.focus_child().is_some();
        let (content, new_stack) = sticker_picker_content(
            &self.recent_stickers,
            &self.favorite_stickers,
            &self.phone_favorite_stickers,
            &self.sticker_packs,
            &self.active_dirs.saved_sticker_dir(),
            &page,
            &dialog_action_callback(sender),
        );
        popover.set_child(Some(&content));
        if had_focus {
            content.child_focus(gtk::DirectionType::TabForward);
        }
        // The rebuilt grid has no height yet; restore the scroll once it is
        // tall enough to hold the old position.
        if let (Some(offset), Some(adjustment)) = (offset, scroll(&new_stack))
            && offset > 0.0
        {
            let handler = std::rc::Rc::new(std::cell::Cell::new(None));
            let slot = handler.clone();
            let id = adjustment.connect_upper_notify(move |adjustment| {
                if adjustment.upper() - adjustment.page_size() >= offset {
                    adjustment.set_value(offset);
                    if let Some(id) = slot.take() {
                        adjustment.disconnect(id);
                    }
                }
            });
            handler.set(Some(id));
        }
        self.sticker_picker = Some((popover.clone(), new_stack));
    }

    /// Stickers are small and meaningless as placeholders, so loaded history
    /// fetches them the way live messages are fetched.
    pub(super) fn download_missing_stickers(&mut self) {
        let Some(backend) = self.backend.as_ref().filter(|_| {
            self.settings
                .auto_download_enabled(crate::settings::AttachmentCategory::Other)
        }) else {
            return;
        };
        for message in self.open_chat.message_snapshots.values_mut() {
            if let crate::model::Content::Sticker { media, .. } = &mut message.content
                && should_auto_download(Some(media))
            {
                backend.send(crate::backend::Command::Download {
                    chat: message.chat.clone(),
                    message: message.id.clone(),
                });
                media.state = crate::model::MediaState::Downloading;
            }
        }
    }

    pub(super) fn media_completed(
        &mut self,
        chat: &str,
        id: &str,
        result: Result<std::path::PathBuf, crate::backend::DownloadFailure>,
    ) {
        if self.open_chat.active_chat.as_deref() != Some(chat) {
            return;
        }
        if self.hd_completed(id, &result) {
            return;
        }
        let downloaded = result.is_ok();
        let Some(media) = self
            .open_chat
            .message_snapshots
            .get_mut(id)
            .and_then(|message| message.content.media_mut())
        else {
            return;
        };
        match result {
            Ok(path) => {
                media.path = Some(path);
                media.state = crate::model::MediaState::Idle;
            }
            Err(failure) => {
                let notice = match failure {
                    crate::backend::DownloadFailure::Expired => {
                        "No longer available on WhatsApp's servers".to_owned()
                    }
                    crate::backend::DownloadFailure::Other(error) => error,
                };
                media.state = crate::model::MediaState::Failed(notice);
            }
        }
        self.refresh_message_row(id);
        self.refresh_selected_voice();
        self.queue_waveforms();
        if downloaded && self.auto_downloads_hd() {
            self.download_hd(&[id.to_owned()]);
        }
    }

    pub(super) fn message_deleted(&mut self, chat: &str, id: &str) {
        if self.open_chat.active_chat.as_deref() != Some(chat) {
            return;
        }
        if self.media_viewer_messages.iter().any(|source| source == id) {
            self.close_media_viewer();
        }
        // Deferred updates land first, so the deletion changes only its row.
        self.flush_transcript();
        self.open_chat.kept.remove(id);
        self.open_chat.keepable.remove(id);
        if self.audio.playing_audio.as_deref() == Some(id) {
            self.audio.media.stop_playback();
            self.audio.playing_audio = None;
        }
        self.audio
            .audio_waveforms
            .remove(&(chat.to_owned(), id.to_owned()));
        self.audio
            .audio_errors
            .remove(&(chat.to_owned(), id.to_owned()));
        self.audio.audio_registry.borrow_mut().remove(id);
        let Some(position) = self
            .open_chat
            .message_ids
            .iter()
            .position(|known| known == id)
        else {
            return;
        };
        self.open_chat.message_ids.remove(position);
        if let Some(selection) = self.message_selection.as_mut() {
            selection.retain(|known| known != id);
        }
        self.open_chat.message_snapshots.remove(id);
        self.open_chat.editable_messages.remove(id);
        self.rebuild_message_rows(false);
        if self
            .open_chat
            .editing
            .as_ref()
            .is_some_and(|(_, editing_id)| editing_id == id)
        {
            self.open_chat.editing = None;
            self.open_chat.pending_edit = None;
        }
        if self
            .open_chat
            .reply_to
            .as_ref()
            .is_some_and(|(_, reply_id)| reply_id == id)
        {
            self.open_chat.reply_to = None;
        }
        self.sync_transcript();
        if self.selected_message_id().is_none() {
            self.audio.selected_voice = None;
            self.audio.selected_voice_message = None;
        } else {
            self.refresh_selected_voice();
        }
        self.status.clear();
    }

    pub(super) fn clear_active_chat(&mut self) {
        self.clear_open_chat_state();
        self.pending_send = None;
        let message = gettext("This chat is no longer available.");
        self.status = message.clone();
        self.toast(&message);
    }

    pub(super) fn clear_open_chat_state(&mut self) {
        // Leaving an account screen intentionally retains its starred-message cache.
        self.starred.clear();
        self.reset_open_chat_state();
        self.open_chat.reset();
        self.audio.selected_voice = None;
        self.audio.selected_voice_message = None;
        self.messages.clear();
    }

    pub(super) fn reset_open_chat_state(&mut self) {
        self.audio.reset_for_chat();
        self.open_chat.active_chat = None;
        self.open_chat.pinned = None;
    }

    /// Whether messages are being brought up to date: syncing with the phone,
    /// reconnecting, or refreshing after a suspend.
    pub(super) fn refreshing(&self) -> bool {
        self.syncing
            || self.resuming
            || matches!(
                self.link,
                LinkStatus::Connecting | LinkStatus::Disconnected { .. }
            )
    }

    pub(super) fn request_shutdown(&mut self, sender: AppSender) {
        if !self.waiting_unsaved_shared_links.is_empty() {
            self.window.present();
            if let Some((account, _)) = self.waiting_unsaved_shared_links.front()
                && *account != self.active_account
            {
                self.switch_account(*account, &sender);
            }
            self.show_unsaved_link(&sender);
            if !self.unsaved_link_dialog_open {
                self.toast(&gettext("Saving shared text"));
            }
            return;
        }
        if std::mem::replace(&mut self.shutdown_started, true) {
            return;
        }
        if let Some(drain) = &self.active_drain {
            drain.close();
        }
        for session in self.accounts.values() {
            if let Some(drain) = &session.drain {
                drain.close();
            }
        }
        self.portals.cancel_all();
        self.calls.stop_ring();
        self.remember_window_size();
        if self.save_settings().is_err() {
            self.status = gettext("Could not save preferences");
        }
        self.status = gettext("Shutdown requested");
        let mut backends: Vec<Backend> = self.backend.take().into_iter().collect();
        backends.extend(
            self.accounts
                .values_mut()
                .filter_map(|session| session.backend.take()),
        );
        // ponytail: one account after another; join in parallel if many accounts slow quitting
        std::thread::spawn(move || {
            for mut backend in backends {
                backend.shutdown();
            }
            sender.input(Input::ShutdownComplete);
        });
    }

    /// Closing the window hides it when something can bring it back (a tray or
    /// the Background Apps list), and otherwise asks before quitting.
    pub(super) fn finish_close(&mut self, sender: AppSender) {
        if !self.settings.keep_running_in_background {
            self.request_shutdown(sender);
        } else if self.tray_shown || crate::portal::sandboxed() {
            self.hide_window();
        } else {
            self.present_quit_confirmation_dialog(sender);
        }
    }

    pub(super) fn remember_window_size(&mut self) {
        // A hidden window no longer reports whether it was maximized.
        if self.window.is_mapped() {
            self.settings.window_size = self.shell.remembered_size();
        }
    }

    /// Hides the window, saving its size first: ZapTide can quit without
    /// showing it again.
    pub(super) fn hide_window(&mut self) {
        self.remember_window_size();
        // Not `save_settings`, which would forget the last chat while none is
        // open yet.
        if self.settings.save(&self.settings_path).is_err() {
            self.status = gettext("Could not save preferences");
        }
        self.window.set_visible(false);
    }

    fn present_quit_confirmation_dialog(&self, sender: AppSender) {
        use libadwaita::prelude::*;

        let alert = adw::AlertDialog::new(
            Some("Quit ZapTide?"),
            Some(
                "ZapTide stays in the background when the desktop shows tray \
                 icons, and none is shown now. Closing the window will quit the app.",
            ),
        );
        alert.add_response("cancel", &gettext("Cancel"));
        alert.add_response("quit", &gettext("Quit"));
        alert.set_response_appearance("quit", adw::ResponseAppearance::Destructive);
        alert.set_close_response("cancel");
        alert.set_default_response(Some("cancel"));
        alert.connect_response(None, move |_, response| {
            if response == "quit" {
                sender.input(Input::Quit);
            }
        });
        alert.present(Some(&self.window));
    }

    pub(super) fn toast(&self, text: &str) {
        show_toast(&self.window, text);
    }

    pub(super) fn add_toast(&self, toast: adw::Toast) {
        add_window_toast(&self.window, toast);
    }
}
