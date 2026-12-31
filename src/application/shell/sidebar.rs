use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
    sync::OnceLock,
};

use adw::subclass::prelude::*;
use gtk4::{self as gtk, gdk, gio, glib, prelude::*};
use libadwaita as adw;

use crate::i18n::gettext;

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

pub(super) struct SidebarInit {
    pub(super) account_button: gtk::MenuButton,
    pub(super) state: SidebarState,
    pub(super) chat_view: gtk::ListView,
    pub(super) calls_view: gtk::ListBox,
    pub(super) status_view: gtk::ListBox,
    pub(super) chat_targets: Rc<RefCell<super::chats::ChatTargets>>,
    pub(super) menu: gio::Menu,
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
    NewStatus,
    NewStatusMedia,
    ShowLiveCall,
}

type OutputCallback = Rc<dyn Fn(SidebarOutput)>;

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
    row: glib::WeakRef<gtk::Widget>,
    child: glib::WeakRef<gtk::Widget>,
    target: super::ChatTarget,
    revision: u64,
    changed: Rc<std::cell::Cell<bool>>,
    handler: Option<glib::SignalHandlerId>,
}

impl PressTarget {
    pub(super) fn capture(row: &gtk::Widget, targets: &super::chats::ChatTargets) -> Option<Self> {
        let child = row.first_child()?;
        let target = row_target(row, targets)?;
        let changed = Rc::new(std::cell::Cell::new(false));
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

fn keyboard_menu_key(key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
    let modifiers = modifiers & gtk::accelerator_get_default_mod_mask();
    (key == gdk::Key::Menu && modifiers.is_empty())
        || (key == gdk::Key::F10 && modifiers == gdk::ModifierType::SHIFT_MASK)
}

fn set_class_active(widget: &impl IsA<gtk::Widget>, class: &str, active: bool) {
    if active {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}

fn set_toggle_blocked(
    button: &gtk::ToggleButton,
    handler: Option<&glib::SignalHandlerId>,
    active: bool,
) {
    if let Some(handler) = handler {
        glib::signal_handler_block(button, handler);
    }
    button.set_active(active);
    if let Some(handler) = handler {
        glib::signal_handler_unblock(button, handler);
    }
}

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(resource = "/org/luminusos/ZapTide/ui/shell/sidebar.ui")]
    pub struct Sidebar {
        #[template_child]
        pub(super) toolbar_view: TemplateChild<adw::ToolbarView>,
        #[template_child]
        pub(super) header_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub(super) chats_header: TemplateChild<adw::HeaderBar>,
        #[template_child]
        pub(super) sidebar_title: TemplateChild<adw::WindowTitle>,
        #[template_child]
        pub(super) refreshing_spinner: TemplateChild<adw::Spinner>,
        #[template_child]
        pub(super) primary_menu_button: TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub(super) new_chat_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) search_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub(super) archived_title: TemplateChild<adw::WindowTitle>,
        #[template_child]
        pub(super) archived_back_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) archived_search_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub(super) live_call_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) live_call_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) search_revealer: TemplateChild<gtk::Revealer>,
        #[template_child]
        pub(super) search_entry: TemplateChild<gtk::SearchEntry>,
        #[template_child]
        pub(super) filters_button: TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub(super) filters_popover: TemplateChild<gtk::Popover>,
        #[template_child]
        pub(super) chat_type_heading: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) all_filter: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub(super) all_filter_content: TemplateChild<adw::ButtonContent>,
        #[template_child]
        pub(super) private_filter: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub(super) private_filter_content: TemplateChild<adw::ButtonContent>,
        #[template_child]
        pub(super) groups_filter: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub(super) groups_filter_content: TemplateChild<adw::ButtonContent>,
        #[template_child]
        pub(super) show_only_heading: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) unread_filter: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub(super) unread_filter_content: TemplateChild<adw::ButtonContent>,
        #[template_child]
        pub(super) pinned_filter: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub(super) pinned_filter_content: TemplateChild<adw::ButtonContent>,
        #[template_child]
        pub(super) muted_filter: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub(super) muted_filter_content: TemplateChild<adw::ButtonContent>,
        #[template_child]
        pub(super) lists_heading: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) list_filter_scroller: TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub(super) list_filter: TemplateChild<adw::WrapBox>,
        #[template_child]
        pub(super) lists_empty_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) lists_updating_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) lists_unavailable_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) section_bar: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) chat_section: TemplateChild<adw::ToggleGroup>,
        #[template_child]
        pub(super) chats_toggle: TemplateChild<adw::Toggle>,
        #[template_child]
        pub(super) status_toggle: TemplateChild<adw::Toggle>,
        #[template_child]
        pub(super) status_unseen_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) calls_toggle: TemplateChild<adw::Toggle>,
        #[template_child]
        pub(super) calls_unseen_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) section_stack: TemplateChild<adw::ViewStack>,
        #[template_child]
        pub(super) chats_stack_page: TemplateChild<adw::ViewStackPage>,
        #[template_child]
        pub(super) chats_scroller: TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub(super) chats_empty_page: TemplateChild<adw::StatusPage>,
        #[template_child]
        pub(super) status_stack_page: TemplateChild<adw::ViewStackPage>,
        #[template_child]
        pub(super) status_scroller: TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub(super) calls_stack_page: TemplateChild<adw::ViewStackPage>,
        #[template_child]
        pub(super) calls_scroller: TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub(super) calls_empty_page: TemplateChild<adw::StatusPage>,
        #[template_child]
        pub(super) mobile_new_chat_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) mobile_status_fabs: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) mobile_new_text_status_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) mobile_new_status_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) bottom_switcher_bar: TemplateChild<adw::ViewSwitcherBar>,

        pub(super) state: RefCell<SidebarState>,
        pub(super) compact: Cell<bool>,
        pub(super) search_open: Cell<bool>,
        pub(super) list_buttons: RefCell<Vec<(String, gtk::ToggleButton)>>,
        pub(super) on_output: OnceCell<OutputCallback>,
        pub(super) section_handler: OnceCell<glib::SignalHandlerId>,
        pub(super) stack_handler: OnceCell<glib::SignalHandlerId>,
        pub(super) search_button_handler: OnceCell<glib::SignalHandlerId>,
        pub(super) archived_search_button_handler: OnceCell<glib::SignalHandlerId>,
        pub(super) all_handler: OnceCell<glib::SignalHandlerId>,
        pub(super) private_handler: OnceCell<glib::SignalHandlerId>,
        pub(super) groups_handler: OnceCell<glib::SignalHandlerId>,
        pub(super) unread_handler: OnceCell<glib::SignalHandlerId>,
        pub(super) pinned_handler: OnceCell<glib::SignalHandlerId>,
        pub(super) muted_handler: OnceCell<glib::SignalHandlerId>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Sidebar {
        const NAME: &'static str = "ZapTideSidebar";
        type Type = super::Sidebar;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            super::super::runtime::ensure_resources_registered();
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for Sidebar {
        fn properties() -> &'static [glib::ParamSpec] {
            static PROPERTIES: OnceLock<Vec<glib::ParamSpec>> = OnceLock::new();
            PROPERTIES.get_or_init(|| vec![glib::ParamSpecBoolean::builder("compact").build()])
        }

        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            match pspec.name() {
                "compact" => {
                    let compact = value.get().expect("compact property must be bool");
                    if self.compact.replace(compact) != compact {
                        self.obj().sync_layout();
                    }
                }
                _ => unimplemented!(),
            }
        }

        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            match pspec.name() {
                "compact" => self.compact.get().to_value(),
                _ => unimplemented!(),
            }
        }

        fn constructed(&self) {
            self.parent_constructed();
            let chats = gettext("Chats");
            self.sidebar_title.set_title(&chats);
            self.refreshing_spinner
                .set_tooltip_text(Some(&gettext("Updating messages")));
            let main_menu = gettext("Main menu");
            self.primary_menu_button.set_tooltip_text(Some(&main_menu));
            self.primary_menu_button
                .update_property(&[gtk::accessible::Property::Label(&main_menu)]);
            let new_chat = gettext("New chat");
            for button in [&*self.new_chat_button, &*self.mobile_new_chat_button] {
                button.set_tooltip_text(Some(&new_chat));
                button.update_property(&[gtk::accessible::Property::Label(&new_chat)]);
            }
            let new_status = gettext("New status");
            self.mobile_new_text_status_button
                .set_tooltip_text(Some(&new_status));
            self.mobile_new_text_status_button
                .update_property(&[gtk::accessible::Property::Label(&new_status)]);
            let media_status = gettext("Photo or video");
            self.mobile_new_status_button
                .set_tooltip_text(Some(&media_status));
            self.mobile_new_status_button
                .update_property(&[gtk::accessible::Property::Label(&media_status)]);
            let search_chats = gettext("Search chats");
            for button in [&*self.search_button, &*self.archived_search_button] {
                button.set_tooltip_text(Some(&search_chats));
                button.update_property(&[gtk::accessible::Property::Label(&search_chats)]);
            }
            self.archived_title.set_title(&gettext("Archived"));
            self.archived_back_button
                .update_property(&[gtk::accessible::Property::Label(&gettext("Back to Chats"))]);
            let return_to_call = gettext("Return to call");
            self.live_call_button
                .set_tooltip_text(Some(&return_to_call));
            self.live_call_button
                .update_property(&[gtk::accessible::Property::Label(&return_to_call)]);
            self.live_call_label.set_label(&return_to_call);
            self.search_entry.set_placeholder_text(Some(&search_chats));
            self.filters_button
                .set_tooltip_text(Some(&gettext("Filters")));
            self.filters_button
                .update_property(&[gtk::accessible::Property::Label(&gettext("Filter chats"))]);
            self.chat_type_heading.set_label(&gettext("Chat Type"));
            let all = gettext("All");
            self.all_filter_content.set_label(&all);
            self.all_filter
                .update_property(&[gtk::accessible::Property::Label(&all)]);
            let private = gettext("Private");
            self.private_filter_content.set_label(&private);
            self.private_filter
                .update_property(&[gtk::accessible::Property::Label(&private)]);
            let groups = gettext("Groups");
            self.groups_filter_content.set_label(&groups);
            self.groups_filter
                .update_property(&[gtk::accessible::Property::Label(&groups)]);
            self.show_only_heading.set_label(&gettext("Show Only"));
            let unread = gettext("Unread");
            self.unread_filter_content.set_label(&unread);
            self.unread_filter
                .update_property(&[gtk::accessible::Property::Label(&unread)]);
            let pinned = gettext("Pinned");
            self.pinned_filter_content.set_label(&pinned);
            self.pinned_filter
                .update_property(&[gtk::accessible::Property::Label(&pinned)]);
            let muted = gettext("Muted");
            self.muted_filter_content.set_label(&muted);
            self.muted_filter
                .update_property(&[gtk::accessible::Property::Label(&muted)]);
            let lists = gettext("Lists");
            self.lists_heading.set_label(&lists);
            self.list_filter
                .upcast_ref::<gtk::Widget>()
                .update_property(&[gtk::accessible::Property::Label(&lists)]);
            self.lists_empty_label
                .set_label(&gettext("No custom lists"));
            self.lists_updating_label
                .set_label(&gettext("Updating lists…"));
            self.lists_unavailable_label
                .set_label(&gettext("Lists aren’t available yet"));
            self.chats_toggle.set_tooltip(&chats);
            self.chats_stack_page.set_title(Some(&chats));
            let updates = gettext("Updates");
            self.status_toggle.set_label(Some(&updates));
            self.status_toggle.set_tooltip(&updates);
            self.status_stack_page.set_title(Some(&updates));
            let calls = gettext("Calls");
            self.calls_toggle.set_label(Some(&calls));
            self.calls_toggle.set_tooltip(&calls);
            self.calls_stack_page.set_title(Some(&calls));
            self.calls_empty_page.set_title(&gettext("No Calls Yet"));
            self.calls_empty_page
                .set_description(Some(&gettext("Voice and video calls appear here")));
        }
    }

    impl WidgetImpl for Sidebar {}
    impl BinImpl for Sidebar {}
}

