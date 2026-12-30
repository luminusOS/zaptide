//! Native GTK4 and libadwaita shell: link page, chat list, and conversation.

#[path = "application/shell/account_switcher.rs"]
mod account_switcher;
#[path = "application/shell/accounts.rs"]
mod accounts;
#[path = "application/shell/actions.rs"]
mod actions;
#[path = "application/chat/albums.rs"]
mod albums;
#[path = "application/media/attachment_helpers.rs"]
mod attachment_helpers;
#[path = "application/media/audio.rs"]
mod audio;
#[path = "application/chat/bubbles.rs"]
mod bubbles;
mod calls;
#[path = "application/status/channels.rs"]
mod channels;
#[path = "application/chat/info.rs"]
mod chat_info;
#[path = "application/chat/row.rs"]
mod chat_row;
#[path = "application/chat/row_menu.rs"]
mod chat_row_menu;
#[path = "application/chat/chats.rs"]
mod chats;
#[path = "application/shell/clock_format.rs"]
mod clock_format;
#[path = "application/shell/components.rs"]
mod components;
mod composer;
#[path = "application/dialogs/contact_sharing.rs"]
mod contact_sharing;
#[path = "application/chat/conversation.rs"]
mod conversation;
#[cfg(feature = "demo")]
#[path = "application/dialogs/demo.rs"]
mod demo;
#[path = "application/dialogs/dialogs.rs"]
mod dialogs;
mod dispatch;
#[path = "application/media/document_safety.rs"]
mod document_safety;
#[path = "application/media/hd.rs"]
mod hd;
#[path = "application/dialogs/helpers.rs"]
mod helpers;
#[path = "application/media/icons.rs"]
mod icons;
#[path = "application/shell/input.rs"]
mod input;
#[path = "application/shell/launch.rs"]
mod launch;
#[path = "application/shell/lifecycle.rs"]
mod lifecycle;
#[path = "application/shell/link_page.rs"]
mod link_page;
#[path = "application/dialogs/linking.rs"]
mod linking;
#[path = "application/lists/batch_flow.rs"]
mod list_batch_flow;
#[path = "application/lists/color_picker.rs"]
mod list_color_picker;
#[path = "application/lists/manager.rs"]
mod list_manager;
#[path = "application/lists/members_picker.rs"]
mod list_members_picker;
#[path = "application/lists/menu_check.rs"]
mod list_menu_check;
#[path = "application/lists/name_dialog.rs"]
mod list_name_dialog;
#[path = "application/shell/list_view.rs"]
pub(crate) mod list_view;
#[path = "application/lists/lists.rs"]
mod lists;
#[path = "application/chat/message_menu.rs"]
mod message_menu;
#[path = "application/shell/motion.rs"]
mod motion;
#[path = "application/chat/pins.rs"]
mod pins;
#[path = "application/dialogs/preferences.rs"]
mod preferences;
#[path = "application/chat/presence.rs"]
mod presence;
#[path = "application/shell/presentation.rs"]
mod presentation;
#[path = "application/dialogs/profile.rs"]
mod profile_dialog;
#[path = "application/chat/reaction_drawer.rs"]
mod reaction_drawer;
#[path = "application/shell/resume.rs"]
mod resume;
mod rows;
#[path = "application/shell/runtime.rs"]
pub(crate) mod runtime;
#[path = "application/chat/selection.rs"]
mod selection;
#[path = "application/shell/sidebar.rs"]
mod sidebar;
#[path = "application/shell/sidebar_coordinates.rs"]
mod sidebar_coordinates;
#[path = "application/chat/stars.rs"]
mod stars;
#[path = "application/shell/state.rs"]
mod state;
#[path = "application/status/status.rs"]
mod status;
#[path = "application/status/composer.rs"]
mod status_composer;
#[path = "application/status/editor.rs"]
mod status_editor;
#[path = "application/status/privacy.rs"]
mod status_privacy;
#[path = "application/status/tab.rs"]
mod status_tab;
#[path = "application/status/viewer.rs"]
mod status_viewer;
#[path = "application/media/sticker_picker.rs"]
mod sticker_picker;
#[path = "application/dialogs/storage_preferences.rs"]
mod storage_preferences;
#[path = "application/chat/swipe_reply.rs"]
mod swipe_reply;
#[path = "application/dialogs/themes.rs"]
mod themes;
#[path = "application/chat/transcript_batch.rs"]
mod transcript_batch;
#[path = "application/shell/transcript_view.rs"]
mod transcript_view;
#[path = "application/media/uploads.rs"]
mod uploads;
#[path = "application/dialogs/whatsapp_link.rs"]
mod whatsapp_link;
#[path = "application/shell/window.rs"]
mod window;

