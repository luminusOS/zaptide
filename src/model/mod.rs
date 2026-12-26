//! UI models for chats, messages, and view actions.
//!
//! The backend translates protocol types into these models, keeping protobufs
//! out of views and giving the archive a stable shape.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub mod batch_chat_results;
pub mod call;
pub use call::CallOutcome;
pub mod list_color;
pub mod list_members;
pub mod list_name;
pub mod status;

use crate::i18n::gettext;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MediaDevice {
    pub name: String,
    pub label: String,
}

/// List membership from the account's committed app state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CustomChatList {
    pub id: String,
    pub name: Option<String>,
    pub color: Option<i32>,
    pub members: std::sync::Arc<std::collections::HashSet<ChatId>>,
    /// The phone lets this list be changed.
    pub editable: bool,
    /// Chats sent to this list that the committed app state does not show yet.
    pub pending: std::sync::Arc<std::collections::HashSet<ChatId>>,
    /// Members whose removal was sent and the committed app state still shows.
    pub pending_removal: std::sync::Arc<std::collections::HashSet<ChatId>>,
    /// A request to delete the list is awaiting a committed projection.
    pub pending_delete: bool,
    /// The requested name of a rename awaiting the committed projection.
    pub pending_rename: Option<String>,
    /// Creating this list with a chat still needs its original definition.
    pub pending_creation_add: bool,
}

/// What a request does to the chats of one list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListChangeKind {
    AddChat,
    RemoveChat,
}

/// How a request to change a list ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListChangeOutcome {
    /// The committed app state of the same session shows the requested change.
    Confirmed,
    /// WhatsApp refused the change or the request could not be sent.
    Rejected,
    /// The destination or connected, synced session could not be validated.
    Unavailable,
    /// A list with the same name already exists or a pending write claims it.
    NameTaken,
    /// The committed app state shows the new list's identifier with another
    /// definition, so another device is using it.
    Conflict,
}

/// Labels kept in `Content::Unsupported`. Archives written by earlier
/// versions already hold these exact strings, so they stay stable and the
/// text people read is derived from them in `Content::summary`.
pub mod unsupported {
    pub const ANIMATED_STICKER: &str = "animated sticker";
    pub const CALL: &str = "call";
    pub const EVENT: &str = "event";
    pub const GENERIC: &str = "message";
    pub const GROUP_INVITE: &str = "group invite";
    pub const INTERACTIVE: &str = "interactive message";
    pub const LIST: &str = "list";
    pub const PAYMENT: &str = "payment";
    pub const PRODUCT: &str = "product";
    pub const STICKER_PACK: &str = "sticker pack";
    pub const UNDECRYPTED: &str = "Waiting for this message. Open WhatsApp on your phone";
    pub const UNREADABLE: &str = "unreadable";
    /// A view-once message whose body WhatsApp did not deliver to this device.
    pub const VIEW_ONCE: &str = "view once";
}

/// Chat JID string: `<phone>@s.whatsapp.net`, `<id>@g.us`, or `<id>@lid`.
pub type ChatId = String;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatKind {
    Direct,
    Group,
    /// Read-only newsletter or broadcast list.
    Broadcast,
}

/// Whether `id` names a WhatsApp channel (`@newsletter`).
pub fn is_channel_id(id: &str) -> bool {
    id.ends_with("@newsletter") || id == "newsletter"
}

/// Viewer's role in a WhatsApp channel (`@newsletter`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChannelRole {
    Owner,
    Admin,
    #[default]
    Subscriber,
    Guest,
}

impl ChannelRole {
    /// Owners and admins can publish, edit and delete channel posts.
    pub fn can_post(self) -> bool {
        matches!(self, Self::Owner | Self::Admin)
    }

    /// Whether this account follows the channel.
    pub fn is_following(self) -> bool {
        matches!(self, Self::Owner | Self::Admin | Self::Subscriber)
    }
}

/// Metadata for a WhatsApp channel (`@newsletter`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelInfo {
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub subscriber_count: u64,
    #[serde(default)]
    pub verified: bool,
    #[serde(default)]
    pub invite_code: Option<String>,
    #[serde(default)]
    pub role: ChannelRole,
    #[serde(default)]
    pub picture_path: Option<String>,
    #[serde(default)]
    pub preview_path: Option<String>,
}

