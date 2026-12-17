//! WhatsApp status (stories) snapshots for the UI.
//!
//! Statuses expire 24 hours after posting. The worker owns the live store,
//! mirrors it in the encrypted archive, and emits these owned snapshots over
//! `Event`, mirroring how chats hand rows to views.

use serde::{Deserialize, Serialize};

use super::{Content, Reaction};

/// Seconds a status stays visible after posting, matching WhatsApp.
pub const STATUS_TTL_SECS: i64 = 24 * 60 * 60;

/// Photo statuses advance after this long, like the official client.
pub const STATUS_PHOTO_MILLIS: u32 = 5_000;

/// Text statuses advance after this long, like the official client.
pub const STATUS_TEXT_MILLIS: u32 = 7_000;

/// Longest video WhatsApp accepts in a status, in seconds.
pub const STATUS_VIDEO_MAX_SECONDS: u32 = 90;

/// Largest video file we upload as a status. WhatsApp publishes no figure for
/// status videos, so this follows its 64 MB default for chat videos.
pub const STATUS_VIDEO_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Size above which a staged chat video is flagged in the composer. WhatsApp
/// publishes no chat figure either, so this follows the 64 MB default above
/// and only warns: sending is never blocked on it.
pub const CHAT_VIDEO_WARNING_BYTES: u64 = 64 * 1024 * 1024;

/// Largest photo file we accept before it is scaled down for the status.
pub const STATUS_PHOTO_MAX_BYTES: u64 = 32 * 1024 * 1024;

/// Largest video file we accept before it is trimmed to the limits above.
pub const STATUS_VIDEO_SOURCE_MAX_BYTES: u64 = 512 * 1024 * 1024;

/// Who a new status update is shared with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum StatusAudience {
    /// Everyone whose number is known here, saved or not.
    Public,
    /// Every saved contact.
    #[default]
    Contacts,
    /// Every saved contact except these canonical ids.
    Except(Vec<String>),
    /// Only these canonical ids.
    Only(Vec<String>),
}

/// Which kind of audience the user picked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StatusPrivacyMode {
    Public,
    #[default]
    Contacts,
    Except,
    Only,
}

/// The audience picked for new updates and the lists behind it. Both lists
/// are kept while another mode is selected.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StatusPrivacy {
    pub mode: StatusPrivacyMode,
    pub except: Vec<String>,
    pub only: Vec<String>,
}

impl StatusPrivacy {
    pub fn audience(&self) -> StatusAudience {
        match self.mode {
            StatusPrivacyMode::Public => StatusAudience::Public,
            StatusPrivacyMode::Contacts => StatusAudience::Contacts,
            StatusPrivacyMode::Except => StatusAudience::Except(self.except.clone()),
            StatusPrivacyMode::Only => StatusAudience::Only(self.only.clone()),
        }
    }

    /// A choice that reaches nobody cannot be shared.
    pub fn is_usable(&self) -> bool {
        self.mode != StatusPrivacyMode::Only || !self.only.is_empty()
    }
}

/// Longest text status, in characters.
pub const STATUS_TEXT_MAX_CHARS: usize = 700;

/// One status update inside a sender's thread.
#[derive(Clone, Debug, PartialEq)]
pub struct StatusItem {
    /// WhatsApp message id, unique per sender.
    pub id: String,
    /// Canonical sender id, including our own for posted updates.
    pub sender: String,
    /// Push name at receipt time, if the sender is not us.
    pub sender_name: Option<String>,
    pub from_me: bool,
    /// Unix seconds when the update was posted.
    pub timestamp: i64,
    /// Text, photo or video; anything else arrives as `Unsupported`.
    pub content: Content,
    /// JPEG preview carried by the message or taken while posting.
    pub thumbnail: Option<Vec<u8>>,
    /// Text status background as 0xAARRGGBB, when the message carries one.
    pub background: Option<u32>,
    /// True once a viewed update told the sender it was seen.
    pub viewed: bool,
    /// Reactions on this update, newest last.
    pub reactions: Vec<Reaction>,
    /// Canonical ids that saw our own update, oldest first.
    pub viewers: Vec<String>,
}

impl StatusItem {
    /// Whether this update is older than WhatsApp's 24-hour lifetime.
    pub fn is_expired(&self, now_secs: i64) -> bool {
        now_secs.saturating_sub(self.timestamp) > STATUS_TTL_SECS
    }

    /// Milliseconds the viewer shows this update before advancing.
    pub fn dwell_millis(&self) -> u32 {
        match &self.content {
            Content::Video { seconds, .. } => seconds
                .filter(|seconds| *seconds > 0)
                .map(|seconds| seconds.saturating_mul(1_000))
                .unwrap_or(STATUS_PHOTO_MILLIS),
            Content::Image { .. } => STATUS_PHOTO_MILLIS,
            _ => STATUS_TEXT_MILLIS,
        }
    }
}

