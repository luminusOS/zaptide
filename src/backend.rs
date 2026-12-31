//! Channel bridge between the UI and asynchronous runtime.
//!
//! A dedicated tokio runtime owns the WhatsApp connection, archive, and media
//! work. Commands and events cross channels, and events wake the UI.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::Duration;

use tokio::sync::mpsc;

use crate::model::{Chat, ChatId, Contact, Content, MentionRef, Message, PollDraft, StickerPack};
use crate::paths::AppDirs;

mod read_sync;
mod worker;
#[cfg(test)]
pub(crate) use worker::SdkEvents;
pub(crate) use worker::extract_channel_invite_code;

/// Maximum backend events applied in one native main-context turn.
pub const EVENT_BATCH_LIMIT: usize = 256;

/// A result for one operation. A batch has one result per requested member,
/// and creation batches also have one result for the definition.
/// The list is absent if creation ended before an identifier was allocated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListBatchResult {
    pub batch_id: u64,
    pub list: Option<String>,
    pub operation: ListBatchOperation,
    pub status: ListBatchStatus,
}

/// The position is the index in the corresponding input vector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListBatchOperation {
    Create,
    Rename,
    Member {
        index: usize,
        kind: crate::model::ListChangeKind,
        chat: ChatId,
    },
}

/// A settled result is based on the same guarded projection as single writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListBatchStatus {
    Settled(crate::model::ListChangeOutcome),
    /// No write for this operation was handed to the connection.
    NotAttempted,
    /// The request was handed off, but the projection did not confirm it.
    /// A write can still have reached the server.
    Unconfirmed,
}

/// Delivers a backend event notification to the application shell.
pub trait Wake: Send + Sync {
    fn wake(&self);
}

/// Reason WhatsApp temporarily banned an account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BanReason {
    SentToTooManyPeople,
    BlockedByUsers,
    CreatedTooManyGroups,
    SentTooManySameMessage,
    BroadcastList,
    Other,
}

/// Phone-link state.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkStatus {
    Starting,
    /// Waiting for QR scanning or pairing-code acceptance.
    Unlinked {
        qr: Option<String>,
        pair_code: Option<String>,
        pairing_phone: Option<String>,
    },
    Connecting,
    Connected,
    /// Connection dropped and automatic reconnection is active.
    Disconnected {
        reason: String,
    },
    /// Device unlinked by the phone.
    LoggedOut,
    /// Account or device locked server-side (403); local history is preserved.
    AccountLocked,
    /// Account temporarily banned by WhatsApp (402); local history is preserved.
    TemporarilyBanned {
        reason: BanReason,
        /// Unix timestamp (seconds) when the ban expires, if known.
        until: Option<i64>,
    },
    Failed(String),
}

impl LinkStatus {
    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected)
    }

    /// Stable, non-sensitive description suitable for the desktop log.
    pub(crate) fn log_label(&self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Unlinked { .. } => "unlinked",
            Self::Connecting => "connecting",
            Self::Connected => "connected",
            Self::Disconnected { .. } => "disconnected",
            Self::LoggedOut => "logged out",
            Self::AccountLocked => "account locked",
            Self::TemporarilyBanned { .. } => "temporarily banned",
            Self::Failed(_) => "failed",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::LinkStatus;

    #[test]
    fn backend_waits_for_window_acknowledgement_before_touching_storage() {
        let directory = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::under(directory.path());
        let mut backend = super::Backend::spawn(dirs.clone(), super::Waker);
        assert!(!dirs.session_db().exists());
        assert!(!dirs.archive_db().exists());
        // Closing before a first frame must cancel startup without connecting
        // or hanging while joining the waiting worker.
        backend.shutdown();
        assert!(!dirs.session_db().exists());
        assert!(!dirs.archive_db().exists());
    }

    #[test]
    fn batch_poll_preserves_events_for_the_next_main_context_turn() {
        let (backend, events) = super::Backend::detached();
        for index in 0..=super::EVENT_BATCH_LIMIT {
            events.send(super::Event::Info(index.to_string())).unwrap();
        }

        let batch = backend.poll_batch(super::EVENT_BATCH_LIMIT);
        assert_eq!(batch.len(), super::EVENT_BATCH_LIMIT);
        assert!(matches!(batch.first(), Some(super::Event::Info(value)) if value == "0"));
        assert!(matches!(batch.last(), Some(super::Event::Info(value)) if value == "255"));
        assert!(
            matches!(backend.poll_batch(super::EVENT_BATCH_LIMIT).as_slice(), [super::Event::Info(value)] if value == "256")
        );
    }

    #[test]
    fn zero_limit_leaves_events_and_legacy_poll_drains_the_rest() {
        let (backend, events) = super::Backend::detached();
        events.send(super::Event::Info("first".into())).unwrap();
        events.send(super::Event::Info("second".into())).unwrap();

        assert!(backend.poll_batch(0).is_empty());
        assert!(
            matches!(backend.poll().as_slice(), [super::Event::Info(first), super::Event::Info(second)] if first == "first" && second == "second")
        );
    }

    #[test]
    fn oversized_limit_drains_all_available_events_in_order() {
        let (backend, events) = super::Backend::detached();
        for index in 0..3 {
            events.send(super::Event::Info(index.to_string())).unwrap();
        }

        let events = backend.poll_batch(super::EVENT_BATCH_LIMIT + 1);
        assert!(
            matches!(events.as_slice(), [super::Event::Info(first), super::Event::Info(second), super::Event::Info(third)] if first == "0" && second == "1" && third == "2")
        );
    }

    #[test]
    fn link_logs_redact_pairing_credentials() {
        let qr = "qr-payload-that-links-an-account";
        let code = "12345678";
        let phone = "573001234567";
        let status = LinkStatus::Unlinked {
            qr: Some(qr.into()),
            pair_code: Some(code.into()),
            pairing_phone: Some(phone.into()),
        };

        // The previous Debug formatting leaked every field into zaptide.log.
        let previous = format!("link: {status:?}");
        assert!(previous.contains(qr));
        assert!(previous.contains(code));
        assert!(previous.contains(phone));

        let current = format!("link: {}", status.log_label());
        assert_eq!(current, "link: unlinked");
        assert!(!current.contains(qr));
        assert!(!current.contains(code));
        assert!(!current.contains(phone));
    }
}