impl ChatKind {
    pub fn from_id(id: &str) -> Self {
        match id.rsplit('@').next() {
            Some("g.us") => Self::Group,
            Some("newsletter") | Some("broadcast") => Self::Broadcast,
            _ => Self::Direct,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chat {
    pub id: ChatId,
    /// Best known address-book, push, or phone-number name.
    pub name: String,
    pub kind: ChatKind,
    /// Latest-message Unix timestamp used for ordering.
    pub last_activity: i64,
    pub unread: u32,
    /// A reminder without a message count or a read receipt.
    pub marked_unread: bool,
    pub archived: bool,
    pub archive_uncertainty: Option<String>,
    pub pinned: bool,
    /// Pin time in Unix milliseconds; zero for older archives with no ordering.
    pub pinned_at: i64,
    /// Mute end as Unix seconds; `Some(0)` means indefinite.
    pub muted_until: Option<i64>,
    /// Latest message shown in the chat list.
    pub last: Option<LastMessage>,
    /// Canonical group-member ids, empty until loaded.
    pub participants: std::sync::Arc<[String]>,
    /// Whether this is an announcement group where we cannot post.
    pub read_only: bool,
    /// Hidden while WhatsApp chat lock is enabled on the phone.
    pub locked: bool,
    /// Disappearing-message duration in seconds, if enabled.
    pub ephemeral_expiration: Option<u32>,
    /// Whether this account administers the group.
    pub admin: bool,
    /// Channel metadata when this conversation is a `@newsletter`.
    pub channel: Option<ChannelInfo>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LastMessage {
    pub from_me: bool,
    pub sender: String,
    /// Group-message sender.
    pub sender_name: Option<String>,
    pub summary: String,
    pub status: Delivery,
}

impl Chat {
    pub fn new(id: ChatId, name: String) -> Self {
        let kind = ChatKind::from_id(&id);
        let channel = is_channel_id(&id).then(ChannelInfo::default);
        Self {
            id,
            name,
            kind,
            last_activity: 0,
            unread: 0,
            marked_unread: false,
            archived: false,
            archive_uncertainty: None,
            pinned: false,
            pinned_at: 0,
            muted_until: None,
            last: None,
            participants: Default::default(),
            read_only: false,
            locked: false,
            ephemeral_expiration: None,
            admin: false,
            channel,
        }
    }

    pub fn is_unread(&self) -> bool {
        self.unread > 0 || self.marked_unread
    }

    /// Channels accept posts from owners and admins; broadcast lists are read-only.
    pub fn can_send(&self) -> bool {
        if self.locked || self.read_only {
            return false;
        }
        if self.is_channel() {
            return self
                .channel
                .as_ref()
                .is_some_and(|channel| channel.role.can_post());
        }
        self.kind != ChatKind::Broadcast
    }

    pub fn is_group(&self) -> bool {
        self.kind == ChatKind::Group
    }

    pub fn is_channel(&self) -> bool {
        is_channel_id(&self.id)
    }

    pub fn is_channel_owner(&self) -> bool {
        self.channel
            .as_ref()
            .is_some_and(|channel| channel.role == ChannelRole::Owner)
    }

    pub fn is_following_channel(&self) -> bool {
        self.channel
            .as_ref()
            .is_none_or(|channel| channel.role.is_following())
    }

    pub fn muted(&self, now: i64) -> bool {
        matches!(self.muted_until, Some(0)) || self.muted_until.is_some_and(|until| until > now)
    }

    /// Direct-chat phone number as digits.
    pub fn phone(&self) -> Option<&str> {
        phone_of(&self.id)
    }
}

/// Extracts digits from a `<phone>@s.whatsapp.net` id.
pub fn phone_of(id: &str) -> Option<&str> {
    let (user, server) = id.split_once('@')?;
    (server == "s.whatsapp.net" && user.chars().all(|c| c.is_ascii_digit())).then_some(user)
}

/// Outgoing-message delivery state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Delivery {
    /// Incoming message without outgoing receipts.
    #[default]
    None,
    /// Sent to the backend but not acknowledged by the server.
    Pending,
    Sent,
    Delivered,
    Read,
    Played,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// WhatsApp message id, unique within a chat.
    pub id: String,
    pub chat: ChatId,
    /// Sender JID, including our own for outgoing messages.
    pub sender: String,
    /// Group sender's push name at receipt time.
    pub sender_name: Option<String>,
    pub from_me: bool,
    /// Unix seconds.
    pub timestamp: i64,
    pub content: Content,
    pub status: Delivery,
    /// First delivered-receipt Unix timestamp for outgoing messages.
    #[serde(default)]
    pub delivered_at: Option<i64>,
    /// First read or played receipt Unix timestamp.
    #[serde(default)]
    pub read_at: Option<i64>,
    pub quoted: Option<Quoted>,
    pub reactions: Vec<Reaction>,
    pub edited: bool,
    /// Mentions in the text or caption.
    #[serde(default)]
    pub mentions: Vec<MentionRef>,
    #[serde(default)]
    pub forwarded: bool,
    /// JPEG preview sent with an attachment or link.
    #[serde(default)]
    pub thumbnail: Option<Vec<u8>>,
}

/// Raw WhatsApp mention token and its canonical id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MentionRef {
    pub user: String,
    pub id: String,
    /// Name the person goes by on WhatsApp, when known. Filled in when a
    /// message is shown; never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Link metadata attached by WhatsApp.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LinkPreview {
    pub url: String,
    pub title: Option<String>,
    pub description: Option<String>,
    /// Page image picked while composing; the message row keeps it, not the preview.
    #[serde(skip)]
    pub thumbnail: Option<Vec<u8>>,
}

impl Message {
    pub fn summary(&self) -> String {
        self.content.summary()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Quoted {
    pub id: String,
    pub sender: String,
    pub sender_name: Option<String>,
    pub summary: String,
    /// Mentions in quoted text.
    #[serde(default)]
    pub mentions: Vec<MentionRef>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reaction {
    pub sender: String,
    pub from_me: bool,
    pub emoji: String,
    /// Aggregated server reaction count on a channel post, when bigger than one row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Content {
    Text {
        text: String,
        #[serde(default)]
        preview: Option<LinkPreview>,
    },
    Image {
        caption: Option<String>,
        media: Media,
    },
    Video {
        caption: Option<String>,
        media: Media,
        seconds: Option<u32>,
        gif: bool,
    },
    Audio {
        media: Media,
        seconds: Option<u32>,
        voice_note: bool,
        /// Sender-provided 64-bar voice waveform.
        #[serde(default)]
        waveform: Vec<u8>,
    },
    Document {
        media: Media,
        file_name: String,
        caption: Option<String>,
        pages: Option<u32>,
    },
    Sticker {
        media: Media,
        animated: bool,
        /// Sound attached to the sticker, if any. Kept separate from the
        /// image so existing archives read back with `None` and the sticker
        /// itself keeps working when the sound is missing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio: Option<StickerSound>,
    },
    Location {
        latitude: f64,
        longitude: f64,
        name: Option<String>,
        address: Option<String>,
    },
    Contact {
        display_name: String,
        vcard: String,
    },
    Poll {
        question: String,
        options: Vec<String>,
        #[serde(default)]
        state: PollState,
    },
    /// Quick-reply buttons under a message body.
    Buttons {
        text: String,
        #[serde(default)]
        footer: Option<String>,
        #[serde(default)]
        buttons: Vec<QuickReply>,
        /// Id of the button already answered from this device.
        #[serde(default)]
        answered: Option<String>,
    },
    /// Single-select list opened from one button.
    List {
        title: String,
        #[serde(default)]
        description: Option<String>,
        button: String,
        #[serde(default)]
        footer: Option<String>,
        #[serde(default)]
        sections: Vec<ListSection>,
        /// Id of the row already chosen from this device.
        #[serde(default)]
        answered: Option<String>,
    },
    /// Business template: body text with buttons that open a web address.
    Template {
        text: String,
        #[serde(default)]
        footer: Option<String>,
        #[serde(default)]
        links: Vec<TemplateLink>,
    },
    /// A voice or video call event shown in the chat.
    Call {
        video: bool,
        outgoing: bool,
        outcome: CallOutcome,
        #[serde(default)]
        seconds: Option<u32>,
    },
    /// "This message was deleted."
    Revoked,
    /// A line between messages that reports something that happened in the
    /// chat, such as a pin. It has no body to reply to, copy or forward.
    System {
        event: SystemEvent,
    },
    /// Unsupported content with a user-facing description.
    Unsupported {
        what: String,
    },
}

/// Something that happened in a chat and is shown as a line in the transcript.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemEvent {
    /// A message was pinned for everyone.
    Pinned,
    /// Disappearing messages were set to this many seconds; zero turns them off.
    Timer { seconds: u32 },
}

/// The timers WhatsApp offers: off, 24 hours, 7 days and 90 days.
pub const TIMER_CHOICES: [u32; 4] = [0, 86_400, 604_800, 7_776_000];

/// How a disappearing-messages duration reads, `0` being off.
pub fn timer_label(seconds: u32) -> String {
    match seconds {
        0 => gettext("Off"),
        86_400 => gettext("24 hours"),
        604_800 => gettext("7 days"),
        7_776_000 => gettext("90 days"),
        other => gettext("{seconds} seconds").replace("{seconds}", &other.to_string()),
    }
}

impl SystemEvent {
    pub fn icon(self) -> &'static str {
        match self {
            Self::Pinned => "view-pin-symbolic",
            Self::Timer { .. } => "preferences-system-time-symbolic",
        }
    }

    /// The line in the transcript. `actor` is the name of whoever did it, when
    /// it is known and was not us.
    pub fn line(self, from_me: bool, actor: Option<&str>) -> String {
        let actor = actor.map(str::trim).filter(|name| !name.is_empty());
        match (self, from_me, actor) {
            (Self::Pinned, true, _) => gettext("You pinned a message"),
            (Self::Pinned, false, Some(name)) => {
                gettext("{name} pinned a message").replace("{name}", name)
            }
            (Self::Timer { seconds: 0 }, true, _) => {
                gettext("You turned off disappearing messages")
            }
            (Self::Timer { seconds: 0 }, false, Some(name)) => {
                gettext("{name} turned off disappearing messages").replace("{name}", name)
            }
            (Self::Timer { seconds }, true, _) => {
                gettext("You set disappearing messages to {duration}")
                    .replace("{duration}", &timer_label(seconds))
            }
            (Self::Timer { seconds }, false, Some(name)) => {
                gettext("{name} set disappearing messages to {duration}")
                    .replace("{name}", name)
                    .replace("{duration}", &timer_label(seconds))
            }
            (_, false, None) => self.summary(),
        }
    }

    /// The one-line form for the chat list, notifications and quotes.
    pub fn summary(self) -> String {
        match self {
            Self::Pinned => gettext("Pinned a message"),
            Self::Timer { seconds: 0 } => gettext("Disappearing messages turned off"),
            Self::Timer { seconds } => gettext("Disappearing messages set to {duration}")
                .replace("{duration}", &timer_label(seconds)),
        }
    }
}

fn first_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|line| !line.is_empty())
}

/// A template button; `url` is always http or https.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TemplateLink {
    pub label: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuickReply {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ListSection {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub rows: Vec<ListRow>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ListRow {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
}

/// Poll information safe to send to the interface; encryption keys stay in the worker.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PollState {
    pub selectable: usize,
    pub quiz: bool,
    pub correct: Option<usize>,
    pub counts: Vec<usize>,
    pub selected: Vec<usize>,
    pub voters: usize,
    pub can_vote: bool,
    pub history_complete: bool,
    pub refresh_needed: bool,
    pub refreshing: bool,
    pub refresh_failed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PollDraft {
    pub question: String,
    pub options: Vec<String>,
    pub multiple: bool,
    pub correct: Option<usize>,
}

impl Default for PollDraft {
    fn default() -> Self {
        Self {
            question: String::new(),
            options: vec![String::new(); 2],
            multiple: true,
            correct: None,
        }
    }
}

impl PollDraft {
    pub fn validated(&self) -> Result<Self, &'static str> {
        let question = self.question.trim().to_owned();
        let options: Vec<String> = self
            .options
            .iter()
            .map(|option| option.trim().to_owned())
            .collect();
        if question.is_empty() || question.chars().count() > 255 {
            return Err("Enter a question of up to 255 characters.");
        }
        if !(2..=12).contains(&options.len())
            || options
                .iter()
                .any(|option| option.is_empty() || option.chars().count() > 100)
        {
            return Err("Add 2–12 answers, each with 1–100 characters.");
        }
        let mut unique = std::collections::HashSet::new();
        if options.iter().any(|option| !unique.insert(option)) {
            return Err("Each answer must be different.");
        }
        if self.correct.is_some_and(|index| index >= options.len()) {
            return Err("Choose a correct answer.");
        }
        Ok(Self {
            question,
            options,
            multiple: self.multiple,
            correct: self.correct,
        })
    }

    pub fn selectable(&self) -> usize {
        if self.multiple && self.correct.is_none() {
            self.options.len()
        } else {
            1
        }
    }
}

impl Content {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            preview: None,
        }
    }

