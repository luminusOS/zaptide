use super::*;

pub struct Init {
    pub dirs: AppDirs,
}

#[cfg(test)]
thread_local! {
    pub(super) static TEST_BACKEND: std::cell::RefCell<Option<Backend>> =
        const { std::cell::RefCell::new(None) };
}

/// Owns a running [`NativeApplication`] and its main-loop dispatch task.
pub(super) struct AppHandle {
    #[cfg(test)]
    window: ZapTideWindow,
    #[cfg(test)]
    model: std::rc::Rc<std::cell::RefCell<NativeApplication>>,
    #[cfg(test)]
    sender: AppSender,
    task: gtk::glib::JoinHandle<()>,
    clock_format: gtk::glib::JoinHandle<()>,
}

impl Drop for AppHandle {
    fn drop(&mut self) {
        self.task.abort();
        self.clock_format.abort();
    }
}

impl AppHandle {
    #[cfg(test)]
    pub(super) fn window(&self) -> &ZapTideWindow {
        &self.window
    }

    #[cfg(test)]
    pub(super) fn widget(&self) -> &adw::ApplicationWindow {
        self.window.upcast_ref()
    }

    #[cfg(test)]
    pub(super) fn emit(&self, input: Input) {
        self.sender.input(input);
    }

    #[cfg(test)]
    pub(super) fn sender(&self) -> &AppSender {
        &self.sender
    }

    #[cfg(test)]
    pub(super) fn model(&self) -> std::cell::Ref<'_, NativeApplication> {
        self.model.borrow()
    }

    #[cfg(test)]
    pub(super) fn state(&self) -> AppStateAccessor<'_> {
        AppStateAccessor { model: &self.model }
    }
}

#[cfg(test)]
pub(super) struct AppStateAccessor<'a> {
    model: &'a std::cell::RefCell<NativeApplication>,
}

#[cfg(test)]
impl<'a> AppStateAccessor<'a> {
    pub(super) fn get_mut(&self) -> AppStateGuard<'a> {
        AppStateGuard {
            model: self.model.borrow_mut(),
        }
    }
}

#[cfg(test)]
pub(super) struct AppStateGuard<'a> {
    pub(super) model: std::cell::RefMut<'a, NativeApplication>,
}

#[cfg(test)]
impl Drop for AppStateGuard<'_> {
    fn drop(&mut self) {
        self.model.sync_window();
        self.model.sync_components(None);
    }
}

#[cfg(test)]
pub(super) fn test_app(id: &str) -> adw::Application {
    let app = adw::Application::builder()
        .application_id(id)
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gtk::gio::Cancellable::NONE).unwrap();
    app
}

fn build_chat_list(
    sender: &AppSender,
    chat_targets: &std::rc::Rc<std::cell::RefCell<chats::ChatTargets>>,
) -> TypedListView<ChatRow, gtk::SingleSelection> {
    let chats: TypedListView<ChatRow, gtk::SingleSelection> = TypedListView::new();
    // Nothing is highlighted until a chat is opened or picked with the keys.
    chats.selection_model.set_autoselect(false);
    chats.selection_model.set_can_unselect(true);

    let selection_sender = sender.clone();
    let observed_selection = chats.selection_model.clone();
    let selection_targets = chat_targets.clone();
    chats
        .selection_model
        .connect_selection_changed(move |_, _, _| {
            let position = observed_selection.selected();
            if position != gtk::INVALID_LIST_POSITION {
                let targets = selection_targets.borrow();
                if let Some((account, chat)) = targets.get(position) {
                    selection_sender.input(Input::HighlightChat(account, chat, targets.revision()));
                }
            }
        });

    let chat_keys = gtk::EventControllerKey::new();
    chat_keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let chat_selection = chats.selection_model.clone();
    let chat_key_sender = sender.clone();
    let key_targets = chat_targets.clone();
    chat_keys.connect_key_pressed(move |controller, key, _, _| {
        let selected = chat_selection.selected();
        let count = chat_selection.n_items();
        let highlight = |position| {
            chat_selection.set_selected(position);
            if let Some(view) = controller.widget().and_downcast::<gtk::ListView>() {
                view.scroll_to(position, gtk::ListScrollFlags::FOCUS, None);
            }
            let targets = key_targets.borrow();
            if let Some((account, chat)) = targets.get(position) {
                chat_key_sender.input(Input::HighlightChat(account, chat, targets.revision()));
            }
            gtk::glib::Propagation::Stop
        };
        match key {
            gtk::gdk::Key::Up if count > 0 => {
                let current = if selected == gtk::INVALID_LIST_POSITION {
                    count - 1
                } else {
                    selected.saturating_sub(1)
                };
                highlight(current)
            }
            gtk::gdk::Key::Down if count > 0 => {
                let current = if selected == gtk::INVALID_LIST_POSITION {
                    0
                } else {
                    (selected + 1).min(count - 1)
                };
                highlight(current)
            }
            gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter if count > 0 => {
                let current = if selected == gtk::INVALID_LIST_POSITION {
                    0
                } else {
                    selected.min(count - 1)
                };
                let targets = key_targets.borrow();
                if let Some((account, chat)) = targets.get(current) {
                    if chat == ARCHIVED_ENTRY_ID {
                        chat_key_sender.input(Input::ActivateArchived(account, targets.revision()));
                    } else {
                        chat_key_sender.input(Input::ActivateChat(
                            account,
                            chat,
                            targets.revision(),
                        ));
                    }
                }
                gtk::glib::Propagation::Stop
            }
            _ => gtk::glib::Propagation::Proceed,
        }
    });
    chats.view.add_controller(chat_keys);
    // Single-click activation makes GTK select whichever row the pointer
    // last crossed, leaving a second highlight beside the open chat.
    // Selection follows the open chat and the arrow keys only.
    chats.view.action_set_enabled("list.select-item", false);
    chats
}