/// Oldest loaded message timestamp and id used as a page boundary.
pub type PageKey = (i64, String);

#[derive(Clone, Debug)]
pub struct CreatedPoll {
    pub id: String,
    pub secret: Vec<u8>,
    pub creator: String,
    pub recipients: Vec<String>,
}

/// What to do with this account's profile picture.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PictureEdit {
    #[default]
    Keep,
    Set(PathBuf),
    Remove,
}

/// Changes to this account's own profile; `None` and `Keep` leave a field alone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfileEdit {
    pub name: Option<String>,
    pub about: Option<String>,
    pub picture: PictureEdit,
}

/// Changes to an owned or administered WhatsApp channel.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChannelEdit {
    pub name: Option<String>,
    pub description: Option<String>,
    pub picture: PictureEdit,
}

/// Fetched metadata for a WhatsApp channel (`@newsletter`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelMetadataEntry {
    pub id: ChatId,
    pub name: String,
    pub info: crate::model::ChannelInfo,
    pub muted: Option<bool>,
}

/// One parsed channel post from `newsletter().get_messages`.
#[derive(Clone, Debug)]
pub struct FetchedChannelPost {
    pub id: String,
    pub server_id: u64,
    pub timestamp: i64,
    pub from_me: bool,
    pub sender_name: Option<String>,
    pub content: Content,
    pub edited: bool,
    pub forwarded: bool,
    pub mentions: Vec<String>,
    pub thumbnail: Option<Vec<u8>>,
    pub raw: Option<Vec<u8>>,
    pub reactions: Vec<(String, u64)>,
    pub poll_tallies: Vec<([u8; 32], u64)>,
}

/// This account's own reaction or poll selection on a channel post.
#[derive(Clone, Debug)]
pub struct FetchedChannelAddOn {
    pub server_id: u64,
    pub reaction: Option<String>,
    pub poll_hashes: Option<Vec<[u8; 32]>>,
}

/// What a cleanup run removed. The archive forgets those files afterwards.
#[derive(Clone, Debug)]
pub struct MediaSwept {
    pub cleared: Vec<(ChatId, String, PathBuf)>,
    pub bytes: u64,
    pub failed: usize,
    /// More files were due than one run removes.
    pub more: bool,
}

#[derive(Clone, Debug)]
pub struct Completion {
    pub generation: u64,
    pub done: Done,
}

impl Completion {
    fn send(self, sender: &mpsc::UnboundedSender<Command>) -> Result<(), ()> {
        match sender.send(Command::Completed(self)) {
            Ok(()) => Ok(()),
            Err(error) => {
                if let Command::Completed(completion) = error.0 {
                    completion.done.discard();
                }
                Err(())
            }
        }
    }
}

/// How the SDK's request for a fresh list snapshot ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListRecoveryVerdict {
    /// The snapshot was applied and the projection is verified.
    Complete,
    /// The request ran but did not leave the lists verified.
    Incomplete,
    /// The server refuses the collection.
    Refused,
    /// The worker rejected the request before calling the SDK.
    NotAdmitted,
    /// The SDK found the projection already `Synced` or `Partial` under its
    /// reservation and sent no request.
    NotNeeded,
    /// The connection the request was bound to retired. Pages already
    /// committed may still replay.
    Stale,
    /// The SDK reported a retryable collection: the reservation expired, or
    /// decode keys were missing. The report does not tell them apart.
    Retryable,
    /// The SDK reported a disconnect. The collection may already be reset.
    NotConnected,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListRefreshOutcome {
    Synced,
    Unavailable,
    Failed,
}