    /// One line for the chat list, notifications and reply quotes. Every
    /// variant is listed so a new one cannot reach those places unnamed.
    pub fn summary(&self) -> String {
        match self {
            Self::Text { text, .. } => text.lines().next().unwrap_or_default().to_owned(),
            Self::Image { caption, .. } => with_caption(&gettext("Photo"), caption),
            Self::Video { caption, gif, .. } => {
                let label = if *gif {
                    gettext("GIF")
                } else {
                    gettext("Video")
                };
                with_caption(&label, caption)
            }
            Self::Audio {
                voice_note,
                seconds,
                ..
            } => {
                let label = if *voice_note {
                    gettext("Voice message")
                } else {
                    gettext("Audio")
                };
                match seconds {
                    Some(seconds) => format!("{label} ({})", crate::util::duration(*seconds)),
                    None => label,
                }
            }
            Self::Document { file_name, .. } => {
                gettext("Document: {name}").replace("{name}", file_name)
            }
            Self::Sticker { .. } => gettext("Sticker"),
            Self::Location { name, .. } => match name {
                Some(name) => gettext("Location: {name}").replace("{name}", name),
                None => gettext("Location"),
            },
            Self::Contact { display_name, .. } => {
                gettext("Contact: {name}").replace("{name}", display_name)
            }
            Self::Poll { question, .. } => {
                gettext("Poll: {question}").replace("{question}", question)
            }
            Self::Buttons { text, buttons, .. } => first_line(text)
                .or_else(|| buttons.first().map(|button| button.label.as_str()))
                .map_or_else(|| gettext("Buttons"), str::to_owned),
            Self::List {
                title, description, ..
            } => match first_line(title).or_else(|| description.as_deref().and_then(first_line)) {
                Some(line) => gettext("List: {title}").replace("{title}", line),
                None => gettext("List"),
            },
            Self::Template { text, links, .. } => first_line(text)
                .or_else(|| links.first().map(|link| link.label.as_str()))
                .map_or_else(Self::generic_summary, str::to_owned),
            Self::Call {
                video,
                outgoing,
                outcome,
                seconds,
            } => call::call_summary(*video, *outgoing, *outcome, *seconds),
            Self::Revoked => gettext("This message was deleted"),
            Self::System { event } => event.summary(),
            Self::Unsupported { what } => unsupported_summary(what),
        }
    }