fn build_account_switcher(sender: &AppSender) -> account_switcher::AccountSwitcher {
    let (switch_sender, add_sender, profile_sender) =
        (sender.clone(), sender.clone(), sender.clone());
    account_switcher::AccountSwitcher::new(
        move |account| switch_sender.input(Input::SwitchAccount(account)),
        move || add_sender.input(Input::AddAccount),
        move || profile_sender.input(Input::ShowProfile),
    )
}

fn build_link_page(
    account_button: gtk::MenuButton,
    link: LinkStatus,
    title: String,
    status: String,
    sender: &AppSender,
) -> LinkPage {
    let link_menu = gtk::gio::Menu::new();
    link_menu.append(Some(&gettext("_Remove Account…")), Some("win.unlink"));
    link_menu.append(Some(&gettext("_Preferences")), Some("win.preferences"));
    link_menu.append(Some(&gettext("_About ZapTide")), Some("win.about"));
    link_menu.append(Some(&gettext("_Quit")), Some("app.quit"));
    let busy = matches!(link, LinkStatus::Starting);
    LinkPage::new(
        LinkPageInit {
            account_button,
            state: LinkPageState {
                link,
                title,
                status,
                qr_texture: None,
                phone_linking: false,
                busy,
                can_cancel: false,
            },
            menu: link_menu,
        },
        {
            let sender = sender.clone();
            move |output| {
                sender.input(match output {
                    LinkPageOutput::PairWithPhone(phone) => Input::PairWithPhone(phone),
                    LinkPageOutput::TogglePhoneLinking => Input::TogglePhoneLinking,
                    LinkPageOutput::CopyPairCode => Input::CopyPairCode,
                    LinkPageOutput::CopyLogs => Input::CopyLogs,
                    LinkPageOutput::ReportIssue => Input::ReportIssue,
                    LinkPageOutput::Reconnect => Input::Reconnect,
                    LinkPageOutput::Cancel => Input::CancelAddAccount,
                });
            }
        },
    )
}

fn build_sidebar(
    account_button: gtk::MenuButton,
    chat_view: gtk::ListView,
    calls_view: gtk::ListBox,
    status_view: gtk::ListBox,
    chat_targets: std::rc::Rc<std::cell::RefCell<chats::ChatTargets>>,
    sender: &AppSender,
) -> Sidebar {
    let primary_menu = gtk::gio::Menu::new();
    let section = gtk::gio::Menu::new();
    section.append(Some(&gettext("_New Chat")), Some("win.new-chat"));
    section.append(
        Some(&gettext("Saved Shared Texts")),
        Some("win.saved-shared-texts"),
    );
    section.append(Some(&gettext("_Remove Account…")), Some("win.unlink"));
    primary_menu.append_section(None, &section);
    let section = gtk::gio::Menu::new();
    section.append(Some(&gettext("_Preferences")), Some("win.preferences"));
    section.append(Some(&gettext("_Keyboard Shortcuts")), Some("win.shortcuts"));
    section.append(Some(&gettext("_About ZapTide")), Some("win.about"));
    section.append(Some(&gettext("_Quit")), Some("app.quit"));
    primary_menu.append_section(None, &section);

    Sidebar::new(
        SidebarInit {
            account_button,
            state: SidebarState::default(),
            chat_view,
            calls_view,
            status_view,
            chat_targets,
            menu: primary_menu,
        },
        {
            let sender = sender.clone();
            move |output| {
                sender.input(match output {
                    SidebarOutput::SearchChats(query) => Input::SearchChats(query),
                    SidebarOutput::SetUnreadFilter(active) => {
                        Input::Filter(ChatFilterInput::Unread(active))
                    }
                    SidebarOutput::SetPinnedFilter(active) => {
                        Input::Filter(ChatFilterInput::Pinned(active))
                    }
                    SidebarOutput::SetChatKindFilter(kind) => {
                        Input::Filter(ChatFilterInput::Kind(kind))
                    }
                    SidebarOutput::SetMutedFilter(active) => {
                        Input::Filter(ChatFilterInput::Muted(active))
                    }
                    SidebarOutput::SetCustomList(account, list) => {
                        Input::FilterCustomList(account, list)
                    }
                    SidebarOutput::NewList(account, button) => {
                        Input::NewListFromFilters(account, button.downgrade().into())
                    }
                    SidebarOutput::ShowCalls(active) => Input::ShowCalls(active),
                    SidebarOutput::ShowStatus(active) => Input::ShowStatus(active),
                    SidebarOutput::HideArchived => Input::HideArchivedChats,
                    SidebarOutput::ActivateChat(account, chat, revision) => {
                        Input::ActivateChat(account, chat, revision)
                    }
                    SidebarOutput::ActivateArchived(account, revision) => {
                        Input::ActivateArchived(account, revision)
                    }
                    SidebarOutput::ChatMenu { target, x, y } => Input::ChatRowMenu { target, x, y },
                    SidebarOutput::NewChat => Input::ShowNewChat,
                    SidebarOutput::ShowLiveCall => Input::ShowLiveCall,
                });
            }
        },
    )
}

