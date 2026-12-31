//! The Updates tab: status updates on top, followed channels below.

use adw::prelude::BinExt;
use gtk::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use std::{collections::HashMap, path::PathBuf, rc::Rc};

use crate::i18n::gettext;
use crate::model::{Chat, status::StatusThread};
use crate::util;

/// Profile picture size inside a status ring.
const AVATAR_SIZE: i32 = 36;
/// Outer size of a status ring, picture included.
const RING_SIZE: i32 = 44;
const RING_WIDTH: f64 = 2.25;
const CHANNEL_AVATAR_SIZE: i32 = 40;
const NEW_ROW: &str = "status-new";
const THREAD_ROW: &str = "status-thread:";
const CHANNEL_ROW: &str = "channel-row:";
const FOLLOW_CHANNEL_ROW: &str = "channel-follow-link";
const CREATE_CHANNEL_ROW: &str = "channel-create";
const HEADER_ROW: &str = "status-header";

pub(super) struct StatusActions {
    pub(super) on_open_status: Box<dyn Fn(String)>,
    pub(super) on_new_status: Box<dyn Fn()>,
    pub(super) on_open_channel: Box<dyn Fn(String)>,
    pub(super) on_follow_channel: Box<dyn Fn()>,
    pub(super) on_create_channel: Box<dyn Fn()>,
    pub(super) on_channel_menu: Box<dyn Fn(String, f64, f64)>,
}

/// Formats a channel follower count in the active locale.
pub(super) fn format_follower_count(count: u64) -> String {
    crate::i18n::ngettext(
        "{count} follower",
        "{count} followers",
        count.min(usize::MAX as u64) as usize,
    )
    .replace("{count}", &count.to_string())
}

/// The Updates tab in the sidebar: status threads and subscribed channels.
pub(super) struct StatusUi {
    pub(super) list: gtk::ListBox,
    pub(super) tab: bool,
    /// The latest snapshot, kept even while the list is hidden so the tab
    /// badge never waits for the tab to open.
    threads: Vec<StatusThread>,
    channels: Vec<Rc<Chat>>,
    open_channel: Option<String>,
    /// Row avatars by sender or channel JID, so a picture arrival repaints one
    /// row instead of rebuilding the whole list.
    row_avatars: HashMap<String, adw::Avatar>,
    row_times: Vec<ThreadTime>,
    channel_boxes: HashMap<String, gtk::Box>,
    on_new_status: Rc<dyn Fn()>,
    on_follow_channel: Rc<dyn Fn()>,
    on_create_channel: Rc<dyn Fn()>,
}