#[derive(Clone, Debug)]
pub enum Done {
    /// An attachment was held back: its video could not be converted, or its
    /// metadata could not be removed.
    AttachmentRefused {
        converting: bool,
    },
    UploadStarted {
        row: Box<Message>,
    },
    UploadProgress {
        chat: ChatId,
        id: String,
        percent: u8,
    },
    UploadEnded {
        chat: ChatId,
        id: String,
    },
    ArchivedFinished {
        chat: ChatId,
        success: bool,
    },
    /// Internal uploaded attachment ready for archiving and sending.
    Outbound {
        chat: ChatId,
        row: Box<Message>,
        raw: Vec<u8>,
    },
    /// Internal ordered attachment send; completion arrives after WhatsApp accepts it.
    OutboundBatch {
        chat: ChatId,
        row: Box<Message>,
        raw: Vec<u8>,
        sent: tokio::sync::mpsc::UnboundedSender<bool>,
    },
    /// Internal send audience. The sender waits for it to be archived.
    GroupRecipients {
        chat: ChatId,
        id: String,
        recipients: Vec<String>,
        lids: Vec<(String, String)>,
        stored: tokio::sync::mpsc::UnboundedSender<bool>,
    },
    MediaSwept(MediaSwept),
    /// Result of pinning or unpinning a message. `Ok` carries the id of the
    /// pin message that was sent.
    PinFinished {
        chat: ChatId,
        id: String,
        pinned: bool,
        seconds: u32,
        at_ms: i64,
        result: Result<String, String>,
    },
    /// Result of changing a chat's disappearing-messages timer. `Ok` carries
    /// the id of the message sent for a 1:1 chat, empty for a group.
    DisappearingSet {
        chat: ChatId,
        seconds: u32,
        at: i64,
        result: Result<String, String>,
    },
    /// Result of sending a keep or unkeep for one message.
    KeepSet {
        chat: ChatId,
        id: String,
        kept: bool,
        result: Result<i64, ()>,
    },
    Downloaded {
        chat: ChatId,
        id: String,
        raw_fingerprint: [u8; 32],
        destination: PathBuf,
        result: Result<PathBuf, DownloadFailure>,
    },
    /// Downloaded sound of a sticker. The image keeps its own `Downloaded`
    /// result; this only fills the sticker's nested audio path.
    StickerAudioDownloaded {
        chat: ChatId,
        id: String,
        raw_fingerprint: [u8; 32],
        destination: PathBuf,
        result: Result<PathBuf, DownloadFailure>,
    },
    /// Downloaded photo or video of a status update. The path is promoted
    /// into the media cache and recorded in the status store.
    StatusDownloaded {
        sender: String,
        id: String,
        raw_fingerprint: [u8; 32],
        destination: PathBuf,
        result: Result<PathBuf, DownloadFailure>,
    },
    /// A status round trip ended. Failures surface through `Event::Error`;
    /// the store already reflects successful posts, revokes and reactions.
    StatusFinished {
        op: StatusOp,
        sender: String,
        id: String,
        error: Option<String>,
    },
    /// A posted status update ready to join our thread. The worker records
    /// it with its recipients so revokes reach the same audience.
    StatusPosted {
        sender: String,
        id: String,
        raw: Vec<u8>,
        content: Content,
        thumbnail: Option<Vec<u8>>,
        background: Option<u32>,
        recipients: Vec<String>,
    },
    ReceiptsPrivacy {
        disabled: bool,
    },
    PollHistoryFailed {
        chat: ChatId,
        message: String,
        requested: std::time::Instant,
    },
    PollCreated {
        chat: ChatId,
        draft: PollDraft,
        result: Result<CreatedPoll, String>,
    },
    PollVoted {
        subscription: Option<Weak<()>>,
        chat: ChatId,
        message: String,
        choices: Vec<usize>,
        at: i64,
        result: Result<String, String>,
    },
    PollDecoded {
        vote: crate::archive::PollVote,
        choices: Option<Vec<usize>>,
    },
    /// Contact sharing completes independently of the composer request.
    ContactSent {
        chat: ChatId,
        id: String,
        error: Option<String>,
    },
    /// Result of a private read-state update to the other linked devices.
    ReadSyncFinished {
        attempt_id: u64,
        chat: ChatId,
        through: i64,
        read: bool,
        success: bool,
    },
    /// Internal result for a failed phone-history request.
    OlderFailed {
        request_id: u64,
        chat: ChatId,
        error: String,
    },
    /// Correlates the phone's history response with the local fetch attempt.
    OlderStarted {
        request_id: u64,
        chat: ChatId,
        protocol_id: String,
    },
    /// Result of sending one queued deletion to the other linked devices.
    RemoteDeletionFinished {
        attempt_id: u64,
        key: String,
        bound: i64,
        success: bool,
    },
    /// Completes one optimistic revoke attempt, unless the phone confirmed it first.
    RevokeFinished {
        attempt_id: u64,
        chat: ChatId,
        message: String,
        success: bool,
    },
    /// Internal group-metadata failure.
    GroupInfoFailed {
        chat: ChatId,
        /// Whether the server refusal is permanent.
        permanent: bool,
    },
    NewsletterNames {
        names: Vec<(ChatId, String)>,
        requested: Option<ChatId>,
    },
    NewsletterMetadata {
        entries: Vec<ChannelMetadataEntry>,
        requested: Option<ChatId>,
        list_succeeded: bool,
    },
    ChannelReacted {
        subscription: Weak<()>,
        chat: ChatId,
        message: String,
        emoji: String,
        accepted: bool,
    },
    ChannelHistoryFetched {
        subscription: Weak<()>,
        chat: ChatId,
        posts: Vec<FetchedChannelPost>,
        addons: Vec<FetchedChannelAddOn>,
        has_more: bool,
        older: Option<(u64, PageKey)>,
    },
    ChannelHistoryFailed {
        subscription: Weak<()>,
        chat: ChatId,
        older: Option<(u64, PageKey)>,
        error: String,
    },
    ChannelInvitePreviewed {
        request: u64,
        result: Result<ChannelMetadataEntry, String>,
    },
    ChannelFollowed {
        subscription: Weak<()>,
        chat: ChatId,
        result: Result<ChannelMetadataEntry, String>,
    },
    ChannelUnfollowed {
        subscription: Weak<()>,
        chat: ChatId,
        result: Result<(), String>,
    },
    ChannelCreated {
        result: Result<ChannelMetadataEntry, String>,
    },
    ChannelUpdated {
        subscription: Weak<()>,
        chat: ChatId,
        picture_changed: bool,
        result: Result<ChannelMetadataEntry, String>,
    },
    ChannelDeleted {
        subscription: Weak<()>,
        chat: ChatId,
        result: Result<(), String>,
    },
    ChannelLiveSubscribed {
        subscription: Weak<()>,
        chat: ChatId,
        duration_secs: u64,
    },
    /// Subjects of every group this account participates in.
    GroupNames {
        names: Vec<(ChatId, String)>,
    },
    /// Internal completion of an edit request.
    Edited {
        subscription: Option<Weak<()>>,
        chat: ChatId,
        id: String,
        success: bool,
        content: Content,
        mentions: Vec<MentionRef>,
    },
    /// Internal contact-save result.
    ContactSaved {
        id: String,
        name: String,
        error: Option<String>,
    },
    /// Internal number-lookup result.
    ContactChecked {
        phone: String,
        full_name: Option<String>,
        first_name: Option<String>,
        to_phone: bool,
        registered: bool,
        lid: Option<String>,
    },
    /// Internal number-lookup failure; never treat an API error as registration.
    ContactCheckFailed {},
    LinkPhoneChecked {
        phone: String,
        request: u64,
        status: LinkPhoneStatus,
        lid: Option<String>,
    },
    /// Internal send result.
    Sent {
        chat: ChatId,
        id: String,
        error: Option<String>,
    },
    /// Internal recent-sticker download result.
    StickerFetched {
        hash: String,
        result: Result<PathBuf, String>,
    },
    /// Internal profile-picture result.
    AvatarFetched {
        id: String,
        full: bool,
        request: Option<u64>,
        avatar_generation: u64,
        path: Option<PathBuf>,
    },
    /// Internal retryable profile-picture failure.
    AvatarFailed {
        id: String,
        full: bool,
        request: Option<u64>,
        avatar_generation: u64,
    },
    /// Internal result of [`Command::EditProfile`].
    ProfileSaved {
        edit: ProfileEdit,
        result: Result<(), String>,
    },
    /// Internal contact About-text result.
    ContactAboutFetched {
        id: String,
        about: Option<String>,
    },
    /// Internal result of sending one list change.
    ListChangeFinished {
        request: u64,
        reconcile: bool,
    },
    /// Internal end of the snapshot request that recovers the lists.
    ListRecoveryFinished {
        token: u64,
        verdict: ListRecoveryVerdict,
    },
    /// Internal account about-text result.
    MeInfo {
        about: Option<String>,
    },
    /// Internal upload result for one selected attachment.
    AttachmentCompleted {
        chat: ChatId,
        batch: u64,
        index: usize,
        total: usize,
        path: PathBuf,
        success: bool,
    },
    /// Internal result for the text typed with a batch of attachments.
    AttachmentCaption {
        chat: ChatId,
        path: PathBuf,
        sent: bool,
    },
    /// Internal group metadata result.
    GroupInfo {
        /// Whether this account is an admin of the group.
        admin: bool,
        chat: ChatId,
        name: Option<String>,
        participants: Vec<String>,
        read_only: bool,
        ephemeral_expiration: Option<u32>,
        ephemeral_setting_timestamp: Option<i64>,
    },
}