fn build_transcript_view(message_view: gtk::ListView, sender: &AppSender) -> TranscriptView {
    TranscriptView::new(
        TranscriptViewInit {
            state: TranscriptState {
                request_epoch: 0,
                active: false,
                has_messages: false,
                history_complete: false,
                loading_older: false,
                recent_messages_pending: false,
            },
            message_view,
        },
        {
            let sender = sender.clone();
            move |output| {
                sender.input(match output {
                    TranscriptViewOutput::LoadOlder(epoch) => Input::LoadOlder(epoch),
                    TranscriptViewOutput::SelectMessage(position) => Input::SelectMessage(position),
                    TranscriptViewOutput::AtEnd => Input::TranscriptAtEnd,
                    TranscriptViewOutput::ScrollToRecentMessages => Input::ScrollToRecentMessages,
                });
            }
        },
    )
}

fn build_composer_view(
    buffer: gtk::TextBuffer,
    enter_sends: std::rc::Rc<std::cell::Cell<bool>>,
    recording_meter_area: gtk::DrawingArea,
    sender: &AppSender,
) -> ComposerView {
    ComposerView::new(
        ComposerViewInit {
            state: ComposerState::default(),
            buffer,
            enter_sends,
            recording_meter_area,
        },
        {
            let sender = sender.clone();
            move |output| {
                sender.input(match output {
                    ComposerViewOutput::DraftChanged(text) => Input::DraftChanged(text),
                    ComposerViewOutput::SendText { text, link_preview } => {
                        Input::SendText { text, link_preview }
                    }
                    ComposerViewOutput::PickAttachments { gallery } => {
                        Input::PickAttachments { gallery }
                    }
                    ComposerViewOutput::ClearAttachments => Input::ClearAttachments,
                    ComposerViewOutput::RemoveAttachment(path) => Input::RemoveAttachment(path),
                    ComposerViewOutput::SetHd(hd) => Input::SetSendHd(hd),
                    ComposerViewOutput::CancelReply => Input::CancelReply,
                    ComposerViewOutput::CancelEdit => Input::CancelEdit,
                    ComposerViewOutput::Recording(intent) => Input::Recording(intent),
                    ComposerViewOutput::InsertMention => Input::InsertMention,
                    ComposerViewOutput::SelectMention(candidate) => Input::SelectMention(candidate),
                    ComposerViewOutput::ShowStickerPicker => Input::ShowStickerPicker,
                    ComposerViewOutput::ShowPollCreator => Input::ShowPollCreator,
                    ComposerViewOutput::ShowContactPicker => Input::ShowContactPicker,
                    ComposerViewOutput::InsertEmoji(emoji) => Input::InsertEmoji(emoji),
                });
            }
        },
    )
}

