use super::*;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct ListTag {
    pub(super) name: String,
    pub(super) slot: Option<u8>,
}

/// The id of the row that opens the archived chats. A chat id always holds
/// an `@`, so no chat can take it.
pub(super) const ARCHIVED_ENTRY_ID: &str = "zaptide:archived-chats";

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum ChatRowKind {
    Chat,
    /// The first row of the main list, as many archived chats have unread messages.
    ArchivedEntry {
        unread: usize,
    },
}

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct ChatRow {
    pub(super) id: String,
    pub(super) kind: ChatRowKind,
    pub(super) last_activity: i64,
    pub(super) name: String,
    pub(super) preview: String,
    pub(super) list_labels: Vec<ListTag>,
    pub(super) unread: Option<String>,
    pub(super) avatar: Option<std::path::PathBuf>,
    pub(super) pinned: bool,
    pub(super) muted: bool,
    /// Muted and archived chats count unread messages in grey.
    pub(super) quiet: bool,
    /// Delivery of our own last message; `None` for incoming.
    pub(super) delivery: crate::model::Delivery,
    /// The chat open beside the list. Selection follows the pointer in a
    /// single-click list, so the open chat needs a mark of its own.
    pub(super) open: bool,
}

thread_local! {
    /// Decoded avatars by file. Rows rebind constantly while scrolling.
    pub(super) static AVATAR_TEXTURES: std::cell::RefCell<
        std::collections::HashMap<std::path::PathBuf, gtk::gdk::Texture>,
    > = std::cell::RefCell::default();
    pub(super) static AVATAR_TEXTURE_REFERENCES: std::cell::RefCell<
        std::collections::HashMap<std::path::PathBuf, usize>,
    > = std::cell::RefCell::default();
}

pub(super) fn clear_avatar_textures() {
    AVATAR_TEXTURES.with_borrow_mut(|cache| cache.clear());
    AVATAR_TEXTURE_REFERENCES.with_borrow_mut(|references| references.clear());
}

pub(super) fn update_avatar_texture_references<T>(
    cache: &mut std::collections::HashMap<std::path::PathBuf, T>,
    references: &mut std::collections::HashMap<std::path::PathBuf, usize>,
    previous: Option<std::path::PathBuf>,
    current: Option<std::path::PathBuf>,
) {
    if previous == current {
        return;
    }
    if let Some(previous) = previous
        && let Some(count) = references.get_mut(&previous)
    {
        if *count > 1 {
            *count -= 1;
        } else {
            references.remove(&previous);
            cache.remove(&previous);
        }
    }
    if let Some(current) = current {
        *references.entry(current).or_default() += 1;
    }
}

pub(super) fn update_avatar_texture_reference(
    previous: Option<std::path::PathBuf>,
    current: Option<std::path::PathBuf>,
) {
    AVATAR_TEXTURES.with_borrow_mut(|cache| {
        AVATAR_TEXTURE_REFERENCES.with_borrow_mut(|references| {
            update_avatar_texture_references(cache, references, previous, current);
        });
    });
}

pub(super) fn avatar_texture_is_referenced(path: &std::path::Path) -> bool {
    AVATAR_TEXTURE_REFERENCES.with_borrow(|references| references.contains_key(path))
}

pub(super) enum ChatChange {
    Snapshot(Vec<crate::model::Chat>),
    Update(Box<crate::model::Chat>),
    /// The chat was deleted here or on another device; it reappears, as a
    /// fresh `Update`, on its own next activity.
    Remove(String),
}

#[derive(Default)]
pub(super) struct TranscriptRequests {
    pub(super) next: u64,
    pub(super) initial: Option<u64>,
    pub(super) older: Option<u64>,
    pub(super) older_phone: bool,
    /// The phone has no messages before the open chat's oldest one.
    pub(super) phone_exhausted: bool,
}

