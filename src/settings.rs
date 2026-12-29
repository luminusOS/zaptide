//! User preferences stored in JSON.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Verifying the locked-chat code costs about 20 ms per distinct typed string.
const CHAT_LOCK_ROUNDS: std::num::NonZeroU32 = std::num::NonZeroU32::new(200_000).unwrap();

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    #[default]
    Dark,
    Light,
    System,
}

/// The kinds of attachment that can each have their own automatic-download
/// setting. `Sticker` and any other downloadable content fall back to `Other`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttachmentCategory {
    Images,
    Videos,
    Audio,
    Documents,
    Other,
}

/// Whether each attachment category is fetched automatically. Disabling a
/// category never blocks a manual download of that attachment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AttachmentAutoDownload {
    pub images: bool,
    pub videos: bool,
    pub audio: bool,
    pub documents: bool,
    pub other: bool,
}

impl Default for AttachmentAutoDownload {
    /// Matches the behavior ZapTide had before per-category settings
    /// existed: every category follows the single `auto_download` switch.
    fn default() -> Self {
        Self {
            images: true,
            videos: true,
            audio: true,
            documents: true,
            other: true,
        }
    }
}

impl AttachmentAutoDownload {
    pub fn get(&self, category: AttachmentCategory) -> bool {
        match category {
            AttachmentCategory::Images => self.images,
            AttachmentCategory::Videos => self.videos,
            AttachmentCategory::Audio => self.audio,
            AttachmentCategory::Documents => self.documents,
            AttachmentCategory::Other => self.other,
        }
    }

    pub fn set(&mut self, category: AttachmentCategory, enabled: bool) {
        match category {
            AttachmentCategory::Images => self.images = enabled,
            AttachmentCategory::Videos => self.videos = enabled,
            AttachmentCategory::Audio => self.audio = enabled,
            AttachmentCategory::Documents => self.documents = enabled,
            AttachmentCategory::Other => self.other = enabled,
        }
    }
}

/// Interface language, shared by all accounts and applied on startup.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    #[serde(rename = "en")]
    English,
    #[serde(rename = "es")]
    Spanish,
    #[serde(rename = "de")]
    German,
    #[serde(rename = "it")]
    Italian,
    #[serde(rename = "pt_BR")]
    PortugueseBrazil,
    #[serde(rename = "tr_TR")]
    Turkish,
    #[default]
    #[serde(other, rename = "system")]
    System,
}

/// Stable server names. A missing choice follows the system default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CallDevices {
    pub microphone: Option<String>,
    pub speaker: Option<String>,
    pub camera: Option<String>,
}

/// Main window size to restore at startup, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowSize {
    /// Size of the window while it is not maximized.
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