fn connect_window_signals(shell: &ZapTideWindow, sender: &AppSender) {
    shell.connect_map({
        let sender = sender.clone();
        move |_| sender.input(Input::WindowMapped)
    });
    shell.connect_is_active_notify({
        let sender = sender.clone();
        move |window| {
            sender.input(if window.is_active() {
                Input::WindowActivated
            } else {
                Input::PresenceChanged
            });
        }
    });
    shell.connect_close_request({
        let sender = sender.clone();
        move |_| {
            sender.input(Input::Close);
            gtk::glib::Propagation::Stop
        }
    });
    shell.conversation_title().connect_clicked({
        let sender = sender.clone();
        move |_| sender.input(Input::ShowChatInfo)
    });
    shell.video_call_button().connect_clicked({
        let sender = sender.clone();
        move |_| sender.input(Input::StartCall { video: true })
    });
    shell.voice_call_button().connect_clicked({
        let sender = sender.clone();
        move |_| sender.input(Input::StartCall { video: false })
    });
    shell.connection_banner().connect_button_clicked({
        let sender = sender.clone();
        move |_| sender.input(Input::Reconnect)
    });
    shell.pinned_bar().connect_clicked({
        let sender = sender.clone();
        move |_| sender.input(Input::JumpToPinned)
    });
    shell.channel_follow_button().connect_clicked({
        let sender = sender.clone();
        move |_| sender.input(Input::FollowOpenChannel)
    });
    shell.selection_cancel_button().connect_clicked({
        let sender = sender.clone();
        move |_| sender.input(Input::CancelSelection)
    });
    shell.selection_forward_button().connect_clicked({
        let sender = sender.clone();
        move |_| sender.input(Input::ShowForward)
    });
}

fn install_drop_and_paste_handlers(
    conversation_body: &gtk::Box,
    drop_hint: &gtk::Revealer,
    composer_text_view: &gtk::TextView,
    sender: &AppSender,
) {
    // The whole conversation accepts dropped files, not only the composer.
    // Capture runs before the text view's own drop handling.
    let drop_target = gtk::DropTarget::new(
        gtk::gdk::FileList::static_type(),
        gtk::gdk::DragAction::COPY,
    );
    drop_target.set_propagation_phase(gtk::PropagationPhase::Capture);
    drop_target.connect_enter({
        let drop_hint = drop_hint.clone();
        move |_, _, _| {
            drop_hint.set_reveal_child(true);
            gtk::gdk::DragAction::COPY
        }
    });
    drop_target.connect_leave({
        let drop_hint = drop_hint.clone();
        move |_| drop_hint.set_reveal_child(false)
    });
    drop_target.connect_drop({
        let drop_hint = drop_hint.clone();
        let drop_sender = sender.clone();
        move |_, value, _, _| {
            drop_hint.set_reveal_child(false);
            let Ok(files) = value.get::<gtk::gdk::FileList>() else {
                return false;
            };
            let paths: Vec<_> = files
                .files()
                .into_iter()
                .filter_map(|file| file.path())
                .collect();
            if paths.is_empty() {
                return false;
            }
            drop_sender.input(Input::AttachDropped(paths));
            true
        }
    });
    conversation_body.add_controller(drop_target);

    // Ctrl+V of copied files or of an image attaches them. Text copied
    // from office apps also carries a picture of itself, so an image
    // offered alongside text pastes as text.
    let paste_sender = sender.clone();
    composer_text_view.connect_paste_clipboard(move |view| {
        let clipboard = view.clipboard();
        let formats = clipboard.formats();
        if formats.contains_type(gtk::gdk::FileList::static_type()) {
            view.stop_signal_emission_by_name("paste-clipboard");
            let input = paste_sender.clone();
            gtk::glib::spawn_future_local(async move {
                let Ok(value) = clipboard
                    .read_value_future(
                        gtk::gdk::FileList::static_type(),
                        gtk::glib::Priority::DEFAULT,
                    )
                    .await
                else {
                    return;
                };
                let paths: Vec<_> = value
                    .get::<gtk::gdk::FileList>()
                    .map(|files| files.files())
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|file| file.path())
                    .collect();
                if !paths.is_empty() {
                    input.input(Input::AttachDropped(paths));
                }
            });
        } else if formats.contains_type(gtk::gdk::Texture::static_type())
            && !formats.contains_type(String::static_type())
        {
            view.stop_signal_emission_by_name("paste-clipboard");
            paste_sender.input(Input::PasteClipboardImage);
        }
    });
}