/// One sender's updates, oldest first, as the status list and viewer show it.
#[derive(Clone, Debug, PartialEq)]
pub struct StatusThread {
    /// Canonical sender id; empty for nobody, never for the list itself.
    pub sender: String,
    /// Resolved display name, or "You" for our own updates.
    pub name: String,
    pub from_me: bool,
    /// Updates muted on the phone stay grouped at the end of the list.
    pub muted: bool,
    /// Oldest first.
    pub items: Vec<StatusItem>,
}

impl StatusThread {
    /// Updates neither expired nor seen yet, oldest first.
    pub fn unseen(&self, now_secs: i64) -> impl Iterator<Item = &StatusItem> {
        self.items
            .iter()
            .filter(move |item| !item.is_expired(now_secs) && !item.viewed)
    }

    /// True when at least one live update has not been seen yet.
    pub fn has_unseen(&self, now_secs: i64) -> bool {
        self.items
            .iter()
            .any(|item| !item.is_expired(now_secs) && !item.viewed)
    }

    /// True when every live update was seen, so the ring renders read.
    /// An empty or fully expired thread has nothing unseen.
    pub fn all_viewed(&self, now_secs: i64) -> bool {
        for item in &self.items {
            if item.is_expired(now_secs) {
                continue;
            }
            if !item.viewed {
                return false;
            }
        }
        true
    }

    /// Newest live update timestamp, for list ordering.
    pub fn latest(&self, now_secs: i64) -> i64 {
        self.items
            .iter()
            .filter(|item| !item.is_expired(now_secs))
            .map(|item| item.timestamp)
            .max()
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Media;

    fn item(id: &str, timestamp: i64, viewed: bool) -> StatusItem {
        StatusItem {
            id: id.to_owned(),
            sender: "1@s.whatsapp.net".to_owned(),
            sender_name: None,
            from_me: false,
            timestamp,
            content: Content::Text {
                text: "hi".to_owned(),
                preview: None,
            },
            thumbnail: None,
            background: None,
            viewed,
            reactions: Vec::new(),
            viewers: Vec::new(),
        }
    }

    fn photo(id: &str, timestamp: i64) -> StatusItem {
        StatusItem {
            content: Content::Image {
                caption: None,
                media: Media {
                    mime: "image/jpeg".to_owned(),
                    size: 0,
                    width: None,
                    height: None,
                    path: None,
                    state: Default::default(),
                    view_once: false,
                },
            },
            ..item(id, timestamp, false)
        }
    }

    #[test]
    fn an_update_expires_after_24_hours() {
        let now = 1_700_000_000;
        assert!(!item("a", now, false).is_expired(now));
        assert!(!item("a", now - STATUS_TTL_SECS, false).is_expired(now));
        assert!(item("a", now - STATUS_TTL_SECS - 1, false).is_expired(now));
    }

    #[test]
    fn unseen_skips_viewed_and_expired_updates() {
        let now = 1_700_000_000;
        let thread = StatusThread {
            sender: "1@s.whatsapp.net".to_owned(),
            name: "Ann".to_owned(),
            from_me: false,
            muted: false,
            items: vec![
                item("old", now - STATUS_TTL_SECS - 1, false),
                item("seen", now - 10, true),
                item("new", now - 5, false),
            ],
        };
        let unseen: Vec<&str> = thread.unseen(now).map(|item| item.id.as_str()).collect();
        assert_eq!(unseen, ["new"]);
        assert!(thread.has_unseen(now));
        assert!(!thread.all_viewed(now));
    }

    #[test]
    fn fully_seen_and_empty_threads_show_no_ring() {
        let now = 1_700_000_000;
        let seen = StatusThread {
            sender: "1@s.whatsapp.net".to_owned(),
            name: "Ann".to_owned(),
            from_me: false,
            muted: false,
            items: vec![item("a", now - 10, true)],
        };
        assert!(seen.all_viewed(now));
        assert!(!seen.has_unseen(now));
        let empty = StatusThread {
            items: Vec::new(),
            ..seen.clone()
        };
        assert!(empty.all_viewed(now));
        assert!(!empty.has_unseen(now));
    }

    #[test]
    fn dwell_matches_whatsapp_timings() {
        let now = 1_700_000_000;
        assert_eq!(item("t", now, false).dwell_millis(), STATUS_TEXT_MILLIS);
        assert_eq!(photo("p", now).dwell_millis(), STATUS_PHOTO_MILLIS);
        let mut video = photo("v", now);
        video.content = Content::Video {
            caption: None,
            media: Media {
                mime: "video/mp4".to_owned(),
                size: 0,
                width: None,
                height: None,
                path: None,
                state: Default::default(),
                view_once: false,
            },
            seconds: Some(12),
            gif: false,
        };
        assert_eq!(video.dwell_millis(), 12_000);
    }
}