/// A status round trip: posting, revoking, reacting, replying, muting,
/// or marking an update viewed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusOp {
    Posted,
    Revoked,
    Reacted,
    Replied,
    Muted,
    Viewed,
}
pub(crate) const ARCHIVE_LOCAL_FAILED: &str = "archive-local-failed";
pub(crate) const ARCHIVE_REMOTE_UNCERTAIN: &str = "archive-remote-uncertain";

impl Done {
    fn subscription_expired(&self) -> bool {
        match self {
            Self::Edited {
                subscription: Some(subscription),
                ..
            }
            | Self::PollVoted {
                subscription: Some(subscription),
                ..
            }
            | Self::ChannelReacted { subscription, .. }
            | Self::ChannelHistoryFetched { subscription, .. }
            | Self::ChannelHistoryFailed { subscription, .. }
            | Self::ChannelFollowed { subscription, .. }
            | Self::ChannelUnfollowed { subscription, .. }
            | Self::ChannelUpdated { subscription, .. }
            | Self::ChannelDeleted { subscription, .. }
            | Self::ChannelLiveSubscribed { subscription, .. } => subscription.upgrade().is_none(),
            _ => false,
        }
    }

    fn discard(self) {
        match self {
            Self::Downloaded {
                result: Ok(path), ..
            }
            | Self::StickerAudioDownloaded {
                result: Ok(path), ..
            }
            | Self::StatusDownloaded {
                result: Ok(path), ..
            } => {
                let _ = std::fs::remove_file(path);
            }
            Self::OutboundBatch { sent, .. } => {
                let _ = sent.send(false);
            }
            Self::GroupRecipients { stored, .. } => {
                let _ = stored.send(false);
            }
            _ => {}
        }
    }
}

#[derive(Clone, Debug)]
pub enum Command {
    Completed(Completion),
    SaveSharedLink(String, u64),
    LoadSharedLinks,
    RemoveSharedLink(usize, String),
    /// Deletes downloaded attachments older than this many days; `None`
    /// keeps them.
    SetMediaRetention(Option<u32>),
    SetCallDevices(crate::settings::CallDevices),
    /// Custom folder newly downloaded attachments are written to; `None`
    /// returns to the application's own cache directory.
    SetMediaDownloadDir(Option<PathBuf>),
    /// Turns link previews on or off for this account, synced with the phone.
    SetLinkPreviews(bool),
    /// Shows this account as online or offline. WhatsApp holds the phone's
    /// notifications while ZapTide is online.
    SetOnline(bool),

    CreatePoll {
        chat: ChatId,
        draft: PollDraft,
    },

    VotePoll {
        chat: ChatId,
        message: String,
        choices: Vec<usize>,
    },

    SendText {
        chat: ChatId,
        text: String,
        quoting: Option<String>,
        mentions: Vec<String>,
        link_preview: Option<crate::model::LinkPreview>,
    },
    SendContact {
        chat: ChatId,
        contact: crate::contact_cards::ContactCard,
        quoting: Option<String>,
    },

    /// Answers a quick-reply button message with one of its buttons.
    AnswerButton {
        chat: ChatId,
        message: String,
        button: String,
    },
    /// Answers a list message with one of its rows.
    AnswerListRow {
        chat: ChatId,
        message: String,
        row: String,
    },
    /// Forwards an archived message to another chat.
    Forward {
        from_chat: ChatId,
        message: String,
        to_chat: ChatId,
    },
    /// Updates our typing state in a chat.
    Composing {
        chat: ChatId,
        composing: bool,
    },
    MarkUnread(ChatId),
    /// Marks a chat read and optionally sends receipts.
    MarkRead {
        chat: ChatId,
        receipts: bool,
    },

    /// Loads archived chat messages before an optional boundary.
    LoadChat {
        chat: ChatId,
        before: Option<PageKey>,
        request: u64,
    },
    /// Requests messages before the archive's earliest message.
    FetchOlder {
        chat: ChatId,
        request: u64,
        before: Option<PageKey>,
    },
    Download {
        chat: ChatId,
        message: String,
    },
    /// Requests a profile picture; `full` selects the info-dialog size.
    FetchAvatar {
        id: String,
        full: bool,
    },
    /// Requests the large profile picture for one visible preview.
    FetchAvatarPreview {
        id: String,
        request: u64,
    },
    /// Loads archived messages from `id` through the current page.
    LoadUntil {
        chat: ChatId,
        id: String,
        before: PageKey,
    },

    EditText {
        chat: ChatId,
        id: String,
        text: String,
        mentions: Vec<String>,
    },