impl NativeApplication {
    pub(super) fn launch(app: &adw::Application, init: Init) -> AppHandle {
        let (sender, receiver) = runtime::channel::<Input>();
        let shell = ZapTideWindow::new(app);
        let root: adw::ApplicationWindow = shell.clone().upcast();

        let icon_dir = init.dirs.icon_dir();
        let base_dirs = init.dirs.clone();
        let prepared = crate::account::prepare(
            &base_dirs,
            &crate::settings::Settings::load(&base_dirs.settings_file()),
        );
        let legacy_layout = prepared.legacy;
        let registry = prepared.registry;
        let active_account = registry.active.unwrap_or(crate::account::AccountId::FIRST);
        let active_dirs = if legacy_layout {
            base_dirs.clone()
        } else {
            base_dirs.for_account(active_account)
        };
        if let Err(error) = active_dirs.ensure() {
            log::error!("could not prepare the account folder: {error}");
        }
        let (notifier, drain) = EventNotifier::new();
        #[cfg(feature = "demo")]
        let (demo_notifier, demo_sender, demo_window) = (
            notifier.clone(),
            sender.clone(),
            root.clone().upcast::<gtk::Window>(),
        );
        let input = sender.clone();
        let event_drain = GlibEventDrain::install(
            &notifier,
            drain,
            gtk::glib::MainContext::default(),
            move || input.input(Input::BackendReady(active_account)),
        );
        let notification_sender = sender.clone();
        let call_sender = sender.clone();
        let notifications = crate::native_notifications::NativeNotifications::new(
            app.upcast_ref(),
            move |account, chat| notification_sender.input(Input::OpenAccountChat(account, chat)),
            move |account, call, choice| {
                call_sender.input(Input::CallChoice(account, call, choice))
            },
        );
        let chat_targets = std::rc::Rc::new(std::cell::RefCell::new(chats::ChatTargets::default()));
        let chats = build_chat_list(&sender, &chat_targets);
        let messages: TypedListView<MessageRow, gtk::NoSelection> = TypedListView::new();
        let composer_buffer = gtk::TextBuffer::new(None);
        let enter_sends = std::rc::Rc::new(std::cell::Cell::new(true));
        let settings_path = init.dirs.settings_file();
        let mut settings = crate::settings::Settings::load(&settings_path);
        if !legacy_layout {
            crate::account::AccountSettings::load_or(
                &active_dirs.account_settings_file(),
                &settings,
            )
            .apply_to(&mut settings);
        }
        shell.restore_size(settings.window_size);
        enter_sends.set(settings.enter_sends);
        reaction_drawer::set_recent(&settings.recent_reactions);
        let mut theme_catalog = crate::theme::custom::Catalog::default();
        theme_catalog.enable_desktop_themes();
        theme_catalog.start(
            settings_path
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .join("themes"),
            settings.custom_theme.clone(),
            &notifier,
        );
        let mut media = crate::services::media::MediaService::default();
        media.set_speed(settings.voice_speed);
        #[cfg(feature = "demo")]
        let demo_directory = demo::output_dir();
        #[cfg(feature = "demo")]
        let (demo_backend, demo_events) = if demo_directory.is_some() {
            let (backend, events) = Backend::detached();
            (Some(backend), Some(events))
        } else {
            (None, None)
        };
        #[cfg(all(not(test), feature = "demo"))]
        let spawned = match demo_backend {
            Some(backend) => Ok(backend),
            None => Backend::try_spawn(active_dirs.clone(), notifier.clone()),
        };
        #[cfg(all(not(test), not(feature = "demo")))]
        let spawned = Backend::try_spawn(active_dirs.clone(), notifier.clone());
        #[cfg(test)]
        let spawned = match TEST_BACKEND.with_borrow_mut(|slot| slot.take()) {
            Some(backend) => Ok(backend),
            None => {
                #[cfg(feature = "demo")]
                {
                    match demo_backend {
                        Some(backend) => Ok(backend),
                        None => Backend::try_spawn(active_dirs.clone(), notifier.clone()),
                    }
                }
                #[cfg(not(feature = "demo"))]
                {
                    Backend::try_spawn(active_dirs.clone(), notifier.clone())
                }
            }
        };
        let (backend, link, link_page_title, status): (
            Option<Backend>,
            LinkStatus,
            String,
            String,
        ) = match spawned {
            Ok(backend) => (
                Some(backend),
                LinkStatus::Starting,
                gettext("Starting ZapTide"),
                gettext("Waiting for first native frame"),
            ),
            Err(error) => {
                log::error!(
                    "native backend could not start: {}",
                    crate::logging::redact(&error.to_string())
                );
                (
                    None,
                    LinkStatus::Failed("Backend unavailable".into()),
                    gettext("ZapTide needs attention"),
                    gettext("Backend unavailable"),
                )
            }
        };
        let link_switcher = build_account_switcher(&sender);
        link_switcher.button.set_visible(false);
        let link_page = build_link_page(
            link_switcher.button.clone(),
            link.clone(),
            link_page_title.clone(),
            status.clone(),
            &sender,
        );
        let account_switcher = build_account_switcher(&sender);
        let calls = {
            let (select, open, call_back) = (sender.clone(), sender.clone(), sender.clone());
            calls::CallsUi::new(
                move |index| select.input(Input::SelectCall(index)),
                move || open.input(Input::OpenCallChat),
                move || call_back.input(Input::CallBack),
            )
        };
        let status_ui = {
            let (open, new, channel) = (sender.clone(), sender.clone(), sender.clone());
            let (follow, create, menu) = (sender.clone(), sender.clone(), sender.clone());
            status::StatusUi::new(status::StatusActions {
                on_open_status: Box::new(move |sender| open.input(Input::OpenStatus(sender))),
                on_new_status: Box::new(move || new.input(Input::NewStatus)),
                on_open_channel: Box::new(move |chat| channel.input(Input::OpenChannel(chat))),
                on_follow_channel: Box::new(move || follow.input(Input::ShowFollowChannel)),
                on_create_channel: Box::new(move || create.input(Input::ShowCreateChannel)),
                on_channel_menu: Box::new(move |chat, x, y| {
                    menu.input(Input::ChannelMenu(chat, x, y))
                }),
            })
        };
        let sidebar = build_sidebar(
            account_switcher.button.clone(),
            chats.view.clone(),
            calls.list.clone(),
            status_ui.list.clone(),
            chat_targets.clone(),
            &sender,
        );
        let transcript_view = build_transcript_view(messages.view.clone(), &sender);
        let recording_meter = crate::native_media_widgets::RecordingMeter::default();
        let composer_view = build_composer_view(
            composer_buffer.clone(),
            enter_sends.clone(),
            recording_meter.area.clone(),
            &sender,
        );

        let mut model = Self {
            app: app.clone(),
            shell: shell.clone(),
            window: root.clone(),
            backend,
            notifications,
            notification_sound: crate::notification_sound::NotificationSound::default(),
            notifier,
            active_drain: Some(event_drain),
            accounts: std::collections::HashMap::new(),
            active_account,
            active_dirs,
            base_dirs,
            registry,
            legacy_layout,
            account_switcher,
            link_switcher,
            pending_account: None,
            removing: None,
            shutdown_started: false,
            chats,
            chat_projection: crate::native_chat_list::ChatListProjection::default(),
            chat_filters: crate::native_chat_list::ChatListFilters::default(),
            custom_lists: None,
            lists_updating: false,
            list_manager: None,
            list_name_dialog: None,
            list_batch_next: 0,
            list_batch_pending: std::collections::HashMap::new(),
            list_batch_completed: crate::model::batch_chat_results::CompletedBatchResults::new(
                active_account,
            ),
            list_creating: None,
            list_change_toast: None,
            selected_custom_list: None,
            chat_ids: Vec::new(),
            chat_targets,
            main_list: None,
            main_list_scroll: None,
            chat_snapshots: Vec::new(),
            contacts: std::collections::HashMap::new(),
            address_book: Default::default(),
            contact_share_generation: 0,
            chat_menu: gtk::gio::Menu::new(),
            chat_row_menu: gtk::glib::WeakRef::new(),
            chat_row_menu_target: std::cell::RefCell::new(None),
            chat_menu_state: None,
            tray: None,
            tray_state: crate::native_tray::TrayState::default(),
            tray_shown: false,
            presence_watch: Default::default(),
            avatars: std::collections::HashMap::new(),
            avatar_requests: std::collections::HashSet::new(),
            typing: std::collections::HashMap::new(),
            typing_until: std::collections::HashMap::new(),
            composing_until: std::collections::HashMap::new(),
            presence: std::collections::HashMap::new(),
            messages,
            qr_texture: None,
            link_page,
            transcript_view,
            composer_view,
            history_complete: false,
            loading_older: false,
            transcript_requests: TranscriptRequests::default(),
            open_chat: OpenChatState::default(),
            pending_quote_navigation: None,
            jump_needs_history: false,
            starred: std::collections::HashSet::new(),
            pointer_sender: sender.clone(),
            audio: AudioState {
                selected_voice: None,
                selected_voice_message: None,
                media,
                audio_waveforms: Default::default(),
                waveform_queue: Default::default(),
                waveform_busy: false,
                waveform_cancel: None,
                waveform_attempted: Default::default(),
                playing_audio: None,
                picker_preview_path: None,
                audio_errors: Default::default(),
                audio_registry: Default::default(),
                sticker_sound_registry: Default::default(),
                voice_send_pending: false,
                recording_meter,
                played_voice: Default::default(),
            },
            chat_info: Default::default(),
            message_target: None,
            message_target_selection: None,
            opened_unread: 0,
            unread_marker: None,
            recent_messages_pending: false,
            message_selection: None,
            message_menu: gtk::PopoverMenu::from_model(None::<&gtk::gio::MenuModel>),
            poll_choice: 0,
            sticker_packs: Vec::new(),
            recent_stickers: Vec::new(),
            favorite_stickers: Vec::new(),
            phone_favorite_stickers: Vec::new(),
            draft: String::new(),
            drafts: std::collections::HashMap::new(),
            pending_link_texts: std::collections::VecDeque::new(),
            link_text_dialog_open: false,
            pending_link_recipients: std::collections::VecDeque::new(),
            link_picker_open: false,
            link_lookup_sequence: 0,
            link_lookup: None,
            link_lookup_inflight: false,
            saved_link_dialog_open: false,
            link_ready_accounts: std::collections::HashSet::new(),
            waiting_shared_links: std::collections::VecDeque::new(),
            waiting_unsaved_shared_links: std::collections::VecDeque::new(),
            shared_link_saves_inflight: Vec::new(),
            shared_link_save_sequence: 0,
            unsaved_link_dialog_open: false,
            composer: crate::native_composer::NativeComposerState::default(),
            composer_buffer,
            sticker_picker: None,
            pending_composer_request: None,
            pending_attachments: std::collections::HashMap::new(),
            document_attachments: std::collections::HashSet::new(),
            pending_clipboard_images: std::collections::HashMap::new(),
            pending_send: None,
            send_standard: std::collections::HashSet::new(),
            uploads: Vec::new(),
            account_receipts_off: false,
            link,
            account_known: false,
            syncing: false,
            resuming: false,
            resume_dropped: false,
            theme_catalog,
            link_page_title,
            status,
            settings,
            settings_path,
            portals: crate::native_portals::NativePortals::default(),
            portal_requests: std::rc::Rc::default(),
            preferences: None,
            profile_dialog: None,
            sidebar,
            calls,
            status_ui,
            channel_ui: channels::ChannelUi::default(),
            status_threads: Vec::new(),
            status_privacy: Default::default(),
            status_avatar_asked: Default::default(),
            status_playback: Vec::new(),
            status_downloads: Default::default(),
            status_viewer: None,
            status_viewer_host: shell.status_viewer_host(),
            sidebar_visible: true,
            media_viewer: None,
            media_viewer_messages: Vec::new(),
            media_viewer_host: shell.media_viewer_host(),
            split_view: None,
            split_show_content_handler: None,
            phone_linking: false,
            chats_dirty: false,
            search_resets: 0,
            chats_flush_scheduled: false,
            zoom_provider: gtk::CssProvider::new(),
            custom_theme_provider: gtk::CssProvider::new(),
            enter_sends,
        };

        // Mount dynamic pages and slots into the Blueprint window template.
        shell.link_slot().set_child(Some(&model.link_page));
        shell.sidebar_page().set_child(Some(&model.sidebar));
        shell
            .live_call_slot()
            .set_child(Some(model.live_call_view()));
        shell.calls_slot().set_child(Some(model.calls_details()));
        shell
            .chat_menu_button()
            .set_menu_model(Some(&model.chat_menu));
        shell
            .transcript_slot()
            .set_child(Some(&model.transcript_view));
        shell.composer_slot().set_child(Some(&model.composer_view));
        connect_window_signals(&shell, &sender);

        model.spawn_hidden_accounts(&sender);
        install_window_actions(app, &root, &sender);
        install_accelerators(app);
        install_icons(&icon_dir);
        let (tray_actions, tray_receiver) = runtime::channel();
        let tray_sender = sender.clone();
        gtk::glib::spawn_future_local(async move {
            while let Some(action) = tray_receiver.recv().await {
                tray_sender.input(Input::Tray(action));
            }
        });
        model.tray = crate::native_tray::TrayHandle::spawn(
            &icon_dir,
            model.tray_state.clone(),
            tray_actions,
        );
        model.tray_shown = model.tray.is_some();
        model.watch_presence(&sender);
        let visibility_sender = sender.clone();
        root.connect_visible_notify(move |_| {
            visibility_sender.input(Input::WindowVisibilityChanged)
        });
        // Wayland does not report minimising as such: the compositor marks
        // the window suspended once nothing of it is on screen.
        let suspended_sender = sender.clone();
        root.connect_suspended_notify(move |_| {
            suspended_sender.input(Input::WindowVisibilityChanged)
        });

        let conversation_body = shell.conversation_body();
        let main_split_view = shell.main_split_view();
        let drop_hint = shell.drop_hint();
        let page_stack = shell.page_stack();
        root.connect_show(keep_keyboard_closed);
        let window_for_page = root.downgrade();
        page_stack.connect_visible_child_notify(move |_| {
            if let Some(window) = window_for_page.upgrade() {
                keep_keyboard_closed(&window);
            }
        });
        model.message_menu.set_parent(&conversation_body);
        model.message_menu.set_has_arrow(false);
        model.message_menu.set_halign(gtk::Align::Start);
        model
            .message_menu
            .connect_closed(|_| reaction_drawer::resume());
        install_message_actions(&root, &sender);
        install_chat_row_actions(&root, &sender);
        let selection_keys = gtk::EventControllerKey::new();
        let selection_sender = sender.clone();
        selection_keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                selection_sender.input(Input::EscapePressed);
            }
            gtk::glib::Propagation::Proceed
        });
        conversation_body.add_controller(selection_keys);
        let one_page_at = |width| {
            let breakpoint = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
                adw::BreakpointConditionLengthType::MaxWidth,
                width,
                adw::LengthUnit::Sp,
            ));
            breakpoint.add_setter(&main_split_view, "collapsed", Some(&true.to_value()));
            breakpoint
        };
        root.add_breakpoint(one_page_at(640.0));
        lifecycle::make_room_for_typing(
            &root,
            [
                &shell.conversation_view(),
                &model.sidebar.toolbar_view(),
                &model.link_page.toolbar_view(),
            ],
            &model.sidebar.chat_section(),
        );
        model.split_view = Some(main_split_view.clone());
        // Collapsed, start on the chat list.
        model.sidebar_visible = true;
        // Of the breakpoints that match, only the last applies.
        let phone = one_page_at(480.0);
        model.composer_view.compact_at(&phone);
        root.add_breakpoint(phone);
        let split_sender = sender.clone();
        main_split_view.connect_notify_local(Some("collapsed"), move |split, _| {
            split_sender.input(Input::SplitCollapsed(split.is_collapsed()));
        });
        let shown_sender = sender.clone();
        let show_content_handler = main_split_view.connect_show_content_notify(move |split| {
            shown_sender.input(Input::SidebarShown(!split.shows_content()));
        });
        model.split_show_content_handler = Some(show_content_handler);
        model.sync_translucent_sidebar();
        resume::watch(sender.clone());
        let clock_format = clock_format::watch(sender.clone());
        install_drop_and_paste_handlers(
            &conversation_body,
            &drop_hint,
            &model.composer_view.text_view(),
            &sender,
        );
        install_list_theme_classes(&root);
        model.install_zoom_provider();
        model.apply_runtime_settings();
        model.sync_window();
        model.sync_components(None);
        #[cfg(feature = "demo")]
        if let (Some(events), Some(directory)) = (demo_events, demo_directory) {
            demo::start(events, demo_notifier, demo_sender, demo_window, directory);
        }

        let model = std::rc::Rc::new(std::cell::RefCell::new(model));
        let loop_model = model.clone();
        let loop_sender = sender.clone();
        let task = gtk::glib::MainContext::default().spawn_local(async move {
            while let Some(input) = receiver.recv().await {
                loop_model.borrow_mut().update(input, loop_sender.clone());
            }
        });

        AppHandle {
            #[cfg(test)]
            window: shell,
            #[cfg(test)]
            model,
            #[cfg(test)]
            sender,
            task,
            clock_format,
        }
    }
}