impl StatusUi {
    pub(super) fn new(actions: StatusActions) -> Self {
        let on_open_status: Rc<dyn Fn(String)> = Rc::from(actions.on_open_status);
        let on_new_status: Rc<dyn Fn()> = Rc::from(actions.on_new_status);
        let on_open_channel: Rc<dyn Fn(String)> = Rc::from(actions.on_open_channel);
        let on_follow_channel: Rc<dyn Fn()> = Rc::from(actions.on_follow_channel);
        let on_create_channel: Rc<dyn Fn()> = Rc::from(actions.on_create_channel);
        let on_channel_menu: Rc<dyn Fn(String, f64, f64)> = Rc::from(actions.on_channel_menu);

        let list = gtk::ListBox::new();
        list.add_css_class("navigation-sidebar");
        list.add_css_class("zaptide-updates-list");
        list.set_selection_mode(gtk::SelectionMode::None);
        list.set_activate_on_single_click(true);
        let open_new = Rc::clone(&on_new_status);
        let follow_link = Rc::clone(&on_follow_channel);
        let create_channel = Rc::clone(&on_create_channel);
        list.connect_row_activated(move |_, row| {
            let name = row.widget_name();
            if name.as_str() == NEW_ROW {
                open_new();
            } else if name.as_str() == FOLLOW_CHANNEL_ROW {
                follow_link();
            } else if name.as_str() == CREATE_CHANNEL_ROW {
                create_channel();
            } else if let Some(sender) = name.as_str().strip_prefix(THREAD_ROW) {
                on_open_status(sender.to_owned());
            } else if let Some(channel) = name.as_str().strip_prefix(CHANNEL_ROW) {
                on_open_channel(channel.to_owned());
            }
        });

        let show_menu = {
            let list_weak = list.downgrade();
            let on_channel_menu = Rc::clone(&on_channel_menu);
            Rc::new(move |gesture: &gtk::Gesture, x: f64, y: f64| {
                let Some(list) = list_weak.upgrade() else {
                    return;
                };
                let Some((_, channel)) = list
                    .pick(x, y, gtk::PickFlags::DEFAULT)
                    .and_then(|widget| channel_row_at(&list, widget))
                else {
                    return;
                };
                gesture.set_state(gtk::EventSequenceState::Claimed);
                on_channel_menu(channel, x, y);
            })
        };

        let right_click = gtk::GestureClick::builder().button(3).build();
        right_click.connect_pressed({
            let show_menu = Rc::clone(&show_menu);
            move |gesture, _, x, y| show_menu(gesture.upcast_ref(), x, y)
        });
        list.add_controller(right_click);

        let long_press = gtk::GestureLongPress::new();
        long_press.set_touch_only(true);
        long_press.connect_pressed({
            let show_menu = Rc::clone(&show_menu);
            move |gesture, x, y| show_menu(gesture.upcast_ref(), x, y)
        });
        list.add_controller(long_press);

        let menu_keys = gtk::EventControllerKey::new();
        let list_weak = list.downgrade();
        menu_keys.connect_key_pressed(move |_, key, _, modifiers| {
            let modifiers = modifiers & gtk::accelerator_get_default_mod_mask();
            let is_menu_key = (key == gtk::gdk::Key::Menu && modifiers.is_empty())
                || (key == gtk::gdk::Key::F10 && modifiers == gtk::gdk::ModifierType::SHIFT_MASK);
            if !is_menu_key {
                return gtk::glib::Propagation::Proceed;
            }
            let Some(list) = list_weak.upgrade() else {
                return gtk::glib::Propagation::Proceed;
            };
            let Some((row, channel)) = list
                .root()
                .and_then(|root| root.focus())
                .and_then(|focus| channel_row_at(&list, focus))
            else {
                return gtk::glib::Propagation::Proceed;
            };
            let Some(bounds) = row.compute_bounds(&list) else {
                return gtk::glib::Propagation::Proceed;
            };
            on_channel_menu(
                channel,
                f64::from(bounds.x() + bounds.width() / 2.0),
                f64::from(bounds.y() + bounds.height() / 2.0),
            );
            gtk::glib::Propagation::Stop
        });
        list.add_controller(menu_keys);

        Self {
            list,
            tab: false,
            threads: Vec::new(),
            channels: Vec::new(),
            open_channel: None,
            row_avatars: HashMap::new(),
            row_times: Vec::new(),
            channel_boxes: HashMap::new(),
            on_new_status,
            on_follow_channel,
            on_create_channel,
        }
    }

    /// Live status updates nobody muted and nobody saw yet.
    pub(super) fn unseen(&self) -> usize {
        let now = util::now();
        self.threads
            .iter()
            .filter(|thread| !thread.from_me && !thread.muted)
            .flat_map(|thread| thread.unseen(now))
            .count()
    }

    /// Remembers the latest status snapshot without touching the list.
    pub(super) fn set_threads(&mut self, threads: Vec<StatusThread>) {
        self.threads = threads;
    }

    /// Updates the subscribed channel snapshot. Returns true when a list rebuild
    /// is needed because the channel rows changed.
    pub(super) fn set_channels(
        &mut self,
        channels: Vec<Rc<Chat>>,
        open_channel: Option<&str>,
    ) -> bool {
        let changed = self.channels.len() != channels.len()
            || self
                .channels
                .iter()
                .zip(&channels)
                .any(|(left, right)| left != right);
        if changed {
            self.channels = channels;
            self.open_channel = open_channel
                .filter(|id| crate::model::is_channel_id(id))
                .map(str::to_owned);
            true
        } else {
            self.set_open_channel(open_channel);
            false
        }
    }