    /// Stands in where a message has no content of its own to describe, such
    /// as a quote whose original was not delivered.
    pub fn generic_summary() -> String {
        gettext("Message")
    }

    pub fn answer(&self) -> Option<&str> {
        match self {
            Self::Buttons { answered, .. } | Self::List { answered, .. } => answered.as_deref(),
            _ => None,
        }
    }

    pub fn with_answer(&self, answer: Option<String>) -> Option<Self> {
        let mut content = self.clone();
        match &mut content {
            Self::Buttons { answered, .. } | Self::List { answered, .. } => *answered = answer,
            _ => return None,
        }
        Some(content)
    }

    /// Label and optional description of a button or list row by id.
    pub fn choice(&self, id: &str) -> Option<(&str, Option<&str>)> {
        match self {
            Self::Buttons { buttons, .. } => buttons
                .iter()
                .find(|button| button.id == id)
                .map(|button| (button.label.as_str(), None)),
            Self::List { sections, .. } => sections
                .iter()
                .flat_map(|section| &section.rows)
                .find(|row| row.id == id)
                .map(|row| (row.title.as_str(), row.description.as_deref())),
            _ => None,
        }
    }

    /// Every line of a buttons or list message, for copying: body, footer,
    /// and each button label or list row.
    pub fn interactive_lines(&self) -> Option<String> {
        let mut lines = Vec::new();
        match self {
            Self::Buttons {
                text,
                footer,
                buttons,
                ..
            } => {
                lines.push(text.trim().to_owned());
                lines.extend(footer.clone());
                lines.extend(buttons.iter().map(|button| format!("[{}]", button.label)));
            }
            Self::List {
                title,
                description,
                button,
                footer,
                sections,
                ..
            } => {
                lines.push(title.trim().to_owned());
                lines.extend(description.clone());
                for section in sections {
                    lines.extend(section.title.clone());
                    for row in &section.rows {
                        lines.push(match &row.description {
                            Some(detail) => format!("- {} ({detail})", row.title),
                            None => format!("- {}", row.title),
                        });
                    }
                }
                lines.extend(footer.clone());
                if !button.is_empty() {
                    lines.push(format!("[{button}]"));
                }
            }
            Self::Template {
                text,
                footer,
                links,
            } => {
                lines.push(text.trim().to_owned());
                lines.extend(footer.clone());
                lines.extend(
                    links
                        .iter()
                        .map(|link| format!("[{}] {}", link.label, link.url)),
                );
            }
            _ => return None,
        }
        lines.retain(|line| !line.trim().is_empty());
        Some(lines.join("\n"))
    }

