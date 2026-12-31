use super::*;
use crate::i18n::gettext;

fn narrow_as_the_window(dialog: &adw::Dialog) {
    fn adaptive_bin(widget: &gtk::Widget) -> Option<gtk::Widget> {
        if widget.is::<adw::BreakpointBin>() {
            return Some(widget.clone());
        }
        std::iter::successors(widget.first_child(), |child| child.next_sibling())
            .find_map(|child| adaptive_bin(&child))
    }
    dialog.set_width_request(MIN_MAXIMIZED_WIDTH);
    if let Some(bin) = dialog.child().as_ref().and_then(adaptive_bin) {
        bin.set_width_request(MIN_MAXIMIZED_WIDTH);
    }
}

const ISSUE_TRACKER_URL: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/issues");

fn debug_info_header() -> String {
    format!(
        "ZapTide {}\nGTK {}.{}.{}\nlibadwaita {}.{}.{}",
        env!("CARGO_PKG_VERSION"),
        gtk::major_version(),
        gtk::minor_version(),
        gtk::micro_version(),
        adw::major_version(),
        adw::minor_version(),
        adw::micro_version(),
    )
}

impl NativeApplication {
    pub(super) fn copy_logs(&mut self) {
        let report = crate::logging::diagnostic_report(&debug_info_header());
        crate::native_portals::NativePortals::write_clipboard_text(
            &self.window.clipboard(),
            &report,
        );
        self.toast(&gettext("Logs copied"));
    }

    pub(super) fn report_issue(&mut self, sender: &AppSender) {
        let input = sender.clone();
        let requests = self.portal_requests.clone();
        let request_id = std::rc::Rc::new(std::cell::Cell::new(None));
        let callback_id = request_id.clone();
        match self.portals.open_uri(
            crate::native_portals::UserAction::for_explicit_user_action(),
            ISSUE_TRACKER_URL,
            move |result| {
                if let Some(id) = callback_id.get() {
                    requests.borrow_mut().remove(&id);
                }
                input.input(Input::ReportIssueFinished(result.is_ok()));
            },
        ) {
            Ok(id) => {
                request_id.set(Some(id));
                self.portal_requests.borrow_mut().insert(id);
            }
            Err(_) => {
                self.toast(&gettext("Could not open link"));
            }
        }
    }

    pub(super) fn show_preferences(&mut self, sender: AppSender) {
        let preferences = crate::native_preferences::NativePreferences::from(&self.settings);
        let theme_choices: Vec<_> = self
            .theme_catalog
            .picker_themes()
            .map(|theme| theme.filename.clone())
            .collect();
        let input_sender = sender.clone();
        let dialog = crate::native_preferences::NativePreferencesDialog::new(
            &preferences,
            &theme_choices,
            move || input_sender.input(Input::ApplyPreferences),
        );
        narrow_as_the_window(dialog.dialog().upcast_ref());
        dialog.present(&self.window);
        let input_sender = sender.clone();
        dialog
            .open_themes_folder_button()
            .connect_clicked(move |_| input_sender.input(Input::OpenThemesFolder));
        let input_sender = sender.clone();
        dialog
            .choose_download_directory_button()
            .connect_clicked(move |_| input_sender.input(Input::ChooseDownloadDirectory));
        let input_sender = sender.clone();
        dialog
            .restore_download_directory_button()
            .connect_clicked(move |_| input_sender.input(Input::DownloadDirectoryChosen(None)));
        self.preferences = Some(dialog);
    }

    pub(super) fn show_about(&mut self) {
        let about = adw::AboutDialog::builder()
                .application_name("ZapTide")
                .application_icon("org.luminusos.ZapTide")
                .version(env!("CARGO_PKG_VERSION"))
                .developer_name("LuminusOS")
                .developers(["LuminusOS"])
                .comments(
                    "A native WhatsApp client for Linux, built with Rust, GTK4, and libadwaita.\n\nZapTide is an independent project and is not affiliated with or endorsed by WhatsApp or Meta.",
                )
                .website(env!("CARGO_PKG_HOMEPAGE"))
                .issue_url(ISSUE_TRACKER_URL)
                .license_type(gtk::License::Gpl30)
                .copyright("© 2026 LuminusOS\nOriginal code © 2026 Carmine Paolino")
                .debug_info(debug_info_header())
                .debug_info_filename("zaptide-debug-info.txt")
                .build();
        narrow_as_the_window(about.upcast_ref());
        about.present(Some(&self.window));
    }

