//! The window a call is held in.

use super::screen::{
    ButtonKind, CallAction, CallButton, Pip, Screen, Stage, arrange, avatar_size, waiting_order,
};
use super::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

const NARROW_BELOW_PX: f64 = 400.0;
const SHORT_BELOW_PX: f64 = 480.0;
const PIP_MARGIN_PX: i32 = 8;

type OnAction = Rc<dyn Fn(CallAction)>;

/// What the window needs to know besides the call itself.
pub(super) struct Look<'a> {
    pub(super) avatar: Option<&'a gtk::gdk::Texture>,
    pub(super) waiting_avatar: Option<&'a gtk::gdk::Texture>,
    /// Whether a button may take the keyboard focus. Not while the person is
    /// typing, where a stray key would answer or hang up.
    pub(super) allow_focus: bool,
}

struct Control {
    action: CallAction,
    kind: ButtonKind,
    button: gtk::Button,
    icon: Option<gtk::Image>,
    label: Option<gtk::Label>,
    wanted: Rc<Cell<bool>>,
    tone_classes: Vec<&'static str>,
}

impl Control {
    fn new(spec: &CallButton, on_action: &OnAction) -> Self {
        let wanted = Rc::new(Cell::new(spec.checked));
        let control = if spec.kind == ButtonKind::Round {
            let button = gtk::ToggleButton::new().upcast::<gtk::Button>();
            button.add_css_class("circular");
            Self::with(spec, button, None, None, wanted.clone())
        } else {
            let icon = gtk::Image::new();
            let label = gtk::Label::new(None);
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            content.set_halign(gtk::Align::Center);
            content.append(&icon);
            content.append(&label);
            let button = gtk::Button::new();
            button.set_child(Some(&content));
            button.add_css_class("pill");
            if spec.kind == ButtonKind::Choice {
                button.add_css_class("call-choice");
            }
            Self::with(spec, button, Some(icon), Some(label), wanted.clone())
        };
        control.button.add_css_class("call-control");
        let action = spec.action;
        let on_action = on_action.clone();
        control.button.connect_clicked(move |button| {
            on_action(action);
            if let Some(toggle) = button.downcast_ref::<gtk::ToggleButton>() {
                let (toggle, wanted) = (toggle.clone(), wanted.clone());
                gtk::glib::idle_add_local_once(move || toggle.set_active(wanted.get()));
            }
        });
        control
    }

    fn with(
        spec: &CallButton,
        button: gtk::Button,
        icon: Option<gtk::Image>,
        label: Option<gtk::Label>,
        wanted: Rc<Cell<bool>>,
    ) -> Self {
        Self {
            action: spec.action,
            kind: spec.kind,
            button,
            icon,
            label,
            wanted,
            tone_classes: Vec::new(),
        }
    }

    fn update(&mut self, spec: &CallButton, over_video: bool) {
        for class in self.tone_classes.drain(..) {
            self.button.remove_css_class(class);
        }
        for class in spec.tone.classes() {
            self.button.add_css_class(class);
            self.tone_classes.push(class);
        }
        self.button.set_sensitive(spec.sensitive);
        if let (Some(icon), Some(label)) = (&self.icon, &self.label) {
            icon.set_icon_name(Some(spec.icon));
            label.set_label(&spec.label);
            return;
        }
        self.button.set_icon_name(spec.icon);
        self.button.set_tooltip_text(Some(&spec.label));
        self.button
            .update_property(&[gtk::accessible::Property::Label(&spec.label)]);
        if over_video {
            self.button.add_css_class("osd");
        } else {
            self.button.remove_css_class("osd");
        }
        self.wanted.set(spec.checked);
        if let Some(toggle) = self.button.downcast_ref::<gtk::ToggleButton>() {
            toggle.set_active(spec.checked);
        }
    }
}

/// The buttons of one place in the window, kept while only their text, icon
/// and state change so a focused button stays focused.
#[derive(Default)]
struct ButtonSet {
    items: Vec<Control>,
    specs: Vec<CallButton>,
}

