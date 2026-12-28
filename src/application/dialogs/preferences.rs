use super::*;

use crate::account::AccountSettings;

impl NativeApplication {
    /// Applies one edited preference and saves it, reporting what happened.
    pub(super) fn apply_preference_change(
        &mut self,
        change: crate::native_preferences::PreferenceChange,
    ) {
        if let crate::native_preferences::PreferenceChange::SetLinkPreviews(enabled) = change
            && let Some(backend) = &self.backend
        {
            backend.send(crate::backend::Command::SetLinkPreviews(enabled));
        }
        let retention_changed = matches!(
            change.settings_field(),
            crate::native_preferences::SettingsField::MediaRetention
                | crate::native_preferences::SettingsField::MediaRetentionDays
        );
        let download_dir_changed =
            change.settings_field() == crate::native_preferences::SettingsField::DownloadDirectory;
        let devices_changed =
            change.settings_field() == crate::native_preferences::SettingsField::CallDevices;
        if change.apply(&mut self.settings).is_ok() {
            if devices_changed {
                self.sync_call_devices();
            }
            if retention_changed {
                self.sync_media_retention();
            }
            if download_dir_changed {
                self.sync_media_download_dir();
            }
            if self.save_settings().is_err() {
                self.status = gettext("Could not save preferences");
                self.toast(&gettext("Could not save preferences"));
            } else {
                self.status = gettext("Preferences saved");
            }
        } else {
            self.status = gettext("Preference value is invalid");
            self.toast(&gettext("Preference value is invalid"));
        }
    }

    pub(super) fn sync_call_devices(&self) {
        let hidden = self
            .accounts
            .values()
            .filter_map(|session| session.backend.as_ref());
        for backend in self.backend.iter().chain(hidden) {
            backend.send(crate::backend::Command::SetCallDevices(
                self.settings.call_devices.clone(),
            ));
        }
    }

    /// Every account cleans up its own downloads under the one shared setting.
    pub(super) fn sync_media_retention(&self) {
        let days = self.settings.active_media_retention();
        let hidden = self
            .accounts
            .values()
            .filter_map(|session| session.backend.as_ref());
        for backend in self.backend.iter().chain(hidden) {
            backend.send(crate::backend::Command::SetMediaRetention(days));
        }
    }

    /// Every account downloads into the one shared, user-chosen folder.
    pub(super) fn sync_media_download_dir(&self) {
        let dir = self.settings.download_directory.clone();
        let hidden = self
            .accounts
            .values()
            .filter_map(|session| session.backend.as_ref());
        for backend in self.backend.iter().chain(hidden) {
            backend.send(crate::backend::Command::SetMediaDownloadDir(dir.clone()));
        }
    }

    /// Saves the shared preferences, and the active account's own ones.
    pub(super) fn save_settings(&mut self) -> std::io::Result<()> {
        self.settings.last_chat = self.open_chat.active_chat.clone();
        self.settings.save(&self.settings_path)?;
        if self.legacy_layout {
            return Ok(());
        }
        AccountSettings::from_settings(&self.settings)
            .save(&self.active_dirs.account_settings_file())
    }
}