    Revoke {
        chat: ChatId,
        id: String,
    },
    /// Stars or unstars a message, synced with the phone.
    SetStarred {
        chat: ChatId,
        id: String,
        starred: bool,
    },
    /// Asks for the starred messages of one chat.
    LoadStarred(ChatId),
    /// Keeps a disappearing message in its chat, or lets it run out again,
    /// for everyone in the chat.
    SetKept {
        chat: ChatId,
        id: String,
        kept: bool,
    },
    /// Pins a message for everyone in the chat. `seconds` is one of the
    /// durations WhatsApp offers: 24 hours, 7 days or 30 days.
    PinMessage {
        chat: ChatId,
        id: String,
        seconds: u32,
    },
    /// Removes a pin for everyone in the chat.
    UnpinMessage {
        chat: ChatId,
        id: String,
    },
    /// Sets the chat's disappearing-messages timer for everyone; `0` turns it
    /// off. Groups accept it from admins only.
    SetDisappearing {
        chat: ChatId,
        seconds: u32,
    },
    /// Removes one message locally and asks the other linked devices to do
    /// the same ("Delete for me"). Sent only after the person confirmed it;
    /// the worker verifies the message and queues the request.
    DeleteLocal {
        chat: ChatId,
        id: String,
    },
    /// Clears a chat's messages, synced with the phone. Starred messages are
    /// kept until #20 adds a user-facing choice; the chat stays in the list.
    ClearChat(ChatId),
    /// Deletes a chat entirely, synced with the phone. It reappears, with
    /// default preferences, the next time new activity arrives for it.
    DeleteChat(ChatId),
    /// Sends files with the caption on the first. Paths in `documents` go
    /// as documents even when they are images, videos, or audio.
    SendFiles {
        chat: ChatId,
        paths: Vec<PathBuf>,
        documents: std::collections::HashSet<PathBuf>,
        /// Send photos and videos at the larger size.
        hd: bool,
        caption: Option<String>,
        quoting: Option<String>,
        mentions: Vec<String>,
    },
    /// Sends a clipboard image as straight-alpha RGBA.
    SendImage {
        chat: ChatId,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        caption: Option<String>,
        quoting: Option<String>,
        mentions: Vec<String>,
    },
    /// Syncs chat mute state. `Some(0)` is indefinite and `None` unmutes.
    SetMuted(ChatId, Option<i64>),
    /// Normalizes, encodes, and sends mono 48 kHz push-to-talk audio.
    SendVoice {
        chat: ChatId,
        samples: Vec<f32>,
        quoting: Option<String>,
    },
    /// Sends a played receipt for a voice message.
    MarkPlayed {
        chat: ChatId,
        message: String,
        sender: String,
        receipts: bool,
    },
    /// Sends a WebP sticker.
    SendSticker {
        chat: ChatId,
        path: PathBuf,
    },
    /// Saves a name through contact sync. `first_name` is the short display
    /// name; `to_phone` also adds it to the phone's address book.
    SaveContact {
        session_generation: Option<u64>,
        id: String,
        full_name: String,
        first_name: Option<String>,
        to_phone: bool,
    },

    /// Checks a number, optionally saves it, and opens its chat.
    NewContact {
        phone: String,
        full_name: Option<String>,
        first_name: Option<String>,
        to_phone: bool,
    },
    CheckLinkPhone {
        phone: String,
        request: u64,
    },

    /// Loads recent and saved stickers for the picker.
    RecentStickers,
    /// Deletes saved-folder copies of a sticker without changing message stars.
    RemoveSticker(PathBuf),
    /// Unstars matching sticker messages without deleting saved files.
    UnstarSticker(PathBuf),
    React {
        chat: ChatId,
        message: String,
        emoji: String,
    },
    /// Posts a text status update to `audience`.
    SendStatusText {
        text: String,
        background: u32,
        audience: crate::model::status::StatusAudience,
    },
    /// Posts a photo status update from a local file to `audience`.
    SendStatusImage {
        path: PathBuf,
        caption: Option<String>,
        audience: crate::model::status::StatusAudience,
    },
    /// Posts a video status update from a local file to `audience`.
    SendStatusVideo {
        path: PathBuf,
        caption: Option<String>,
        audience: crate::model::status::StatusAudience,
    },
    /// Reacts to someone's status update with one emoji.
    ReactStatus {
        sender: String,
        id: String,
        emoji: String,
    },
    /// Replies to someone's status update with text in their direct chat.
    ReplyStatus {
        sender: String,
        id: String,
        text: String,
    },
    /// Deletes one of our posted status updates for everyone.
    RevokeStatus {
        id: String,
    },
    /// Mutes or unmutes a sender's status updates across devices.
    MuteStatus {
        sender: String,
        muted: bool,
    },
    /// Marks someone's status update viewed, telling them it was seen.
    MarkStatusViewed {
        sender: String,
        id: String,
        /// False when read receipts are off: seen here, not reported.
        receipts: bool,
    },
    /// Remembers who new status updates are shared with.
    SetStatusPrivacy(crate::model::status::StatusPrivacy),
    /// Downloads a status photo or video into the media cache.
    DownloadStatus {
        sender: String,
        id: String,
    },
    /// Looks up a channel from its invite code or link before following.
    PreviewChannelInvite {
        invite: String,
        request: u64,
    },
    /// Subscribes to a WhatsApp channel (`@newsletter`).
    FollowChannel {
        chat: ChatId,
    },
    /// Unsubscribes from a WhatsApp channel (`@newsletter`).
    UnfollowChannel {
        chat: ChatId,
    },
    /// Creates a new WhatsApp channel owned by this account.
    CreateChannel {
        name: String,
        description: Option<String>,
        picture: Option<PathBuf>,
    },
    /// Updates an owned or administered channel's name, description or picture.
    UpdateChannel {
        chat: ChatId,
        edit: ChannelEdit,
    },
    /// Permanently deletes an owned channel.
    DeleteChannel {
        chat: ChatId,
    },
    SetArchived(ChatId, bool),
    AcknowledgeArchiveUncertainty {
        chat: ChatId,
        token: String,
    },
    SetPinned(ChatId, bool),
    /// Adds one chat to one existing, editable custom list.
    /// The displayed name is for feedback, not destination validation.
    AddChatToList {
        chat: ChatId,
        list: String,
        list_name: String,
    },
    /// Removes one chat from one existing, editable custom list.
    /// The displayed name is for feedback, not destination validation.
    RemoveChatFromList {
        chat: ChatId,
        list: String,
        list_name: String,
    },
    /// Changes memberships independently. Each requested chat reports its own
    /// `CustomListChange` outcome; no atomicity is implied.
    EditListMembers {
        list: String,
        list_name: String,
        add: Vec<ChatId>,
        remove: Vec<ChatId>,
    },
    /// The caller supplies a batch ID and receives results on this private,
    /// account-scoped channel. Add and remove indices start at zero separately.
    /// Unresolved writes stay pending until confirmed or invalidated.
    EditListMembersBatch {
        batch_id: u64,
        list: String,
        list_name: String,
        add: Vec<ChatId>,
        remove: Vec<ChatId>,
        results: mpsc::UnboundedSender<ListBatchResult>,
    },
    /// Deletes an editable custom list if its stored name matches the confirmation.
    DeleteList {
        list: String,
        list_name: String,
        confirmed_name: Option<String>,
    },
    /// Creates an editable custom list and, when `then_add` is set, adds that
    /// chat once the committed projection shows the new list. `color` is a
    /// palette index; `None` lets the worker allocate the least used one.
    CreateList {
        name: String,
        color: Option<i32>,
        then_add: Option<ChatId>,
    },
    /// Creates the definition before starting independently confirmed additions.
    /// If creation cannot be confirmed, the members are reported as not attempted.
    CreateListBatch {
        batch_id: u64,
        name: String,
        color: Option<i32>,
        members: Vec<ChatId>,
        results: mpsc::UnboundedSender<ListBatchResult>,
    },
    /// Renames an editable list whose current name matches the one shown.
    /// `color` replaces the list's palette index; `None` keeps the stored one.
    RenameList {
        list: String,
        list_name: String,
        expected_name: Option<String>,
        name: String,
        color: Option<i32>,
    },
    /// Renames or recolours a list and reports one result on the caller's
    /// account-scoped channel, including when the connection is invalidated.
    RenameListBatch {
        batch_id: u64,
        list: String,
        list_name: String,
        expected_name: Option<String>,
        name: String,
        color: Option<i32>,
        results: mpsc::UnboundedSender<ListBatchResult>,
    },
    /// Rereads this account's committed list projection without network I/O.
    RefreshCustomLists {
        reply: mpsc::Sender<ListRefreshOutcome>,
    },
    /// Detaches pending UI feedback when this account leaves the screen.
    ForgetPendingListChanges,
    PairWithPhone(String),
    /// Drops a phone-number pairing so the QR code links instead.
    CancelPhonePairing,
    /// Unlinks the device remotely and locally.
    Unlink,
    Reconnect,
    Shutdown,