impl ButtonSet {
    /// Returns whether the buttons were made anew and need placing.
    fn sync(&mut self, specs: &[CallButton], over_video: bool, on_action: &OnAction) -> bool {
        let same_shape = self.items.len() == specs.len()
            && self
                .items
                .iter()
                .zip(specs)
                .all(|(item, spec)| item.action == spec.action && item.kind == spec.kind);
        if !same_shape {
            self.items = specs
                .iter()
                .map(|spec| Control::new(spec, on_action))
                .collect();
        }
        for (item, spec) in self.items.iter_mut().zip(specs) {
            item.update(spec, over_video);
        }
        self.specs = specs.to_vec();
        !same_shape
    }

    fn focus(&self, action: CallAction) -> bool {
        self.items
            .iter()
            .find(|item| item.action == action)
            .is_some_and(|item| item.button.grab_focus())
    }
}

fn empty(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        if let Some(inner) = child.downcast_ref::<gtk::Box>() {
            while let Some(button) = inner.first_child() {
                inner.remove(&button);
            }
        }
        container.remove(&child);
    }
}

struct WaitingCard {
    root: gtk::Box,
    avatar: adw::Avatar,
    title: gtk::Label,
    hint: gtk::Label,
    buttons: gtk::Box,
}

struct Ui {
    root: adw::BreakpointBin,
    toolbar: adw::ToolbarView,
    title: adw::WindowTitle,
    remote: gtk::Picture,
    top_scrim: gtk::Box,
    bottom_scrim: gtk::Box,
    top: gtk::Box,
    pip_room: gtk::Box,
    pip_width: adw::Clamp,
    pip_height: adw::Clamp,
    pip: gtk::Overlay,
    pip_stack: gtk::Stack,
    notice: gtk::Box,
    notice_icon: gtk::Image,
    notice_title: gtk::Label,
    notice_body: gtk::Label,
    waiting: WaitingCard,
    identity: gtk::Box,
    rings: gtk::Box,
    badge: gtk::Image,
    avatar: adw::Avatar,
    name: gtk::Label,
    status: gtk::Label,
    detail: gtk::Label,
    rows: gtk::Box,
    controls: RefCell<ButtonSet>,
    waiting_set: RefCell<ButtonSet>,
    on_action: OnAction,
    narrow: Cell<bool>,
    short: Cell<bool>,
    compact: Cell<bool>,
    focused: Cell<Option<CallAction>>,
}

impl Ui {
    fn place_controls(&self) {
        let narrow = self.narrow.get();
        let set = self.controls.borrow();
        empty(&self.rows);
        for row in arrange(&set.specs, narrow) {
            let choices = row
                .buttons
                .iter()
                .all(|&index| set.items[index].kind == ButtonKind::Choice);
            let spacing = match (choices, narrow) {
                (true, false) => 16,
                _ => 12,
            };
            let line = gtk::Box::new(gtk::Orientation::Horizontal, spacing);
            if row.stretch {
                line.set_halign(gtk::Align::Fill);
                line.set_margin_start(24);
                line.set_margin_end(24);
            } else {
                line.set_halign(gtk::Align::Center);
            }
            for &index in &row.buttons {
                let item = &set.items[index];
                let button = &item.button;
                let after_toggles = item.action == CallAction::HangUp && row.buttons.len() > 1;
                button.set_margin_start(match (after_toggles, narrow) {
                    (true, false) => 12,
                    (true, true) => 8,
                    _ => 0,
                });
                button.set_hexpand(row.stretch);
                button.set_halign(if row.stretch {
                    gtk::Align::Fill
                } else {
                    gtk::Align::Center
                });
                line.append(button);
            }
            self.rows.append(&line);
        }
    }

    fn place_waiting(&self) {
        let narrow = self.narrow.get();
        let set = self.waiting_set.borrow();
        empty_flat(&self.waiting.buttons);
        self.waiting.buttons.set_orientation(if narrow {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        });
        self.waiting
            .buttons
            .set_spacing(if narrow { 8 } else { 12 });
        for index in waiting_order(&set.specs, narrow) {
            let button = &set.items[index].button;
            button.set_hexpand(true);
            self.waiting.buttons.append(button);
        }
    }

    fn resize_identity(&self) {
        self.avatar.set_size(avatar_size(
            self.narrow.get(),
            self.short.get(),
            self.compact.get(),
        ));
    }

    fn place_pip(&self) {
        let beside = self.short.get() && !self.narrow.get();
        self.pip_room.set_visible(self.pip.get_visible() && !beside);
    }