#[derive(Default)]
pub(super) struct OpenChatState {
    pub(super) active_chat: Option<String>,
    /// One pin snapshot for both the message menu and the bar.
    pub(super) pinned: Option<pins::OpenChatPins>,
    pub(super) pending_edit: Option<(String, String, String)>,
    pub(super) reply_to: Option<(String, String)>,
    pub(super) editing: Option<(String, String)>,
    pub(super) message_ids: Vec<String>,
    pub(super) message_snapshots: std::collections::HashMap<String, crate::model::Message>,
    pub(super) editable_messages: std::collections::HashMap<String, String>,
    /// Messages of the open transcript that someone kept from disappearing.
    pub(super) kept: std::collections::HashSet<String>,
    pub(super) keepable: std::collections::HashMap<String, i64>,
    /// HD copies of the transcript's photos, by the standard message id.
    pub(super) hd_copies: std::collections::HashMap<String, crate::model::HdCopy>,
    /// Message ids of HD copies being downloaded.
    pub(super) hd_downloading: std::collections::HashSet<String>,
    pub(super) transcript: Vec<crate::native_transcript::TranscriptRow>,
    pub(super) pending_transcript: transcript_batch::PendingTranscript,
}

impl OpenChatState {
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn reset_messages(&mut self) {
        self.message_ids.clear();
        self.message_snapshots.clear();
        self.editable_messages.clear();
        self.kept.clear();
        self.keepable.clear();
        self.hd_copies.clear();
        self.hd_downloading.clear();
    }
}

impl TranscriptRequests {
    fn allocate(&mut self) -> u64 {
        self.next = self
            .next
            .checked_add(1)
            .expect("transcript request ID exhausted");
        self.next
    }

    pub(super) fn reload(&mut self) -> u64 {
        let request = self.allocate();
        self.initial = Some(request);
        self.older = None;
        self.phone_exhausted = false;
        request
    }

    pub(super) fn older(&mut self, phone: bool) -> u64 {
        let request = self.allocate();
        self.initial = None;
        self.older = Some(request);
        self.older_phone = phone;
        request
    }

    pub(super) fn accepts(&self, request: Option<u64>, older: bool) -> bool {
        request.is_none()
            || if older {
                self.older == request
            } else {
                self.initial == request
            }
    }

    pub(super) fn messages(
        &mut self,
        active: bool,
        request: Option<u64>,
        older: bool,
        complete: bool,
        history_complete: &mut bool,
        loading_older: &mut bool,
    ) -> bool {
        if request.is_some() && (!active || !self.accepts(request, older)) {
            return false;
        }
        if active && (request.is_some() || (self.initial.is_none() && self.older.is_none())) {
            *history_complete = complete;
            if request.is_none() || !older || !self.older_phone {
                *loading_older = false;
            }
            if request.is_some() {
                if !older {
                    self.initial = None;
                } else if !self.older_phone {
                    self.older = None;
                }
            }
        }
        true
    }

    pub(super) fn older_fetched(
        &mut self,
        active: bool,
        request: u64,
        more: bool,
        history_complete: &mut bool,
        loading_older: &mut bool,
    ) -> bool {
        if !active || self.older != Some(request) {
            return false;
        }
        self.older = None;
        *loading_older = false;
        *history_complete = !more;
        self.phone_exhausted = !more;
        true
    }
}

pub(super) struct PendingSend {
    pub(super) chat: String,
    pub(super) text: String,
    pub(super) reply: Option<String>,
    pub(super) attachments: Vec<std::path::PathBuf>,
    pub(super) failed_attachments: Vec<std::path::PathBuf>,
    pub(super) clipboard_image: bool,
    /// Whether the attachments were staged for HD, to stage them so again if
    /// the send fails.
    pub(super) hd: bool,
    pub(super) remaining: usize,
    pub(super) failed: bool,
    /// The text already went out, so a failed attachment must not bring it back.
    pub(super) text_sent: bool,
}