    pub fn media(&self) -> Option<&Media> {
        match self {
            Self::Image { media, .. }
            | Self::Video { media, .. }
            | Self::Audio { media, .. }
            | Self::Document { media, .. }
            | Self::Sticker { media, .. } => Some(media),
            _ => None,
        }
    }

    /// Whether the sender marked this photo, video or voice message view once.
    pub fn view_once(&self) -> bool {
        matches!(
            self,
            Self::Image { .. } | Self::Video { .. } | Self::Audio { .. }
        ) && self.media().is_some_and(|media| media.view_once)
    }

    pub fn media_mut(&mut self) -> Option<&mut Media> {
        match self {
            Self::Image { media, .. }
            | Self::Video { media, .. }
            | Self::Audio { media, .. }
            | Self::Document { media, .. }
            | Self::Sticker { media, .. } => Some(media),
            _ => None,
        }
    }

    /// Sound attached to a sticker, if any.
    pub fn sticker_audio(&self) -> Option<&StickerSound> {
        match self {
            Self::Sticker { audio, .. } => audio.as_ref(),
            _ => None,
        }
    }

    /// Sound attached to a sticker, for downloads and playback state.
    pub fn sticker_audio_mut(&mut self) -> Option<&mut StickerSound> {
        match self {
            Self::Sticker { audio, .. } => audio.as_mut(),
            _ => None,
        }
    }

    /// Which automatic-download preference governs this content, if any.
    pub fn attachment_category(&self) -> Option<crate::settings::AttachmentCategory> {
        use crate::settings::AttachmentCategory;
        match self {
            Self::Image { .. } => Some(AttachmentCategory::Images),
            Self::Video { .. } => Some(AttachmentCategory::Videos),
            Self::Audio { .. } => Some(AttachmentCategory::Audio),
            Self::Document { .. } => Some(AttachmentCategory::Documents),
            Self::Sticker { .. } => Some(AttachmentCategory::Other),
            _ => None,
        }
    }
}

fn unsupported_summary(what: &str) -> String {
    match what {
        unsupported::ANIMATED_STICKER => gettext("Animated sticker"),
        unsupported::CALL => gettext("Call"),
        unsupported::EVENT => gettext("Event"),
        unsupported::GROUP_INVITE => gettext("Group invitation"),
        unsupported::INTERACTIVE => gettext("Interactive message"),
        unsupported::LIST => gettext("List message"),
        unsupported::PAYMENT => gettext("Payment"),
        unsupported::PRODUCT => gettext("Product"),
        unsupported::STICKER_PACK => gettext("Sticker pack"),
        unsupported::UNDECRYPTED => {
            gettext("Waiting for this message. Open WhatsApp on your phone")
        }
        unsupported::VIEW_ONCE => {
            gettext("View once message is not available here. Open WhatsApp on your phone")
        }
        _ => gettext("Unsupported message"),
    }
}

