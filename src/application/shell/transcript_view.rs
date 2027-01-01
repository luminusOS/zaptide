use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
};

use adw::subclass::prelude::*;
use gtk4::{self as gtk, gdk, glib, prelude::*};
use libadwaita as adw;

use crate::i18n::gettext;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct TranscriptState {
    pub(super) request_epoch: u64,
    pub(super) active: bool,
    pub(super) has_messages: bool,
    pub(super) history_complete: bool,
    pub(super) loading_older: bool,
    pub(super) recent_messages_pending: usize,
}

impl TranscriptState {
    fn has_older(self) -> bool {
        self.active && self.has_messages && !self.history_complete
    }

    fn can_load_older(self) -> bool {
        self.has_older() && !self.loading_older
    }
}

pub(super) struct TranscriptViewInit {
    pub(super) state: TranscriptState,
    pub(super) message_view: gtk::ListView,
}

pub(super) fn at_end(adjustment: &gtk::Adjustment) -> bool {
    adjustment.upper() - adjustment.value() - adjustment.page_size() <= 48.0
}

#[derive(Debug)]
pub(super) enum TranscriptViewOutput {
    LoadOlder(u64),
    SelectMessage(u32),
    ScrollToRecentMessages,
    AtEnd,
}

type OutputCallback = Rc<dyn Fn(TranscriptViewOutput)>;

fn empty_description(list_name: Option<&str>) -> glib::GString {
    let text = list_name.map_or_else(
        || gettext("Choose a chat from the list to start messaging."),
        |name| {
            gettext("Choose a conversation from {list} to start messaging.").replace("{list}", name)
        },
    );
    glib::markup_escape_text(&text)
}

fn sync_history_header(header: &gtk::ListHeader, state: TranscriptState) {
    let Some(button) = header.child().and_downcast::<gtk::Button>() else {
        return;
    };
    let visible = header.start() == 0 && state.has_older();
    super::set_older_button_available(
        &button,
        visible && !state.loading_older,
        state.loading_older,
    );
    button.set_visible(visible);
}

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(resource = "/org/luminusos/ZapTide/ui/shell/transcript-view.ui")]
    pub struct TranscriptView {
        #[template_child]
        pub(super) stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub(super) empty_page: TemplateChild<adw::StatusPage>,
        #[template_child]
        pub(super) message_scroller: TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub(super) jump_revealer: TemplateChild<gtk::Revealer>,
        #[template_child]
        pub(super) jump_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) recent_messages_label: TemplateChild<gtk::Label>,

        pub(super) state: Cell<TranscriptState>,
        pub(super) away_from_end: Cell<bool>,
        pub(super) history_headers: Rc<RefCell<Vec<glib::WeakRef<gtk::ListHeader>>>>,
        pub(super) on_output: OnceCell<OutputCallback>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TranscriptView {
        const NAME: &'static str = "ZapTideTranscriptView";
        type Type = super::TranscriptView;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            super::super::runtime::ensure_resources_registered();
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for TranscriptView {
        fn constructed(&self) {
            self.parent_constructed();
            self.empty_page
                .set_title(&gettext("No Conversation Selected"));
            self.empty_page
                .set_description(Some(&empty_description(None)));
            let button = self.jump_button.downgrade();
            self.jump_revealer
                .connect_child_revealed_notify(move |revealer| {
                    if !revealer.reveals_child()
                        && let Some(button) = button.upgrade()
                    {
                        button.set_visible(false);
                    }
                });
        }
    }

    impl WidgetImpl for TranscriptView {}
    impl BinImpl for TranscriptView {}
}