use crate::i18n::gettext;

const MIN_WIDTH: i32 = 360;
const MIN_HEIGHT: i32 = 290;
const MIN_MAXIMIZED_WIDTH: i32 = 320;
const MIN_MAXIMIZED_HEIGHT: i32 = 90;
const TYPING_ONLY_HEIGHT: i32 = 160;
use actions::*;
use albums::{AlbumRole, album_roles};
use bubbles::*;
use calls::CallAction;
use composer::{ComposerState, ComposerView, ComposerViewInit, ComposerViewOutput};
use dialogs::{attach_tile, show_archive_confirmation, show_remove_account_confirmation};
use dialogs::{show_forward_dialog, show_mention_dialog, show_new_chat_dialog, show_poll_dialog};
use helpers::*;
use icons::*;
use input::dialog_action_callback;
#[cfg(test)]
use launch::{
    AppHandle, TEST_BACKEND, install_activate_handler, install_link_open_handler, test_app,
};
use lifecycle::{
    add_window_toast, apply_theme, install_list_theme_classes, older_history_button,
    set_older_button_available, show_toast,
};
use link_page::{LinkPage, LinkPageInit, LinkPageOutput, LinkPageState};
use linking::{connection_banner_title, link_page, qr_texture};
use list_view::TypedListView;
use message_menu::message_menu_position;
use motion::*;
use presentation::*;
use sidebar::{Sidebar, SidebarInit, SidebarOutput, SidebarState};
use state::*;
use sticker_picker::sticker_picker_content;
use transcript_view::{TranscriptState, TranscriptView, TranscriptViewInit, TranscriptViewOutput};
use window::ZapTideWindow;

pub(super) use input::AppSender;
pub use input::{ChatFilterInput, ChatRowAction, ChatTarget, Input, StatusPost};
pub(crate) use launch::show_window;
pub use launch::{Init, run};
pub use state::ClipboardPixels;

use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;

use crate::{
    backend::{Backend, Event, LinkStatus},
    event_drain::drain_backend_events,
    glib_notifier::GlibEventDrain,
    message_window::{ACTIVE_MESSAGE_LIMIT, trim_message_window},
    notifier::EventNotifier,
    paths::AppDirs,
};