    fn set_layout(&self, narrow: bool, short: bool) {
        self.narrow.set(narrow);
        self.short.set(short);
        set_class(&self.root, "call-narrow", narrow);
        set_class(&self.root, "call-short", short);
        self.resize_identity();
        self.identity.set_spacing(if short { 6 } else { 12 });
        let (width, height) = match (narrow, short) {
            (_, true) => (120, 90),
            (true, false) => (96, 128),
            (false, false) => (160, 120),
        };
        for (clamp, size) in [(&self.pip_width, width), (&self.pip_height, height)] {
            clamp.set_maximum_size(size);
            clamp.set_tightening_threshold(size);
        }
        self.pip_room.set_size_request(-1, PIP_MARGIN_PX + height);
        self.place_pip();
        self.place_controls();
        self.place_waiting();
    }

    fn render(&self, name: &str, look: &Look, screen: &Screen) {
        let video = screen.stage == Stage::Video;
        self.title
            .set_title(if video { name } else { &screen.title });
        self.title
            .set_subtitle(if video { &screen.status } else { "" });
        self.toolbar.set_extend_content_to_top_edge(video);
        set_class(&self.root, "call-over-video", video);
        self.remote.set_visible(video);
        self.top_scrim.set_visible(video);
        self.bottom_scrim.set_visible(video);
        self.identity.set_visible(!video);
        let top = if video { 52 } else { 12 };
        self.top.set_margin_top(top);
        self.pip.set_margin_top(top + PIP_MARGIN_PX);

        set_class(&self.rings, "on", screen.stage == Stage::Ringing);
        self.badge.set_visible(screen.stage == Stage::Failed);
        self.compact.set(screen.waiting.is_some());
        self.resize_identity();
        self.avatar.set_text(Some(name));
        self.avatar.set_custom_image(look.avatar);
        self.name.set_label(name);
        self.status.set_label(&screen.status);
        set_class(&self.status, "error", screen.stage == Stage::Failed);
        self.detail
            .set_label(screen.detail.as_deref().unwrap_or(""));
        self.detail.set_visible(screen.detail.is_some());

        self.pip.set_visible(screen.pip != Pip::Hidden);
        self.pip_stack.set_visible_child_name(match screen.pip {
            Pip::CameraOff => "off",
            _ => "preview",
        });
        self.place_pip();

        self.notice.set_visible(screen.notice.is_some());
        if let Some(notice) = &screen.notice {
            self.notice_icon.set_icon_name(Some(notice.icon));
            self.notice_title.set_label(&notice.title);
            self.notice_body.set_label(&notice.body);
        }

        self.waiting.root.set_visible(screen.waiting.is_some());
        if let Some(card) = &screen.waiting {
            self.waiting.avatar.set_text(Some(&card.caller));
            self.waiting.avatar.set_custom_image(look.waiting_avatar);
            self.waiting.title.set_label(&card.title);
            self.waiting.hint.set_label(&card.hint);
            let rebuilt = self
                .waiting_set
                .borrow_mut()
                .sync(&card.buttons, false, &self.on_action);
            if rebuilt {
                self.place_waiting();
            }
        } else {
            // They name the column for screen readers.
            self.waiting.title.set_label("");
            self.waiting.hint.set_label("");
        }

        let rebuilt = self
            .controls
            .borrow_mut()
            .sync(&screen.buttons, video, &self.on_action);
        if rebuilt {
            self.place_controls();
        }
        self.take_focus(screen, look);
    }

    fn take_focus(&self, screen: &Screen, look: &Look) {
        if !look.allow_focus || self.focused.get() == screen.focus {
            return;
        }
        let Some(action) = screen.focus else {
            self.focused.set(None);
            return;
        };
        if self.controls.borrow().focus(action) || self.waiting_set.borrow().focus(action) {
            self.focused.set(Some(action));
        }
    }
}

