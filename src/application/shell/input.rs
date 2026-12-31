use super::*;

pub(crate) type AppSender = runtime::Sender<Input>;

pub(super) fn dialog_action_callback(sender: &AppSender) -> dialogs::DialogActionCallback {
    let sender = sender.clone();
    std::rc::Rc::new(move |action| {
        sender.input(match action {
            dialogs::DialogAction::UnlinkConfirmed => Input::UnlinkConfirmed,
            dialogs::DialogAction::CreatePoll(draft) => Input::CreatePoll(draft),
            dialogs::DialogAction::StartChat { id, name } => Input::StartChat { id, name },
            dialogs::DialogAction::NewContact { phone, name } => Input::NewContact { phone, name },
            dialogs::DialogAction::InsertMentionId(id) => Input::InsertMentionId(id),
            dialogs::DialogAction::ForwardSelected(ids) => Input::ForwardSelected(ids),
            dialogs::DialogAction::SendSticker(path) => Input::SendSticker(path),
            dialogs::DialogAction::PreviewStickerSound(path) => Input::PreviewStickerSound(path),
            dialogs::DialogAction::RemoveSticker(path) => Input::RemoveSticker(path),
            dialogs::DialogAction::UnstarSticker(path) => Input::UnstarSticker(path),
            dialogs::DialogAction::ShowStarred(target) => Input::ShowStarred(target),
            dialogs::DialogAction::OpenStarred { target, id } => Input::OpenStarred { target, id },
            dialogs::DialogAction::SetDisappearing(target, seconds) => {
                Input::SetDisappearing(target, seconds)
            }
            dialogs::DialogAction::ShowFullAvatar(id, preview) => {
                Input::ShowFullAvatar(id, preview)
            }
        });
    })
}

#[derive(Debug)]
pub enum ChatFilterInput {
    Unread(bool),
    Pinned(bool),
    Muted(bool),
    Kind(crate::native_chat_list::ChatKindFilter),
}

/// What the chat list's context menu can do to one chat.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChatRowAction {
    Info,
    MarkRead(bool),
    Pin(bool),
    Mute(bool),
    Archive(bool),
    Close,
    CopyTranscript,
    Clear,
    Delete,
}

/// A conversation in the account that was displayed when the action began.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChatTarget {
    pub(super) account: crate::account::AccountId,
    pub(super) chat: String,
}

impl ChatTarget {
    pub(super) fn new(account: crate::account::AccountId, chat: impl Into<String>) -> Self {
        Self {
            account,
            chat: chat.into(),
        }
    }
}

/// What the status composer hands back when the user shares.
#[derive(Debug)]
pub enum StatusPost {
    Text {
        text: String,
        background: u32,
        audience: crate::model::status::StatusAudience,
    },
    Media {
        path: std::path::PathBuf,
        caption: Option<String>,
        video: bool,
        audience: crate::model::status::StatusAudience,
    },
}