fn with_caption(label: &str, caption: &Option<String>) -> String {
    match caption
        .as_deref()
        .and_then(|caption| caption.lines().next())
    {
        Some(caption) if !caption.is_empty() => format!("{label}: {caption}"),
        _ => label.to_owned(),
    }
}

/// Attachment metadata, download state, and optional local file. Download keys
/// remain in the archive's raw message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Media {
    pub mime: String,
    pub size: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Decrypted downloaded file.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// Non-persisted download state.
    #[serde(skip)]
    pub state: MediaState,
    /// The sender meant this photo, video or voice message to be seen once.
    /// Omitted from the stored JSON when false, so ordinary media is unchanged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub view_once: bool,
}

/// The high definition copy WhatsApp sends alongside a standard photo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HdCopy {
    /// Message id of the copy; downloading it fetches the HD file.
    pub id: String,
    pub size: u64,
    pub downloaded: bool,
}

/// Sound attached to a sticker. The image stays in `Content::Sticker::media`;
/// this holds the separate audio download so a missing or failed sound never
/// breaks the picture itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StickerSound {
    pub media: Media,
    pub seconds: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum MediaState {
    #[default]
    Idle,
    Downloading,
    Failed(String),
}

/// Contact names from app-state sync and message push names.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Contact {
    pub id: String,
    pub full_name: Option<String>,
    pub push_name: Option<String>,
}

impl Contact {
    pub fn display_name(&self) -> Option<&str> {
        self.full_name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .or(self
                .push_name
                .as_deref()
                .filter(|name| !name.trim().is_empty()))
    }

    /// WhatsApp display name: address-book name or `~`-prefixed push name.
    pub fn label(&self) -> Option<String> {
        if let Some(name) = self
            .full_name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
        {
            return Some(name.to_owned());
        }
        self.push_name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .map(|name| format!("~{name}"))
    }
}

/// Imported sticker pack stored as a named WebP directory.
#[derive(Clone, Debug, PartialEq)]
pub struct StickerPack {
    pub name: String,
    pub dir: PathBuf,
    pub stickers: Vec<PathBuf>,
    /// Whether this pack was created locally (vs downloaded from WhatsApp).
    pub local: bool,
}