fn empty_flat(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn set_class(widget: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if on {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}

pub(super) struct CallWindow {
    root: adw::BreakpointBin,
    column: gtk::Box,
    scroller: gtk::ScrolledWindow,
    pub(super) remote: gtk::Picture,
    pub(super) preview: gtk::Picture,
    ui: Rc<Ui>,
}

impl CallWindow {
    pub(super) fn new(on_action: OnAction) -> Self {
        let builder = crate::application::runtime::ui_builder("calls/view");
        let root: adw::BreakpointBin = crate::application::runtime::ui_object(&builder, "root");
        let toolbar: adw::ToolbarView = crate::application::runtime::ui_object(&builder, "toolbar");
        let title: adw::WindowTitle = crate::application::runtime::ui_object(&builder, "title");
        let stage: gtk::Overlay = crate::application::runtime::ui_object(&builder, "stage");
        let column: gtk::Box = crate::application::runtime::ui_object(&builder, "column");
        stage.set_measure_overlay(&column, true);
        let scroller: gtk::ScrolledWindow =
            crate::application::runtime::ui_object(&builder, "scroller");
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed({
            let (column, scroller) = (column.downgrade(), scroller.downgrade());
            move |_, key, _, _| {
                // An arrow meant for the text must not move on to a button.
                let held = column.upgrade().is_some_and(|column| column.is_focus())
                    || scroller
                        .upgrade()
                        .is_some_and(|scroller| scroller.is_focus());
                let arrow = matches!(
                    key,
                    gtk::gdk::Key::Up
                        | gtk::gdk::Key::Down
                        | gtk::gdk::Key::Left
                        | gtk::gdk::Key::Right
                        | gtk::gdk::Key::KP_Up
                        | gtk::gdk::Key::KP_Down
                        | gtk::gdk::Key::KP_Left
                        | gtk::gdk::Key::KP_Right
                );
                if held && arrow {
                    gtk::glib::Propagation::Stop
                } else {
                    gtk::glib::Propagation::Proceed
                }
            }
        });
        column.add_controller(keys);
        let remote: gtk::Picture = crate::application::runtime::ui_object(&builder, "remote");
        let top_scrim: gtk::Box = crate::application::runtime::ui_object(&builder, "top_scrim");
        let bottom_scrim: gtk::Box =
            crate::application::runtime::ui_object(&builder, "bottom_scrim");
        let top: gtk::Box = crate::application::runtime::ui_object(&builder, "top");
        let pip_room: gtk::Box = crate::application::runtime::ui_object(&builder, "pip_room");
        let pip: gtk::Overlay = crate::application::runtime::ui_object(&builder, "pip");
        let pip_width: adw::Clamp = crate::application::runtime::ui_object(&builder, "pip_width");
        let pip_height: adw::Clamp = crate::application::runtime::ui_object(&builder, "pip_height");
        let pip_stack: gtk::Stack = crate::application::runtime::ui_object(&builder, "pip_stack");
        let preview: gtk::Picture = crate::application::runtime::ui_object(&builder, "preview");
        preview.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Your camera preview",
        ))]);
        let off_label: gtk::Label = crate::application::runtime::ui_object(&builder, "off_label");
        off_label.set_label(&gettext("Camera off"));
        let pip_chip: gtk::Label = crate::application::runtime::ui_object(&builder, "pip_chip");
        pip_chip.set_label(&gettext("You"));
        let waiting_root: gtk::Box =
            crate::application::runtime::ui_object(&builder, "waiting_root");
        let waiting_avatar: adw::Avatar =
            crate::application::runtime::ui_object(&builder, "waiting_avatar");
        let waiting_title: gtk::Label =
            crate::application::runtime::ui_object(&builder, "waiting_title");
        let waiting_hint: gtk::Label =
            crate::application::runtime::ui_object(&builder, "waiting_hint");
        let waiting_buttons: gtk::Box =
            crate::application::runtime::ui_object(&builder, "waiting_buttons");
        let notice: gtk::Box = crate::application::runtime::ui_object(&builder, "notice");
        let notice_icon: gtk::Image =
            crate::application::runtime::ui_object(&builder, "notice_icon");
        let notice_title: gtk::Label =
            crate::application::runtime::ui_object(&builder, "notice_title");
        let notice_body: gtk::Label =
            crate::application::runtime::ui_object(&builder, "notice_body");
        let identity: gtk::Box = crate::application::runtime::ui_object(&builder, "identity");
        let rings: gtk::Box = crate::application::runtime::ui_object(&builder, "rings");
        let avatar: adw::Avatar = crate::application::runtime::ui_object(&builder, "avatar");
        avatar.set_size(avatar_size(false, false, false));
        let badge: gtk::Image = crate::application::runtime::ui_object(&builder, "badge");
        let name: gtk::Label = crate::application::runtime::ui_object(&builder, "name");
        let status: gtk::Label = crate::application::runtime::ui_object(&builder, "status");
        let detail: gtk::Label = crate::application::runtime::ui_object(&builder, "detail");
        let rows: gtk::Box = crate::application::runtime::ui_object(&builder, "rows");

        let ui = Rc::new(Ui {
            root: root.clone(),
            toolbar,
            title,
            remote: remote.clone(),
            top_scrim,
            bottom_scrim,
            top,
            pip_room,
            pip_width,
            pip_height,
            pip,
            pip_stack,
            notice,
            notice_icon,
            notice_title,
            notice_body,
            waiting: WaitingCard {
                root: waiting_root,
                avatar: waiting_avatar,
                title: waiting_title,
                hint: waiting_hint,
                buttons: waiting_buttons,
            },
            identity,
            rings,
            badge,
            avatar,
            name,
            status,
            detail,
            rows,
            controls: RefCell::default(),
            waiting_set: RefCell::default(),
            on_action,
            narrow: Cell::new(false),
            short: Cell::new(false),
            compact: Cell::new(false),
            focused: Cell::new(None),
        });

        ui.set_layout(false, false);
        let below = |side, limit: f64| {
            adw::BreakpointCondition::new_length(side, limit - 1.0, adw::LengthUnit::Px)
        };
        let narrow = below(
            adw::BreakpointConditionLengthType::MaxWidth,
            NARROW_BELOW_PX,
        );
        let short = below(
            adw::BreakpointConditionLengthType::MaxHeight,
            SHORT_BELOW_PX,
        );
        let both = adw::BreakpointCondition::new_and(narrow.clone(), short.clone());
        let follow = |narrow: bool, short: bool, ui: &Rc<Ui>| {
            let ui: Weak<Ui> = Rc::downgrade(ui);
            move |_: &adw::Breakpoint| {
                if let Some(ui) = ui.upgrade() {
                    ui.set_layout(narrow, short);
                }
            }
        };
        // Of the ones that match, the last wins.
        for (condition, is_narrow, is_short) in [
            (narrow, true, false),
            (short, false, true),
            (both, true, true),
        ] {
            let breakpoint = adw::Breakpoint::new(condition);
            breakpoint.connect_apply(follow(is_narrow, is_short, &ui));
            breakpoint.connect_unapply(follow(false, false, &ui));
            root.add_breakpoint(breakpoint);
        }

        Self {
            root,
            column,
            scroller,
            remote,
            preview,
            ui,
        }
    }

    pub(super) fn view(&self) -> adw::BreakpointBin {
        self.root.clone()
    }

    /// Focuses the call but none of its buttons, so that Space and Enter do
    /// nothing and the next Tab reaches the first button. Tab leaves the
    /// scroller past what is in it, so with a waiting call the focus stays on
    /// the column around both.
    pub(super) fn hold_focus(&self) {
        if self.ui.waiting.root.is_visible() {
            self.column.set_focusable(true);
            self.column.grab_focus();
        } else {
            self.scroller.grab_focus();
        }
    }

    pub(super) fn holds_focus(&self) -> bool {
        self.scroller.is_focus() || self.column.is_focus()
    }

    pub(super) fn render(&mut self, name: &str, look: &Look, screen: &Screen) {
        self.ui.render(name, look, screen);
        // Only `hold_focus` makes the column a stop for Tab.
        self.column.set_focusable(false);
    }

    #[cfg(test)]
    pub(super) fn control(&self, action: CallAction) -> Option<gtk::Button> {
        let ui = self.ui.controls.borrow();
        let waiting = self.ui.waiting_set.borrow();
        ui.items
            .iter()
            .chain(waiting.items.iter())
            .find(|item| item.action == action)
            .map(|item| item.button.clone())
    }

    #[cfg(test)]
    pub(super) fn controls(&self) -> Vec<gtk::Button> {
        let ui = self.ui.controls.borrow();
        let waiting = self.ui.waiting_set.borrow();
        let waiting = if self.ui.waiting.root.is_visible() {
            waiting.items.iter()
        } else {
            [].iter()
        };
        ui.items
            .iter()
            .chain(waiting)
            .map(|item| item.button.clone())
            .collect()
    }
}