impl Default for WindowSize {
    fn default() -> Self {
        Self {
            width: 960,
            height: 640,
            maximized: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: Language,
    pub call_devices: CallDevices,
    pub theme: ThemeChoice,
    /// Filename of the selected local JSON palette.
    pub custom_theme: Option<String>,
    #[serde(
        default,
        deserialize_with = "crate::theme::custom::read_cached_theme",
        skip_serializing_if = "Option::is_none"
    )]
    pub custom_theme_cache: Option<crate::theme::custom::CustomTheme>,
    /// Interface zoom factor.
    pub zoom: f32,
    /// Whether Enter sends and Shift+Enter adds a line. Off swaps them.
    pub enter_sends: bool,
    /// Send read receipts, subject to the account privacy setting.
    pub send_read_receipts: bool,
    /// Send typing state while composing.
    pub send_typing: bool,
    /// Fetch and show link previews; mirrors the account setting synced with the phone.
    pub link_previews: bool,
    /// Download attachments when they enter view instead of on click.
    #[serde(alias = "auto_download_images")]
    pub auto_download: bool,
    /// Per-category refinement of `auto_download`. A category here is only
    /// ever consulted while `auto_download` itself is on.
    pub attachment_auto_download: AttachmentAutoDownload,
    /// Fetch the high definition copy of photos too, while images download
    /// automatically.
    pub auto_download_hd: bool,
    /// Custom folder for newly downloaded attachments; `None` keeps using the
    /// application's own cache directory.
    pub download_directory: Option<PathBuf>,
    /// Show sender avatars outside groups too.
    pub show_sender_pictures: bool,
    /// Last open chat, restored at startup.
    pub last_chat: Option<String>,
    /// Main window size, restored at startup.
    pub window_size: WindowSize,
    pub show_shortcut_hints: bool,
    /// Blur the desktop behind a translucent chat list when the compositor supports it.
    pub translucent_sidebar: bool,
    /// Recently used emoji, newest first.
    pub recent_emoji: Vec<String>,
    /// Emoji last used to react to a message, newest first. The quick
    /// reactions over a hovered message are filled from it.
    pub recent_reactions: Vec<String>,
    /// Keep ZapTide running after its window closes.
    pub keep_running_in_background: bool,
    /// Desktop notifications while away from the chat.
    pub notifications: bool,
    /// Show the sender and message text in notifications.
    pub notification_previews: bool,
    /// Seconds after you leave ZapTide (another app, a hidden window or a locked
    /// screen) before WhatsApp shows you as offline; 0 is never. The phone shows
    /// no notifications while you are online.
    pub offline_after_leaving_seconds: u32,
    /// Seconds without input in ZapTide before WhatsApp shows you as offline; 0 is never.
    pub offline_after_inactive_seconds: u32,
    /// Delete downloaded attachments from this computer once they are older
    /// than `media_retention_days`.
    pub media_retention: bool,
    pub media_retention_days: u32,
    /// Play a short sound with each desktop notification.
    pub notification_sound: bool,
    /// Seconds to wait between two notification sounds.
    pub notification_sound_interval: u32,
    /// Prefer address-book names over public profile names.
    pub names_from_contacts: bool,
    /// Voice and audio playback speed multiplier.
    pub voice_speed: f32,
    /// Also add saved contacts to the phone's address book.
    pub save_contacts_to_phone: bool,
    /// Legacy plaintext code, accepted once and rewritten as a verifier.
    #[serde(skip_serializing)]
    pub chat_lock_code: Option<String>,
    /// Salted PBKDF2 verifier for the local locked-chats code, `salt$hash`.
    pub chat_lock_code_hash: Option<String>,
    /// The one-time locked-chat code hint has been opened.
    pub chat_lock_hint_dismissed: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::System,
            call_devices: CallDevices::default(),
            theme: ThemeChoice::Dark,
            custom_theme: None,
            custom_theme_cache: None,
            zoom: 1.0,
            enter_sends: true,
            send_read_receipts: true,
            send_typing: true,
            link_previews: true,
            auto_download: true,
            attachment_auto_download: AttachmentAutoDownload::default(),
            auto_download_hd: false,
            download_directory: None,
            show_sender_pictures: false,
            last_chat: None,
            window_size: WindowSize::default(),
            show_shortcut_hints: true,
            translucent_sidebar: false,
            recent_emoji: Vec::new(),
            recent_reactions: Vec::new(),
            keep_running_in_background: true,
            notifications: true,
            notification_previews: true,
            offline_after_leaving_seconds: 10,
            offline_after_inactive_seconds: 300,
            media_retention: false,
            media_retention_days: crate::media_retention::DEFAULT_DAYS,
            notification_sound: true,
            notification_sound_interval: crate::notification_sound::DEFAULT_INTERVAL,
            names_from_contacts: true,
            save_contacts_to_phone: true,
            voice_speed: 1.0,
            chat_lock_code: None,
            chat_lock_code_hash: None,
            chat_lock_hint_dismissed: false,
        }
    }
}

