use crate::i18n::gettext;
use gtk::prelude::*;
use relm4::prelude::*;

type ListFilterChoice = (String, Option<String>, Option<u8>);

pub(super) fn list_display_name(name: Option<&str>) -> String {
    name.filter(|name| !name.trim().is_empty())
        .map_or_else(|| gettext("Unnamed list"), str::to_owned)
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct SidebarState {
    /// Changes when the search text is replaced from outside the entry.
    pub(super) search_resets: u64,
    /// What the entry shows after `search_resets` changed.
    pub(super) search_text: String,
    pub(super) filters: crate::native_chat_list::ChatListFilters,
    pub(super) list_account: Option<crate::account::AccountId>,
    pub(super) custom_lists: Option<Vec<ListFilterChoice>>,
    pub(super) list_creation_unavailable: Option<String>,
    pub(super) lists_updating: bool,
    pub(super) selected_list: Option<String>,
    pub(super) selected_list_empty: bool,
    /// The list of archived chats replaces the main list and its controls.
    pub(super) archived: bool,
    pub(super) status: bool,
    pub(super) status_unseen: usize,
    pub(super) status_empty: bool,
    pub(super) calls: bool,
    pub(super) calls_unseen: usize,
    pub(super) calls_empty: bool,
    pub(super) live_call: bool,
    pub(super) refreshing: bool,
    pub(super) empty: bool,
    pub(super) empty_icon: &'static str,
    pub(super) empty_title: String,
    pub(super) empty_description: String,
}

impl Default for SidebarState {
    fn default() -> Self {
        Self {
            search_resets: 0,
            search_text: String::new(),
            filters: Default::default(),
            list_account: None,
            custom_lists: None,
            list_creation_unavailable: None,
            lists_updating: false,
            selected_list: None,
            selected_list_empty: false,
            archived: false,
            status: false,
            status_unseen: 0,
            status_empty: true,
            calls: false,
            calls_unseen: 0,
            calls_empty: true,
            live_call: false,
            refreshing: false,
            empty: true,
            empty_icon: "system-search-symbolic",
            empty_title: gettext("No Chats Yet"),
            empty_description: gettext("Conversations appear here as WhatsApp syncs."),
        }
    }
}

pub(super) struct SidebarInit {
    pub(super) account_button: gtk::MenuButton,
    pub(super) state: SidebarState,
    pub(super) chat_view: gtk::ListView,
    pub(super) calls_view: gtk::ListBox,
    pub(super) status_view: gtk::ListBox,
    pub(super) chat_targets: std::rc::Rc<std::cell::RefCell<super::chats::ChatTargets>>,
    pub(super) menu: gtk::gio::Menu,
}

pub(super) struct Sidebar {
    state: SidebarState,
    search_entry: Option<gtk::SearchEntry>,
    list_filter: adw::WrapBox,
    list_buttons: std::cell::RefCell<Vec<(String, gtk::ToggleButton)>>,
    filters_popover: Option<gtk::Popover>,
    filters_button: Option<gtk::glib::WeakRef<gtk::MenuButton>>,
}

#[derive(Debug)]
pub(super) enum SidebarInput {
    Sync(SidebarState),
}

#[derive(Debug)]
pub(super) enum SidebarOutput {
    SearchChats(String),
    SetUnreadFilter(bool),
    SetPinnedFilter(bool),
    SetChatKindFilter(crate::native_chat_list::ChatKindFilter),
    SetMutedFilter(bool),
    SetCustomList(crate::account::AccountId, Option<String>),
    NewList(crate::account::AccountId, gtk::MenuButton),
    ShowCalls(bool),
    ShowStatus(bool),
    NewStatus,
    /// The back button of the archived chats header.
    HideArchived,
    ActivateChat(crate::account::AccountId, String, u64),
    ActivateArchived(crate::account::AccountId, u64),
    /// A popup for the pointed or focused row, in chat list coordinates.
    ChatMenu {
        target: super::ChatTarget,
        x: f64,
        y: f64,
    },
    NewChat,
    ShowLiveCall,
}

fn chat_list_row(list: &gtk::ListView, mut widget: gtk::Widget) -> Option<gtk::Widget> {
    if &widget == list.upcast_ref::<gtk::Widget>() {
        return None;
    }
    loop {
        let parent = widget.parent()?;
        if &parent == list.upcast_ref::<gtk::Widget>() {
            return Some(widget);
        }
        widget = parent;
    }
}

fn row_target(row: &gtk::Widget, targets: &super::chats::ChatTargets) -> Option<super::ChatTarget> {
    targets.for_id(&row.first_child()?.widget_name())
}

pub(super) struct PressTarget {
    row: gtk::glib::WeakRef<gtk::Widget>,
    child: gtk::glib::WeakRef<gtk::Widget>,
    target: super::ChatTarget,
    revision: u64,
    changed: std::rc::Rc<std::cell::Cell<bool>>,
    handler: Option<gtk::glib::SignalHandlerId>,
}

impl PressTarget {
    pub(super) fn capture(row: &gtk::Widget, targets: &super::chats::ChatTargets) -> Option<Self> {
        let child = row.first_child()?;
        let target = row_target(row, targets)?;
        let changed = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = changed.clone();
        let handler = child.connect_notify_local(Some("name"), move |_, _| flag.set(true));
        Some(Self {
            row: row.downgrade(),
            child: child.downgrade(),
            target,
            revision: targets.revision(),
            changed,
            handler: Some(handler),
        })
    }

    pub(super) fn matches(&self, row: &gtk::Widget, targets: &super::chats::ChatTargets) -> bool {
        !self.changed.get()
            && self.revision == targets.revision()
            && self.row.upgrade().as_ref() == Some(row)
            && self.child.upgrade() == row.first_child()
            && row_target(row, targets).as_ref() == Some(&self.target)
    }
}

impl Drop for PressTarget {
    fn drop(&mut self) {
        if let (Some(child), Some(handler)) = (self.child.upgrade(), self.handler.take()) {
            child.disconnect(handler);
        }
    }
}

fn keyboard_menu_key(key: gtk::gdk::Key, modifiers: gtk::gdk::ModifierType) -> bool {
    let modifiers = modifiers & gtk::accelerator_get_default_mod_mask();
    (key == gtk::gdk::Key::Menu && modifiers.is_empty())
        || (key == gtk::gdk::Key::F10 && modifiers == gtk::gdk::ModifierType::SHIFT_MASK)
}

#[relm4::component(pub(super))]
impl SimpleComponent for Sidebar {
    type Init = SidebarInit;
    type Input = SidebarInput;
    type Output = SidebarOutput;

    view! {
        adw::ToolbarView {
            add_top_bar = &gtk::Stack {
                add_named[Some("chats")] = &adw::HeaderBar {
                    #[wrap(Some)]
                    set_title_widget = &gtk::Box {},
                    pack_start: &init.account_button,
                    pack_start = &adw::Spinner {
                        set_tooltip_text: Some(&gettext("Updating messages")),
                        #[watch]
                        set_visible: model.state.refreshing,
                    },
                    pack_end = &gtk::MenuButton {
                        set_icon_name: "open-menu-symbolic",
                        set_tooltip_text: Some(&gettext("Main menu")),
                        update_property: &[gtk::accessible::Property::Label(&gettext("Main menu"))],
                        set_primary: true,
                        set_menu_model: Some(&init.menu),
                    },
                    pack_end = &gtk::Button {
                        set_icon_name: "chat-message-new-symbolic",
                        set_tooltip_text: Some(&gettext("New chat")),
                        update_property: &[gtk::accessible::Property::Label(&gettext("New chat"))],
                        connect_clicked[sender] => move |_| sender.output(SidebarOutput::NewChat).unwrap(),
                    },
                },
                add_named[Some("archived")] = &adw::HeaderBar {
                    #[wrap(Some)]
                    set_title_widget = &adw::WindowTitle {
                        set_title: &gettext("Archived"),
                    },
                    pack_start = &gtk::Button {
                        set_icon_name: "go-previous-symbolic",
                        update_property: &[gtk::accessible::Property::Label(&gettext("Back to Chats"))],
                        connect_clicked[sender] => move |_| sender.output(SidebarOutput::HideArchived).unwrap(),
                    },
                },
                #[watch]
                set_visible_child_name: if model.state.archived { "archived" } else { "chats" },
            },
            #[wrap(Some)]
            set_content = &gtk::Box {
                set_orientation: gtk::Orientation::Vertical,
                append = &gtk::Button {
                    set_tooltip_text: Some(&gettext("Return to call")),
                    update_property: &[gtk::accessible::Property::Label(&gettext("Return to call"))],
                    set_margin_start: 12,
                    set_margin_end: 12,
                    set_margin_top: 6,
                    set_margin_bottom: 6,
                    #[wrap(Some)]
                    set_child = &gtk::Box {
                        set_halign: gtk::Align::Center,
                        set_spacing: 6,
                        append = &gtk::Image {
                            set_icon_name: Some("call-start-symbolic"),
                        },
                        append = &gtk::Label {
                            set_label: &gettext("Return to call"),
                        },
                    },
                    #[watch]
                    set_visible: model.state.live_call,
                    connect_clicked[sender] => move |_| sender.output(SidebarOutput::ShowLiveCall).unwrap(),
                },
                append = &gtk::Box {
                    add_css_class: "linked",
                    #[watch]
                    set_visible: !model.state.calls && !model.state.status,
                    set_margin_start: 12,
                    set_margin_end: 12,
                    set_margin_bottom: 6,
                    #[name = "search_entry"]
                    append = &gtk::SearchEntry {
                        set_hexpand: true,
                        set_placeholder_text: Some(&gettext("Search chats")),
                        connect_search_changed[sender] => move |entry| {
                            sender.output(SidebarOutput::SearchChats(entry.text().to_string())).unwrap();
                        },
                    },
                    #[name = "filters_button"]
                    append = &gtk::MenuButton {
                        add_css_class: "zaptide-filter-button",
                        set_tooltip_text: Some(&gettext("Filters")),
                        update_property: &[gtk::accessible::Property::Label(&gettext("Filter chats"))],
                        #[watch]
                        set_class_active: ("zaptide-filters-active", model.state.filters_active()),
                        #[wrap(Some)]
                        set_popover = &gtk::Popover {
                            #[wrap(Some)]
                            set_child = &gtk::Box {
                                set_orientation: gtk::Orientation::Vertical,
                                set_spacing: 12,
                                set_margin_top: 12,
                                set_margin_bottom: 12,
                                set_margin_start: 12,
                                set_margin_end: 12,
                                append = &gtk::Label {
                                    set_label: &gettext("Chat Type"),
                                    set_halign: gtk::Align::Start,
                                    add_css_class: "heading",
                                },
                                append = &adw::WrapBox {
                                    set_justify: adw::JustifyMode::Fill,
                                    set_justify_last_line: false,
                                    set_child_spacing: 6,
                                    set_line_spacing: 6,
                                    set_natural_line_length: 320,
                                    #[name = "all_filter"]
                                    append = &gtk::ToggleButton {
                                        #[wrap(Some)]
                                        set_child = &adw::ButtonContent {
                                            set_icon_name: "view-list-bullet-symbolic",
                                            set_label: &gettext("All"),
                                        },
                                        update_property: &[gtk::accessible::Property::Label(&gettext("All"))],
                                        #[watch]
                                        set_active: !model.state.filters.private_only && !model.state.filters.groups_only,
                                        #[watch]
                                        set_class_active: ("accent", !model.state.filters.private_only && !model.state.filters.groups_only),
                                        connect_toggled[sender] => move |button| if button.is_active() { sender.output(SidebarOutput::SetChatKindFilter(crate::native_chat_list::ChatKindFilter::All)).unwrap() },
                                    },
                                    append = &gtk::ToggleButton {
                                        #[wrap(Some)]
                                        set_child = &adw::ButtonContent {
                                            set_icon_name: "avatar-default-symbolic",
                                            set_label: &gettext("Private"),
                                        },
                                        update_property: &[gtk::accessible::Property::Label(&gettext("Private"))],
                                        set_group: Some(&all_filter),
                                        #[watch]
                                        set_active: model.state.filters.private_only,
                                        #[watch]
                                        set_class_active: ("accent", model.state.filters.private_only),
                                        connect_toggled[sender] => move |button| if button.is_active() { sender.output(SidebarOutput::SetChatKindFilter(crate::native_chat_list::ChatKindFilter::Private)).unwrap() },
                                    },
                                    append = &gtk::ToggleButton {
                                        #[wrap(Some)]
                                        set_child = &adw::ButtonContent {
                                            set_icon_name: "system-users-symbolic",
                                            set_label: &gettext("Groups"),
                                        },
                                        update_property: &[gtk::accessible::Property::Label(&gettext("Groups"))],
                                        set_group: Some(&all_filter),
                                        #[watch]
                                        set_active: model.state.filters.groups_only,
                                        #[watch]
                                        set_class_active: ("accent", model.state.filters.groups_only),
                                        connect_toggled[sender] => move |button| if button.is_active() { sender.output(SidebarOutput::SetChatKindFilter(crate::native_chat_list::ChatKindFilter::Groups)).unwrap() },
                                    },
                                },
                                append = &gtk::Label {
                                    set_label: &gettext("Show Only"),
                                    set_halign: gtk::Align::Start,
                                    add_css_class: "heading",
                                },
                                append = &adw::WrapBox {
                                    set_justify: adw::JustifyMode::Fill,
                                    set_justify_last_line: false,
                                    set_child_spacing: 6,
                                    set_line_spacing: 6,
                                    set_natural_line_length: 320,
                                    append = &gtk::ToggleButton {
                                        #[wrap(Some)]
                                        set_child = &adw::ButtonContent {
                                            set_icon_name: "mail-unread-symbolic",
                                            set_label: &gettext("Unread"),
                                        },
                                        update_property: &[gtk::accessible::Property::Label(&gettext("Unread"))],
                                        #[watch]
                                        set_active: model.state.filters.unread_only,
                                        #[watch]
                                        set_class_active: ("accent", model.state.filters.unread_only),
                                        connect_toggled[sender] => move |button| sender.output(SidebarOutput::SetUnreadFilter(button.is_active())).unwrap(),
                                    },
                                    append = &gtk::ToggleButton {
                                        #[wrap(Some)]
                                        set_child = &adw::ButtonContent {
                                            set_icon_name: "view-pin-symbolic",
                                            set_label: &gettext("Pinned"),
                                        },
                                        update_property: &[gtk::accessible::Property::Label(&gettext("Pinned"))],
                                        #[watch]
                                        set_active: model.state.filters.pinned_only,
                                        #[watch]
                                        set_class_active: ("accent", model.state.filters.pinned_only),
                                        connect_toggled[sender] => move |button| sender.output(SidebarOutput::SetPinnedFilter(button.is_active())).unwrap(),
                                    },
                                    append = &gtk::ToggleButton {
                                        #[wrap(Some)]
                                        set_child = &adw::ButtonContent {
                                            set_icon_name: "notifications-disabled-symbolic",
                                            set_label: &gettext("Muted"),
                                        },
                                        update_property: &[gtk::accessible::Property::Label(&gettext("Muted"))],
                                        #[watch]
                                        set_active: model.state.filters.muted == crate::native_chat_list::MutedFilter::Only,
                                        #[watch]
                                        set_class_active: ("accent", model.state.filters.muted == crate::native_chat_list::MutedFilter::Only),
                                        connect_toggled[sender] => move |button| sender.output(SidebarOutput::SetMutedFilter(button.is_active())).unwrap(),
                                    },
                                },
                                append = &gtk::Label {
                                    set_label: &gettext("Lists"),
                                    set_halign: gtk::Align::Start,
                                    add_css_class: "heading",
                                },
                                append = &gtk::ScrolledWindow {
                                    set_max_content_height: 180,
                                    set_propagate_natural_height: true,
                                    set_hscrollbar_policy: gtk::PolicyType::Never,
                                    #[watch]
                                    set_visible: model.state.custom_lists.is_some(),
                                    #[wrap(Some)]
                                    #[local_ref]
                                    set_child = list_filter -> adw::WrapBox {},
                                },
                                append = &gtk::Label {
                                    set_halign: gtk::Align::Start,
                                    set_wrap: true,
                                    add_css_class: "dim-label",
                                    set_label: &gettext("No custom lists"),
                                    #[watch]
                                    set_visible: model.state.custom_lists.as_ref().is_some_and(Vec::is_empty),
                                },
                                append = &gtk::Label {
                                    set_halign: gtk::Align::Start,
                                    set_wrap: true,
                                    add_css_class: "dim-label",
                                    set_label: &gettext("Updating lists…"),
                                    #[watch]
                                    set_visible: model.state.custom_lists.is_none() && model.state.lists_updating,
                                },
                                append = &gtk::Label {
                                    set_halign: gtk::Align::Start,
                                    set_wrap: true,
                                    add_css_class: "dim-label",
                                    set_label: &gettext("Lists aren’t available yet"),
                                    #[watch]
                                    set_visible: model.state.custom_lists.is_none() && !model.state.lists_updating,
                                },
                            },
                        },
                    },
                },
                append = &gtk::Box {
                    #[watch]
                    set_visible: !model.state.archived,
                    set_spacing: 4,
                    set_margin_start: 12,
                    set_margin_end: 12,
                    set_margin_bottom: 6,
                    #[name = "chat_section"]
                    append = &adw::ToggleGroup {
                        set_hexpand: true,
                        set_homogeneous: true,
                        add_css_class: "flat",
                        add = adw::Toggle {
                            set_name: Some("chats"),
                            set_icon_name: Some("user-available-symbolic"),
                            set_tooltip: "Chats",
                        },
                        add = adw::Toggle {
                            set_name: Some("status"),
                            set_label: Some(&gettext("Status")),
                            set_tooltip: "Status",
                            #[wrap(Some)]
                            set_child = &gtk::Box {
                                set_spacing: 6,
                                set_halign: gtk::Align::Center,
                                append = &gtk::Image {
                                    set_icon_name: Some("camera-photo-symbolic"),
                                },
                                append = &gtk::Label {
                                    add_css_class: "zaptide-unread-pill",
                                    add_css_class: "compact",
                                    set_valign: gtk::Align::Center,
                                    #[watch]
                                    set_visible: model.state.status_unseen > 0,
                                    #[watch]
                                    set_label: &model.state.status_unseen.to_string(),
                                },
                            },
                        },
                        add = adw::Toggle {
                            set_name: Some("calls"),
                            set_label: Some(&gettext("Calls")),
                            set_tooltip: "Calls",
                            #[wrap(Some)]
                            set_child = &gtk::Box {
                                set_spacing: 6,
                                set_halign: gtk::Align::Center,
                                append = &gtk::Image {
                                    set_icon_name: Some("call-start-symbolic"),
                                },
                                append = &gtk::Label {
                                    add_css_class: "zaptide-unread-pill",
                                    add_css_class: "compact",
                                    set_valign: gtk::Align::Center,
                                    #[watch]
                                    set_visible: model.state.calls_unseen > 0,
                                    #[watch]
                                    set_label: &model.state.calls_unseen.to_string(),
                                },
                            },
                        },
                        // A click yields two outputs, so the state synced
                        // back in between is stale; if that sync counted as a
                        // click, the stale values would overwrite each other
                        // forever.
                        #[watch]
                        #[block_signal(section_handler)]
                        set_active_name: Some(if model.state.calls { "calls" } else if model.state.status { "status" } else { "chats" }),
                        connect_active_name_notify[sender] => move |group| {
                            let name = group.active_name();
                            sender.output(SidebarOutput::ShowCalls(name.as_deref() == Some("calls"))).unwrap();
                            sender.output(SidebarOutput::ShowStatus(name.as_deref() == Some("status"))).unwrap();
                        } @section_handler,
                    },
                },
                append = &gtk::ScrolledWindow {
                    set_vexpand: true,
                    set_hscrollbar_policy: gtk::PolicyType::Never,
                    #[watch]
                    set_visible: !model.state.empty && !model.state.calls && !model.state.status,
                    #[local_ref]
                    chat_coordinates -> super::sidebar_coordinates::SidebarCoordinates {},
                },
                append = &adw::StatusPage {
                    add_css_class: "compact",
                    set_vexpand: true,
                    #[watch]
                    set_icon_name: Some(model.state.empty_icon),
                    #[watch]
                    set_visible: model.state.empty && !model.state.calls && !model.state.status,
                    #[watch]
                    set_title: &if model.state.selected_list_empty {
                        gettext("No Chats in This List")
                    } else {
                        model.state.empty_title.clone()
                    },
                    #[watch]
                    set_description: if model.state.selected_list_empty {
                        None
                    } else {
                        Some(model.state.empty_description.as_str())
                    },
                },
                append = &gtk::ScrolledWindow {
                    set_vexpand: true,
                    set_hscrollbar_policy: gtk::PolicyType::Never,
                    #[watch]
                    set_visible: model.state.status && !model.state.status_empty,
                    #[local_ref]
                    status_view -> gtk::ListBox {},
                },
                append = &adw::StatusPage {
                    add_css_class: "compact",
                    set_vexpand: true,
                    set_icon_name: Some("user-available-symbolic"),
                    set_title: &gettext("No Status Yet"),
                    set_description: Some(&gettext("Status updates from your contacts appear here")),
                    #[watch]
                    set_visible: model.state.status && model.state.status_empty,
                    #[wrap(Some)]
                    set_child = &gtk::Button {
                        set_halign: gtk::Align::Center,
                        set_label: &gettext("New status"),
                        add_css_class: "suggested-action",
                        add_css_class: "pill",
                        connect_clicked[sender] => move |_| {
                            sender.output(SidebarOutput::NewStatus).unwrap();
                        },
                    },
                },
                append = &gtk::ScrolledWindow {
                    set_vexpand: true,
                    set_hscrollbar_policy: gtk::PolicyType::Never,
                    #[watch]
                    set_visible: model.state.calls && !model.state.calls_empty,
                    #[local_ref]
                    calls_view -> gtk::ListBox {},
                },
                append = &adw::StatusPage {
                    add_css_class: "compact",
                    set_vexpand: true,
                    set_icon_name: Some("call-start-symbolic"),
                    set_title: &gettext("No Calls Yet"),
                    set_description: Some(&gettext("Voice and video calls appear here")),
                    #[watch]
                    set_visible: model.state.calls && model.state.calls_empty,
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        _root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let list_filter = adw::WrapBox::builder()
            .child_spacing(8)
            .line_spacing(8)
            .natural_line_length(320)
            .build();
        list_filter
            .upcast_ref::<gtk::Widget>()
            .update_property(&[gtk::accessible::Property::Label(&gettext("Lists"))]);
        let mut model = Self {
            state: init.state,
            search_entry: None,
            list_filter: list_filter.clone(),
            list_buttons: Default::default(),
            filters_popover: None,
            filters_button: None,
        };
        let list_filter = &list_filter;
        let chat_view = &init.chat_view;
        let chat_targets = init.chat_targets.clone();
        chat_view.add_css_class("navigation-sidebar");
        chat_view.add_css_class("zaptide-chat-list");
        chat_view.set_single_click_activate(true);
        let chat_sender = sender.clone();
        chat_view.connect_activate(move |_, position| {
            let targets = chat_targets.borrow();
            if let Some((account, chat)) = targets.get(position) {
                let output = if chat == super::ARCHIVED_ENTRY_ID {
                    SidebarOutput::ActivateArchived(account, targets.revision())
                } else {
                    SidebarOutput::ActivateChat(account, chat, targets.revision())
                };
                chat_sender.output(output).unwrap();
            }
        });
        let menu_gesture = gtk::GestureClick::builder().button(3).build();
        let menu_sender = sender.clone();
        let menu_view = chat_view.downgrade();
        let menu_targets = init.chat_targets.clone();
        let show_menu = std::rc::Rc::new(move |gesture: &gtk::Gesture, x, y| {
            let Some(list) = menu_view.upgrade() else {
                return;
            };
            let Some(target) = list
                .pick(x, y, gtk::PickFlags::DEFAULT)
                .and_then(|widget| chat_list_row(&list, widget))
                .and_then(|row| row_target(&row, &menu_targets.borrow()))
            else {
                return;
            };
            gesture.set_state(gtk::EventSequenceState::Claimed);
            menu_sender
                .output(SidebarOutput::ChatMenu { target, x, y })
                .unwrap();
        });
        menu_gesture.connect_pressed({
            let show_menu = show_menu.clone();
            move |gesture, _, x, y| show_menu(gesture.upcast_ref(), x, y)
        });
        chat_view.add_controller(menu_gesture);
        let menu_press = gtk::GestureLongPress::new();
        menu_press.set_touch_only(true);
        menu_press.set_propagation_phase(gtk::PropagationPhase::Capture);
        let pending = std::rc::Rc::new(std::cell::RefCell::new(None::<PressTarget>));
        menu_press.connect_begin({
            let pending = pending.clone();
            let list = chat_view.downgrade();
            let targets = init.chat_targets.clone();
            move |gesture, sequence| {
                let captured = list.upgrade().and_then(|list| {
                    let (x, y) = gesture.point(sequence)?;
                    let row = chat_list_row(&list, list.pick(x, y, gtk::PickFlags::DEFAULT)?)?;
                    PressTarget::capture(&row, &targets.borrow())
                });
                *pending.borrow_mut() = captured;
            }
        });
        menu_press.connect_pressed({
            let pending = pending.clone();
            let list = chat_view.downgrade();
            let targets = init.chat_targets.clone();
            move |gesture, x, y| {
                let captured = pending.borrow_mut().take();
                let valid = captured.as_ref().is_some_and(|captured| {
                    list.upgrade()
                        .and_then(|list| {
                            chat_list_row(&list, list.pick(x, y, gtk::PickFlags::DEFAULT)?)
                        })
                        .is_some_and(|row| captured.matches(&row, &targets.borrow()))
                });
                if valid {
                    show_menu(gesture.upcast_ref(), x, y);
                }
            }
        });
        menu_press.connect_cancel({
            let pending = pending.clone();
            move |_, _| {
                pending.borrow_mut().take();
            }
        });
        menu_press.connect_end({
            let pending = pending.clone();
            move |_, _| {
                pending.borrow_mut().take();
            }
        });
        menu_press.connect_cancelled(move |_| {
            pending.borrow_mut().take();
        });
        chat_view.add_controller(menu_press);
        let menu_keys = gtk::EventControllerKey::new();
        let menu_sender = sender.clone();
        let menu_view = chat_view.downgrade();
        let menu_targets = init.chat_targets;
        menu_keys.connect_key_pressed(move |_, key, _, modifiers| {
            if !keyboard_menu_key(key, modifiers) {
                return gtk::glib::Propagation::Proceed;
            }
            let Some(list) = menu_view.upgrade() else {
                return gtk::glib::Propagation::Proceed;
            };
            let Some(row) = list
                .root()
                .and_then(|root| root.focus())
                .and_then(|focus| chat_list_row(&list, focus))
            else {
                return gtk::glib::Propagation::Proceed;
            };
            let (Some(target), Some(bounds)) = (
                row_target(&row, &menu_targets.borrow()),
                row.compute_bounds(&list),
            ) else {
                return gtk::glib::Propagation::Proceed;
            };
            menu_sender
                .output(SidebarOutput::ChatMenu {
                    target,
                    x: f64::from(bounds.x() + bounds.width() / 2.0),
                    y: f64::from(bounds.y() + bounds.height() / 2.0),
                })
                .unwrap();
            gtk::glib::Propagation::Stop
        });
        chat_view.add_controller(menu_keys);
        let chat_coordinates = super::sidebar_coordinates::SidebarCoordinates::new(chat_view);
        let calls_view = &init.calls_view;
        let status_view = &init.status_view;
        let widgets = view_output!();
        model.filters_popover = widgets.filters_button.popover();
        model.filters_button = Some(widgets.filters_button.downgrade());
        model.sync_list_filter(&model.state, true, &sender, &widgets.filters_button);
        model.search_entry = Some(widgets.search_entry.clone());
        ComponentParts { model, widgets }
    }

    fn update(&mut self, input: Self::Input, sender: ComponentSender<Self>) {
        match input {
            SidebarInput::Sync(state) => {
                // The entry owns its text. Writing the stored query back would
                // race the debounced search-changed and eat typed letters, so
                // only an explicit outside reset clears it.
                if let Some(entry) = &self.search_entry
                    && state.search_resets != self.state.search_resets
                {
                    entry.set_text(&state.search_text);
                }
                let choices_changed = state.list_account != self.state.list_account
                    || state.custom_lists != self.state.custom_lists
                    || state.list_creation_unavailable != self.state.list_creation_unavailable;
                if (choices_changed || state.selected_list != self.state.selected_list)
                    && let Some(button) = self.filters_button.as_ref().and_then(|b| b.upgrade())
                {
                    self.sync_list_filter(&state, choices_changed, &sender, &button);
                }
                if self.state.list_account == state.list_account
                    && self.state.lists_updating
                    && self.state.custom_lists.is_none()
                    && state
                        .custom_lists
                        .as_ref()
                        .is_some_and(|lists| !lists.is_empty())
                    && let Some(popover) = &self.filters_popover
                    && popover.is_mapped()
                {
                    super::list_manager::announce_list_status(
                        popover.upcast_ref(),
                        &gettext("Lists updated"),
                    );
                }
                self.state = state;
            }
        }
    }
}

impl SidebarState {
    fn filters_active(&self) -> bool {
        let filters = self.filters;
        filters.unread_only
            || self.selected_list.is_some()
            || filters.pinned_only
            || filters.private_only
            || filters.groups_only
            || filters.muted != crate::native_chat_list::MutedFilter::default()
    }
}

impl Sidebar {
    pub(super) fn current_search_text(&self) -> Option<String> {
        self.search_entry
            .as_ref()
            .map(|entry| entry.text().to_string())
    }

    #[cfg(test)]
    pub(super) fn list_filter_widget(&self) -> adw::WrapBox {
        self.list_filter.clone()
    }

    fn sync_list_filter(
        &self,
        state: &SidebarState,
        choices_changed: bool,
        sender: &ComponentSender<Self>,
        filters_button: &gtk::MenuButton,
    ) {
        let lists = state.custom_lists.as_deref().unwrap_or_default();
        let selected_name = state.selected_list.as_ref().and_then(|id| {
            lists
                .iter()
                .find(|(candidate, _, _)| candidate == id)
                .map(|(_, name, _)| list_display_name(name.as_deref()))
        });
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        content.append(&gtk::Image::from_icon_name("zaptide-filter-symbolic"));
        if let Some(name) = &selected_name {
            let label = gtk::Label::new(Some(name));
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.set_max_width_chars(12);
            content.append(&label);
        }
        filters_button.set_child(Some(&content));
        let description = selected_name.map_or_else(String::new, |name| {
            gettext("List: {title}").replace("{title}", &name)
        });
        filters_button.update_property(&[gtk::accessible::Property::Description(&description)]);
        if choices_changed {
            let focused = self
                .list_buttons
                .borrow()
                .iter()
                .find(|(_, button)| button.has_focus())
                .map(|(id, _)| id.clone());
            while let Some(child) = self.list_filter.first_child() {
                self.list_filter.remove(&child);
            }
            let mut buttons = Vec::new();
            if let (Some(_), Some(account)) = (&state.custom_lists, state.list_account) {
                for (id, name, color) in lists {
                    let label = list_display_name(name.as_deref());
                    let button = gtk::ToggleButton::new();
                    button.add_css_class("zaptide-list-filter-pill");
                    button.set_tooltip_text(Some(&label));
                    button.update_property(&[gtk::accessible::Property::Label(&label)]);
                    let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                    let dot = gtk::Image::from_icon_name("media-record-symbolic");
                    dot.set_pixel_size(12);
                    dot.set_valign(gtk::Align::Center);
                    dot.add_css_class("zaptide-list-dot");
                    dot.add_css_class("zaptide-list-filter-dot");
                    dot.add_css_class(&color.map_or_else(
                        || "zaptide-list-neutral".to_owned(),
                        |slot| format!("zaptide-list-color-{slot}"),
                    ));
                    dot.set_accessible_role(gtk::AccessibleRole::Presentation);
                    let text = gtk::Label::new(Some(&label));
                    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    text.set_max_width_chars(24);
                    content.append(&dot);
                    content.append(&text);
                    button.set_child(Some(&content));
                    let id = id.clone();
                    let selected_id = id.clone();
                    let sender = sender.clone();
                    button.connect_clicked(move |button| {
                        let _ = sender.output(SidebarOutput::SetCustomList(
                            account,
                            button.is_active().then(|| selected_id.clone()),
                        ));
                    });
                    self.list_filter.append(&button);
                    buttons.push((id, button));
                }
                let create = gtk::Button::from_icon_name("list-add-symbolic");
                create.add_css_class("zaptide-list-filter-new");
                create.update_property(&[gtk::accessible::Property::Label(&gettext("New list"))]);
                create.set_tooltip_text(Some(
                    state
                        .list_creation_unavailable
                        .as_deref()
                        .unwrap_or(&gettext("New list")),
                ));
                create.set_sensitive(state.list_creation_unavailable.is_none());
                let sender = sender.clone();
                let origin = filters_button.downgrade();
                create.connect_clicked(move |_| {
                    if let Some(origin) = origin.upgrade() {
                        let _ = sender.output(SidebarOutput::NewList(account, origin));
                    }
                });
                self.list_filter.append(&create);
            }
            if let Some(id) = focused
                && let Some((_, button)) = buttons.iter().find(|(candidate, _)| candidate == &id)
            {
                button.grab_focus();
            }
            self.list_buttons.replace(buttons);
        }
        for (id, button) in self.list_buttons.borrow().iter() {
            let selected = state.selected_list.as_ref() == Some(id);
            button.set_active(selected);
            if selected {
                button.add_css_class("accent");
            } else {
                button.remove_css_class("accent");
            }
        }
    }

    pub(super) fn is_synced(&self, state: &SidebarState) -> bool {
        self.state == *state
    }
}

#[cfg(test)]
mod press_target_tests {
    use super::*;
    use crate::account::AccountId;

    #[test]
    #[ignore = "needs a display"]
    fn long_press_rejects_reordered_recycled_and_changed_targets() {
        gtk::init().unwrap();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let child = gtk::Label::new(None);
        child.set_widget_name("a");
        row.append(&child);
        let row: gtk::Widget = row.upcast();
        let mut targets = super::super::chats::ChatTargets::default();
        let a = vec!["a".to_owned(), "b".to_owned()];
        let b = vec!["b".to_owned(), "a".to_owned()];
        targets.sync(AccountId::FIRST, &a);

        let press = PressTarget::capture(&row, &targets).unwrap();
        assert!(press.matches(&row, &targets));
        targets.sync(AccountId::FIRST, &a);
        assert!(press.matches(&row, &targets));
        targets.sync(AccountId::FIRST, &b);
        assert!(!press.matches(&row, &targets));
        targets.sync(AccountId::FIRST, &a);
        assert!(!press.matches(&row, &targets));

        let press = PressTarget::capture(&row, &targets).unwrap();
        child.set_widget_name("b");
        child.set_widget_name("a");
        assert!(!press.matches(&row, &targets));

        let press = PressTarget::capture(&row, &targets).unwrap();
        targets.sync(AccountId(2), &a);
        assert!(!press.matches(&row, &targets));
    }
}