/// Actions queued by views and applied after drawing.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    CreatePoll {
        chat: ChatId,
        draft: PollDraft,
    },
    VotePoll {
        chat: ChatId,
        message: String,
        choices: Vec<usize>,
    },
    Download {
        chat: ChatId,
        message: String,
    },
    /// Plays or pauses a downloaded voice or audio message.
    PlayVoice {
        message: String,
        path: PathBuf,
    },
    /// Seeks to a fraction from 0 to 1 and starts playback.
    SeekVoice {
        message: String,
        path: PathBuf,
        fraction: f32,
    },
    /// Cycles voice playback speed between 1x, 1.5x, and 2x.
    CycleVoiceSpeed,
    /// Starts, cancels, or sends a voice recording.
    StartRecording,
    CancelRecording,
    SendRecording,
    OpenFile(PathBuf),
    /// Forwards an archived message to another chat.
    Forward {
        from_chat: ChatId,
        message: String,
        to_chat: ChatId,
    },
    /// Revokes an outgoing message for everyone.
    DeleteForEveryone {
        chat: ChatId,
        message: String,
    },
    DeleteForMe {
        chat: ChatId,
        message: String,
    },
    React {
        chat: ChatId,
        message: String,
        emoji: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polls_validate_trimmed_questions_and_distinct_bounded_answers() {
        let mut draft = PollDraft {
            question: " Lunch? ".into(),
            options: vec![" Pizza ".into(), "Pasta".into()],
            multiple: false,
            correct: None,
        };
        let valid = draft.validated().unwrap();
        assert_eq!(valid.question, "Lunch?");
        assert_eq!(valid.options, ["Pizza", "Pasta"]);
        assert_eq!(valid.selectable(), 1);
        draft.options[1] = "Pizza".into();
        assert!(draft.validated().is_err());
        draft.options[1].clear();
        assert!(draft.validated().is_err());
        draft.options = (0..13).map(|i| format!("Answer {i}")).collect();
        assert!(draft.validated().is_err());
        draft.options.pop();
        draft.multiple = true;
        assert_eq!(draft.validated().unwrap().selectable(), 12);
        draft.question = "🍕".repeat(256);
        assert!(draft.validated().is_err());
    }

    #[test]
    fn quiz_requires_an_existing_correct_answer_and_is_single_select() {
        let mut draft = PollDraft {
            question: "Question".into(),
            options: vec!["A".into(), "B".into()],
            multiple: true,
            correct: Some(1),
        };
        assert_eq!(draft.validated().unwrap().selectable(), 1);
        draft.correct = Some(2);
        assert!(draft.validated().is_err());
    }

    fn media() -> Media {
        Media {
            mime: "image/jpeg".into(),
            size: 1,
            width: None,
            height: None,
            path: None,
            state: MediaState::Idle,
            view_once: false,
        }
    }

    #[test]
    fn every_displayable_kind_has_its_own_summary() {
        let supported = [
            (Content::text("hello"), "hello"),
            (
                Content::Image {
                    caption: None,
                    media: media(),
                },
                "Photo",
            ),
            (
                Content::Video {
                    caption: None,
                    media: media(),
                    seconds: None,
                    gif: true,
                },
                "GIF",
            ),
            (
                Content::Audio {
                    media: media(),
                    seconds: None,
                    voice_note: false,
                    waveform: Vec::new(),
                },
                "Audio",
            ),
            (
                Content::Document {
                    media: media(),
                    file_name: "notes.pdf".into(),
                    caption: None,
                    pages: None,
                },
                "Document: notes.pdf",
            ),
            (
                Content::Sticker {
                    media: media(),
                    animated: true,
                    audio: None,
                },
                "Sticker",
            ),
            (
                Content::Location {
                    latitude: 1.0,
                    longitude: 2.0,
                    name: None,
                    address: None,
                },
                "Location",
            ),
            (
                Content::Contact {
                    display_name: "Ada".into(),
                    vcard: String::new(),
                },
                "Contact: Ada",
            ),
            (
                Content::Poll {
                    question: "Lunch?".into(),
                    options: Vec::new(),
                    state: PollState::default(),
                },
                "Poll: Lunch?",
            ),
            (
                Content::Buttons {
                    text: String::new(),
                    footer: None,
                    buttons: Vec::new(),
                    answered: None,
                },
                "Buttons",
            ),
            (
                Content::List {
                    title: String::new(),
                    description: None,
                    button: String::new(),
                    footer: None,
                    sections: Vec::new(),
                    answered: None,
                },
                "List",
            ),
            (
                Content::Template {
                    text: String::new(),
                    footer: None,
                    links: Vec::new(),
                },
                "Message",
            ),
            (Content::Revoked, "This message was deleted"),
        ];
        for (content, expected) in supported {
            assert_eq!(content.summary(), expected);
            assert!(!content.summary().contains("Unsupported"));
        }
    }

    #[test]
    fn unsupported_content_names_its_kind_when_it_is_known() {
        let summary = |what: &str| Content::Unsupported { what: what.into() }.summary();
        assert_eq!(summary(unsupported::ANIMATED_STICKER), "Animated sticker");
        assert_eq!(summary(unsupported::CALL), "Call");
        assert_eq!(summary(unsupported::EVENT), "Event");
        assert_eq!(summary(unsupported::GROUP_INVITE), "Group invitation");
        assert_eq!(summary(unsupported::INTERACTIVE), "Interactive message");
        assert_eq!(summary(unsupported::LIST), "List message");
        assert_eq!(summary(unsupported::PAYMENT), "Payment");
        assert_eq!(summary(unsupported::PRODUCT), "Product");
        assert_eq!(summary(unsupported::STICKER_PACK), "Sticker pack");
        assert_eq!(
            summary(unsupported::UNDECRYPTED),
            "Waiting for this message. Open WhatsApp on your phone"
        );
        assert_eq!(summary(unsupported::GENERIC), "Unsupported message");
        assert_eq!(summary(unsupported::UNREADABLE), "Unsupported message");
        assert_eq!(
            summary("a label from a newer version"),
            "Unsupported message"
        );
    }

    #[test]
    fn view_once_flag_is_stored_only_when_set_and_read_back() {
        let plain = Content::Image {
            caption: None,
            media: media(),
        };
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("view_once"));
        assert!(!plain.view_once());

        let mut once = plain.clone();
        once.media_mut().unwrap().view_once = true;
        let json = serde_json::to_string(&once).unwrap();
        assert!(json.contains("\"view_once\":true"));
        let back: Content = serde_json::from_str(&json).unwrap();
        assert!(back.view_once());
        // Rows written before the flag existed read back as ordinary media.
        let old: Content = serde_json::from_str(&serde_json::to_string(&plain).unwrap()).unwrap();
        assert!(!old.view_once());
        // The flag means nothing on a document.
        let mut document = Content::Document {
            media: media(),
            file_name: "f".into(),
            caption: None,
            pages: None,
        };
        document.media_mut().unwrap().view_once = true;
        assert!(!document.view_once());
        assert_eq!(once.summary(), plain.summary());
    }

    #[test]
    fn an_unavailable_view_once_message_has_its_own_summary() {
        let summary = Content::Unsupported {
            what: unsupported::VIEW_ONCE.into(),
        }
        .summary();
        assert!(summary.starts_with("View once message"));
        assert_ne!(summary, "Unsupported message");
    }

    #[test]
    fn kinds_come_from_the_server_part() {
        assert_eq!(ChatKind::from_id("1@s.whatsapp.net"), ChatKind::Direct);
        assert_eq!(ChatKind::from_id("1@lid"), ChatKind::Direct);
        assert_eq!(ChatKind::from_id("1-2@g.us"), ChatKind::Group);
        assert_eq!(ChatKind::from_id("1@newsletter"), ChatKind::Broadcast);
        assert!(is_channel_id("1@newsletter"));
        assert!(is_channel_id("newsletter"));
        assert!(!is_channel_id("status@broadcast"));
        assert!(!is_channel_id("1@notnewsletter"));
    }

    #[test]
    fn summaries_read_like_whatsapp() {
        assert_eq!(Content::text("hi\nthere").summary(), "hi");
        assert_eq!(
            Content::Image {
                caption: Some("look".into()),
                media: media()
            }
            .summary(),
            "Photo: look"
        );
        assert_eq!(
            Content::Image {
                caption: None,
                media: media()
            }
            .summary(),
            "Photo"
        );
        assert_eq!(
            Content::Audio {
                media: media(),
                seconds: Some(65),
                voice_note: true,
                waveform: Vec::new()
            }
            .summary(),
            "Voice message (1:05)"
        );
    }

    #[test]
    fn phones_only_come_from_phone_ids() {
        assert_eq!(
            phone_of("393331234567@s.whatsapp.net"),
            Some("393331234567")
        );
        assert_eq!(phone_of("12345@lid"), None);
        assert_eq!(phone_of("1-2@g.us"), None);
    }

    #[test]
    fn labels_mark_names_people_chose_themselves() {
        let saved = Contact {
            id: "1".into(),
            full_name: Some("Ada".into()),
            push_name: Some("ada l".into()),
        };
        assert_eq!(saved.label().as_deref(), Some("Ada"));
        let stranger = Contact {
            id: "2".into(),
            full_name: None,
            push_name: Some("Bob".into()),
        };
        assert_eq!(stranger.label().as_deref(), Some("~Bob"));
        assert_eq!(Contact::default().label(), None);
        let mut blank = Contact {
            full_name: Some(" \t ".into()),
            ..stranger
        };
        assert_eq!(blank.label().as_deref(), Some("~Bob"));
        assert_eq!(blank.display_name(), Some("Bob"));
        blank.push_name = Some(" \n ".into());
        assert_eq!(blank.label(), None);
        assert_eq!(blank.display_name(), None);
    }

    #[test]
    fn old_text_content_still_parses() {
        let old: Content = serde_json::from_str(r#"{"kind":"text","text":"hi"}"#).expect("parses");
        assert_eq!(old, Content::text("hi"));
    }

    #[test]
    fn content_survives_json() {
        let content = Content::Document {
            media: media(),
            file_name: "a.pdf".into(),
            caption: None,
            pages: Some(3),
        };
        let json = serde_json::to_string(&content).expect("serializes");
        let back: Content = serde_json::from_str(&json).expect("parses");
        assert_eq!(back, content);
    }
    #[test]
    fn interactive_content_summarises_and_copies_every_line() {
        let buttons = Content::Buttons {
            text: "\n Pick one\nsecond".into(),
            footer: Some("Footer".into()),
            buttons: vec![QuickReply {
                id: "a".into(),
                label: "Yes".into(),
            }],
            answered: None,
        };
        assert_eq!(buttons.summary(), "Pick one");
        assert_eq!(
            buttons.interactive_lines().as_deref(),
            Some("Pick one\nsecond\nFooter\n[Yes]")
        );
        let list = Content::List {
            title: String::new(),
            description: Some("Today".into()),
            button: "Open".into(),
            footer: None,
            sections: vec![ListSection {
                title: Some("Drinks".into()),
                rows: vec![ListRow {
                    id: "t".into(),
                    title: "Tea".into(),
                    description: Some("hot".into()),
                }],
            }],
            answered: None,
        };
        assert_eq!(list.summary(), "List: Today");
        assert_eq!(
            list.interactive_lines().as_deref(),
            Some("Today\nDrinks\n- Tea (hot)\n[Open]")
        );
        assert_eq!(Content::text("x").interactive_lines(), None);
        // Answer helpers.
        assert_eq!(buttons.choice("a"), Some(("Yes", None)));
        assert_eq!(list.choice("t"), Some(("Tea", Some("hot"))));
        assert_eq!(list.choice("a"), None);
        assert_eq!(Content::text("x").choice("a"), None);
        let answered = list.with_answer(Some("t".into())).expect("list");
        assert_eq!(answered.answer(), Some("t"));
        assert_eq!(answered.with_answer(None).expect("list").answer(), None);
        assert_eq!(Content::text("x").with_answer(Some("t".into())), None);
        // Saved rows keep decoding without the optional fields.
        let old: Content =
            serde_json::from_str(r#"{"kind":"buttons","text":"t"}"#).expect("parses");
        assert!(matches!(old, Content::Buttons { buttons, .. } if buttons.is_empty()));
    }
}