glib::wrapper! {
    pub struct Sidebar(ObjectSubclass<imp::Sidebar>)
        @extends adw::Bin, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Sidebar {
    pub(super) fn new(init: SidebarInit, on_output: impl Fn(SidebarOutput) + 'static) -> Self {
        let sidebar: Self = glib::Object::new();
        let imp = sidebar.imp();
        let emit: OutputCallback = Rc::new(on_output);
        let _ = imp.on_output.set(emit.clone());

        imp.chats_header.remove(&*imp.refreshing_spinner);
        imp.chats_header.pack_start(&init.account_button);
        imp.chats_header.pack_start(&*imp.refreshing_spinner);
        imp.primary_menu_button.set_menu_model(Some(&init.menu));

        let chat_view = init.chat_view;
        let chat_targets = init.chat_targets.clone();
        chat_view.add_css_class("navigation-sidebar");
        chat_view.add_css_class("zaptide-chat-list");
        chat_view.set_single_click_activate(true);
        chat_view.connect_activate({
            let emit = emit.clone();
            move |_, position| {
                let targets = chat_targets.borrow();
                if let Some((account, chat)) = targets.get(position) {
                    let output = if chat == super::ARCHIVED_ENTRY_ID {
                        SidebarOutput::ActivateArchived(account, targets.revision())
                    } else {
                        SidebarOutput::ActivateChat(account, chat, targets.revision())
                    };
                    emit(output);
                }
            }
        });

        let menu_gesture = gtk::GestureClick::builder().button(3).build();
        let show_menu = Rc::new({
            let emit = emit.clone();
            let menu_view = chat_view.downgrade();
            let menu_targets = init.chat_targets.clone();
            move |gesture: &gtk::Gesture, x, y| {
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
                emit(SidebarOutput::ChatMenu { target, x, y });
            }
        });
        menu_gesture.connect_pressed({
            let show_menu = show_menu.clone();
            move |gesture, _, x, y| show_menu(gesture.upcast_ref(), x, y)
        });
        chat_view.add_controller(menu_gesture);

        let menu_press = gtk::GestureLongPress::new();
        menu_press.set_touch_only(true);
        menu_press.set_propagation_phase(gtk::PropagationPhase::Capture);
        let pending = Rc::new(RefCell::new(None::<PressTarget>));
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
        menu_keys.connect_key_pressed({
            let emit = emit.clone();
            let menu_view = chat_view.downgrade();
            let menu_targets = init.chat_targets;
            move |_, key, _, modifiers| {
                if !keyboard_menu_key(key, modifiers) {
                    return glib::Propagation::Proceed;
                }
                let Some(list) = menu_view.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                let Some(row) = list
                    .root()
                    .and_then(|root| root.focus())
                    .and_then(|focus| chat_list_row(&list, focus))
                else {
                    return glib::Propagation::Proceed;
                };
                let (Some(target), Some(bounds)) = (
                    row_target(&row, &menu_targets.borrow()),
                    row.compute_bounds(&list),
                ) else {
                    return glib::Propagation::Proceed;
                };
                emit(SidebarOutput::ChatMenu {
                    target,
                    x: f64::from(bounds.x() + bounds.width() / 2.0),
                    y: f64::from(bounds.y() + bounds.height() / 2.0),
                });
                glib::Propagation::Stop
            }
        });
        chat_view.add_controller(menu_keys);

        let chat_coordinates = super::sidebar_coordinates::SidebarCoordinates::new(&chat_view);
        imp.chats_scroller.set_child(Some(&chat_coordinates));
        imp.status_scroller.set_child(Some(&init.status_view));
        imp.calls_scroller.set_child(Some(&init.calls_view));

        crate::native_popover::scroll(&imp.filters_popover);
        imp.new_chat_button.connect_clicked({
            let emit = emit.clone();
            move |_| emit(SidebarOutput::NewChat)
        });
        imp.mobile_new_chat_button.connect_clicked({
            let emit = emit.clone();
            move |_| emit(SidebarOutput::NewChat)
        });
        imp.mobile_new_text_status_button.connect_clicked({
            let emit = emit.clone();
            move |_| emit(SidebarOutput::NewStatus)
        });
        imp.mobile_new_status_button.connect_clicked({
            let emit = emit.clone();
            move |_| emit(SidebarOutput::NewStatusMedia)
        });
        imp.archived_back_button.connect_clicked({
            let emit = emit.clone();
            move |_| emit(SidebarOutput::HideArchived)
        });
        imp.live_call_button.connect_clicked({
            let emit = emit.clone();
            move |_| emit(SidebarOutput::ShowLiveCall)
        });
        imp.search_entry.connect_search_changed({
            let emit = emit.clone();
            move |entry| emit(SidebarOutput::SearchChats(entry.text().to_string()))
        });
        imp.search_entry.connect_stop_search({
            let weak = sidebar.downgrade();
            move |_| {
                if let Some(sidebar) = weak.upgrade()
                    && sidebar.imp().compact.get()
                {
                    sidebar.set_search_open(false, false);
                }
            }
        });

        let bind_search_toggle = |button: &gtk::ToggleButton| {
            let weak = sidebar.downgrade();
            button.connect_toggled(move |button| {
                if let Some(sidebar) = weak.upgrade() {
                    sidebar.set_search_open(button.is_active(), true);
                }
            })
        };
        let _ = imp
            .search_button_handler
            .set(bind_search_toggle(&imp.search_button));
        let _ = imp
            .archived_search_button_handler
            .set(bind_search_toggle(&imp.archived_search_button));

        let all_handler = imp.all_filter.connect_toggled({
            let emit = emit.clone();
            move |button| {
                if button.is_active() {
                    emit(SidebarOutput::SetChatKindFilter(
                        crate::native_chat_list::ChatKindFilter::All,
                    ));
                }
            }
        });
        let _ = imp.all_handler.set(all_handler);

        let private_handler = imp.private_filter.connect_toggled({
            let emit = emit.clone();
            move |button| {
                if button.is_active() {
                    emit(SidebarOutput::SetChatKindFilter(
                        crate::native_chat_list::ChatKindFilter::Private,
                    ));
                }
            }
        });
        let _ = imp.private_handler.set(private_handler);

        let groups_handler = imp.groups_filter.connect_toggled({
            let emit = emit.clone();
            move |button| {
                if button.is_active() {
                    emit(SidebarOutput::SetChatKindFilter(
                        crate::native_chat_list::ChatKindFilter::Groups,
                    ));
                }
            }
        });
        let _ = imp.groups_handler.set(groups_handler);

        let unread_handler = imp.unread_filter.connect_toggled({
            let emit = emit.clone();
            move |button| emit(SidebarOutput::SetUnreadFilter(button.is_active()))
        });
        let _ = imp.unread_handler.set(unread_handler);

        let pinned_handler = imp.pinned_filter.connect_toggled({
            let emit = emit.clone();
            move |button| emit(SidebarOutput::SetPinnedFilter(button.is_active()))
        });
        let _ = imp.pinned_handler.set(pinned_handler);

        let muted_handler = imp.muted_filter.connect_toggled({
            let emit = emit.clone();
            move |button| emit(SidebarOutput::SetMutedFilter(button.is_active()))
        });
        let _ = imp.muted_handler.set(muted_handler);

        let section_handler = imp.chat_section.connect_active_name_notify({
            let emit = emit.clone();
            move |group| {
                let name = group.active_name();
                emit(SidebarOutput::ShowCalls(name.as_deref() == Some("calls")));
                emit(SidebarOutput::ShowStatus(name.as_deref() == Some("status")));
            }
        });
        let _ = imp.section_handler.set(section_handler);

        let stack_handler = imp.section_stack.connect_visible_child_name_notify({
            let emit = emit.clone();
            move |stack| {
                let name = stack.visible_child_name();
                emit(SidebarOutput::ShowCalls(name.as_deref() == Some("calls")));
                emit(SidebarOutput::ShowStatus(name.as_deref() == Some("status")));
            }
        });
        let _ = imp.stack_handler.set(stack_handler);

        sidebar.apply_state(init.state, true);
        sidebar
    }

    pub(super) fn compact_at(&self, breakpoint: &adw::Breakpoint) {
        breakpoint.add_setter(self, "compact", Some(&true.to_value()));
    }

    pub(super) fn focus_search(&self) {
        self.set_search_open(true, true);
    }

    pub(super) fn toolbar_view(&self) -> adw::ToolbarView {
        self.imp().toolbar_view.get()
    }

    pub(super) fn chat_section(&self) -> adw::ToggleGroup {
        self.imp().chat_section.get()
    }

    pub(super) fn is_synced(&self, state: &SidebarState) -> bool {
        *self.imp().state.borrow() == *state
    }

    pub(super) fn sync(&self, state: SidebarState) {
        if self.is_synced(&state) {
            return;
        }
        self.apply_state(state, false);
    }

    #[cfg(test)]
    pub(super) fn search_entry(&self) -> gtk::SearchEntry {
        self.imp().search_entry.get()
    }

    pub(super) fn current_search_text(&self) -> Option<String> {
        Some(self.imp().search_entry.text().to_string())
    }

    #[cfg(test)]
    pub(super) fn list_filter_widget(&self) -> adw::WrapBox {
        self.imp().list_filter.get()
    }

    fn set_search_open(&self, open: bool, focus: bool) {
        let imp = self.imp();
        imp.search_open.set(open);
        if !open && !imp.search_entry.text().is_empty() {
            imp.search_entry.set_text("");
        }
        self.sync_layout();
        if open && focus {
            let _ = imp.search_entry.grab_focus();
        }
    }

    fn sync_layout(&self) {
        let imp = self.imp();
        let compact = imp.compact.get();
        let state = imp.state.borrow();
        let search_allowed = !state.calls && !state.status;
        let has_query = !imp.search_entry.text().is_empty();
        let search_revealed = search_allowed && (!compact || imp.search_open.get() || has_query);

        set_class_active(self, "zaptide-mobile-sidebar", compact);
        imp.chats_header.set_show_title(compact);
        imp.sidebar_title.set_title(&if state.calls {
            gettext("Calls")
        } else if state.status {
            gettext("Updates")
        } else {
            gettext("Chats")
        });
        imp.new_chat_button.set_visible(!compact);
        imp.mobile_new_chat_button
            .set_visible(compact && !state.archived && !state.calls && !state.status);
        imp.mobile_status_fabs
            .set_visible(compact && !state.archived && state.status);
        imp.search_button.set_visible(compact && search_allowed);
        imp.archived_search_button
            .set_visible(compact && state.archived);

        let search_active = compact && search_revealed;
        set_toggle_blocked(
            &imp.search_button,
            imp.search_button_handler.get(),
            search_active && !state.archived,
        );
        set_toggle_blocked(
            &imp.archived_search_button,
            imp.archived_search_button_handler.get(),
            search_active && state.archived,
        );

        let hidden_filters = compact && state.filters_active() && !search_revealed;
        set_class_active(
            &*imp.search_button,
            "zaptide-filters-active",
            hidden_filters && !state.archived,
        );
        set_class_active(
            &*imp.archived_search_button,
            "zaptide-filters-active",
            hidden_filters && state.archived,
        );

        imp.search_revealer.set_transition_type(if compact {
            gtk::RevealerTransitionType::SlideDown
        } else {
            gtk::RevealerTransitionType::None
        });
        imp.search_revealer.set_visible(search_allowed);
        imp.search_revealer.set_reveal_child(search_revealed);

        imp.section_bar.set_visible(!state.archived && !compact);
        imp.bottom_switcher_bar
            .set_reveal(compact && !state.archived);
    }

    fn apply_state(&self, state: SidebarState, initial: bool) {
        let imp = self.imp();
        let prev = imp.state.borrow().clone();

        // The entry owns its text. Writing the stored query back would race the
        // debounced search-changed and eat typed letters, so only an explicit
        // outside reset clears it.
        if !initial && state.search_resets != prev.search_resets {
            imp.search_entry.set_text(&state.search_text);
            imp.search_open.set(!state.search_text.is_empty());
        }
        if (state.calls || state.status) && imp.search_entry.text().is_empty() {
            imp.search_open.set(false);
        }

        let choices_changed = initial
            || state.list_account != prev.list_account
            || state.custom_lists != prev.custom_lists
            || state.list_creation_unavailable != prev.list_creation_unavailable;
        if choices_changed || state.selected_list != prev.selected_list {
            self.sync_list_filter(&state, choices_changed);
        }
        if !initial
            && prev.list_account == state.list_account
            && prev.lists_updating
            && prev.custom_lists.is_none()
            && state
                .custom_lists
                .as_ref()
                .is_some_and(|lists| !lists.is_empty())
            && imp.filters_popover.is_mapped()
        {
            super::list_manager::announce_list_status(
                imp.filters_popover.upcast_ref(),
                &gettext("Lists updated"),
            );
        }

        imp.header_stack
            .set_visible_child_name(if state.archived { "archived" } else { "chats" });
        imp.refreshing_spinner.set_visible(state.refreshing);
        imp.live_call_button.set_visible(state.live_call);
        set_class_active(
            &*imp.filters_button,
            "zaptide-filters-active",
            state.filters_active(),
        );

        let all_active = !state.filters.private_only && !state.filters.groups_only;
        set_toggle_blocked(&imp.all_filter, imp.all_handler.get(), all_active);
        set_class_active(&*imp.all_filter, "accent", all_active);

        set_toggle_blocked(
            &imp.private_filter,
            imp.private_handler.get(),
            state.filters.private_only,
        );
        set_class_active(&*imp.private_filter, "accent", state.filters.private_only);

        set_toggle_blocked(
            &imp.groups_filter,
            imp.groups_handler.get(),
            state.filters.groups_only,
        );
        set_class_active(&*imp.groups_filter, "accent", state.filters.groups_only);

        set_toggle_blocked(
            &imp.unread_filter,
            imp.unread_handler.get(),
            state.filters.unread_only,
        );
        set_class_active(&*imp.unread_filter, "accent", state.filters.unread_only);

        set_toggle_blocked(
            &imp.pinned_filter,
            imp.pinned_handler.get(),
            state.filters.pinned_only,
        );
        set_class_active(&*imp.pinned_filter, "accent", state.filters.pinned_only);

        let muted_only = state.filters.muted == crate::native_chat_list::MutedFilter::Only;
        set_toggle_blocked(&imp.muted_filter, imp.muted_handler.get(), muted_only);
        set_class_active(&*imp.muted_filter, "accent", muted_only);

        imp.list_filter_scroller
            .set_visible(state.custom_lists.is_some());
        imp.lists_empty_label
            .set_visible(state.custom_lists.as_ref().is_some_and(Vec::is_empty));
        imp.lists_updating_label
            .set_visible(state.custom_lists.is_none() && state.lists_updating);
        imp.lists_unavailable_label
            .set_visible(state.custom_lists.is_none() && !state.lists_updating);

        imp.status_unseen_label.set_visible(state.status_unseen > 0);
        imp.status_unseen_label
            .set_label(&state.status_unseen.to_string());
        imp.calls_unseen_label.set_visible(state.calls_unseen > 0);
        imp.calls_unseen_label
            .set_label(&state.calls_unseen.to_string());

        let status_badge = state.status_unseen.min(u32::MAX as usize) as u32;
        imp.status_stack_page.set_badge_number(status_badge);
        imp.status_stack_page.set_needs_attention(status_badge > 0);
        let calls_badge = state.calls_unseen.min(u32::MAX as usize) as u32;
        imp.calls_stack_page.set_badge_number(calls_badge);
        imp.calls_stack_page.set_needs_attention(calls_badge > 0);

        let active_section = if state.calls {
            "calls"
        } else if state.status {
            "status"
        } else {
            "chats"
        };
        if let Some(handler) = imp.section_handler.get() {
            glib::signal_handler_block(&*imp.chat_section, handler);
            imp.chat_section.set_active_name(Some(active_section));
            glib::signal_handler_unblock(&*imp.chat_section, handler);
        } else {
            imp.chat_section.set_active_name(Some(active_section));
        }
        if let Some(handler) = imp.stack_handler.get() {
            glib::signal_handler_block(&*imp.section_stack, handler);
            imp.section_stack.set_visible_child_name(active_section);
            glib::signal_handler_unblock(&*imp.section_stack, handler);
        } else {
            imp.section_stack.set_visible_child_name(active_section);
        }

        imp.chats_scroller.set_visible(!state.empty);
        imp.chats_empty_page.set_visible(state.empty);
        imp.chats_empty_page.set_icon_name(Some(state.empty_icon));
        if state.selected_list_empty {
            imp.chats_empty_page
                .set_title(&gettext("No Chats in This List"));
            imp.chats_empty_page.set_description(None);
        } else {
            imp.chats_empty_page.set_title(&state.empty_title);
            imp.chats_empty_page
                .set_description(Some(state.empty_description.as_str()));
        }

        imp.calls_scroller.set_visible(!state.calls_empty);
        imp.calls_empty_page.set_visible(state.calls_empty);

        *imp.state.borrow_mut() = state;
        self.sync_layout();
    }

    fn sync_list_filter(&self, state: &SidebarState, choices_changed: bool) {
        let imp = self.imp();
        let Some(emit) = imp.on_output.get() else {
            return;
        };
        let filters_button = imp.filters_button.get();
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
            let focused = imp
                .list_buttons
                .borrow()
                .iter()
                .find(|(_, button)| button.has_focus())
                .map(|(id, _)| id.clone());
            while let Some(child) = imp.list_filter.first_child() {
                imp.list_filter.remove(&child);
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
                    let emit = emit.clone();
                    button.connect_clicked(move |button| {
                        emit(SidebarOutput::SetCustomList(
                            account,
                            button.is_active().then(|| selected_id.clone()),
                        ));
                    });
                    imp.list_filter.append(&button);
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
                let emit = emit.clone();
                let origin = filters_button.downgrade();
                create.connect_clicked(move |_| {
                    if let Some(origin) = origin.upgrade() {
                        emit(SidebarOutput::NewList(account, origin));
                    }
                });
                imp.list_filter.append(&create);
            }
            if let Some(id) = focused
                && let Some((_, button)) = buttons.iter().find(|(candidate, _)| candidate == &id)
            {
                button.grab_focus();
            }
            imp.list_buttons.replace(buttons);
        }
        for (id, button) in imp.list_buttons.borrow().iter() {
            let selected = state.selected_list.as_ref() == Some(id);
            button.set_active(selected);
            set_class_active(button, "accent", selected);
        }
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