/// Whether `dir` can currently be used for downloads: it exists (creating it
/// if needed) and a plain file can be created inside it. Catches a folder on
/// a drive that is disconnected, unmounted, or no longer writable, so a
/// chosen directory that has become unavailable falls back to the default
/// cache directory instead of failing every download.
pub(crate) fn directory_usable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".zaptide-probe-{}", std::process::id()));
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

impl Settings {
    pub(crate) fn cached_palette(&self) -> Option<crate::theme::Palette> {
        self.custom_theme
            .as_ref()
            .and(self.custom_theme_cache.as_ref())
            .map(|theme| theme.palette)
    }

    /// Days to keep downloads, or `None` while cleanup is off. A hand-edited
    /// value outside the supported range is brought back into it.
    pub fn active_media_retention(&self) -> Option<u32> {
        self.media_retention.then(|| {
            self.media_retention_days.clamp(
                crate::media_retention::MIN_DAYS,
                crate::media_retention::MAX_DAYS,
            )
        })
    }

    /// Whether `category` should be fetched automatically. Always false while
    /// the master `auto_download` switch is off; a manual download from the
    /// message itself is never affected by either setting.
    pub fn auto_download_enabled(&self, category: AttachmentCategory) -> bool {
        self.auto_download && self.attachment_auto_download.get(category)
    }

    /// Where new attachments should be written: the user's chosen folder, or
    /// `default_dir` (the application's own cache directory) when none was
    /// chosen or the chosen one cannot currently be used.
    pub fn effective_media_dir(&self, default_dir: &Path) -> PathBuf {
        match &self.download_directory {
            Some(custom) if directory_usable(custom) => custom.clone(),
            _ => default_dir.to_path_buf(),
        }
    }

    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(contents) => match serde_json::from_str::<Self>(&contents) {
                Ok(mut settings) => {
                    if !crate::notification_sound::is_supported_interval(
                        settings.notification_sound_interval,
                    ) {
                        settings.notification_sound_interval =
                            crate::notification_sound::DEFAULT_INTERVAL;
                    }
                    if let Some(code) = settings.chat_lock_code.take() {
                        settings.set_chat_lock_code(Some(&code));
                        if let Err(error) = settings.save(path) {
                            log::warn!("could not replace the legacy locked-chat code: {error}");
                        }
                    }
                    settings
                }
                Err(_error) => {
                    log::warn!("settings file is unreadable, using defaults");
                    Self::default()
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(error) => {
                log::warn!("could not read settings: {error}");
                Self::default()
            }
        }
    }