glib::wrapper! {
    pub struct TranscriptView(ObjectSubclass<imp::TranscriptView>)
        @extends adw::Bin, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl TranscriptView {
    pub(super) fn new(
        init: TranscriptViewInit,
        on_output: impl Fn(TranscriptViewOutput) + 'static,
    ) -> Self {
        let view: Self = glib::Object::new();
        let imp = view.imp();
        let emit: OutputCallback = Rc::new(on_output);
        let _ = imp.on_output.set(emit.clone());

        let message_view = init.message_view;
        message_view.add_css_class("zaptide-transcript");
        message_view.set_single_click_activate(true);
        message_view.connect_activate({
            let emit = emit.clone();
            move |_, position| emit(TranscriptViewOutput::SelectMessage(position))
        });
        imp.message_scroller.set_child(Some(&message_view));

        imp.jump_button.connect_clicked({
            let emit = emit.clone();
            move |_| emit(TranscriptViewOutput::ScrollToRecentMessages)
        });

        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup({
            let weak_view = view.downgrade();
            move |_, object| {
                let header = object
                    .downcast_ref::<gtk::ListHeader>()
                    .expect("list header");
                let button = super::older_history_button();
                button.connect_clicked({
                    let weak_view = weak_view.clone();
                    move |_| {
                        if let Some(view) = weak_view.upgrade() {
                            let epoch = view.imp().state.get().request_epoch;
                            view.request_load_older(epoch);
                        }
                    }
                });
                header.set_child(Some(&button));
            }
        });
        factory.connect_bind({
            let headers = imp.history_headers.clone();
            let weak_view = view.downgrade();
            move |_, object| {
                let header = object
                    .downcast_ref::<gtk::ListHeader>()
                    .expect("list header");
                headers.borrow_mut().push(header.downgrade());
                if let Some(view) = weak_view.upgrade() {
                    sync_history_header(header, view.imp().state.get());
                }
            }
        });
        factory.connect_unbind({
            let headers = imp.history_headers.clone();
            move |_, object| {
                let header = object
                    .downcast_ref::<gtk::ListHeader>()
                    .expect("list header");
                if let Some(child) = header.child() {
                    child.set_visible(false);
                }
                headers
                    .borrow_mut()
                    .retain(|weak| weak.upgrade().is_some_and(|current| current != *header));
            }
        });
        factory.connect_teardown(|_, object| {
            if let Some(header) = object.downcast_ref::<gtk::ListHeader>() {
                header.set_child(None::<&gtk::Widget>);
            }
        });
        message_view.set_header_factory(Some(&factory));

        // GTK's list-item focus traversal skips interactive section headers.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed({
            let headers = imp.history_headers.clone();
            move |_, key, _, modifiers| {
                let backward = key == gdk::Key::ISO_Left_Tab
                    || (key == gdk::Key::Tab && modifiers.contains(gdk::ModifierType::SHIFT_MASK));
                if !backward && key != gdk::Key::Tab {
                    return glib::Propagation::Proceed;
                }
                for header in headers.borrow().iter().filter_map(glib::WeakRef::upgrade) {
                    let Some(button) = header.child().and_downcast::<gtk::Button>() else {
                        continue;
                    };
                    if !button.is_visible() || !button.is_sensitive() {
                        continue;
                    }
                    let Some(row) = button.parent().and_then(|header| header.next_sibling()) else {
                        continue;
                    };
                    if !backward {
                        if button.has_focus() && row.grab_focus() {
                            super::motion::cancel_auto_scroll();
                            return glib::Propagation::Stop;
                        }
                        continue;
                    }
                    if button.has_focus() {
                        continue;
                    }
                    let Some(focused) = row.root().and_then(|root| root.focus()) else {
                        continue;
                    };
                    if focused != row && !focused.is_ancestor(&row) {
                        continue;
                    }
                    if !row.has_focus() && row.child_focus(gtk::DirectionType::TabBackward) {
                        return glib::Propagation::Stop;
                    }
                    if button.grab_focus() {
                        super::motion::cancel_auto_scroll();
                        if let Some(scroller) = button
                            .ancestor(gtk::ScrolledWindow::static_type())
                            .and_downcast::<gtk::ScrolledWindow>()
                        {
                            scroller.vadjustment().set_value(0.0);
                        }
                        return glib::Propagation::Stop;
                    }
                }
                glib::Propagation::Proceed
            }
        });
        imp.message_scroller.add_controller(keys);

        super::motion::install_scroll_cancellation(&imp.message_scroller, &message_view);
        super::motion::install_end_following(&imp.message_scroller);

        let adjustment = imp.message_scroller.vadjustment();
        let report_position = {
            let weak_view = view.downgrade();
            move |adjustment: &gtk::Adjustment, moved: bool| {
                let Some(view) = weak_view.upgrade() else {
                    return;
                };
                if adjustment.page_size() <= 0.0 {
                    return;
                }
                let now_away = !at_end(adjustment);
                if view.imp().away_from_end.replace(now_away) != now_away {
                    view.sync_jump_button();
                }
                if !now_away && (moved || view.imp().state.get().recent_messages_pending > 0) {
                    emit(TranscriptViewOutput::AtEnd);
                }
            }
        };
        let on_value_changed = report_position.clone();
        adjustment.connect_value_changed(move |adjustment| on_value_changed(adjustment, true));
        adjustment.connect_changed(move |adjustment| report_position(adjustment, false));

        view.apply_state(init.state);
        view
    }

    pub(super) fn is_synced(&self, state: &TranscriptState) -> bool {
        self.imp().state.get() == *state
    }

    /// Whether the reader is offered older messages.
    #[cfg(test)]
    pub(in crate::application) fn offers_older(&self) -> bool {
        self.imp().state.get().has_older()
    }

    pub(super) fn sync(&self, state: TranscriptState) {
        if self.is_synced(&state) {
            return;
        }
        self.apply_state(state);
    }

    pub(super) fn set_empty_list_name(&self, list_name: Option<&str>) {
        self.imp()
            .empty_page
            .set_description(Some(&empty_description(list_name)));
    }

    #[cfg(test)]
    pub(super) fn visible_child_name(&self) -> Option<glib::GString> {
        self.imp().stack.visible_child_name()
    }

    pub(super) fn request_load_older(&self, epoch: u64) {
        let state = self.imp().state.get();
        if state.request_epoch == epoch
            && state.can_load_older()
            && let Some(emit) = self.imp().on_output.get()
        {
            emit(TranscriptViewOutput::LoadOlder(epoch));
        }
    }

    fn apply_state(&self, state: TranscriptState) {
        let imp = self.imp();
        let previous = imp.state.replace(state);
        imp.stack.set_visible_child_name(if state.active {
            "conversation"
        } else {
            "empty"
        });
        self.sync_jump_button();
        if previous.recent_messages_pending == 0 && state.recent_messages_pending > 0 {
            imp.jump_button.announce(
                &gettext("New messages"),
                gtk::AccessibleAnnouncementPriority::Medium,
            );
        }
        imp.history_headers.borrow_mut().retain(|weak| {
            let Some(header) = weak.upgrade() else {
                return false;
            };
            sync_history_header(&header, state);
            true
        });
    }

    fn sync_jump_button(&self) {
        let imp = self.imp();
        let state = imp.state.get();
        let count = state.recent_messages_pending;
        let label = if count > 0 {
            imp.recent_messages_label.set_label(&count.to_string());
            format!("{} ({count})", gettext("Go to new messages"))
        } else {
            gettext("Go to latest message")
        };
        imp.recent_messages_label.set_visible(count > 0);
        imp.jump_button.set_tooltip_text(Some(&label));
        imp.jump_button
            .update_property(&[gtk::accessible::Property::Label(&label)]);
        let show = state.active && state.has_messages && imp.away_from_end.get();
        imp.jump_button
            .set_visible(show || imp.jump_revealer.is_child_revealed());
        imp.jump_revealer.set_reveal_child(show);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::application::list_view::{ListRowItem, TypedListView};

    pub(in crate::application) fn capture_history_fixture(window: &gtk::Window, name: &str) {
        let Ok(directory) = std::env::var("ZAPTIDE_HISTORY_CAPTURE_DIR") else {
            return;
        };
        assert_eq!(
            std::env::var("ZAPTIDE_TEST_PRIVATE_WAYLAND").as_deref(),
            Ok("1")
        );
        let paintable = gtk::WidgetPaintable::new(Some(window));
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(
            &snapshot,
            f64::from(window.width()),
            f64::from(window.height()),
        );
        let node = snapshot.to_node().expect("fixture render node");
        let texture = window
            .renderer()
            .expect("fixture renderer")
            .render_texture(&node, None);
        texture
            .save_to_png(std::path::Path::new(&directory).join(format!("{name}.png")))
            .expect("fixture screenshot");
    }

    fn paginated_state() -> TranscriptState {
        TranscriptState {
            request_epoch: 0,
            active: true,
            has_messages: true,
            history_complete: false,
            loading_older: false,
            recent_messages_pending: 0,
        }
    }

    #[test]
    fn older_history_requires_an_active_nonempty_conversation() {
        let state = paginated_state();
        assert!(state.has_older());
        assert!(
            !TranscriptState {
                active: false,
                ..state
            }
            .has_older()
        );
        assert!(
            !TranscriptState {
                has_messages: false,
                ..state
            }
            .has_older()
        );
    }

    #[test]
    fn running_request_preserves_the_control_but_blocks_activation() {
        let state = TranscriptState {
            loading_older: true,
            ..paginated_state()
        };
        assert!(state.has_older());
        assert!(!state.can_load_older());
        assert!(paginated_state().can_load_older());
    }

    #[test]
    fn completed_history_has_no_pagination_control() {
        let state = TranscriptState {
            history_complete: true,
            ..paginated_state()
        };
        assert!(!state.has_older());
        assert!(!state.can_load_older());
    }

    #[test]
    #[ignore = "needs a display"]
    fn jump_button_tracks_transcript_growth_without_scrolling() {
        struct Row;
        impl ListRowItem for Row {
            type Root = gtk::Box;
            type Widgets = ();
            fn setup(_item: &gtk::ListItem) -> (gtk::Box, ()) {
                let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
                root.set_height_request(100);
                (root, ())
            }
            fn bind(&mut self, _widgets: &mut (), _root: &mut gtk::Box) {}
        }

        gtk::init().expect("display");
        adw::init().expect("libadwaita");
        let context = glib::MainContext::default();
        let spin = || {
            let end = std::time::Instant::now() + std::time::Duration::from_millis(400);
            while std::time::Instant::now() < end {
                context.iteration(false);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };
        let mut list = TypedListView::<Row, gtk::NoSelection>::new();
        let events = Rc::new(RefCell::new(Vec::new()));
        let captured_events = events.clone();
        let view = TranscriptView::new(
            TranscriptViewInit {
                state: TranscriptState {
                    request_epoch: 0,
                    active: true,
                    has_messages: true,
                    history_complete: true,
                    loading_older: false,
                    recent_messages_pending: 0,
                },
                message_view: list.view.clone(),
            },
            move |output| captured_events.borrow_mut().push(output),
        );
        let window = gtk::Window::builder()
            .default_width(360)
            .default_height(400)
            .child(&view)
            .build();
        window.present();
        spin();
        list.extend_from_iter((0..60).map(|_| Row));
        spin();

        fn find(widget: &gtk::Widget) -> Option<gtk::Button> {
            if let Some(button) = widget.downcast_ref::<gtk::Button>()
                && button.has_css_class("zaptide-jump-button")
            {
                return Some(button.clone());
            }
            let mut child = widget.first_child();
            while let Some(current) = child {
                if let Some(button) = find(&current) {
                    return Some(button);
                }
                child = current.next_sibling();
            }
            None
        }
        let button = find(view.upcast_ref()).expect("jump button");
        assert_eq!(button.icon_name().as_deref(), Some("go-down-symbolic"));
        assert!(!button.has_css_class("suggested-action"));
        window.set_default_size(1200, 400);
        spin();
        assert_eq!(list.view.width(), view.width());
        let adjustment = list
            .view
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>()
            .expect("scroller")
            .vadjustment();
        adjustment.set_value(0.0);
        spin();
        assert!(button.is_mapped());
        let state = view.imp().state.get();
        let badge = &view.imp().recent_messages_label;
        assert!(!badge.is_mapped());
        view.sync(TranscriptState {
            recent_messages_pending: 12,
            ..state
        });
        spin();
        assert!(button.is_mapped() && badge.is_mapped());
        assert_eq!(badge.text(), "12");
        assert!(!badge.can_target());
        let bounds = badge.compute_bounds(&button).unwrap();
        assert!(bounds.y() < 0.0 && bounds.y() + bounds.height() > 0.0);
        button.emit_clicked();
        assert!(
            events
                .borrow()
                .iter()
                .any(|event| matches!(event, TranscriptViewOutput::ScrollToRecentMessages))
        );
        view.sync(state);
        adjustment.set_value(adjustment.upper() - adjustment.page_size());
        spin();
        assert!(!button.is_mapped() && !badge.is_mapped());
        adjustment.set_value(0.0);
        spin();
        window.set_visible(false);
        spin();
        adjustment.configure(0.0, 0.0, 200.0, 1.0, 10.0, 100.0);
        spin();
        events.borrow_mut().clear();
        let changed = Rc::new(Cell::new(0));
        let value_changed = Rc::new(Cell::new(0));
        adjustment.connect_changed({
            let changed = changed.clone();
            move |_| changed.set(changed.get() + 1)
        });
        adjustment.connect_value_changed({
            let value_changed = value_changed.clone();
            move |_| value_changed.set(value_changed.get() + 1)
        });

        adjustment.set_upper(1000.0);
        spin();
        assert_eq!(adjustment.value(), 0.0);
        assert!(changed.get() > 0, "upper growth emits changed");
        assert_eq!(value_changed.get(), 0, "upper growth does not move value");
        assert!(button.get_visible(), "newer rows are below the viewport");
        assert!(
            !events
                .borrow()
                .iter()
                .any(|event| matches!(event, TranscriptViewOutput::AtEnd))
        );

        changed.set(0);
        adjustment.set_upper(100.0);
        spin();
        assert_eq!(adjustment.value(), 0.0);
        assert!(changed.get() > 0, "upper reduction emits changed");
        assert_eq!(
            value_changed.get(),
            0,
            "upper reduction does not move value"
        );
        assert!(!button.get_visible(), "button hides when bounds shrink");
        assert!(
            !events
                .borrow()
                .iter()
                .any(|event| matches!(event, TranscriptViewOutput::AtEnd))
        );

        adjustment.set_upper(1000.0);
        spin();
        assert_eq!(
            adjustment.value(),
            900.0,
            "growth follows a view resting at the end"
        );
        assert!(!button.get_visible());
        adjustment.set_value(0.0);
        spin();
        assert!(button.get_visible());
        events.borrow_mut().clear();
        adjustment.set_value(900.0);
        spin();
        assert!(value_changed.get() > 0, "scrolling emits value-changed");
        assert!(!button.get_visible(), "button hides at the end");
        assert!(
            events
                .borrow()
                .iter()
                .any(|event| matches!(event, TranscriptViewOutput::AtEnd))
        );
    }

    #[test]
    #[ignore = "requires a private Wayland test session"]
    fn older_button_follows_the_scroll_position() {
        struct Row(bool);
        impl ListRowItem for Row {
            type Root = gtk::Box;
            type Widgets = ();
            fn setup(_item: &gtk::ListItem) -> (gtk::Box, ()) {
                let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
                let label = gtk::Label::new(Some("Synthetic message"));
                label.set_valign(gtk::Align::Start);
                root.append(&label);
                root.append(&gtk::Button::with_label("First message control"));
                root.append(&gtk::Button::with_label("Second message control"));
                (root, ())
            }
            fn bind(&mut self, _widgets: &mut (), root: &mut gtk::Box) {
                root.set_height_request(if self.0 { 800 } else { 100 });
                root.set_widget_name(if self.0 {
                    "synthetic-anchor"
                } else {
                    "synthetic-row"
                });
            }
        }

        gtk::init().expect("display");
        adw::init().expect("libadwaita");
        let context = glib::MainContext::default();
        let spin = || {
            let end = std::time::Instant::now() + std::time::Duration::from_millis(400);
            while std::time::Instant::now() < end {
                context.iteration(false);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };

        let mut list = TypedListView::<Row, gtk::NoSelection>::new();
        list.extend_from_iter((0..60).map(|index| Row(index == 0)));
        let manager = adw::StyleManager::default();
        manager.set_color_scheme(
            if std::env::var("ZAPTIDE_HISTORY_THEME").as_deref() == Ok("dark") {
                adw::ColorScheme::ForceDark
            } else {
                adw::ColorScheme::ForceLight
            },
        );
        if std::env::var("ZAPTIDE_HISTORY_THEME").as_deref() == Ok("contrast") {
            assert!(
                manager.is_high_contrast(),
                "fixture must enable actual high contrast"
            );
        }
        let state = TranscriptState {
            request_epoch: 0,
            active: true,
            has_messages: true,
            history_complete: false,
            loading_older: false,
            recent_messages_pending: 0,
        };
        let events = Rc::new(RefCell::new(Vec::new()));
        let captured = events.clone();
        let view = TranscriptView::new(
            TranscriptViewInit {
                state,
                message_view: list.view.clone(),
            },
            move |output| captured.borrow_mut().push(output),
        );
        let header = adw::HeaderBar::new();
        let title = gtk::Button::with_label("Chat details");
        header.set_title_widget(Some(&title));
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&view));
        let window = gtk::Window::builder()
            .default_width(360)
            .default_height(400)
            .child(&toolbar)
            .title("ZapTide History Fixture")
            .build();
        window.present();
        spin();
        fn find_button(widget: &gtk::Widget) -> Option<gtk::Button> {
            if let Some(button) = widget.downcast_ref::<gtk::Button>()
                && button.has_css_class("zaptide-load-older")
            {
                return Some(button.clone());
            }
            let mut child = widget.first_child();
            while let Some(current) = child {
                if let Some(button) = find_button(&current) {
                    return Some(button);
                }
                child = current.next_sibling();
            }
            None
        }
        let button = find_button(list.view.upcast_ref()).expect("inline history button");

        let scroller = list
            .view
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>()
            .expect("scroller");
        let adjustment = scroller.vadjustment();
        let viewport_height = scroller.height();
        adjustment.set_value(0.0);
        spin();
        assert!(
            button.ancestor(gtk::ListView::static_type()).is_some(),
            "older history belongs above the oldest message inside the list"
        );
        assert!(
            adjustment.upper() > adjustment.page_size() + 800.0,
            "the fixture must overflow"
        );
        assert!(button.is_sensitive(), "scrolled to the start");
        let button_bounds = button.compute_bounds(&window).expect("button bounds");
        let scroller_bounds = scroller.compute_bounds(&window).expect("scroller bounds");
        assert!(
            button_bounds.y() >= scroller_bounds.y(),
            "button={button_bounds:?}, scroller={scroller_bounds:?}, adjustment={}",
            adjustment.value()
        );
        assert!(
            button_bounds.y() + button_bounds.height()
                <= scroller_bounds.y() + scroller_bounds.height()
        );
        capture_history_fixture(&window, "oldest");

        adjustment.set_value(adjustment.upper() - adjustment.page_size());
        spin();
        assert!(!button.is_mapped(), "absent while reading newer messages");
        capture_history_fixture(&window, "recent");
        assert_eq!(scroller.height(), viewport_height, "viewport must not move");
        adjustment.set_value(400.0);
        spin();
        assert!(
            !button.is_mapped(),
            "not offered before the oldest boundary"
        );
        assert_eq!(scroller.height(), viewport_height, "the viewport moved");
        assert!((adjustment.value() - 400.0).abs() <= 1.0);

        adjustment.set_value(500.0);
        spin();
        assert!(!button.is_mapped());
        assert_eq!(scroller.height(), viewport_height, "viewport must not move");
        assert!((adjustment.value() - 500.0).abs() <= 1.0);

        adjustment.set_value(0.0);
        spin();
        assert!(
            button.grab_focus(),
            "older-history action is keyboard focusable"
        );
        super::super::sidebar_runtime_tests::native_wayland_input(&window, &scroller, "Tab");
        spin();
        assert!(!button.has_focus(), "Tab leaves the history action");
        super::super::sidebar_runtime_tests::native_wayland_input(&window, &scroller, "Shift+Tab");
        spin();
        assert!(button.has_focus(), "Shift+Tab reaches the history action");
        let message_root = button
            .parent()
            .and_then(|header| header.next_sibling())
            .and_then(|row| row.first_child())
            .expect("first message widget");
        let first_control = message_root
            .first_child()
            .and_then(|label| label.next_sibling())
            .and_downcast::<gtk::Button>()
            .expect("first message control");
        let second_control = first_control
            .next_sibling()
            .and_downcast::<gtk::Button>()
            .expect("second message control");
        assert!(second_control.grab_focus());
        super::super::sidebar_runtime_tests::native_wayland_input(&window, &scroller, "Shift+Tab");
        spin();
        assert!(
            first_control.has_focus(),
            "Shift+Tab must preserve traversal inside a message"
        );
        assert!(
            !button.has_focus(),
            "message controls must not jump to history"
        );
        assert!(button.grab_focus());
        super::super::sidebar_runtime_tests::native_wayland_input(&window, &scroller, "space");
        spin();
        assert!(
            events
                .borrow()
                .iter()
                .any(|event| matches!(event, TranscriptViewOutput::LoadOlder(0)))
        );
        events.borrow_mut().clear();
        view.sync(TranscriptState {
            request_epoch: 1,
            ..state
        });
        view.request_load_older(0);
        spin();
        assert!(
            !events
                .borrow()
                .iter()
                .any(|event| matches!(event, TranscriptViewOutput::LoadOlder(_))),
            "a queued click must not load a replacement conversation"
        );
        view.sync(state);
        spin();
        assert_eq!(
            scroller.height(),
            viewport_height,
            "focus must not move the viewport"
        );
        view.sync(TranscriptState {
            loading_older: true,
            ..state
        });
        spin();
        assert!(!button.is_sensitive(), "disabled while loading");
        assert_eq!(
            scroller.height(),
            viewport_height,
            "loading state must not move the viewport"
        );
        capture_history_fixture(&window, "loading");

        view.sync(TranscriptState {
            history_complete: true,
            ..state
        });
        spin();
        assert!(!button.is_visible(), "hidden once history is complete");
        assert!(!button.is_mapped(), "hidden control is unmapped");
        assert_eq!(
            scroller.height(),
            viewport_height,
            "completion must not move the viewport"
        );
        capture_history_fixture(&window, "complete");

        view.sync(state);
        spin();
        assert!(
            button.is_visible(),
            "shown again when history is incomplete"
        );
        assert!(button.is_sensitive(), "sensitive again when idle");
        assert_eq!(
            scroller.height(),
            viewport_height,
            "restoring control must not move the viewport"
        );
        window.close();
    }
}