    pub(super) fn show_shortcuts(&mut self) {
        let (send, newline) = if self.enter_sends.get() {
            ("Return", "<Shift>Return")
        } else {
            ("<Control>Return", "Return")
        };
        let dialog = adw::ShortcutsDialog::new();
        for (title, items) in [
            (
                gettext("General"),
                vec![
                    (gettext("Close window"), CLOSE_ACCELERATOR),
                    (gettext("Quit"), QUIT_ACCELERATOR),
                ],
            ),
            (
                gettext("Chat List"),
                vec![
                    (gettext("Search chats"), SEARCH_ACCELERATOR),
                    (gettext("Previous chat"), "Up"),
                    (gettext("Next chat"), "Down"),
                    (gettext("Open chat"), "Return"),
                ],
            ),
            (
                gettext("Composer"),
                vec![
                    (gettext("Send message"), send),
                    (gettext("New line"), newline),
                ],
            ),
            (
                gettext("Messages"),
                vec![
                    (gettext("Open message menu"), "Menu <Shift>F10"),
                    (gettext("Copy selected text"), "<Control>c"),
                ],
            ),
            (
                gettext("Media viewer"),
                vec![
                    (gettext("Previous photo"), "Left"),
                    (gettext("Next photo"), "Right"),
                    (gettext("Zoom in"), "<Control>plus"),
                    (gettext("Zoom out"), "<Control>minus"),
                    (gettext("Fit to window"), "<Control>0"),
                    (gettext("Actual size"), "<Control>1"),
                ],
            ),
        ] {
            let section = adw::ShortcutsSection::new(Some(&title));
            for (item, accelerator) in &items {
                section.add(adw::ShortcutsItem::new(item, accelerator));
            }
            dialog.add(section);
        }
        dialog.present(Some(&self.window));
    }

    pub(super) fn apply_preferences(&mut self) {
        if let Some(dialog) = &self.preferences {
            let changes = dialog.take_changes();
            let errors = dialog.take_errors();
            let custom_theme_changed = changes.iter().any(|change| {
                change.settings_field() == crate::native_preferences::SettingsField::CustomTheme
            });
            for change in changes {
                self.apply_preference_change(change);
            }
            if custom_theme_changed {
                self.sync_custom_theme_selection();
                if self.save_settings().is_err() {
                    self.status = gettext("Could not save preferences");
                    self.toast(&gettext("Could not save preferences"));
                }
            }
            if !errors.is_empty() {
                self.status = gettext("Preference value is invalid");
                self.toast(&gettext("Preference value is invalid"));
            }
            self.apply_runtime_settings();
        }
    }

    pub(super) fn start_backend(&mut self) {
        self.sync_media_retention();
        self.sync_call_devices();
        if let Some(startup) = self.backend.as_mut().and_then(Backend::take_startup) {
            let _ = startup.send(());
            self.status = gettext("Starting backend");
        }
        for session in self.accounts.values_mut() {
            if let Some(startup) = session.backend.as_mut().and_then(Backend::take_startup) {
                let _ = startup.send(());
            }
        }
    }

    /// Whether nothing precedes the open chat's oldest message. An exhausted
    /// archive is not enough: the phone may hold more, except for channels,
    /// whose pages already include the server's posts, and broadcast lists,
    /// whose history is never imported.
    pub(in crate::application) fn older_messages_exhausted(&self) -> bool {
        self.history_complete
            && (self.transcript_requests.phone_exhausted || !self.phone_keeps_history())
    }

    fn phone_keeps_history(&self) -> bool {
        self.open_chat.active_chat.as_deref().is_some_and(|chat| {
            crate::model::ChatKind::from_id(chat) != crate::model::ChatKind::Broadcast
        })
    }

    /// Where the next older page ends. The archive pages up from the first row;
    /// the phone continues from the oldest one, as a message that arrived late
    /// stands below newer ones. Of one second, the row shown first counts,
    /// since the archive orders those by arrival and not by id.
    pub(in crate::application) fn older_boundary(&self, phone: bool) -> Option<(i64, String)> {
        let mut shown = self
            .open_chat
            .message_ids
            .iter()
            .filter_map(|id| self.open_chat.message_snapshots.get(id));
        let boundary = if phone {
            shown.min_by_key(|message| message.timestamp)
        } else {
            shown.next()
        };
        boundary.map(|message| (message.timestamp, message.id.clone()))
    }

