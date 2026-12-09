//! The Status tab: my status first, then recent, viewed and muted updates,
//! grouped like the official client.

use gtk::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use std::{collections::HashMap, path::PathBuf, rc::Rc};

use crate::i18n::gettext;
use crate::model::status::StatusThread;
use crate::util;

/// Profile picture size inside a status ring.
const AVATAR_SIZE: i32 = 38;
/// Outer size of a status ring, picture included.
const RING_SIZE: i32 = 48;
const RING_WIDTH: f64 = 2.5;
const NEW_ROW: &str = "status-new";
const THREAD_ROW: &str = "status-thread:";
const HEADER_ROW: &str = "status-header";

/// The Status tab: the thread list in the sidebar.
pub(super) struct StatusUi {
    pub(super) list: gtk::ListBox,
    pub(super) tab: bool,
    /// The latest snapshot, kept even while the list is hidden so the tab
    /// badge and the empty state never wait for the tab to open.
    threads: Vec<StatusThread>,
    /// Row avatars by sender, so a picture arrival repaints one row instead
    /// of rebuilding the whole list.
    row_avatars: HashMap<String, adw::Avatar>,
    on_new: Rc<dyn Fn()>,
}

impl StatusUi {
    pub(super) fn new(on_open: impl Fn(String) + 'static, on_new: impl Fn() + 'static) -> Self {
        let on_new: Rc<dyn Fn()> = Rc::new(on_new);
        let list = gtk::ListBox::new();
        list.add_css_class("navigation-sidebar");
        list.set_selection_mode(gtk::SelectionMode::None);
        list.set_activate_on_single_click(true);
        let open_new = Rc::clone(&on_new);
        list.connect_row_activated(move |_, row| {
            let name = row.widget_name();
            if name.as_str() == NEW_ROW {
                open_new();
            } else if let Some(sender) = name.as_str().strip_prefix(THREAD_ROW) {
                on_open(sender.to_owned());
            }
        });

        Self {
            list,
            tab: false,
            threads: Vec::new(),
            row_avatars: HashMap::new(),
            on_new,
        }
    }

    /// True when no sender has a live update.
    pub(super) fn is_empty(&self) -> bool {
        let now = util::now();
        !self.threads.iter().any(|thread| has_live(thread, now))
    }

    /// Live updates nobody muted and nobody saw yet.
    pub(super) fn unseen(&self) -> usize {
        let now = util::now();
        self.threads
            .iter()
            .filter(|thread| !thread.from_me && !thread.muted)
            .flat_map(|thread| thread.unseen(now))
            .count()
    }

    /// Remembers the latest snapshot without touching the list.
    pub(super) fn set_threads(&mut self, threads: Vec<StatusThread>) {
        self.threads = threads;
    }

    /// Rebuilds the rows from the stored snapshot; statuses change rarely.
    pub(super) fn rebuild(&mut self, avatars: &HashMap<String, PathBuf>) {
        self.row_avatars.clear();
        while let Some(row) = self.list.last_child() {
            self.list.remove(&row);
        }
        let now = util::now();
        let live: Vec<&StatusThread> = self
            .threads
            .iter()
            .filter(|thread| has_live(thread, now))
            .collect();

        match live.iter().find(|thread| thread.from_me) {
            Some(thread) => {
                let (row, avatar) = thread_row(thread, now, avatars, &self.on_new);
                self.row_avatars.insert(thread.sender.clone(), avatar);
                self.list.append(&row);
            }
            None => self.list.append(&new_status_row()),
        }

        let others = || live.iter().filter(|thread| !thread.from_me);
        let recent: Vec<&&StatusThread> = others()
            .filter(|thread| !thread.muted && thread.has_unseen(now))
            .collect();
        let viewed: Vec<&&StatusThread> = others()
            .filter(|thread| !thread.muted && !thread.has_unseen(now))
            .collect();
        let muted: Vec<&&StatusThread> = others().filter(|thread| thread.muted).collect();
        let groups = [
            (gettext("Recent updates"), recent),
            (gettext("Viewed updates"), viewed),
            (gettext("Muted updates"), muted),
        ];
        for (title, group) in groups {
            if group.is_empty() {
                continue;
            }
            self.list.append(&section_header(&title));
            for thread in group {
                let (row, avatar) = thread_row(thread, now, avatars, &self.on_new);
                self.row_avatars.insert(thread.sender.clone(), avatar);
                self.list.append(&row);
            }
        }
    }