pub struct NativeApplication {
    app: adw::Application,
    shell: ZapTideWindow,
    window: adw::ApplicationWindow,
    backend: Option<Backend>,
    notifications: crate::native_notifications::NativeNotifications,
    /// One throttle for every account and chat.
    notification_sound: crate::notification_sound::NotificationSound,
    notifier: EventNotifier,
    /// The active account's event drain; hidden accounts keep their own.
    active_drain: Option<GlibEventDrain>,
    /// Linked accounts that are not on screen.
    accounts: std::collections::HashMap<crate::account::AccountId, accounts::AccountSession>,
    active_account: crate::account::AccountId,
    active_dirs: AppDirs,
    base_dirs: AppDirs,
    registry: crate::account::Registry,
    /// The single-account files could not move into their folder yet.
    legacy_layout: bool,
    account_switcher: account_switcher::AccountSwitcher,
    /// The same, on the link page of an account that cannot be used.
    link_switcher: account_switcher::AccountSwitcher,
    /// An account being linked, and the one to return to if it is cancelled.
    pending_account: Option<(crate::account::AccountId, crate::account::AccountId)>,
    /// The account whose removal waits for its logout.
    removing: Option<crate::account::AccountId>,
    shutdown_started: bool,
    chats: TypedListView<ChatRow, gtk::SingleSelection>,
    chat_projection: crate::native_chat_list::ChatListProjection,
    chat_filters: crate::native_chat_list::ChatListFilters,
    custom_lists: Option<Vec<crate::model::CustomChatList>>,
    lists_updating: bool,
    list_manager: Option<list_manager::ListManager>,
    list_name_dialog: Option<list_name_dialog::ListNameDialog>,
    list_batch_next: u64,
    list_batch_pending: std::collections::HashMap<u64, list_batch_flow::PendingBatch>,
    list_batch_completed:
        crate::model::batch_chat_results::CompletedBatchResults<crate::account::AccountId>,
    /// The name of the list a creation request is waiting on.
    list_creating: Option<String>,
    list_change_toast: Option<adw::Toast>,
    selected_custom_list: Option<String>,
    /// The main list as it was left for the archived chats.
    main_list: Option<chats::MainListContext>,
    /// Anchors the main list where it was left once its rows are back.
    main_list_scroll: Option<sidebar_coordinates::SavedScroll>,
    /// Row ids of the list, led by `ARCHIVED_ENTRY_ID` when that row is shown.
    chat_ids: Vec<String>,
    chat_targets: std::rc::Rc<std::cell::RefCell<chats::ChatTargets>>,
    chat_snapshots: Vec<std::rc::Rc<crate::model::Chat>>,
    contacts: std::collections::HashMap<String, crate::model::Contact>,
    /// Ids the account saved as contacts.
    address_book: std::collections::HashSet<String>,
    contact_share_generation: u64,
    /// Header menu for the open chat, relabelled by `sync_chat_menu`.
    chat_menu: gtk::gio::Menu,
    chat_row_menu: gtk::glib::WeakRef<gtk::PopoverMenu>,
    chat_row_menu_target: std::cell::RefCell<Option<ChatTarget>>,
    /// (group, channel, pinned, muted, archived, in the archived list) the chat menu
    /// was last labelled for.
    chat_menu_state: Option<(bool, bool, bool, bool, bool, bool)>,
    tray: Option<crate::native_tray::TrayHandle>,
    tray_state: crate::native_tray::TrayState,
    /// Whether a tray host shows the icon, so closing can hide the window.
    tray_shown: bool,
    presence_watch: presence::PresenceWatch,
    avatars: std::collections::HashMap<String, std::path::PathBuf>,
    avatar_requests: std::collections::HashSet<String>,
    /// Who is typing per chat: display name and sender ID.
    typing: std::collections::HashMap<String, (String, String)>,
    typing_until: std::collections::HashMap<String, std::time::Instant>,
    composing_until: std::collections::HashMap<String, std::time::Instant>,
    presence: std::collections::HashMap<String, (bool, Option<i64>)>,
    messages: TypedListView<MessageRow, gtk::NoSelection>,
    qr_texture: Option<gtk::gdk::Texture>,
    link_page: LinkPage,
    transcript_view: TranscriptView,
    composer_view: ComposerView,
    history_complete: bool,
    loading_older: bool,
    transcript_requests: TranscriptRequests,
    open_chat: OpenChatState,
    pending_quote_navigation: Option<(String, String)>,
    /// The jump to a starred message still has to load older history.
    jump_needs_history: bool,
    /// Starred messages of the open chat.
    starred: std::collections::HashSet<String>,
    pointer_sender: AppSender,
    audio: AudioState,
    chat_info: chat_info::ChatInfoState,
    message_target: Option<String>,
    message_target_selection: Option<String>,
    /// Unread count when the chat was opened, until the first page pins it
    /// to `unread_marker`, so live arrivals never move the "Unread" line.
    opened_unread: usize,
    unread_marker: Option<String>,
    recent_messages_pending: usize,
    /// Messages picked for a batch forward, oldest first; `None` outside
    /// selection mode.
    message_selection: Option<Vec<String>>,
    message_menu: gtk::PopoverMenu,
    poll_choice: usize,
    sticker_packs: Vec<crate::model::StickerPack>,
    recent_stickers: Vec<std::path::PathBuf>,
    favorite_stickers: Vec<std::path::PathBuf>,
    /// Stickers the phone marked as favorites, synced over app state.
    phone_favorite_stickers: Vec<std::path::PathBuf>,
    draft: String,
    drafts: std::collections::HashMap<String, String>,
    pending_link_texts: std::collections::VecDeque<(crate::account::AccountId, String, String)>,
    link_text_dialog_open: bool,
    pending_link_recipients: std::collections::VecDeque<(crate::account::AccountId, String)>,
    link_picker_open: bool,
    link_lookup_sequence: u64,
    link_lookup: Option<(u64, crate::account::AccountId, String, Option<String>)>,
    link_lookup_inflight: bool,
    saved_link_dialog_open: bool,
    link_ready_accounts: std::collections::HashSet<crate::account::AccountId>,
    waiting_shared_links: std::collections::VecDeque<(crate::account::AccountId, String)>,
    waiting_unsaved_shared_links: std::collections::VecDeque<(crate::account::AccountId, String)>,
    shared_link_saves_inflight: Vec<(crate::account::AccountId, String, u64)>,
    shared_link_save_sequence: u64,
    unsaved_link_dialog_open: bool,
    composer: crate::native_composer::NativeComposerState,
    composer_buffer: gtk::TextBuffer,
    /// The open sticker picker and its page stack, refreshed as lists arrive.
    sticker_picker: Option<(gtk::Popover, gtk::Stack)>,
    pending_composer_request: Option<crate::native_composer::ComposerRequest>,
    pending_attachments: std::collections::HashMap<String, Vec<std::path::PathBuf>>,
    /// Staged paths picked through Files, sent as documents. The last pick of
    /// a path wins, so it survives a failed send and re-queue.
    document_attachments: std::collections::HashSet<(String, std::path::PathBuf)>,
    pending_clipboard_images: std::collections::HashMap<String, ClipboardPixels>,
    pending_send: Option<PendingSend>,
    /// Chats whose staged photos and videos go out in HD.
    send_standard: std::collections::HashSet<String>,
    /// Files still being prepared and uploaded, shown below their chat.
    uploads: Vec<uploads::Upload>,
    account_receipts_off: bool,
    link: LinkStatus,
    account_known: bool,
    syncing: bool,
    /// Reconnecting after a suspend, until the link is back.
    resuming: bool,
    /// The link left `Connected` since the resume began.
    resume_dropped: bool,
    theme_catalog: crate::theme::custom::Catalog,
    link_page_title: String,
    status: String,
    settings: crate::settings::Settings,
    settings_path: std::path::PathBuf,
    portals: crate::native_portals::NativePortals,
    portal_requests: std::rc::Rc<
        std::cell::RefCell<std::collections::HashSet<crate::native_portals::RequestId>>,
    >,
    preferences: Option<crate::native_preferences::NativePreferencesDialog>,
    profile_dialog: Option<profile_dialog::ProfileDialog>,
    sidebar: Sidebar,
    calls: calls::CallsUi,
    status_ui: status::StatusUi,
    channel_ui: channels::ChannelUi,
    status_threads: Vec<crate::model::status::StatusThread>,
    status_privacy: crate::model::status::StatusPrivacy,
    /// Status senders whose picture was already requested, so a contact
    /// without one is not asked again on every snapshot.
    status_avatar_asked: std::collections::HashSet<String>,
    /// Sender order captured when a viewer opens, for continuing down the row.
    status_playback: Vec<String>,
    /// Status media already requested, keyed by sender and update id.
    status_downloads: std::collections::HashSet<(String, String)>,
    /// The open status viewer, replacing the conversation while it plays.
    status_viewer: Option<std::rc::Rc<status_viewer::StatusViewer>>,
    status_viewer_host: gtk::Box,
    media_viewer: Option<crate::native_media_widgets::viewer::MediaViewer>,
    media_viewer_messages: Vec<String>,
    media_viewer_host: gtk::Box,
    sidebar_visible: bool,
    split_view: Option<adw::NavigationSplitView>,
    split_show_content_handler: Option<gtk::glib::SignalHandlerId>,
    phone_linking: bool,
    /// Chat snapshots changed since the list widget was last rebuilt.
    chats_dirty: bool,
    search_resets: u64,
    chats_flush_scheduled: bool,
    zoom_provider: gtk::CssProvider,
    custom_theme_provider: gtk::CssProvider,
    enter_sends: std::rc::Rc<std::cell::Cell<bool>>,
}