    /// Moves the open-channel highlight in place without rebuilding the list.
    pub(super) fn set_open_channel(&mut self, open_channel: Option<&str>) {
        let next = open_channel.filter(|id| crate::model::is_channel_id(id));
        if self.open_channel.as_deref() == next {
            return;
        }
        self.open_channel = next.map(str::to_owned);
        for (id, root) in &self.channel_boxes {
            if next == Some(id.as_str()) {
                root.add_css_class("zaptide-chat-open");
            } else {
                root.remove_css_class("zaptide-chat-open");
            }
        }
    }

    /// Rebuilds the Updates rows from the stored status and channel snapshots.
    pub(super) fn rebuild(&mut self, avatars: &HashMap<String, PathBuf>) {
        // Opening a channel marks it read and rebuilds the rows; removing the
        // activated row would otherwise send the list back to the top.
        let scroll = self
            .list
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>()
            .map(|scroller| (scroller.vadjustment(), scroller.vadjustment().value()));
        self.fill(avatars);
        if let Some((adjustment, value)) = scroll {
            adjustment.set_value(value);
            gtk::glib::idle_add_local_once(move || adjustment.set_value(value));
        }
    }

    fn fill(&mut self, avatars: &HashMap<String, PathBuf>) {
        self.row_avatars.clear();
        self.row_times.clear();
        self.channel_boxes.clear();
        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row);
        }
        let now = util::now();
        let live: Vec<&StatusThread> = self
            .threads
            .iter()
            .filter(|thread| has_live(thread, now))
            .collect();

        self.list
            .append(&major_section_header(&crate::i18n::pgettext(
                "updates section",
                "Status",
            )));
        match live.iter().find(|thread| thread.from_me) {
            Some(thread) => {
                let (time, avatar) = thread_row(thread, now, avatars, &self.on_new_status);
                self.row_avatars.insert(thread.sender.clone(), avatar);
                self.list.append(&time.row);
                self.row_times.push(time);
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
                let (time, avatar) = thread_row(thread, now, avatars, &self.on_new_status);
                self.row_avatars.insert(thread.sender.clone(), avatar);
                self.list.append(&time.row);
                self.row_times.push(time);
            }
        }

        self.list.append(&channels_header(
            &self.on_follow_channel,
            &self.on_create_channel,
        ));
        if self.channels.is_empty() {
            self.list.append(&channel_action_row(
                FOLLOW_CHANNEL_ROW,
                "insert-link-symbolic",
                &gettext("Follow channel by link"),
                &gettext("Open a WhatsApp channel invite link"),
            ));
            self.list.append(&channel_action_row(
                CREATE_CHANNEL_ROW,
                "list-add-symbolic",
                &gettext("Create channel"),
                &gettext("Broadcast updates to followers"),
            ));
        } else {
            for chat in &self.channels {
                let open = self.open_channel.as_deref() == Some(chat.id.as_str());
                let (row, root, avatar) = channel_row(chat, open, now, avatars);
                self.row_avatars.insert(chat.id.clone(), avatar);
                self.channel_boxes.insert(chat.id.clone(), root);
                self.list.append(&row);
            }
        }
    }

    /// Rewrites the listed times without replacing the rows.
    pub(super) fn refresh_times(&self) {
        for time in &self.row_times {
            time.show();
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

fn channel_row_at(
    list: &gtk::ListBox,
    mut widget: gtk::Widget,
) -> Option<(gtk::ListBoxRow, String)> {
    if &widget == list.upcast_ref::<gtk::Widget>() {
        return None;
    }
    loop {
        let parent = widget.parent()?;
        if &parent == list.upcast_ref::<gtk::Widget>() {
            let row = widget.downcast::<gtk::ListBoxRow>().ok()?;
            let id = row
                .widget_name()
                .as_str()
                .strip_prefix(CHANNEL_ROW)?
                .to_owned();
            return Some((row, id));
        }
        widget = parent;
    }
}

fn has_live(thread: &StatusThread, now: i64) -> bool {
    thread.items.iter().any(|item| !item.is_expired(now))
}

/// A top-level section title (e.g. Status) matching the Channels heading.
fn major_section_header(title: &str) -> gtk::ListBoxRow {
    let label = gtk::Label::new(Some(title));
    label.set_halign(gtk::Align::Start);
    label.set_margin_start(14);
    label.set_margin_end(14);
    label.set_margin_top(8);
    label.set_margin_bottom(4);
    label.add_css_class("heading");

    let row = gtk::ListBoxRow::new();
    row.set_widget_name(HEADER_ROW);
    row.set_activatable(false);
    row.set_selectable(false);
    row.set_child(Some(&label));
    row
}

/// A quiet caption above a sub-group of status rows.
fn section_header(title: &str) -> gtk::ListBoxRow {
    let label = gtk::Label::new(Some(title));
    label.set_halign(gtk::Align::Start);
    label.set_margin_start(14);
    label.set_margin_end(14);
    label.set_margin_top(10);
    label.set_margin_bottom(2);
    label.add_css_class("caption-heading");
    label.add_css_class("dim-label");

    let row = gtk::ListBoxRow::new();
    row.set_widget_name(HEADER_ROW);
    row.set_activatable(false);
    row.set_selectable(false);
    row.set_child(Some(&label));
    row
}

/// Section header for Channels with an inline `+` menu button.
fn channels_header(on_follow: &Rc<dyn Fn()>, on_create: &Rc<dyn Fn()>) -> gtk::ListBoxRow {
    use super::runtime;
    let builder = runtime::ui_builder("channels/header-row");
    let row: gtk::ListBoxRow = runtime::ui_object(&builder, "row");
    let heading_label: gtk::Label = runtime::ui_object(&builder, "heading_label");
    let add_button: gtk::MenuButton = runtime::ui_object(&builder, "add_button");
    let popover: gtk::Popover = runtime::ui_object(&builder, "menu_popover");
    let follow_button: gtk::Button = runtime::ui_object(&builder, "follow_button");
    let follow_label: gtk::Label = runtime::ui_object(&builder, "follow_label");
    let create_button: gtk::Button = runtime::ui_object(&builder, "create_button");
    let create_label: gtk::Label = runtime::ui_object(&builder, "create_label");

    heading_label.set_label(&gettext("Channels"));
    let add_label = gettext("Add channel");
    add_button.set_tooltip_text(Some(&add_label));
    add_button.update_property(&[gtk::accessible::Property::Label(&add_label)]);

    let bind_entry = |button: gtk::Button, label: gtk::Label, text: String, cb: Rc<dyn Fn()>| {
        label.set_label(&text);
        button.update_property(&[gtk::accessible::Property::Label(&text)]);
        let popover_weak = popover.downgrade();
        button.connect_clicked(move |_| {
            if let Some(popover) = popover_weak.upgrade() {
                popover.popdown();
            }
            cb();
        });
    };
    bind_entry(
        follow_button,
        follow_label,
        gettext("Follow channel by link…"),
        Rc::clone(on_follow),
    );
    bind_entry(
        create_button,
        create_label,
        gettext("Create channel…"),
        Rc::clone(on_create),
    );

    row.set_widget_name(HEADER_ROW);
    row
}

/// Centers a smaller circle inside the same `RING_SIZE` slot used by ringed
/// status avatars so every row in the Updates list shares one alignment grid.
fn leading_slot(child: &impl IsA<gtk::Widget>) -> adw::Bin {
    let slot = adw::Bin::new();
    slot.set_size_request(RING_SIZE, RING_SIZE);
    slot.set_halign(gtk::Align::Start);
    slot.set_valign(gtk::Align::Center);
    slot.set_child(Some(child));
    slot
}

/// Actionable placeholder row shown when no channels are followed yet.
fn channel_action_row(
    row_name: &str,
    icon_name: &str,
    title: &str,
    subtitle: &str,
) -> gtk::ListBoxRow {
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.set_pixel_size(18);
    icon.set_halign(gtk::Align::Center);
    icon.set_valign(gtk::Align::Center);
    let circle = adw::Bin::new();
    circle.set_valign(gtk::Align::Center);
    circle.set_halign(gtk::Align::Center);
    circle.set_size_request(CHANNEL_AVATAR_SIZE, CHANNEL_AVATAR_SIZE);
    circle.add_css_class("zaptide-status-new");
    circle.set_child(Some(&icon));

    let leading = leading_slot(&circle);
    let (row_box, _) = row_layout(&leading, title, subtitle, None);
    let row = gtk::ListBoxRow::new();
    row.set_widget_name(row_name);
    row.set_child(Some(&row_box));
    row.update_property(&[gtk::accessible::Property::Label(title)]);
    row
}

/// One subscribed channel row, matching the regular chat list's visual language.
fn channel_row(
    chat: &Chat,
    open: bool,
    now: i64,
    avatars: &HashMap<String, PathBuf>,
) -> (gtk::ListBoxRow, gtk::Box, adw::Avatar) {
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .css_classes(["zaptide-chat-item"])
        .build();
    if open {
        root.add_css_class("zaptide-chat-open");
    }

    let avatar = adw::Avatar::new(CHANNEL_AVATAR_SIZE, Some(&chat.name), true);
    let avatar_inset = (RING_SIZE - CHANNEL_AVATAR_SIZE) / 2;
    avatar.set_margin_start(avatar_inset);
    avatar.set_margin_end(avatar_inset);
    if let Some(path) = avatars.get(&chat.id)
        && let Some(texture) = super::dialogs::cached_texture(path)
    {
        avatar.set_custom_image(Some(&texture));
    }

    let name = gtk::Label::builder()
        .label(&chat.name)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .halign(gtk::Align::Start)
        .build();
    name.add_css_class("heading");

    let name_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(4)
        .hexpand(true)
        .build();
    name_box.append(&name);
    if chat
        .channel
        .as_ref()
        .is_some_and(|channel| channel.verified)
    {
        let verified_label = gettext("Verified channel");
        let verified = gtk::Image::builder()
            .icon_name("selection-mode-symbolic")
            .pixel_size(14)
            .tooltip_text(&verified_label)
            .valign(gtk::Align::Center)
            .css_classes(["accent"])
            .build();
        verified.update_property(&[gtk::accessible::Property::Label(&verified_label)]);
        name_box.append(&verified);
    }

    let title_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .build();
    title_row.append(&name_box);

    let muted = chat.muted(now);
    if muted {
        let muted_label = gettext("Muted");
        let icon = gtk::Image::builder()
            .icon_name("notifications-disabled-symbolic")
            .tooltip_text(&muted_label)
            .css_classes(["dim-label"])
            .build();
        icon.update_property(&[gtk::accessible::Property::Label(&muted_label)]);
        title_row.append(&icon);
    }
    if chat.pinned {
        let pinned_label = gettext("Pinned");
        let icon = gtk::Image::builder()
            .icon_name("view-pin-symbolic")
            .tooltip_text(&pinned_label)
            .css_classes(["dim-label"])
            .build();
        icon.update_property(&[gtk::accessible::Property::Label(&pinned_label)]);
        title_row.append(&icon);
    }
    if chat.unread > 0 {
        let unread = gtk::Label::builder()
            .label(chat.unread.to_string())
            .valign(gtk::Align::Center)
            .css_classes(["zaptide-unread-pill"])
            .build();
        if muted {
            unread.add_css_class("muted");
        }
        title_row.append(&unread);
    }

    let preview_text = chat
        .last
        .as_ref()
        .map(|last| last.summary.clone())
        .filter(|summary| !summary.trim().is_empty())
        .or_else(|| {
            chat.channel
                .as_ref()
                .filter(|channel| channel.subscriber_count > 0)
                .map(|channel| format_follower_count(channel.subscriber_count))
        })
        .unwrap_or_else(|| gettext("No posts yet"));

    let preview = gtk::Label::builder()
        .label(&preview_text)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .halign(gtk::Align::Start)
        .xalign(0.0)
        .hexpand(true)
        .css_classes(["dim-label", "caption"])
        .build();

    let details = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(3)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    details.append(&title_row);
    details.append(&preview);

    root.append(&avatar);
    root.append(&details);

    let row = gtk::ListBoxRow::new();
    row.add_css_class("zaptide-channel-row");
    row.set_widget_name(&format!("{CHANNEL_ROW}{}", chat.id));
    row.set_child(Some(&root));
    row.update_property(&[gtk::accessible::Property::Label(&format!(
        "{}, {}",
        chat.name, preview_text
    ))]);
    (row, root, avatar)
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
) -> (gtk::Box, gtk::Label) {
    let name = gtk::Label::new(Some(title));
    name.add_css_class("heading");
    name.set_halign(gtk::Align::Start);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let detail = gtk::Label::new(Some(subtitle));
    detail.add_css_class("dim-label");
    detail.add_css_class("caption");
    detail.set_halign(gtk::Align::Start);
    detail.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let text = gtk::Box::new(gtk::Orientation::Vertical, 3);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    text.append(&name);
    text.append(&detail);

    let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row_box.set_margin_start(14);
    row_box.set_margin_end(14);
    row_box.set_margin_top(8);
    row_box.set_margin_bottom(8);
    row_box.append(leading);
    row_box.append(&text);
    if let Some(trailing) = trailing {
        row_box.append(trailing);
    }
    (row_box, detail)
}

/// A sender row and what its time label and accessible name are made from.
struct ThreadTime {
    row: gtk::ListBoxRow,
    label: gtk::Label,
    title: String,
    updates: usize,
    timestamp: i64,
}

impl ThreadTime {
    fn show(&self) {
        let when = util::moment_stamp(self.timestamp);
        self.label.set_label(&when);
        self.row
            .update_property(&[gtk::accessible::Property::Label(&format!(
                "{}, {}, {when}",
                self.title,
                update_count(self.updates)
            ))]);
    }
}

/// "My status" row shown while nothing of ours is live; opens the composer.
fn new_status_row() -> gtk::ListBoxRow {
    let icon = gtk::Image::from_icon_name("list-add-symbolic");
    icon.set_pixel_size(20);
    icon.set_halign(gtk::Align::Center);
    icon.set_valign(gtk::Align::Center);
    let circle = adw::Bin::new();
    circle.set_valign(gtk::Align::Center);
    circle.set_halign(gtk::Align::Center);
    circle.set_size_request(RING_SIZE, RING_SIZE);
    circle.add_css_class("zaptide-status-new");
    circle.set_child(Some(&icon));
    let leading = leading_slot(&circle);

    let title = gettext("My status");
    let (row_box, _) = row_layout(&leading, &title, &gettext("Add a status update"), None);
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
) -> (ThreadTime, adw::Avatar) {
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
    let (row_box, label) = row_layout(
        &leading,
        &title,
        "",
        add.as_ref()
            .map(|button| button.upcast_ref::<gtk::Widget>()),
    );
    if thread.muted {
        row_box.add_css_class("dim-label");
    }

    let row = gtk::ListBoxRow::new();
    row.set_widget_name(&format!("{THREAD_ROW}{}", thread.sender));
    row.set_child(Some(&row_box));
    let time = ThreadTime {
        row,
        label,
        title,
        updates: count,
        timestamp: thread.latest(now),
    };
    time.show();
    (time, avatar)
}

/// "N updates" in the right plural form, for the row's accessible label.
fn update_count(live: usize) -> String {
    crate::i18n::ngettext("{count} update", "{count} updates", live)
        .replace("{count}", &live.to_string())
}