    /// Repaints one row's avatar without touching the rest of the list.
    pub(super) fn avatar_loaded(&self, sender: &str, avatars: &HashMap<String, PathBuf>) {
        let Some(avatar) = self.row_avatars.get(sender) else {
            return;
        };
        match avatars.get(sender) {
            Some(path) => {
                if let Some(texture) = super::dialogs::cached_texture(path) {
                    avatar.set_custom_image(Some(&texture));
                }
            }
            None => avatar.set_custom_image(None::<&gtk::gdk::Paintable>),
        }
    }
}

fn has_live(thread: &StatusThread, now: i64) -> bool {
    thread.items.iter().any(|item| !item.is_expired(now))
}

/// A quiet caption above a group of rows.
fn section_header(title: &str) -> gtk::ListBoxRow {
    let label = gtk::Label::new(Some(title));
    label.set_halign(gtk::Align::Start);
    label.set_margin_start(12);
    label.set_margin_end(12);
    label.set_margin_top(12);
    label.set_margin_bottom(4);
    label.add_css_class("caption-heading");
    label.add_css_class("dim-label");

    let row = gtk::ListBoxRow::new();
    row.set_widget_name(HEADER_ROW);
    row.set_activatable(false);
    row.set_selectable(false);
    row.set_child(Some(&label));
    row
}

/// A ring of one arc per live update: unseen arcs use the accent colour,
/// seen ones a faded text colour, oldest first from the top.
fn ring_area(unseen: Vec<bool>) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(RING_SIZE);
    area.set_content_height(RING_SIZE);
    area.set_can_target(false);
    area.set_draw_func(move |area, cairo, width, height| {
        let count = unseen.len();
        if count == 0 {
            return;
        }
        let accent = adw::StyleManager::default().accent_color_rgba();
        let text = area.color();
        let center_x = f64::from(width) / 2.0;
        let center_y = f64::from(height) / 2.0;
        let radius = (f64::from(width.min(height)) - RING_WIDTH) / 2.0;
        let slot = std::f64::consts::TAU / count as f64;
        let gap = if count == 1 {
            0.0
        } else {
            (slot * 0.4).min(0.18)
        };
        cairo.set_line_width(RING_WIDTH);
        for (index, unseen) in unseen.iter().enumerate() {
            let start = -std::f64::consts::FRAC_PI_2 + slot * index as f64 + gap / 2.0;
            let end = -std::f64::consts::FRAC_PI_2 + slot * (index + 1) as f64 - gap / 2.0;
            if *unseen {
                cairo.set_source_rgba(
                    f64::from(accent.red()),
                    f64::from(accent.green()),
                    f64::from(accent.blue()),
                    1.0,
                );
            } else {
                cairo.set_source_rgba(
                    f64::from(text.red()),
                    f64::from(text.green()),
                    f64::from(text.blue()),
                    0.35,
                );
            }
            cairo.new_sub_path();
            cairo.arc(center_x, center_y, radius, start, end);
            let _ = cairo.stroke();
        }
    });
    area
}

/// The avatar inside its ring.
fn ringed(avatar: &adw::Avatar, unseen: Vec<bool>) -> gtk::Overlay {
    avatar.set_halign(gtk::Align::Center);
    avatar.set_valign(gtk::Align::Center);
    let overlay = gtk::Overlay::new();
    overlay.set_valign(gtk::Align::Center);
    overlay.set_child(Some(&ring_area(unseen)));
    overlay.add_overlay(avatar);
    overlay
}