impl NativeApplication {
    fn update(&mut self, input: Input, sender: AppSender) {
        let draft_empty_before = match &input {
            Input::DraftChanged(text) => {
                Some((self.draft.trim().is_empty(), text.trim().is_empty()))
            }
            _ => None,
        };
        let draft_changed = matches!(&input, Input::DraftChanged(_));
        let listing = self.sidebar_visible;
        self.handle_input(input, sender.clone());
        if listing && !self.sidebar_visible {
            keep_keyboard_closed(&self.window);
        }
        self.sync_presence(&sender);
        if draft_changed {
            self.sync_composer_view();
        } else {
            self.sync_window();
            self.sync_components(draft_empty_before);
        }
        self.sync_chat_menu();
        self.sync_tray();
    }

    fn conversation_title(&self) -> String {
        if self.open_chat.active_chat.is_none() {
            return String::new();
        }
        self.selected_chat()
            .map_or_else(|| "Conversation".into(), |chat| chat.name.clone())
    }

    fn conversation_avatar(&self) -> Option<gtk::gdk::Texture> {
        dialogs::cached_avatar(&self.avatars, self.open_chat.active_chat.as_ref()?)
    }

    fn header_subtitle(&self) -> String {
        let Some(chat) = &self.open_chat.active_chat else {
            return String::new();
        };
        if let Some(channel) = self.selected_chat().filter(|known| known.is_channel()) {
            return channels::channel_summary(channel);
        }
        if let Some((name, _)) = self.typing.get(chat) {
            return gettext("{name} is typing…").replace("{name}", name);
        }
        match self.presence.get(chat) {
            Some((true, _)) => gettext("Online"),
            Some((false, Some(at))) => {
                gettext("Last seen {when}").replace("{when}", &crate::util::moment_stamp(*at))
            }
            _ => String::new(),
        }
    }