/// Shows and raises `window`, also when it is minimised or on another
/// workspace. Wayland lets a window come to the front only with an XDG
/// activation token; without `token` GTK uses the one an activation of the
/// application carried, if any.
pub(crate) fn show_window(window: &impl IsA<gtk::Window>, token: Option<&str>) {
    let window = window.as_ref();
    // Wayland never reports that a minimised window was restored, so GTK
    // would minimise it again whenever it is mapped anew.
    window.unminimize();
    if window.is_suspended() {
        // Wayland has no unminimize request; remapping makes Mutter show it.
        window.set_visible(false);
    }
    if let Some(token) = token {
        window.set_startup_id(token);
    }
    window.present();
}

/// Runs the native shell and starts the backend only after the first main-context turn.
pub(super) fn install_link_open_handler(gtk_app: &gtk::Application) {
    gtk_app.set_flags(gtk_app.flags() | gtk::gio::ApplicationFlags::HANDLES_OPEN);
    gtk_app.connect_open(|app, files, _| {
        if let Some(window) = app
            .active_window()
            .or_else(|| app.windows().into_iter().next())
        {
            show_window(&window, None);
            for file in files {
                let uri = file.uri();
                let _ = gtk::prelude::WidgetExt::activate_action(
                    &window,
                    "win.open-whatsapp-link",
                    Some(&uri.as_str().to_variant()),
                );
            }
        }
    });
}

/// Launching the app again activates the running one and restores a minimised window.
pub(super) fn install_activate_handler(gtk_app: &gtk::Application) {
    gtk_app.connect_activate(|app| {
        if let Some(window) = app.windows().into_iter().next() {
            show_window(&window, None);
        }
    });
}

pub fn run(dirs: AppDirs) {
    let application_id =
        std::env::var("FLATPAK_ID").unwrap_or_else(|_| "org.luminusos.ZapTide".into());
    let app = adw::Application::builder()
        .application_id(&application_id)
        .register_session(true)
        .build();
    install_link_open_handler(app.upcast_ref());
    install_activate_handler(app.upcast_ref());
    let handle: std::rc::Rc<std::cell::RefCell<Option<AppHandle>>> = std::rc::Rc::default();
    app.connect_startup({
        let handle = handle.clone();
        move |app| {
            let mut slot = handle.borrow_mut();
            if slot.is_none() {
                *slot = Some(NativeApplication::launch(app, Init { dirs: dirs.clone() }));
            }
        }
    });
    app.connect_shutdown(move |_| {
        handle.borrow_mut().take();
    });
    app.run();
}