    /// Atomically replaces the settings file through a temporary file.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let contents = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let temp = path.with_extension("json.tmp");
        std::fs::write(&temp, contents)?;
        std::fs::rename(&temp, path)
    }

    pub fn set_chat_lock_code(&mut self, code: Option<&str>) {
        self.chat_lock_code = None;
        self.chat_lock_code_hash = code
            .map(str::trim)
            .filter(|code| !code.is_empty())
            .map(Self::chat_lock_verifier);
    }

    /// `salt$hash`, both hex. Codes are short enough to be guessed offline,
    /// so the stored form is salted and slow rather than a bare digest.
    fn chat_lock_verifier(code: &str) -> String {
        let salt: [u8; 16] = ring::rand::generate(&ring::rand::SystemRandom::new())
            .expect("the system random generator is unavailable")
            .expose();
        let mut hash = [0u8; 32];
        ring::pbkdf2::derive(
            ring::pbkdf2::PBKDF2_HMAC_SHA256,
            CHAT_LOCK_ROUNDS,
            &salt,
            code.as_bytes(),
            &mut hash,
        );
        format!("{}${}", hex::encode(salt), hex::encode(hash))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hex::encode as hex;

    #[test]
    fn call_devices_default_to_the_system_and_survive_restart() {
        let mut settings: Settings = serde_json::from_str(r#"{"zoom":1.5}"#).unwrap();
        assert_eq!(settings.call_devices, CallDevices::default());
        assert_eq!(settings.zoom, 1.5);
        settings.call_devices.microphone = Some("usb.input".into());
        settings.call_devices.speaker = Some("headset.output".into());
        let saved = serde_json::to_string(&settings).unwrap();
        let restored: Settings = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored.call_devices, settings.call_devices);
    }

    #[test]
    fn camera_choice_survives_a_restart_without_changing_audio() {
        let settings: Settings = serde_json::from_str(
            r#"{"call_devices":{"microphone":"usb.mic","camera":"usb.camera"}}"#,
        )
        .unwrap();
        let saved = serde_json::to_value(settings).unwrap();
        assert_eq!(saved["call_devices"]["camera"], "usb.camera");
        assert_eq!(saved["call_devices"]["microphone"], "usb.mic");
    }

    #[test]
    fn language_is_optional_and_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        for json in [r#"{"zoom":1.5}"#, r#"{"zoom":1.5,"language":"unknown"}"#] {
            std::fs::write(&path, json).unwrap();
            let settings = Settings::load(&path);
            assert_eq!(settings.language, Language::System);
            assert_eq!(settings.zoom, 1.5);
        }
        let mut settings = Settings::load(&path);
        for language in [
            Language::Spanish,
            Language::German,
            Language::Italian,
            Language::PortugueseBrazil,
            Language::Turkish,
            Language::English,
            Language::System,
        ] {
            crate::native_preferences::PreferenceChange::SetLanguage(language)
                .apply(&mut settings)
                .unwrap();
            settings.save(&path).unwrap();
            assert_eq!(Settings::load(&path), settings);
        }
    }

    #[test]
    fn byte_encoding_golden_vectors() {
        assert_eq!(hex([0, 1, 15, 16, 127, 128, 255]), "00010f107f80ff");
        assert_eq!(hex([]), "");
        assert_eq!(hex([0; 16]), "00000000000000000000000000000000");
        assert_eq!(
            hex([
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad,
            ]),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn chat_lock_verifier_preserves_salt_and_hash_format() {
        let mut settings = Settings::default();
        settings.set_chat_lock_code(Some("2468"));
        let verifier = settings.chat_lock_code_hash.as_deref().unwrap();
        let (salt, hash) = verifier.split_once('$').unwrap();
        assert_eq!(salt.len(), 32);
        assert_eq!(hash.len(), 64);
        assert!(
            salt.bytes()
                .chain(hash.bytes())
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        let salt = hex::decode(salt).unwrap();
        let hash = hex::decode(hash).unwrap();
        assert!(
            ring::pbkdf2::verify(
                ring::pbkdf2::PBKDF2_HMAC_SHA256,
                CHAT_LOCK_ROUNDS,
                &salt,
                b"2468",
                &hash
            )
            .is_ok()
        );
        assert!(
            ring::pbkdf2::verify(
                ring::pbkdf2::PBKDF2_HMAC_SHA256,
                CHAT_LOCK_ROUNDS,
                &salt,
                b"wrong",
                &hash
            )
            .is_err()
        );
    }

    #[test]
    fn legacy_chat_lock_code_migrates_and_survives_a_settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            r#"{"chat_lock_code":"2468","chat_lock_hint_dismissed":true}"#,
        )
        .unwrap();
        let mut settings = Settings::load(&path);
        assert!(settings.chat_lock_code.is_none());
        let verifier = settings.chat_lock_code_hash.clone().unwrap();
        let (salt, hash) = verifier.split_once('$').unwrap();
        assert!(
            ring::pbkdf2::verify(
                ring::pbkdf2::PBKDF2_HMAC_SHA256,
                CHAT_LOCK_ROUNDS,
                &hex::decode(salt).unwrap(),
                b"2468",
                &hex::decode(hash).unwrap(),
            )
            .is_ok()
        );
        settings.send_typing = false;
        settings.save(&path).unwrap();
        let loaded = Settings::load(&path);
        assert_eq!(
            loaded.chat_lock_code_hash.as_deref(),
            Some(verifier.as_str())
        );
        assert!(loaded.chat_lock_hint_dismissed);
        let stored: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(
            stored
                .get("chat_lock_code")
                .is_none_or(serde_json::Value::is_null)
        );
    }

    #[test]
    fn unknown_and_missing_fields_are_tolerated() {
        let parsed: Settings =
            serde_json::from_str(r#"{"theme":"light","future_field":1}"#).expect("parses");
        assert_eq!(parsed.theme, ThemeChoice::Light);
        assert!(parsed.enter_sends);
    }

    #[test]
    fn window_size_is_optional_and_survives_restart() {
        let mut settings: Settings = serde_json::from_str(r#"{"zoom":1.5}"#).unwrap();
        assert_eq!(settings.window_size, WindowSize::default());
        let partial: Settings =
            serde_json::from_str(r#"{"zoom":1.5,"window_size":{"width":1200}}"#).unwrap();
        assert_eq!(partial.zoom, 1.5);
        assert_eq!(partial.window_size.width, 1200);
        settings.window_size = WindowSize {
            width: 1200,
            height: 800,
            maximized: true,
        };
        let saved = serde_json::to_string(&settings).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&saved).unwrap(), settings);
    }

    #[test]
    fn settings_saved_before_quick_reactions_load_with_none() {
        let old: Settings = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert!(old.recent_reactions.is_empty());
    }

    #[test]
    fn media_cleanup_is_off_unless_asked_for() {
        let old: Settings = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert!(!old.media_retention);
        assert_eq!(old.active_media_retention(), None);

        let on: Settings =
            serde_json::from_str(r#"{"media_retention":true,"media_retention_days":60}"#).unwrap();
        assert_eq!(on.active_media_retention(), Some(60));
    }

    #[test]
    fn a_hand_edited_retention_period_stays_in_range() {
        let mut settings = Settings {
            media_retention: true,
            media_retention_days: 0,
            ..Settings::default()
        };
        assert_eq!(settings.active_media_retention(), Some(1));
        settings.media_retention_days = u32::MAX;
        assert_eq!(settings.active_media_retention(), Some(3650));
    }

    #[test]
    fn damaged_theme_cache_does_not_discard_other_settings() {
        let settings: Settings = serde_json::from_str(r#"{"custom_theme":"mine.json","custom_theme_cache":{"damaged":true},"enter_sends":false}"#).unwrap();
        assert!(!settings.enter_sends);
        assert!(settings.custom_theme_cache.is_none());
        assert_eq!(settings.custom_theme.as_deref(), Some("mine.json"));
    }

    #[test]
    fn settings_from_before_the_notification_sound_keep_it_on_with_the_default_interval() {
        let settings: Settings = serde_json::from_str(r#"{"notifications":false}"#).unwrap();
        assert!(settings.notification_sound);
        assert_eq!(settings.notification_sound_interval, 30);
    }

    #[test]
    fn an_unsupported_sound_interval_on_disk_is_replaced_by_the_default() {
        let dir = std::env::temp_dir().join(format!("zaptide-sound-{}", std::process::id()));
        let path = dir.join("settings.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            &path,
            r#"{"notification_sound_interval":45,"enter_sends":false}"#,
        )
        .unwrap();
        let loaded = Settings::load(&path);
        assert_eq!(loaded.notification_sound_interval, 30);
        assert!(!loaded.enter_sends);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn round_trips_through_disk() {
        let dir = std::env::temp_dir().join(format!("zaptide-settings-{}", std::process::id()));
        let path = dir.join("settings.json");
        let settings = Settings {
            zoom: 1.25,
            enter_sends: false,
            voice_speed: 1.5,
            offline_after_leaving_seconds: 0,
            offline_after_inactive_seconds: 900,
            ..Settings::default()
        };
        settings.save(&path).expect("saves");
        assert_eq!(Settings::load(&path), settings);
        let _ = std::fs::remove_dir_all(dir);
    }
}