    fn typing_label(&self) -> String {
        self.open_chat
            .active_chat
            .as_ref()
            .and_then(|chat| self.typing.get(chat))
            .map(|(name, _)| gettext("{name} is typing").replace("{name}", name))
            .unwrap_or_else(|| gettext("Participant is typing"))
    }

    fn typing_name(&self) -> String {
        self.open_chat
            .active_chat
            .as_ref()
            .and_then(|chat| self.typing.get(chat))
            .map(|(name, _)| name.clone())
            .unwrap_or_default()
    }

    fn typing_avatar(&self) -> Option<gtk::gdk::Texture> {
        let (_, sender) = self.typing.get(self.open_chat.active_chat.as_ref()?)?;
        dialogs::cached_texture(self.avatars.get(sender)?)
    }

    fn focus_composer(&self) {
        self.sync_window();
        self.sync_composer_view();
        self.composer_view.focus_text_view();
    }

    fn offer_composer(&self) {
        if !on_phone(&self.window) {
            self.focus_composer();
        }
    }

    fn cancel_portal_requests(&mut self) {
        let ids: Vec<_> = self.portal_requests.borrow_mut().drain().collect();
        for id in ids {
            self.portals.cancel(id);
        }
    }

    fn participant_label(&self, id: &str, index: usize) -> String {
        let name = self
            .contacts
            .get(id)
            .and_then(crate::model::Contact::display_name)
            .map(str::to_owned)
            .or_else(|| crate::model::phone_of(id).map(crate::util::phone))
            .unwrap_or_else(|| id.split('@').next().unwrap_or_default().to_owned());
        if name.is_empty() {
            format!("Participant {}", index + 1)
        } else {
            name
        }
    }

    fn recording_active(&self) -> bool {
        self.audio.media.is_recording()
    }

    fn recording_time(&self) -> String {
        self.audio
            .media
            .recording_elapsed()
            .map(|elapsed| crate::util::duration(elapsed.as_secs().min(u64::from(u32::MAX)) as u32))
            .unwrap_or_default()
    }

    /// Opacity of the record dot; it pulses once a second.
    fn recording_blink(&self) -> f64 {
        match self.audio.media.recording_elapsed() {
            Some(elapsed) if elapsed.subsec_millis() >= 500 => 0.3,
            _ => 1.0,
        }
    }

    fn can_send_voice(&self) -> bool {
        !self.recording_active()
            && self.pending_send.is_none()
            && !self.audio.voice_send_pending
            && self
                .open_chat
                .active_chat
                .as_deref()
                .and_then(|id| self.chat_snapshots.iter().find(|chat| chat.id == id))
                .is_some_and(|chat| chat.can_send() && !chat.is_channel())
    }
}

#[cfg(test)]
#[path = "application/tests/unit.rs"]
mod tests;

#[cfg(test)]
#[path = "application/tests/sidebar_sections.rs"]
mod sidebar_sections_tests;

#[cfg(test)]
#[path = "application/tests/media_viewer.rs"]
mod media_viewer_tests;

#[cfg(test)]
#[path = "application/sidebar_runtime_tests.rs"]
mod sidebar_runtime_tests;

#[cfg(test)]
#[path = "application/tests/history_runtime.rs"]
mod history_runtime_tests;

#[cfg(test)]
#[path = "application/tests/viewer_runtime.rs"]
mod viewer_runtime_tests;

#[cfg(test)]
#[path = "application/tests/avatar_preview.rs"]
mod avatar_preview_tests;

#[cfg(test)]
#[path = "application/tests/poll_runtime.rs"]
mod poll_runtime_tests;