#[derive(Clone)]
pub struct ClipboardPixels {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) rgba: Vec<u8>,
    pub(super) preview: gtk::gdk::Texture,
}

impl std::fmt::Debug for ClipboardPixels {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ClipboardPixels")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("pixels", &"[REDACTED]")
            .field("preview", &"[REDACTED]")
            .finish()
    }
}

impl PendingSend {
    pub(super) fn complete(&mut self, success: bool) -> bool {
        self.remaining = self.remaining.saturating_sub(1);
        self.failed |= !success;
        self.remaining == 0
    }

    pub(super) fn complete_attachment(&mut self, path: std::path::PathBuf, success: bool) -> bool {
        if !success {
            self.failed_attachments.push(path);
        }
        self.complete(success)
    }
}

/// Generic over the sender only so tests can build rows without a running
/// component.
pub(super) struct MessageRow<S = AppSender> {
    pub(super) id: String,
    pub(super) account: crate::account::AccountId,
    /// Day and unread separators shown above the row.
    pub(super) separator: String,
    /// Whether the unread marker is drawn above the row.
    pub(super) unread_divider: bool,
    pub(super) sender: String,
    pub(super) sender_class: &'static str,
    pub(super) avatar: Option<std::path::PathBuf>,
    pub(super) quote: String,
    /// Selectable text: the message body, or a caption.
    pub(super) body: String,
    /// People mentioned in `body`, shown by name.
    pub(super) mentions: Vec<crate::safety::MentionLabel>,
    /// Marks such as "Forwarded" shown before the time.
    pub(super) notes: String,
    pub(super) clock: String,
    pub(super) starred: bool,
    pub(super) accessible_label: String,
    pub(super) show_sender: bool,
    pub(super) show_timestamp: bool,
    pub(super) pointer_sender: S,
    pub(super) message: crate::model::Message,
    /// Photos sent together, drawn as one grid by the first of them. Empty
    /// for any other row.
    pub(super) album: Vec<crate::model::Message>,
    /// A later photo of an album: its row stays in the list, drawn empty.
    pub(super) collapsed: bool,
    pub(super) audio: Option<crate::native_voice::VoiceMessage>,
    pub(super) audio_registry: AudioRegistry,
    pub(super) sticker_sound: Option<crate::native_sticker_sound::StickerSoundState>,
    pub(super) sticker_sound_registry: StickerSoundRegistry,
    /// `None` outside selection mode; otherwise whether the row is picked.
    pub(super) selected: Option<bool>,
    /// HD copies this row can still download.
    pub(super) hd: Option<hd::HdOffer>,
    /// Percentage sent, while the row's file is still uploading.
    pub(super) upload: Option<u8>,
}

impl<S> MessageRow<S> {
    /// Whether rebinding `other` would draw exactly this row.
    pub(super) fn renders_like(&self, other: &Self) -> bool {
        self.message == other.message
            && self.account == other.account
            && self.starred == other.starred
            && self.notes == other.notes
            && self.clock == other.clock
            && self.album == other.album
            && self.collapsed == other.collapsed
            && self.audio == other.audio
            && self.sticker_sound == other.sticker_sound
            && self.mentions == other.mentions
            && self.quote == other.quote
            && self.separator == other.separator
            && self.unread_divider == other.unread_divider
            && self.avatar == other.avatar
            && self.show_sender == other.show_sender
            && self.show_timestamp == other.show_timestamp
            && self.selected == other.selected
            && self.hd == other.hd
            && self.upload == other.upload
    }
}

impl<S> PartialEq for MessageRow<S> {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl<S> Eq for MessageRow<S> {}

impl<S> PartialOrd for MessageRow<S> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl<S> Ord for MessageRow<S> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.id.cmp(&other.id)
    }
}

pub(super) type AudioRegistry = std::rc::Rc<
    std::cell::RefCell<
        std::collections::HashMap<String, crate::native_media_widgets::AudioControls>,
    >,
>;

