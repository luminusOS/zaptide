use crate::{
    i18n::{gettext, pgettext},
    model::list_color::{LIST_COLOR_CHOICES, list_color_class, list_color_slot},
};
use gtk4::{self as gtk, prelude::*};
use std::{
    cell::Cell,
    rc::{Rc, Weak},
};

fn color_name(choice: usize) -> String {
    match choice {
        0 => pgettext("list-color", "Blue"),
        1 => pgettext("list-color", "Yellow"),
        2 => pgettext("list-color", "Orange"),
        3 => pgettext("list-color", "Purple"),
        4 => pgettext("list-color", "Lime"),
        5 => pgettext("list-color", "Pink"),
        6 => pgettext("list-color", "Mint"),
        _ => pgettext("list-color", "Lavender"),
    }
}

/// The accessible names of the swatches, in display order.
#[cfg(test)]
pub(super) fn color_names() -> Vec<String> {
    (0..LIST_COLOR_CHOICES.len()).map(color_name).collect()
}

struct Swatches {
    buttons: Vec<gtk::CheckButton>,
    initial: Cell<Option<usize>>,
}

impl Swatches {
    fn selected(&self) -> Option<usize> {
        self.buttons.iter().position(|button| button.is_active())
    }

    fn focused(&self) -> Option<usize> {
        self.buttons.iter().position(|button| button.has_focus())
    }

    /// Only the selected swatch, or the first when none is, takes part in Tab
    /// order, as in any radio group; arrow keys move within the group.
    fn update_tab_stop(&self) {
        let stop = self.selected().unwrap_or(0);
        for (index, button) in self.buttons.iter().enumerate() {
            button.set_focusable(index == stop);
        }
    }

    fn step(&self, forward: bool) {
        let count = self.buttons.len();
        let current = self.focused().or(self.selected());
        let next = match (current, forward) {
            (Some(index), true) => (index + 1) % count,
            (Some(index), false) => (index + count - 1) % count,
            (None, true) => 0,
            (None, false) => count - 1,
        };
        self.choose(next);
    }

    fn choose(&self, index: usize) {
        let button = &self.buttons[index];
        button.set_focusable(true);
        button.set_active(true);
        button.grab_focus();
    }
}

/// A single-choice row of circular colour swatches for a custom list.
pub(super) struct ListColorPicker {
    root: gtk::Box,
    row: gtk::Box,
    swatches: Rc<Swatches>,
}

impl ListColorPicker {
    /// `initial` is the swatch to preselect, or `None` for a colour the
    /// picker has no swatch for.
    pub(super) fn new(initial: Option<usize>) -> Self {
        let heading = gtk::Label::builder()
            .label(gettext("Color"))
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .build();
        heading.add_css_class("heading");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        row.add_css_class("card");
        row.add_css_class("zaptide-list-color-picker");
        row.set_accessible_role(gtk::AccessibleRole::Group);
        row.update_relation(&[gtk::accessible::Relation::LabelledBy(&[
            heading.upcast_ref()
        ])]);

        let mut buttons: Vec<gtk::CheckButton> = Vec::new();
        for (index, color) in LIST_COLOR_CHOICES.iter().enumerate() {
            let button = gtk::CheckButton::new();
            button.set_group(buttons.first());
            button.add_css_class("zaptide-list-swatch");
            button.add_css_class(list_color_class(list_color_slot(Some(*color))));
            let name = color_name(index);
            button.set_tooltip_text(Some(&name));
            button.update_property(&[gtk::accessible::Property::Label(&name)]);
            button.set_active(initial == Some(index));
            row.append(&button);
            buttons.push(button);
        }
        let swatches = Rc::new(Swatches {
            buttons,
            initial: Cell::new(initial),
        });
        swatches.update_tab_stop();

        for button in &swatches.buttons {
            let weak = Rc::downgrade(&swatches);
            button.connect_toggled(move |_| {
                if let Some(swatches) = weak.upgrade() {
                    swatches.update_tab_stop();
                }
            });
            let press = gtk::GestureClick::new();
            press.set_propagation_phase(gtk::PropagationPhase::Capture);
            let target = button.downgrade();
            press.connect_pressed(move |_, _, _, _| {
                if let Some(button) = target.upgrade() {
                    button.set_focusable(true);
                }
            });
            button.add_controller(press);
        }
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak: Weak<Swatches> = Rc::downgrade(&swatches);
        let row_for_direction = row.downgrade();
        keys.connect_key_pressed(move |_, key, _, state| {
            use gtk::gdk::Key;
            let Some(swatches) = weak.upgrade() else {
                return gtk::glib::Propagation::Proceed;
            };
            if state.intersects(
                gtk::gdk::ModifierType::CONTROL_MASK
                    | gtk::gdk::ModifierType::ALT_MASK
                    | gtk::gdk::ModifierType::SUPER_MASK,
            ) {
                return gtk::glib::Propagation::Proceed;
            }
            let rtl = row_for_direction
                .upgrade()
                .is_some_and(|row| row.direction() == gtk::TextDirection::Rtl);
            match key {
                Key::Right | Key::KP_Right => swatches.step(!rtl),
                Key::Left | Key::KP_Left => swatches.step(rtl),
                Key::Down | Key::KP_Down => swatches.step(true),
                Key::Up | Key::KP_Up => swatches.step(false),
                Key::Home | Key::KP_Home => swatches.choose(0),
                Key::End | Key::KP_End => swatches.choose(swatches.buttons.len() - 1),
                _ => return gtk::glib::Propagation::Proceed,
            }
            gtk::glib::Propagation::Stop
        });
        row.add_controller(keys);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
        root.append(&heading);
        root.append(&row);
        Self {
            root,
            row,
            swatches,
        }
    }

    pub(super) fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub(super) fn selected(&self) -> Option<usize> {
        self.swatches.selected()
    }

    pub(super) fn changed(&self) -> bool {
        self.selected() != self.swatches.initial.get()
    }

    pub(super) fn accept_selection(&self) {
        self.swatches.initial.set(self.selected());
    }

    /// The palette index to write, only when the person chose another swatch.
    pub(super) fn requested_color(&self) -> Option<i32> {
        self.selected()
            .filter(|_| self.changed())
            .map(|index| LIST_COLOR_CHOICES[index])
    }

    pub(super) fn connect_selection_changed(&self, handler: impl Fn() + 'static) {
        let handler = Rc::new(handler);
        for button in &self.swatches.buttons {
            let handler = handler.clone();
            button.connect_toggled(move |button| {
                if button.is_active() {
                    handler();
                }
            });
        }
    }

    pub(super) fn set_sensitive(&self, sensitive: bool) {
        self.row.set_sensitive(sensitive);
    }
}