/// Shared row layout: leading widget, text block and an optional trailing
/// widget.
fn row_layout(
    leading: &impl IsA<gtk::Widget>,
    title: &str,
    subtitle: &str,
    trailing: Option<&gtk::Widget>,
) -> gtk::Box {
    let name = gtk::Label::new(Some(title));
    name.set_halign(gtk::Align::Start);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let detail = gtk::Label::new(Some(subtitle));
    detail.add_css_class("dim-label");
    detail.add_css_class("caption");
    detail.set_halign(gtk::Align::Start);
    detail.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    text.append(&name);
    text.append(&detail);

    let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row_box.set_margin_start(12);
    row_box.set_margin_end(12);
    row_box.set_margin_top(6);
    row_box.set_margin_bottom(6);
    row_box.append(leading);
    row_box.append(&text);
    if let Some(trailing) = trailing {
        row_box.append(trailing);
    }
    row_box
}

/// "My status" row shown while nothing of ours is live; opens the composer.
fn new_status_row() -> gtk::ListBoxRow {
    let icon = gtk::Image::from_icon_name("list-add-symbolic");
    icon.set_pixel_size(20);
    let circle = gtk::Box::new(gtk::Orientation::Vertical, 0);
    circle.set_valign(gtk::Align::Center);
    circle.set_halign(gtk::Align::Center);
    circle.set_size_request(RING_SIZE - 8, RING_SIZE - 8);
    circle.add_css_class("zaptide-status-new");
    icon.set_vexpand(true);
    icon.set_hexpand(true);
    circle.append(&icon);
    let leading = gtk::Overlay::new();
    leading.set_size_request(RING_SIZE, RING_SIZE);
    leading.set_valign(gtk::Align::Center);
    leading.set_child(Some(&circle));

    let title = gettext("My status");
    let row_box = row_layout(&leading, &title, &gettext("Add a status update"), None);
    let row = gtk::ListBoxRow::new();
    row.set_widget_name(NEW_ROW);
    row.set_child(Some(&row_box));
    row.update_property(&[gtk::accessible::Property::Label(&title)]);
    row
}

/// One sender row: ringed avatar, name and the newest live update's time.
/// Our own row has an add button.
fn thread_row(
    thread: &StatusThread,
    now: i64,
    avatars: &HashMap<String, PathBuf>,
    on_new: &Rc<dyn Fn()>,
) -> (gtk::ListBoxRow, adw::Avatar) {
    let avatar = adw::Avatar::new(AVATAR_SIZE, Some(&thread.name), true);
    if let Some(path) = avatars.get(&thread.sender)
        && let Some(texture) = super::dialogs::cached_texture(path)
    {
        avatar.set_custom_image(Some(&texture));
    }
    let live: Vec<bool> = thread
        .items
        .iter()
        .filter(|item| !item.is_expired(now))
        .map(|item| thread.from_me || !item.viewed)
        .collect();
    let count = live.len();
    let leading = ringed(&avatar, live);

    let title = if thread.from_me {
        gettext("My status")
    } else {
        thread.name.clone()
    };
    let subtitle = util::moment_stamp(thread.latest(now));
    let add = thread.from_me.then(|| {
        let add = gtk::Button::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text(gettext("New status"))
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        add.update_property(&[gtk::accessible::Property::Label(&gettext("New status"))]);
        let on_new = Rc::clone(on_new);
        add.connect_clicked(move |_| on_new());
        add
    });
    let row_box = row_layout(
        &leading,
        &title,
        &subtitle,
        add.as_ref()
            .map(|button| button.upcast_ref::<gtk::Widget>()),
    );
    if thread.muted {
        row_box.add_css_class("dim-label");
    }

    let row = gtk::ListBoxRow::new();
    row.set_widget_name(&format!("{THREAD_ROW}{}", thread.sender));
    row.set_child(Some(&row_box));
    row.update_property(&[gtk::accessible::Property::Label(&format!(
        "{title}, {}, {subtitle}",
        update_count(count)
    ))]);
    (row, avatar)
}

/// "N updates" in the right plural form, for the row's accessible label.
fn update_count(live: usize) -> String {
    crate::i18n::ngettext("{count} update", "{count} updates", live)
        .replace("{count}", &live.to_string())
}