pub(super) type StickerSoundRegistry = std::rc::Rc<
    std::cell::RefCell<
        std::collections::HashMap<String, crate::native_media_widgets::StickerSoundButton>,
    >,
>;

pub(super) struct AudioState<M = crate::native_media_widgets::RecordingMeter> {
    pub(super) selected_voice: Option<crate::native_voice::VoiceMessage>,
    pub(super) selected_voice_message: Option<String>,
    pub(super) media: crate::services::media::MediaService,
    pub(super) audio_waveforms: std::collections::HashMap<(String, String), Vec<u8>>,
    pub(super) waveform_queue: std::collections::VecDeque<(String, String, std::path::PathBuf)>,
    pub(super) waveform_busy: bool,
    pub(super) waveform_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub(super) waveform_attempted: std::collections::HashSet<(String, String)>,
    pub(super) playing_audio: Option<String>,
    pub(super) picker_preview_path: Option<std::path::PathBuf>,
    pub(super) audio_errors: std::collections::HashMap<(String, String), String>,
    pub(super) audio_registry: AudioRegistry,
    pub(super) sticker_sound_registry: StickerSoundRegistry,
    pub(super) voice_send_pending: bool,
    pub(super) recording_meter: M,
    pub(super) played_voice: std::collections::HashSet<(String, String)>,
}

impl<M> AudioState<M> {
    pub(super) fn reset_for_chat(&mut self) {
        self.media.stop_playback();
        self.playing_audio = None;
        self.picker_preview_path = None;
        self.waveform_queue.clear();
        if let Some(cancel) = self.waveform_cancel.take() {
            cancel.store(true, std::sync::atomic::Ordering::Release);
        }
        self.audio_waveforms.clear();
        self.waveform_attempted.clear();
        self.audio_errors.clear();
        self.audio_registry.borrow_mut().clear();
        self.sticker_sound_registry.borrow_mut().clear();
    }
}

/// True when `b` would render the same media as `a`. A sent sticker moves
/// from the picker file to the uploaded cache copy; the picture is the same,
/// so keep the decoded one while the old file still exists.
pub(super) fn same_media(a: &crate::model::Message, b: &crate::model::Message) -> bool {
    use crate::model::Content;
    let same_content = match (&a.content, &b.content) {
        (
            Content::Sticker {
                media: old,
                audio: old_audio,
                ..
            },
            Content::Sticker {
                media: new,
                audio: new_audio,
                ..
            },
        ) => {
            // The picture optimisation stays, but a new or changed sound must
            // rebuild so the mute button appears or becomes playable.
            let same_audio = match (old_audio, new_audio) {
                (None, None) => true,
                (Some(old), Some(new)) => {
                    old.media.path == new.media.path && old.seconds == new.seconds
                }
                _ => false,
            };
            same_audio
                && (old == new
                    || (new.path.is_some() && old.path.as_ref().is_some_and(|path| path.is_file())))
        }
        (old, new) => old == new,
    };
    a.id == b.id
        && a.chat == b.chat
        && a.from_me == b.from_me
        && same_content
        && a.thumbnail == b.thumbnail
}

pub(super) fn copy_image_path(message: &crate::model::Message) -> Option<&std::path::Path> {
    let crate::model::Content::Image { media, .. } = &message.content else {
        return None;
    };
    media.path.as_deref().filter(|path| path.is_file())
}

/// How long the resume spinner may show if the link never reports back.
pub(super) const RESUME_REFRESH_LIMIT: std::time::Duration = std::time::Duration::from_secs(20);

/// Whether a check that saw `wall` pass on the wall clock and `monotonic` on
/// the monotonic clock woke from a suspend: only the wall clock keeps
/// counting while the computer sleeps.
pub(super) fn slept_through(wall: std::time::Duration, monotonic: std::time::Duration) -> bool {
    wall.saturating_sub(monotonic) > std::time::Duration::from_secs(20)
}