    /// Saves this account's name, About text, and picture.
    EditProfile(ProfileEdit),

    /// Fetches a contact's About text for the info dialog.
    ContactAbout {
        id: String,
    },

    /// Internal pairing-code result.
    PairCode {
        request_id: u64,
        result: Result<String, String>,
    },
    /// Places a voice or video call to a direct chat.
    StartCall {
        chat: ChatId,
        video: bool,
    },
    /// Answers the ringing call.
    AnswerCall,
    /// Declines the ringing call.
    DeclineCall,
    /// Declines the call that came in during another one.
    DeclineWaitingCall,
    /// Ends the call in progress and answers the one that came in during it.
    EndAndAnswerWaiting,
    /// Ends or cancels the call in progress.
    HangUpCall,
    SetCallMuted(bool),
    /// Turns the camera on or off, upgrading a voice call to video when needed.
    SetCallCamera(bool),
    /// Accepts the other side's request to switch to video.
    AcceptCallVideo,
    /// Asks for the call history.
    LoadCalls,
    /// The Calls tab was opened: missed calls so far stop counting.
    MarkCallsSeen,
    /// Internal call progress from the VoIP runtime.
    CallNotice {
        generation: u64,
        notice: CallNotice,
    },
}

/// Progress of the call in progress, reported by the tasks that drive it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallNotice {
    /// The offer went out under this call id.
    Placed(String),
    /// The relay media path is live.
    MediaUp,
    /// Setup failed or the media path was lost.
    MediaFailed,
    /// The other side started or stopped sending video.
    PeerVideo(bool),
    /// The other side asked to switch to video.
    VideoRequested,
    /// The other side no longer wants video.
    VideoRequestEnded,
    /// The local camera was switched on or off.
    Camera(bool),
    /// A video call went on without a camera, as none could be opened.
    CameraUnavailable,
    /// A camera change started or finished.
    CameraBusy(bool),
    /// The camera pipeline reported an error.
    CameraLost,
    /// The incoming picture could not be decoded.
    DecoderLost,
    /// The local camera pipeline is running and sending.
    VideoStarted,
    /// The runtime reports the call over.
    Ended,
}