#[derive(Debug)]
pub enum Input {
    WindowMapped,
    WindowActivated,
    /// The split view moved between the chat list and the conversation itself,
    /// as its back button does.
    SidebarShown(bool),
    StartBackend,
    BackendReady(crate::account::AccountId),
    SwitchAccount(crate::account::AccountId),
    AddAccount,
    ShowProfile,
    SaveProfile(crate::backend::ProfileEdit),
    CancelAddAccount,
    ConfirmRemoveAccount,
    SelectChat(crate::account::AccountId, String),
    ActivateChat(crate::account::AccountId, String, u64),
    HighlightChat(crate::account::AccountId, String, u64),
    ActivateArchived(crate::account::AccountId, u64),
    OpenChatId(String),
    OpenWhatsAppLink(String),
    OpenExternalWhatsAppLink(String),
    LinkLookupResponse(crate::account::AccountId, u64, String),
    LinkLookupTimedOut(crate::account::AccountId, u64),
    ShowSavedSharedLinks,
    OpenSavedSharedLink(crate::account::AccountId, String),
    RemoveSavedSharedLink(crate::account::AccountId, usize, String),
    SavedLinkDialogClosed,
    UnsavedLinkResponse(crate::account::AccountId, String, String),
    SharedLinkSaveTimedOut(crate::account::AccountId, u64),
    LinkTextResponse(crate::account::AccountId, String),
    ReviewLinkText,
    LinkRecipientChosen(crate::account::AccountId, String),
    LinkPickerClosed,
    OpenAccountChat(crate::account::AccountId, String),
    ScrollToRecentMessages,
    TranscriptAtEnd,
    LoadOlder(u64),
    SearchChats(String),
    FocusChatSearch,
    Filter(ChatFilterInput),
    FilterCustomList(crate::account::AccountId, Option<String>),
    ShowCalls(bool),
    /// Shows the status tab instead of chats or calls.
    ShowStatus(bool),
    /// Opens the thread viewer for one status sender.
    OpenStatus(String),
    /// Closes the status viewer and returns to the conversation.
    CloseStatusViewer,
    /// Plays the next sender when a thread finishes.
    NextStatusThread,
    /// Plays the sender above the open one, from the up arrow.
    PreviousStatusThread,
    /// Opens the dialog for posting a status update.
    NewStatus,
    /// Opens the status composer directly on the photo or video page.
    NewStatusMedia,
    /// Opens a channel from the Updates tab.
    OpenChannel(String),
    ShowFollowChannel,
    /// Looks up a channel from a pasted link or invite code.
    PreviewChannelInvite(String),
    ShowCreateChannel,
    ShowEditChannel(String),
    /// Creates a channel (`None`) or saves changes to an administered one.
    SubmitChannel(Option<String>, crate::backend::ChannelEdit),
    ChannelMenu(String, f64, f64),
    ShowChannelInfo(String),
    FollowChannel(String),
    ConfirmUnfollowChannel(String),
    UnfollowChannel(String),
    ConfirmDeleteChannel(String),
    DeleteChannel(String),
    SetChannelMuted(String, bool),
    SetChannelPinned(String, bool),
    /// Follows the channel previewed from a link.
    FollowOpenChannel,
    /// Posts a status update from the composer dialog.
    PostStatus(StatusPost),
    /// Picks who new status updates are shared with.
    SetStatusPrivacy(crate::model::status::StatusPrivacy),
    /// Reacts to the open status update with one emoji.
    ReactStatus {
        sender: String,
        id: String,
        emoji: String,
    },
    /// Replies to a status update with text in the sender's chat.
    ReplyStatus {
        sender: String,
        id: String,
        text: String,
    },
    /// Confirms deleting one of our posted status updates.
    DeleteStatus {
        sender: String,
        id: String,
    },
    /// Revokes one of our posted status updates for everyone.
    RevokeStatus {
        id: String,
    },
    /// Mutes or unmutes a sender's status updates across devices.
    MuteStatus {
        sender: String,
        muted: bool,
    },
    /// Marks one update viewed and tells its sender.
    MarkStatusViewed {
        sender: String,
        id: String,
    },
    /// Fetches a status photo or video into the media cache.
    FetchStatusMedia {
        sender: String,
        id: String,
    },
    SelectCall(usize),
    /// Replaces the main chat list with the archived chats.
    ShowArchivedChats,
    /// Returns from the archived chats to the main list.
    HideArchivedChats,
    OpenCallChat,
    CallBack,
    StartCall {
        video: bool,
    },
    CallAction(CallAction),
    ShowLiveCall,
    /// A button of a call's notification, for the account that owns the call.
    CallChoice(
        crate::account::AccountId,
        String,
        crate::native_notifications::CallChoice,
    ),
    CallTick,
    #[cfg(test)]
    TestCall(crate::model::call::CallSession),
    Reconnect,
    /// The computer woke from suspend: the connection may be dead.
    Resumed,
    /// The desktop reported its 12-hour or 24-hour clock setting.
    ClockFormatChanged(crate::util::ClockFormat),
    /// Resume refresh still showing after its time limit.
    ResumeSettled,
    SelectMessage(u32),
    ShowMessageMenu {
        id: String,
        x: f32,
        y: f32,
        selected_text: Option<String>,
    },
    OpenQuoted,
    OpenQuotedOf(String),
    /// Download the HD copies of these photos.
    DownloadHd(Vec<String>),
    ReplySelected,
    ReplyTo(ChatTarget, String),
    EditSelected,
    CancelReply,
    CancelEdit,
    DraftChanged(String),
    /// Gallery picks images and videos sent as media; Files sends anything
    /// as a document.
    PickAttachments {
        gallery: bool,
    },
    AttachmentsPicked {
        chat: String,
        paths: Vec<std::path::PathBuf>,
        documents: bool,
    },
    ClearAttachments,
    RemoveAttachment(std::path::PathBuf),
    SetSendHd(bool),
    SendText {
        text: String,
        link_preview: Option<crate::model::LinkPreview>,
    },
    CopyTranscript,
    ActivateVoice,
    CycleVoiceSpeed,
    SeekVoice(f64),
    AudioControl {
        id: String,
        intent: crate::native_voice::VoiceIntent,
    },
    AudioWaveformReady {
        chat: String,
        id: String,
        bars: Option<Vec<u8>>,
    },
    ActivateSelectedAttachment,
    ReactSelected(String),
    ReactTo {
        id: String,
        emoji: String,
    },
    CopySelectedText,
    CopySelectedImage,
    CloseMediaViewer,
    ShowForward,
    ForwardSelected(Vec<String>),
    StartSelection,
    CancelSelection,
    EscapePressed,
    CloseChat,
    ToggleSelectedStar,
    /// Keeps the selected disappearing message, or lets it run out again.
    ToggleSelectedKeep,
    /// Fetches the full-size picture of a chat and shows it.
    ShowFullAvatar(String, chat_info::AvatarPreview),
    /// Opens the context menu of the pointed or keyboard-focused chat.
    ChatRowMenu {
        target: ChatTarget,
        x: f64,
        y: f64,
    },
    /// An entry of that menu, for the chat it was opened on.
    ChatRowAction(ChatTarget, ChatRowAction),
    ReviewArchiveUncertainty(ChatTarget, String),
    AcknowledgeArchiveUncertainty(ChatTarget, String),
    /// The "Add to list" entry of that menu, with the id of the chosen list.
    AddChatToList {
        target: ChatTarget,
        list: String,
        list_name: String,
    },
    /// The checked entry of that submenu: takes the chat out of that list.
    RemoveChatFromList {
        target: ChatTarget,
        list: String,
        list_name: String,
    },
    /// The "New list…" entry of the chat menu: creates a list and adds the chat.
    NewListForChat(ChatTarget),
    ListNameAction(
        gtk::glib::SendWeakRef<adw::Dialog>,
        list_name_dialog::ListNameAction,
    ),
    ListBatchEvent(
        crate::account::AccountId,
        u64,
        list_batch_flow::BatchPhase,
        Option<crate::backend::ListBatchResult>,
    ),
    ListResultsAction(
        crate::account::AccountId,
        gtk::glib::SendWeakRef<gtk::Widget>,
        list_manager::ListResultsAction,
    ),
    OpenListManager(
        crate::account::AccountId,
        gtk::glib::SendWeakRef<gtk::MenuButton>,
    ),
    OpenProfileListManager(
        crate::account::AccountId,
        gtk::glib::SendWeakRef<adw::Dialog>,
        gtk::glib::SendWeakRef<gtk::Widget>,
    ),
    NewListFromFilters(
        crate::account::AccountId,
        gtk::glib::SendWeakRef<gtk::MenuButton>,
    ),
    ListManagerAction(
        gtk::glib::SendWeakRef<adw::Dialog>,
        list_manager::ListManagerAction,
    ),
    /// Pins the selected message for this many seconds.
    PinSelected(u32),
    UnpinSelected,
    JumpToPinned,
    /// Changes the dialog's chat timer; 0 turns it off.
    SetDisappearing(ChatTarget, u32),
    ShowStarred(ChatTarget),
    OpenStarred {
        target: ChatTarget,
        id: String,
    },
    DeleteSelected(bool),
    /// Asks to clear the open chat's messages, with a confirmation dialog.
    ClearSelectedChat,
    /// The clear was confirmed; sends `Command::ClearChat`.
    ConfirmClearChat(ChatTarget),
    /// Asks to delete the open chat entirely, with a confirmation dialog.
    DeleteSelectedChat,
    /// The delete was confirmed; sends `Command::DeleteChat`.
    ConfirmDeleteChat(ChatTarget),
    ConfirmRowChatDeletion(ChatTarget, bool),
    VoteOption(usize),
    CreatePoll(crate::model::PollDraft),
    Recording(crate::native_voice::RecordingIntent),
    PollVoice,
    ShowStickerPicker,
    ShowPollCreator,
    ShowContactPicker,
    ImportContact(contact_sharing::ShareTarget),
    ContactFileReady {
        target: contact_sharing::ShareTarget,
        result: Result<Vec<crate::contact_cards::ContactCard>, String>,
    },
    SendContact {
        target: contact_sharing::ShareTarget,
        contact: crate::contact_cards::ContactCard,
    },
    ContactActionFinished(Result<(), String>),
    SendSticker(std::path::PathBuf),
    PreviewStickerSound(std::path::PathBuf),
    StopStickerPreview,
    RemoveSticker(std::path::PathBuf),
    UnstarSticker(std::path::PathBuf),
    ClearTyping(String),
    StopComposing(String),
    InsertEmoji(String),
    InsertMention,
    InsertMentionId(String),
    SelectMention(crate::native_composer::MentionCandidate),
    PasteClipboardImage,
    AttachDropped(Vec<std::path::PathBuf>),
    ClipboardImageReady {
        chat: String,
        pixels: ClipboardPixels,
    },
    PortalActionFinished(String),
    OpenSelectedUri,
    PortalUriFinished(bool),
    ShowSelectedInFolder,
    SaveSelectedAttachment,
    SaveAttachmentFinished(bool),
    ToggleSelectedPin,
    MarkSelectedUnread,
    ToggleSelectedArchive,
    /// Flips this chat's archive state; archiving is confirmed first.
    SetChatArchived(ChatTarget, bool),
    SetRowChatArchived(ChatTarget, bool),
    ToggleSelectedMute,
    Close,
    Quit,
    ShutdownComplete,
    MediaAction(crate::native_media::NativeMediaAction),
    AccountMediaAction(
        crate::account::AccountId,
        crate::native_media::NativeMediaAction,
    ),
    ShowPreferences,
    OpenThemesFolder,
    ThemesFolderPrepared(bool),
    ThemesFolderFinished(bool),
    /// User activated the Storage preferences' folder picker.
    ChooseDownloadDirectory,
    /// A new download folder was chosen, or "Restore default location" was
    /// activated (`None`). Not sent when the picker was cancelled.
    DownloadDirectoryChosen(Option<std::path::PathBuf>),
    SplitCollapsed(bool),
    ApplyPreferences,
    /// A per-account setting changed in the profile dialog.
    ApplyAccountSetting(crate::native_preferences::PreferenceChange),
    ShowAbout,
    ShowShortcuts,
    ConfirmDelete(bool),
    UnlinkConfirmed,
    ShowChatInfo,
    ShowNewChat,
    Tray(crate::native_tray::TrayRequest),
    /// The window was shown or hidden outside the tray; `update` resyncs it.
    WindowVisibilityChanged,
    /// Focus, the screensaver, or use after inactivity can change your online
    /// status; `update` reports it.
    PresenceChanged,
    /// The wake-up scheduled for this time arrived.
    PresenceDue(std::time::Instant),
    /// Opens the chat with a contact picked in New Chat, creating it if new.
    StartChat {
        id: String,
        name: String,
    },
    PairWithPhone(String),
    TogglePhoneLinking,
    CopyPairCode,
    CopyLogs,
    ReportIssue,
    ReportIssueFinished(bool),
    CopyCode(String),
    FlushChats,
    NewContact {
        phone: String,
        name: Option<String>,
    },
}