    pub(super) fn load_older(&mut self) {
        let Some(chat) = self.open_chat.active_chat.clone() else {
            return;
        };
        if self.loading_older {
            return;
        }
        let Some(backend) = &self.backend else {
            self.status = gettext("Backend unavailable");
            return;
        };
        let oldest = self.older_boundary(self.history_complete);
        self.loading_older = true;
        if self.history_complete {
            let request = self.transcript_requests.older(true);
            backend.send(crate::backend::Command::FetchOlder {
                chat: chat.clone(),
                request,
                before: oldest,
            });
        } else if oldest.is_some() {
            let request = self.transcript_requests.older(false);
            backend.send(crate::backend::Command::LoadChat {
                chat: chat.clone(),
                before: oldest,
                request,
            });
        } else {
            self.loading_older = false;
        }
    }

    pub(super) fn resumed(&mut self, sender: AppSender) {
        for session in self.accounts.values() {
            if let (true, Some(backend)) = (
                super::super::accounts::reconnects_after_resume(&session.link),
                &session.backend,
            ) {
                backend.send(crate::backend::Command::Reconnect);
            }
        }
        let linked = super::super::accounts::reconnects_after_resume(&self.link);
        if let (true, Some(backend)) = (linked, &self.backend) {
            backend.send(crate::backend::Command::Reconnect);
            self.resuming = true;
            self.resume_dropped = false;
            self.status = gettext("Refreshing messages");
            let input = sender.clone();
            gtk::glib::timeout_add_local_once(RESUME_REFRESH_LIMIT, move || {
                input.input(Input::ResumeSettled)
            });
        }
    }

    /// Without an activation token, as from a tray host that sends none, the
    /// compositor ignores raising a window that is not focused, a minimised
    /// one included; mapping the window again is then what brings it back.
    fn raise_from_tray(&self, token: Option<&str>) {
        if token.is_none() && self.window.is_visible() && !self.window.is_active() {
            self.window.set_visible(false);
        }
        super::super::show_window(&self.window, token);
    }

    pub(super) fn handle_tray_action(
        &mut self,
        request: crate::native_tray::TrayRequest,
        sender: AppSender,
    ) {
        use crate::native_tray::TrayAction;
        let token = request.activation_token.as_deref();
        match request.action {
            TrayAction::ToggleWindow if self.window.is_visible() && self.window.is_active() => {
                self.hide_window()
            }
            TrayAction::ToggleWindow | TrayAction::ShowWindow => self.raise_from_tray(token),
            TrayAction::NewChat => {
                self.raise_from_tray(token);
                sender.input(Input::ShowNewChat);
            }
            TrayAction::ToggleNotifications => {
                self.settings.notifications = !self.settings.notifications;
                if self.save_settings().is_err() {
                    self.status = gettext("Could not save preferences");
                }
            }
            TrayAction::Preferences => {
                self.raise_from_tray(token);
                sender.input(Input::ShowPreferences);
            }
            TrayAction::Quit => sender.input(Input::Quit),
            TrayAction::Shown(shown) => {
                self.tray_shown = shown;
                if !shown && !crate::portal::sandboxed() {
                    self.window.present();
                }
            }
        }
    }

    pub(super) fn new_contact(&mut self, phone: String, name: Option<String>, sender: AppSender) {
        let Some(digits) = normalized_phone(&phone) else {
            self.status = gettext("Enter valid phone number with country code");
            self.toast(&gettext("Enter valid phone number with country code"));
            return;
        };
        let name = name.filter(|name| !name.trim().is_empty());
        let id = format!("{digits}@s.whatsapp.net");
        if name.is_none() && self.chat_snapshots.iter().any(|chat| chat.id == id) {
            sender.input(Input::OpenChatId(id));
            return;
        }
        if let Some(backend) = &self.backend {
            backend.send(crate::backend::Command::NewContact {
                phone: digits,
                first_name: name.clone(),
                full_name: name,
                to_phone: self.settings.save_contacts_to_phone,
            });
            self.status = gettext("Checking contact on WhatsApp");
        } else {
            self.status = gettext("Backend unavailable");
        }
    }
}