/// Why an attachment did not download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadFailure {
    /// WhatsApp's servers no longer hold the file.
    Expired,
    /// Any other failure, as text for the bubble.
    Other(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkPhoneStatus {
    Registered,
    NotRegistered,
    Uncertain,
}

#[derive(Debug)]
pub enum Event {
    SharedLinkSaved {
        uri: String,
        request: u64,
        saved: bool,
    },
    SharedLinksLoaded {
        links: Option<Vec<String>>,
    },
    /// Whether this archive has a previously authenticated account identity.
    AccountKnown(bool),
    /// The phone changed this account's link-preview setting.
    LinkPreviewsChanged(bool),
    /// The result of saving this account's own profile.
    ProfileSaved {
        error: Option<String>,
    },
    /// This account's own number and profile name, whenever either changes.
    Profile {
        phone: Option<String>,
        name: Option<String>,
    },
    PollCreated {
        chat: ChatId,
        error: Option<String>,
    },
    PollVoted {
        chat: ChatId,
        message: String,
        error: Option<String>,
    },
    Link(LinkStatus),
    /// Full chat list, newest first.
    Chats(Vec<Chat>),
    /// `None` means the account's list baseline is unknown.
    CustomLists(Option<Vec<crate::model::CustomChatList>>),
    /// The worker is fetching the account's lists from WhatsApp, or is about
    /// to. Only meaningful while the catalogue is unknown.
    CustomListsUpdating(bool),
    /// A request to change a list's chats ended. `list_name` is the name the
    /// request carried, kept for feedback after the list may be gone.
    CustomListChange {
        kind: crate::model::ListChangeKind,
        chat: ChatId,
        list: String,
        list_name: Option<String>,
        outcome: crate::model::ListChangeOutcome,
    },
    /// A deletion request ended. The displayed name survives a removed list.
    CustomListDeletion {
        list: String,
        list_name: Option<String>,
        outcome: crate::model::ListChangeOutcome,
    },
    /// A creation request ended. `chat` and `added` are set when the request
    /// also asked to add that chat; `added` stays `None` if it was never sent.
    CustomListCreation {
        list: String,
        list_name: String,
        outcome: crate::model::ListChangeOutcome,
        chat: Option<ChatId>,
        added: Option<crate::model::ListChangeOutcome>,
    },
    /// A rename ended. The original display name is available even after removal.
    CustomListRename {
        list: String,
        list_name: String,
        name: String,
        outcome: crate::model::ListChangeOutcome,
    },
    ChatIdentity {
        alias: ChatId,
        canonical: ChatId,
    },
    ChatUpdated(Box<Chat>),
    /// Reload the open transcript after archive changes or a failed batch.
    RefreshTranscript,
    /// Chat messages in ascending order. `older` prepends them; `complete`
    /// means the archive has no earlier rows.
    Messages {
        chat: ChatId,
        messages: Vec<Message>,
        /// Message ID, original deadline, and whether it was kept.
        keep_states: Vec<(String, i64, bool)>,
        older: bool,
        complete: bool,
        request: Option<u64>,
    },
    MessageUpdated(Box<Message>),
    /// Several rows changed by one protocol event, such as a receipt.
    MessagesUpdated(Vec<Message>),
    /// Result of an outgoing message edit, without protocol error details.
    Edited {
        chat: ChatId,
        id: String,
        success: bool,
    },
    /// Result of an outgoing message send, without protocol error details.
    Sent {
        chat: ChatId,
        success: bool,
    },
    /// Upload outcome for one staged attachment. Protocol error details are omitted.
    AttachmentCompleted {
        chat: ChatId,
        batch: u64,
        index: usize,
        total: usize,
        path: PathBuf,
        success: bool,
    },
    /// Whether the text typed with the staged attachments was sent, with one of
    /// them or on its own. Comes before the completion of the attachment `path`.
    AttachmentCaption {
        chat: ChatId,
        path: PathBuf,
        sent: bool,
    },
    /// Live incoming message for desktop notification.
    Incoming {
        chat: ChatId,
        message: Box<Message>,
    },
    Contacts(Vec<Contact>),
    Typing {
        chat: ChatId,
        sender: String,
        composing: bool,
    },
    ContactAbout {
        id: String,
        about: Option<String>,
    },
    Presence {
        id: String,
        online: bool,
        last_seen: Option<i64>,
    },
    Avatar {
        id: String,
        full: bool,
        path: Option<PathBuf>,
    },
    AvatarPreview {
        request: u64,
        path: Option<PathBuf>,
    },
    MessageDeleted {
        chat: ChatId,
        id: String,
    },
    /// A photo in the transcript has a high definition copy.
    HdCopy {
        chat: ChatId,
        message: String,
        copy: crate::model::HdCopy,
    },
    /// The high definition copy of an incoming photo just arrived.
    HdArrived {
        chat: ChatId,
        id: String,
    },
    /// A file being sent, shown before it has been uploaded.
    UploadStarted {
        row: Box<Message>,
    },
    UploadProgress {
        chat: ChatId,
        id: String,
        percent: u8,
    },
    /// The preview goes away: the real message arrived or the send failed.
    UploadEnded {
        chat: ChatId,
        id: String,
    },
    /// A chat was deleted here or on another device, and is now gone from
    /// the list; it reappears on its own next activity.
    ChatDeleted(ChatId),
    /// A message was starred or unstarred here or on another device.
    StarChanged {
        chat: ChatId,
        id: String,
        starred: bool,
        /// Whether this device's user asked for the change, as opposed to the
        /// phone syncing it.
        local: bool,
    },
    /// A message was kept or released here or by someone in the chat.
    KeptChanged {
        chat: ChatId,
        id: String,
        kept: bool,
        deadline: i64,
        /// Whether this device's user asked for the change.
        local: bool,
        /// A row that was hidden by expiry before the Keep arrived.
        restored: Option<Box<Message>>,
    },
    /// The starred messages of a chat that was just opened.
    StarredIds {
        chat: ChatId,
        ids: Vec<String>,
    },
    /// Starred messages of one chat, newest first.
    StarredList(Vec<crate::archive::StarredMessage>),
    /// The featured pin and all active pin IDs for a chat.
    Pinned {
        chat: ChatId,
        pin: Box<Option<crate::archive::PinnedMessage>>,
        active_ids: HashSet<String>,
    },
    /// Starred stickers, imported packs, and every distinct sticker for the picker.
    Stickers {
        saved: Vec<PathBuf>,
        packs: Vec<StickerPack>,
        recent: Vec<PathBuf>,
        /// Stickers marked as favorites on the phone, synced over app state.
        favorites: Vec<PathBuf>,
    },
    Media {
        chat: ChatId,
        message: String,
        result: Result<PathBuf, DownloadFailure>,
    },
    /// Status threads snapshot, own thread first when present. Emitted
    /// whenever the live store changes. Live updates are mirrored in the
    /// encrypted archive so they survive a restart, and expire after 24 hours.
    Statuses(Vec<crate::model::status::StatusThread>),
    /// Ids saved to (true) or removed from the account's address book.
    AddressBook(Vec<(String, bool)>),
    /// Who new status updates are shared with: the choice saved here, else
    /// the phone's.
    StatusPrivacy(crate::model::status::StatusPrivacy),
    /// A status photo or video landed in the media cache.
    StatusMedia {
        sender: String,
        id: String,
        result: Result<PathBuf, DownloadFailure>,
    },
    /// A status round trip ended; failures also surface through `Error`.
    StatusFinished {
        op: StatusOp,
        sender: String,
        id: String,
        success: bool,
    },
    /// Preview of a channel resolved from an invite link or code.
    ChannelInvitePreview {
        request: u64,
        result: Result<Box<Chat>, String>,
    },
    ChannelFollowed {
        chat: ChatId,
        error: Option<String>,
    },
    ChannelUnfollowed {
        chat: ChatId,
        error: Option<String>,
    },
    ChannelCreated {
        result: Result<ChatId, String>,
    },
    ChannelUpdated {
        chat: ChatId,
        error: Option<String>,
    },
    ChannelDeleted {
        chat: ChatId,
        error: Option<String>,
    },
    /// Link-time history sync state.
    Syncing(bool),
    /// Phone-history result. `more` indicates whether another request may help.
    OlderFetched {
        chat: ChatId,
        more: bool,
        request: u64,
    },
    /// Whether account privacy disables direct-chat read receipts.
    ReceiptsPrivacy {
        disabled: bool,
    },
    /// Number lookup succeeded and its chat can open.
    ContactReady {
        id: String,
        name: Option<String>,
    },
    LinkPhoneChecked {
        phone: String,
        request: u64,
        status: LinkPhoneStatus,
    },
    /// The call in progress, whenever its state changes. A finished call is
    /// reported once more and then forgotten.
    Call(crate::model::call::CallSession),
    /// The call that came in during another one, or `None` once it is gone.
    CallWaiting(Option<crate::model::call::CallSession>),
    /// Pictures of the call in progress; fetch them when [`Event::CallFrames`] arrives.
    CallVideo(Arc<crate::calls::VideoSlots>),
    /// A call picture is ready.
    CallFrames,
    /// The call history, newest first, and when the Calls tab was last opened.
    Calls {
        entries: Vec<crate::model::call::CallEntry>,
        seen_at: i64,
    },
    /// Informational toast message.
    Info(String),
    Error(String),
}

#[cfg(test)]
#[derive(Clone, Copy, Default)]
pub struct Waker;

#[cfg(test)]
impl Wake for Waker {
    fn wake(&self) {}
}

impl Wake for crate::notifier::EventNotifier {
    fn wake(&self) {
        self.notify();
    }
}

/// UI handle to the backend runtime.
pub struct Backend {
    startup: Option<tokio::sync::oneshot::Sender<()>>,
    commands: mpsc::UnboundedSender<Command>,
    events: std::sync::mpsc::Receiver<Event>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Backend {
    #[cfg(test)]
    pub fn spawn(dirs: AppDirs, waker: impl Wake + 'static) -> Self {
        Self::try_spawn(dirs, waker).expect("unable to start backend")
    }

    /// Starts the backend runtime without panicking on process-resource failure.
    pub fn try_spawn(dirs: AppDirs, waker: impl Wake + 'static) -> anyhow::Result<Self> {
        Self::spawn_with(move |events, commands, inbox| {
            worker::run(dirs, events, commands, inbox, Arc::new(waker))
        })
    }

    fn spawn_with<F>(
        run: impl FnOnce(
            std::sync::mpsc::Sender<Event>,
            mpsc::UnboundedSender<Command>,
            mpsc::UnboundedReceiver<Command>,
        ) -> F
        + Send
        + 'static,
    ) -> anyhow::Result<Self>
    where
        F: std::future::Future<Output = ()>,
    {
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = std::sync::mpsc::channel();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("zaptide-runtime")
            .enable_all()
            .build()?;
        let worker_commands = command_tx.clone();
        let (startup, started) = tokio::sync::oneshot::channel();
        let thread = std::thread::Builder::new()
            .name("zaptide-backend".to_string())
            .spawn(move || {
                runtime.block_on(async move {
                    if started.await.is_ok() {
                        run(event_tx, worker_commands, command_rx).await;
                    }
                });
                runtime.shutdown_timeout(Duration::from_secs(3));
            })?;

        Ok(Self {
            startup: Some(startup),
            commands: command_tx,
            events: event_rx,
            thread: Some(thread),
        })
    }

    #[cfg(test)]
    pub(crate) fn spawn_list_fixture(
        dirs: AppDirs,
        waker: impl Wake + 'static,
        store: whatsapp_rust::store::SqliteStore,
        chats: Vec<Chat>,
    ) -> (Self, worker::SdkEvents) {
        let (fixture, signals) = worker::ListFixture::new(store, chats);
        let backend = Self::spawn_with(move |events, commands, inbox| {
            worker::run_list_fixture(dirs, events, commands, inbox, Arc::new(waker), fixture)
        })
        .expect("spawn list fixture");
        (backend, signals)
    }

    #[cfg(test)]
    pub(crate) fn spawn_shared_link_fixture(
        dirs: AppDirs,
        path: std::path::PathBuf,
        waker: impl Wake + 'static,
        chats: Vec<Chat>,
    ) -> Self {
        Self::spawn_with(move |events, commands, inbox| {
            worker::run_shared_link_fixture(
                dirs,
                path,
                events,
                commands,
                inbox,
                Arc::new(waker),
                chats,
            )
        })
        .expect("spawn shared link fixture")
    }

    /// Creates a disconnected backend and event sender for tests and demos.
    #[cfg(any(test, feature = "demo"))]
    pub fn detached() -> (Self, std::sync::mpsc::Sender<Event>) {
        let (backend, events, _) = Self::detached_with_commands();
        (backend, events)
    }

    #[cfg(any(test, feature = "demo"))]
    pub(crate) fn detached_with_commands() -> (
        Self,
        std::sync::mpsc::Sender<Event>,
        mpsc::UnboundedReceiver<Command>,
    ) {
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = std::sync::mpsc::channel();
        (
            Self {
                startup: None,
                commands: command_tx,
                events: event_rx,
                thread: None,
            },
            event_tx,
            command_rx,
        )
    }

    pub fn send(&self, command: Command) {
        if let Err(mpsc::error::SendError(Command::Completed(completion))) =
            self.commands.send(command)
        {
            completion.done.discard();
        }
    }

    pub(crate) fn send_shared_link(
        &self,
        uri: String,
        request: u64,
    ) -> std::result::Result<(), String> {
        self.commands
            .send(Command::SaveSharedLink(uri, request))
            .map_err(|error| match error.0 {
                Command::SaveSharedLink(uri, _) => uri,
                _ => unreachable!(),
            })
    }

    pub(crate) fn send_avatar_preview(&self, id: String, request: u64) -> bool {
        self.commands
            .send(Command::FetchAvatarPreview { id, request })
            .is_ok()
    }

    #[cfg(test)]
    pub(crate) fn capture_commands(&mut self) -> mpsc::UnboundedReceiver<Command> {
        let (commands, receiver) = mpsc::unbounded_channel();
        self.commands = commands;
        receiver
    }

    #[cfg(test)]
    pub fn poll(&self) -> Vec<Event> {
        self.events.try_iter().collect()
    }

    /// Drains at most `limit` events, preserving remaining events for a later turn.
    pub fn poll_batch(&self, limit: usize) -> Vec<Event> {
        self.events.try_iter().take(limit).collect()
    }

    /// Start database migrations only after the window is shown. Dropping this
    /// permit cancels startup.
    pub fn take_startup(&mut self) -> Option<tokio::sync::oneshot::Sender<()>> {
        self.startup.take()
    }

    pub fn shutdown(&mut self) {
        self.startup.take();
        self.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
