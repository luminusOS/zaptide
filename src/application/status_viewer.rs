//! Full-panel status viewer: progress segments, media or text content,
//! reply and reactions, like the official client.
//!
//! The viewer is dark in every theme, like the media viewer. It owns its
//! advance timer and reports user actions through callbacks; the application
//! feeds it fresh snapshots and media arrivals.
//!
//! Widgets owned by the viewer reach it only through weak references. A
//! strong one would form a cycle, and a viewer that is never dropped keeps its
//! timer and its video running after the user closed it. `close` stops all
//! playback explicitly as well.

use gtk::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use std::{cell::Cell, cell::RefCell, rc::Rc};

use crate::i18n::gettext;
use crate::model::status::{STATUS_PHOTO_MILLIS, StatusItem, StatusThread};
use crate::model::{Content, Reaction};
use crate::native_media::DecodeToken;
use crate::native_media_widgets::VideoStream;
use crate::util;

/// Longest the viewer waits for a download or a decode before it shows what
/// it has and moves on, so a failed load never freezes the thread.
const LOAD_PATIENCE_SECS: u32 = 20;
const MIN_VIDEO_MILLIS: u32 = 1_000;
const MAX_VIDEO_MILLIS: u32 = 90_000;
/// Status photos are shown at most this large; larger ones are scaled down
/// while decoding.
const MAX_PHOTO_SIDE: u32 = 1920;
/// Room a caption takes from its photo before it scrolls.
const MAX_CAPTION_HEIGHT: i32 = 120;

/// What the viewer asks the application to do.
pub(super) struct StatusViewerActions {
    pub on_close: Box<dyn Fn()>,
    /// A thread played to its end; the application may play the next sender.
    pub on_finished: Box<dyn Fn()>,
    /// The sender before this one in the list, from the up arrow.
    pub on_previous: Box<dyn Fn()>,
    pub on_react: Box<dyn Fn(String, String, String)>,
    pub on_reply: Box<dyn Fn(String, String, String)>,
    pub on_viewed: Box<dyn Fn(String, String)>,
    pub on_download: Box<dyn Fn(String, String)>,
    pub on_delete: Box<dyn Fn(String, String)>,
    pub on_mute: Box<dyn Fn(String, bool)>,
    pub on_open_chat: Box<dyn Fn(String)>,
}

/// Full-panel status playback for one thread.
pub(super) struct StatusViewer {
    pub widget: gtk::Box,
    actions: Rc<StatusViewerActions>,
    avatar: adw::Avatar,
    name: gtk::Label,
    time: gtk::Label,
    segments: gtk::Box,
    bars: RefCell<Vec<gtk::ProgressBar>>,
    stack: gtk::Stack,
    text_label: gtk::Label,
    text_scroll: gtk::ScrolledWindow,
    text_css: gtk::CssProvider,
    picture: gtk::Picture,
    message: gtk::Label,
    loading: gtk::Spinner,
    caption: gtk::Label,
    caption_scroll: gtk::ScrolledWindow,
    reply_entry: gtk::Entry,
    reply_send: gtk::Button,
    like_button: gtk::Button,
    emoji_button: gtk::MenuButton,
    seen_label: gtk::Label,
    reaction_row: adw::WrapBox,
    menu_button: gtk::MenuButton,
    delete_button: gtk::Button,
    /// Shown while playback is held still.
    pause_icon: gtk::Image,
    sender: String,
    from_me: bool,
    items: RefCell<Vec<StatusItem>>,
    index: Cell<usize>,
    elapsed_ms: Cell<u32>,
    timer: Cell<Option<gtk::glib::SourceId>>,
    /// Gives up on a load that never finishes.
    patience: Cell<Option<gtk::glib::SourceId>>,
    /// True while the open update waits for its picture or video to render;
    /// the progress timer must not run until then.
    waiting: Cell<bool>,
    /// True while the open update shows its embedded preview in place of the
    /// full file.
    previewed: Cell<bool>,
    /// Display time of the open video, once its length is known.
    dwell_override: Cell<Option<u32>>,
    /// Background last loaded into `text_css`, to avoid restyling the app
    /// on every redraw of the same text update.
    text_background: Cell<Option<u32>>,
    /// The playing video, if the open update is one.
    clip: RefCell<Option<VideoStream>>,
    /// Keeps the open update's file from being cleaned up while it shows.
    media_hold: RefCell<Option<crate::media_retention::Hold>>,
    decode: DecodeToken,
    /// Held still by the space bar or by another window on top.
    paused: Cell<bool>,
    /// The video is stopped because the user is busy or away, not paused by
    /// them.
    held: Cell<bool>,
    /// The window is minimised or otherwise off screen.
    hidden: Cell<bool>,
    closed: Cell<bool>,
}

impl StatusViewer {
    /// The thread sender this viewer plays.
    pub(super) fn sender(&self) -> &str {
        &self.sender
    }

    /// Shows the sender's profile picture, replacing the initials.
    pub(super) fn set_avatar(&self, path: Option<&std::path::Path>) {
        match path.and_then(super::dialogs::cached_texture) {
            Some(texture) => self.avatar.set_custom_image(Some(&texture)),
            None => self.avatar.set_custom_image(None::<&gtk::gdk::Paintable>),
        }
    }

    /// Gives the viewer keyboard focus so the arrow keys step through updates.
    pub(super) fn focus(&self) {
        self.widget.grab_focus();
    }

    pub(super) fn new(thread: &StatusThread, actions: StatusViewerActions) -> Rc<Self> {
        let actions = Rc::new(actions);

        let avatar = adw::Avatar::new(32, None, true);
        let name = gtk::Label::new(None);
        name.set_halign(gtk::Align::Start);
        name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        name.add_css_class("heading");
        let time = gtk::Label::new(None);
        time.add_css_class("dim-label");
        time.add_css_class("caption");
        time.set_halign(gtk::Align::Start);
        let identity = gtk::Box::new(gtk::Orientation::Vertical, 0);
        identity.set_hexpand(true);
        identity.set_valign(gtk::Align::Center);
        identity.append(&name);
        identity.append(&time);
        let menu = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text(gettext("Status options"))
            .css_classes(["flat", "circular"])
            .build();
        menu.update_property(&[gtk::accessible::Property::Label(&gettext("Status options"))]);
        let pause_icon = gtk::Image::from_icon_name("media-playback-pause-symbolic");
        pause_icon.add_css_class("dim-label");
        pause_icon.set_visible(false);
        pause_icon.set_valign(gtk::Align::Center);
        // Our own updates get a visible delete button, not only a menu entry.
        let delete = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text(gettext("Delete status"))
            .css_classes(["flat", "circular"])
            .visible(thread.from_me)
            .build();
        delete.update_property(&[gtk::accessible::Property::Label(&gettext("Delete status"))]);
        let close = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text(gettext("Close status"))
            .css_classes(["flat", "circular"])
            .build();
        close.update_property(&[gtk::accessible::Property::Label(&gettext("Close status"))]);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        header.set_margin_start(12);
        header.set_margin_end(8);
        header.set_margin_top(8);
        header.append(&avatar);
        header.append(&identity);
        header.append(&pause_icon);
        header.append(&delete);
        header.append(&menu);
        header.append(&close);

        let segments = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        segments.set_homogeneous(true);
        segments.set_margin_start(12);
        segments.set_margin_end(12);
        segments.set_margin_top(4);

        let text_label = gtk::Label::new(None);
        text_label.set_justify(gtk::Justification::Center);
        text_label.set_selectable(false);
        let text_scroll = scrolling(&text_label);
        text_scroll.set_hexpand(true);
        text_scroll.set_vexpand(true);
        text_scroll.add_css_class("zaptide-status-text");
        let text_css = gtk::CssProvider::new();
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &text_css,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }

        let picture = gtk::Picture::new();
        picture.set_hexpand(true);
        picture.set_vexpand(true);
        picture.set_can_shrink(true);
        picture.set_content_fit(gtk::ContentFit::Contain);

        let message = gtk::Label::new(None);
        message.add_css_class("dim-label");
        message.set_wrap(true);
        message.set_halign(gtk::Align::Center);
        message.set_valign(gtk::Align::Center);
        message.set_hexpand(true);
        message.set_vexpand(true);

        let stack = gtk::Stack::new();
        stack.set_hexpand(true);
        stack.set_vexpand(true);
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.add_named(&text_scroll, Some("text"));
        stack.add_named(&picture, Some("picture"));
        stack.add_named(&message, Some("message"));

        let loading = gtk::Spinner::new();
        loading.set_halign(gtk::Align::Center);
        loading.set_valign(gtk::Align::Center);
        loading.set_size_request(48, 48);
        loading.set_can_target(false);
        loading.set_visible(false);
        loading.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Loading status…",
        ))]);

        let caption = gtk::Label::new(None);
        caption.set_halign(gtk::Align::Center);
        caption.set_margin_start(24);
        caption.set_margin_end(24);
        let caption_scroll = scrolling(&caption);
        caption_scroll.set_propagate_natural_height(true);
        caption_scroll.set_max_content_height(MAX_CAPTION_HEIGHT);
        caption_scroll.set_visible(false);

        let reaction_row = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(6)
            .align(0.5)
            .halign(gtk::Align::Center)
            .build();
        let seen_label = gtk::Label::new(None);
        seen_label.add_css_class("dim-label");
        seen_label.set_halign(gtk::Align::Center);
        let info_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        info_box.append(&reaction_row);
        info_box.append(&seen_label);

        let reply_entry = gtk::Entry::new();
        reply_entry.set_hexpand(true);
        reply_entry.set_placeholder_text(Some(&gettext("Reply…")));
        let reply_send = gtk::Button::new();
        reply_send.set_child(Some(&super::paper_plane_icon()));
        reply_send.set_tooltip_text(Some(&gettext("Send reply")));
        reply_send.update_property(&[gtk::accessible::Property::Label(&gettext("Send reply"))]);
        reply_send.add_css_class("flat");
        reply_send.add_css_class("circular");
        let like_icon = gtk::Image::from_icon_name("emote-love-symbolic");
        let like_button = gtk::Button::builder()
            .tooltip_text(gettext("Like"))
            .css_classes(["flat", "circular", "zaptide-status-like"])
            .child(&like_icon)
            .build();
        like_button.update_property(&[gtk::accessible::Property::Label(&gettext("Like"))]);
        let emoji_button = gtk::MenuButton::builder()
            .icon_name("face-smile-symbolic")
            .tooltip_text(gettext("React"))
            .css_classes(["flat", "circular"])
            .build();
        emoji_button.update_property(&[gtk::accessible::Property::Label(&gettext("React"))]);
        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        footer.set_margin_start(12);
        footer.set_margin_end(12);
        footer.set_margin_bottom(12);
        footer.append(&reply_entry);
        footer.append(&reply_send);
        footer.append(&like_button);
        footer.append(&emoji_button);

        // Previous and next arrows over the media's edges, like the desktop
        // client. The header, caption and reply bar stay clear of them.
        let prev = nav_button(
            "go-previous-symbolic",
            &gettext("Previous update"),
            gtk::Align::Start,
        );
        let next = nav_button("go-next-symbolic", &gettext("Next update"), gtk::Align::End);
        // Clicking must not move the keyboard to a button, or Space would stop
        // pausing afterwards.
        for button in [
            delete.upcast_ref::<gtk::Widget>(),
            menu.upcast_ref(),
            close.upcast_ref(),
            reply_send.upcast_ref(),
            like_button.upcast_ref(),
            emoji_button.upcast_ref(),
            prev.upcast_ref(),
            next.upcast_ref(),
        ] {
            button.set_focus_on_click(false);
        }
        let stage = gtk::Overlay::new();
        stage.set_hexpand(true);
        stage.set_vexpand(true);
        stage.set_child(Some(&stack));
        stage.add_overlay(&loading);
        stage.add_overlay(&prev);
        stage.add_overlay(&next);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.add_css_class("zaptide-viewer");
        content.append(&header);
        content.append(&segments);
        content.append(&stage);
        content.append(&caption_scroll);
        content.append(&info_box);
        content.append(&footer);

        let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
        widget.set_hexpand(true);
        widget.set_vexpand(true);
        widget.set_focusable(true);
        widget.append(&content);

        let close_actions = Rc::clone(&actions);
        close.connect_clicked(move |_| (close_actions.on_close)());

        let viewer = Rc::new(Self {
            widget,
            actions: Rc::clone(&actions),
            avatar,
            name,
            time,
            segments,
            bars: RefCell::new(Vec::new()),
            stack,
            text_label,
            text_scroll,
            text_css,
            picture,
            message,
            loading,
            caption,
            caption_scroll,
            reply_entry,
            reply_send,
            like_button,
            emoji_button,
            seen_label,
            reaction_row,
            menu_button: menu,
            delete_button: delete,
            pause_icon,
            sender: thread.sender.clone(),
            from_me: thread.from_me,
            items: RefCell::new(Vec::new()),
            index: Cell::new(0),
            elapsed_ms: Cell::new(0),
            timer: Cell::new(None),
            patience: Cell::new(None),
            waiting: Cell::new(false),
            previewed: Cell::new(false),
            dwell_override: Cell::new(None),
            text_background: Cell::new(None),
            clip: RefCell::new(None),
            media_hold: RefCell::new(None),
            decode: DecodeToken::default(),
            paused: Cell::new(false),
            held: Cell::new(false),
            hidden: Cell::new(false),
            closed: Cell::new(false),
        });
        viewer.bind(&prev, &next);
        viewer.open(thread, 0);
        viewer
    }

    /// Stops everything the viewer started: the timers, the video and the
    /// decode in flight. The application calls this before it lets go of the
    /// viewer; a closed viewer ignores every later call.
    pub(super) fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        self.stop_timer();
        self.stop_patience();
        self.decode.cancel();
        self.release_media();
        self.widget
            .insert_action_group("status", None::<&gtk::gio::SimpleActionGroup>);
    }

    /// Replaces the thread after store changes, keeping the open update.
    /// A change that only touches what is not drawn, such as the viewed
    /// flag, must not restart the progress timer.
    pub(super) fn sync(self: &Rc<Self>, thread: &StatusThread) {
        if self.closed.get() {
            return;
        }
        let current = self.current_item();
        let items = live_items(thread);
        if items.is_empty() {
            (self.actions.on_close)();
            return;
        }
        let count_changed = self.items.borrow().len() != items.len();
        *self.items.borrow_mut() = items;
        let index = current
            .as_ref()
            .and_then(|current| {
                self.items
                    .borrow()
                    .iter()
                    .position(|item| item.id == current.id)
            })
            .unwrap_or(0);
        if count_changed {
            self.build_segments();
        }
        self.build_menu(thread);
        let unchanged = current
            .as_ref()
            .zip(self.items.borrow().get(index))
            .is_some_and(|(old, new)| display_same(old, new));
        if unchanged {
            self.index.set(index);
            self.paint_segments();
            // Reactions and viewers change without touching playback.
            if let Some(item) = self.current_item() {
                self.update_reactions(&item);
            }
        } else {
            self.show(index);
        }
    }

    /// The open update's file could not be fetched; show what there is
    /// instead of waiting for it.
    pub(super) fn media_unavailable(self: &Rc<Self>, id: &str) {
        let current = self.current_item();
        if current.is_some_and(|item| item.id == id) {
            self.give_up();
        }
    }

    fn bind(self: &Rc<Self>, prev: &gtk::Button, next: &gtk::Button) {
        let weak = Rc::downgrade(self);
        prev.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.step(-1);
            }
        });
        let weak = Rc::downgrade(self);
        next.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.step(1);
            }
        });

        // Whoever scrolls is still reading, and touch has no other way to
        // hold the update.
        for scroll in [&self.text_scroll, &self.caption_scroll] {
            let weak = Rc::downgrade(self);
            scroll.vadjustment().connect_value_changed(move |position| {
                if position.value() > 0.0
                    && let Some(this) = weak.upgrade()
                {
                    this.set_paused(true);
                }
            });
        }

        let weak = Rc::downgrade(self);
        self.delete_button.connect_clicked(move |_| {
            let Some(this) = weak.upgrade() else {
                return;
            };
            if let Some(item) = this.current_item() {
                (this.actions.on_delete)(this.sender.clone(), item.id);
            }
        });
        let weak = Rc::downgrade(self);
        self.reply_send.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.send_reply();
            }
        });
        let weak = Rc::downgrade(self);
        self.reply_entry.connect_activate(move |_| {
            if let Some(this) = weak.upgrade() {
                this.send_reply();
            }
        });

        let weak = Rc::downgrade(self);
        self.like_button.connect_clicked(move |_| {
            let Some(this) = weak.upgrade() else {
                return;
            };
            let Some(item) = this.current_item() else {
                return;
            };
            let mine = item.reactions.iter().find(|reaction| reaction.from_me);
            let emoji = match mine {
                Some(reaction) if reaction.emoji == "❤️" => String::new(),
                _ => "❤️".to_owned(),
            };
            let liked = !emoji.is_empty();
            this.react(item.id, emoji);
            if liked {
                pulse_like(&this.like_button);
            }
        });

        // One picker for the whole thread; it reacts to whichever update is
        // open when an emoji is chosen.
        if !self.from_me {
            let weak = Rc::downgrade(self);
            let popover = crate::native_emoji::picker(move |emoji| {
                let Some(this) = weak.upgrade() else {
                    return;
                };
                if let Some(item) = this.current_item() {
                    this.react(item.id, emoji.to_owned());
                }
            });
            self.emoji_button.set_popover(Some(&popover));
        }

        let weak = Rc::downgrade(self);
        let controller = gtk::EventControllerKey::new();
        controller.connect_key_pressed(move |_, key, _, _| {
            let Some(this) = weak.upgrade() else {
                return gtk::glib::Propagation::Proceed;
            };
            match key {
                gtk::gdk::Key::Escape => {
                    (this.actions.on_close)();
                    gtk::glib::Propagation::Stop
                }
                gtk::gdk::Key::Left => {
                    this.step(-1);
                    gtk::glib::Propagation::Stop
                }
                gtk::gdk::Key::Right => {
                    this.step(1);
                    gtk::glib::Propagation::Stop
                }
                _ => gtk::glib::Propagation::Proceed,
            }
        });
        self.widget.add_controller(controller);

        // Space and the up and down arrows work wherever the focus is in the
        // viewer, unless the reply box, a popup or a button wants the keys.
        let weak = Rc::downgrade(self);
        let global = gtk::EventControllerKey::new();
        global.set_propagation_phase(gtk::PropagationPhase::Capture);
        global.connect_key_pressed(move |_, key, _, _| {
            let Some(this) = weak.upgrade() else {
                return gtk::glib::Propagation::Proceed;
            };
            if this.busy() || this.button_focused() {
                return gtk::glib::Propagation::Proceed;
            }
            match key {
                gtk::gdk::Key::space => {
                    this.set_paused(!this.paused.get());
                    gtk::glib::Propagation::Stop
                }
                gtk::gdk::Key::Up => {
                    (this.actions.on_previous)();
                    gtk::glib::Propagation::Stop
                }
                gtk::gdk::Key::Down => {
                    (this.actions.on_finished)();
                    gtk::glib::Propagation::Stop
                }
                _ => gtk::glib::Propagation::Proceed,
            }
        });
        self.widget.add_controller(global);
    }

    fn open(self: &Rc<Self>, thread: &StatusThread, index: usize) {
        self.avatar.set_text(Some(&thread.name));
        self.name.set_label(&if thread.from_me {
            gettext("My status")
        } else {
            thread.name.clone()
        });
        *self.items.borrow_mut() = live_items(thread);
        self.build_segments();
        self.build_menu(thread);
        // Read the length into a local first: a borrow taken inside the
        // argument of `show` lives until that call returns, and `show`
        // borrows the same list mutably.
        let (start, live) = {
            let items = self.items.borrow();
            let start = items.iter().position(|item| !item.viewed).unwrap_or(index);
            (start, items.len())
        };
        if live == 0 {
            (self.actions.on_close)();
            return;
        }
        self.show(start.min(live.saturating_sub(1)));
    }

    /// Sends our reaction (an empty one withdraws it) and shows it at once,
    /// without restarting the open update.
    fn react(&self, id: String, emoji: String) {
        (self.actions.on_react)(self.sender.clone(), id.clone(), emoji.clone());
        let mut items = self.items.borrow_mut();
        if let Some(item) = items.get_mut(self.index.get()).filter(|item| item.id == id) {
            item.reactions.retain(|reaction| !reaction.from_me);
            if !emoji.is_empty() {
                item.reactions.push(Reaction {
                    sender: String::new(),
                    from_me: true,
                    emoji,
                    count: None,
                });
            }
            let item = item.clone();
            drop(items);
            self.update_reactions(&item);
        }
    }

    fn current_item(&self) -> Option<StatusItem> {
        self.items.borrow().get(self.index.get()).cloned()
    }

    fn build_segments(&self) {
        while let Some(child) = self.segments.first_child() {
            self.segments.remove(&child);
        }
        let mut bars = self.bars.borrow_mut();
        bars.clear();
        for _ in self.items.borrow().iter() {
            let bar = gtk::ProgressBar::new();
            bar.set_hexpand(true);
            bar.set_show_text(false);
            bar.add_css_class("zaptide-status-segment");
            self.segments.append(&bar);
            bars.push(bar);
        }
    }

    /// Fills the segments before the open update, empties the ones after it
    /// and shows how far the open one has played.
    fn paint_segments(&self) {
        let index = self.index.get();
        let played = f64::from(self.elapsed_ms.get()) / f64::from(self.dwell_millis().max(1));
        for (position, bar) in self.bars.borrow().iter().enumerate() {
            bar.set_fraction(match position.cmp(&index) {
                std::cmp::Ordering::Less => 1.0,
                std::cmp::Ordering::Equal => played.min(1.0),
                std::cmp::Ordering::Greater => 0.0,
            });
        }
    }

    fn build_menu(self: &Rc<Self>, thread: &StatusThread) {
        let menu = gtk::gio::Menu::new();
        if thread.from_me {
            menu.append(Some(&gettext("Delete status")), Some("status.delete"));
        } else {
            if thread.muted {
                menu.append(Some(&gettext("Unmute statuses")), Some("status.unmute"));
            } else {
                menu.append(Some(&gettext("Mute statuses")), Some("status.mute"));
            }
            menu.append(Some(&gettext("Open chat")), Some("status.open-chat"));
        }
        self.menu_button.set_menu_model(Some(&menu));
        let group = gtk::gio::SimpleActionGroup::new();
        let weak = Rc::downgrade(self);
        let sender = thread.sender.clone();
        let delete = gtk::gio::SimpleAction::new("delete", None);
        delete.connect_activate(move |_, _| {
            let Some(this) = weak.upgrade() else {
                return;
            };
            if let Some(item) = this.current_item() {
                (this.actions.on_delete)(sender.clone(), item.id);
            }
        });
        let sender = thread.sender.clone();
        let actions = Rc::clone(&self.actions);
        let mute = gtk::gio::SimpleAction::new("mute", None);
        mute.connect_activate(move |_, _| (actions.on_mute)(sender.clone(), true));
        let sender = thread.sender.clone();
        let actions = Rc::clone(&self.actions);
        let unmute = gtk::gio::SimpleAction::new("unmute", None);
        unmute.connect_activate(move |_, _| (actions.on_mute)(sender.clone(), false));
        let sender = thread.sender.clone();
        let actions = Rc::clone(&self.actions);
        let open_chat = gtk::gio::SimpleAction::new("open-chat", None);
        open_chat.connect_activate(move |_, _| (actions.on_open_chat)(sender.clone()));
        group.add_action(&delete);
        group.add_action(&mute);
        group.add_action(&unmute);
        group.add_action(&open_chat);
        self.widget.insert_action_group("status", Some(&group));
    }

    fn send_reply(&self) {
        let text = self.reply_entry.text().trim().to_owned();
        if text.is_empty() {
            return;
        }
        if let Some(item) = self.current_item() {
            (self.actions.on_reply)(self.sender.clone(), item.id, text);
            self.reply_entry.set_text("");
        }
    }

    fn step(self: &Rc<Self>, delta: isize) {
        let len = self.items.borrow().len() as isize;
        if len == 0 {
            return;
        }
        let next = (self.index.get() as isize + delta).clamp(0, len - 1);
        if next as usize == self.index.get() {
            if delta > 0 {
                (self.actions.on_finished)();
            }
            return;
        }
        self.show(next as usize);
    }

    fn show(self: &Rc<Self>, index: usize) {
        if self.closed.get() {
            return;
        }
        self.stop_timer();
        self.stop_patience();
        // Moving on always plays.
        self.paused.set(false);
        self.pause_icon.set_visible(false);
        self.index.set(index);
        self.elapsed_ms.set(0);
        self.dwell_override.set(None);
        let item = self.items.borrow().get(index).cloned();
        let Some(item) = item else {
            return;
        };
        self.paint_segments();
        self.time.set_label(&util::moment_stamp(item.timestamp));
        // The timer starts only when the content is on screen; until then
        // `media_started` does it once the photo or video is there.
        self.set_waiting(true);
        let ready = self.show_content(&item, index);
        // Tell the sender this update was seen, once per viewer session.
        // Mark first so no callback can observe a stale flag.
        if !item.from_me && !item.viewed {
            if let Some(open) = self.items.borrow_mut().get_mut(index) {
                open.viewed = true;
            }
            (self.actions.on_viewed)(item.sender.clone(), item.id.clone());
        }
        if matches!(item.content, Content::Image { .. } | Content::Video { .. })
            && item
                .content
                .media()
                .and_then(|media| media.path.as_deref())
                // A path restored from the archive may outlive its cached file.
                .is_none_or(|path| !path.is_file())
        {
            (self.actions.on_download)(item.sender.clone(), item.id.clone());
        }
        self.update_reactions(&item);
        if ready {
            self.set_waiting(false);
            self.start_timer();
        } else if self.waiting.get() {
            self.arm_patience(index);
        }
    }

    /// Shows one update's content; returns true when it can play at once.
    fn show_content(self: &Rc<Self>, item: &StatusItem, index: usize) -> bool {
        self.decode.cancel();
        self.release_media();
        self.previewed.set(false);
        self.picture.set_paintable(None::<&gtk::gdk::Paintable>);
        rewind(&self.text_scroll);
        rewind(&self.caption_scroll);
        match &item.content {
            Content::Text { text, .. } => {
                let argb = item.background.unwrap_or(0xFF1E6E4F);
                if self.text_background.get() != Some(argb) {
                    self.text_css.load_from_string(&format!(
                        ".zaptide-status-text {{ background: #{:02X}{:02X}{:02X}; }}",
                        (argb >> 16) & 0xFF,
                        (argb >> 8) & 0xFF,
                        argb & 0xFF
                    ));
                    self.text_background.set(Some(argb));
                }
                self.text_label.set_label(text);
                // Short texts read large, like the official client.
                self.text_label.remove_css_class("title-1");
                self.text_label.remove_css_class("title-3");
                self.text_label
                    .add_css_class(if text.chars().count() <= 90 {
                        "title-1"
                    } else {
                        "title-3"
                    });
                self.show_caption(None);
                self.stack.set_visible_child_name("text");
                true
            }
            Content::Image { caption, media } => {
                self.show_caption(caption.as_deref());
                self.show_preview(item);
                if let Some(path) = media.path.clone().filter(|path| path.is_file()) {
                    self.load_photo(path, index);
                }
                false
            }
            Content::Video { caption, media, .. } => {
                self.show_caption(caption.as_deref());
                self.show_preview(item);
                if let Some(path) = media.path.clone().filter(|path| path.is_file()) {
                    self.play_clip(path, index);
                }
                false
            }
            _ => {
                self.show_message(&gettext("This status is not supported"));
                true
            }
        }
    }

    /// Shows the embedded preview, if any, while the full file loads.
    fn show_preview(&self, item: &StatusItem) {
        let texture = item
            .thumbnail
            .as_deref()
            .and_then(crate::native_media_widgets::inline_thumbnail_texture);
        self.previewed.set(texture.is_some());
        self.picture.set_paintable(texture.as_ref());
        self.stack.set_visible_child_name("picture");
    }

    fn show_message(&self, text: &str) {
        self.message.set_label(text);
        self.stack.set_visible_child_name("message");
    }

    /// Decodes the photo away from the UI thread, under the same bounds as
    /// every other photo, and swaps it in for the preview.
    fn load_photo(self: &Rc<Self>, path: std::path::PathBuf, index: usize) {
        self.media_hold
            .replace(Some(crate::media_retention::hold([path.clone()])));
        let weak = Rc::downgrade(self);
        crate::native_media_widgets::decode_viewer_photo(
            path,
            MAX_PHOTO_SIDE,
            MAX_PHOTO_SIDE,
            &self.decode,
            move |texture| {
                if let Some(this) = weak.upgrade() {
                    this.photo_ready(index, &texture);
                }
            },
        );
    }

    fn photo_ready(self: &Rc<Self>, index: usize, texture: &gtk::gdk::Texture) {
        if self.closed.get() || index != self.index.get() {
            return;
        }
        self.picture.set_paintable(Some(texture));
        self.stack.set_visible_child_name("picture");
        self.media_started(index);
    }

    /// Plays the video with the same GStreamer stream the chat viewer uses.
    fn play_clip(self: &Rc<Self>, path: std::path::PathBuf, index: usize) {
        self.media_hold
            .replace(Some(crate::media_retention::hold([path.clone()])));
        let weak = Rc::downgrade(self);
        let clip = VideoStream::open_in_background(&path, 1920, 1080, {
            let weak = weak.clone();
            move || {
                if let Some(this) = weak.upgrade() {
                    this.media_failed(index);
                }
            }
        });
        self.clip.replace(Some(clip.clone()));
        self.picture.set_paintable(Some(&clip));
        self.stack.set_visible_child_name("picture");
        clip.connect_error_notify({
            let weak = weak.clone();
            move |clip| {
                if clip.error().is_none() {
                    return;
                }
                log::warn!("status video could not be played");
                if let Some(this) = weak.upgrade()
                    && this.is_current_clip(clip)
                {
                    this.media_failed(index);
                }
            }
        });
        clip.connect_prepared_notify(move |clip| {
            if !clip.is_prepared() {
                return;
            }
            let Some(this) = weak.upgrade() else {
                return;
            };
            if !this.is_current_clip(clip) {
                return;
            }
            if let Some(millis) = video_dwell_millis(clip.duration()) {
                this.dwell_override.set(Some(millis));
            }
            if !this.paused.get() && !this.hidden.get() {
                clip.play();
            } else if this.hidden.get() {
                // Started when the window comes back.
                this.held.set(true);
            }
            this.media_started(index);
        });
    }

    fn is_current_clip(&self, clip: &VideoStream) -> bool {
        self.clip.borrow().as_ref() == Some(clip)
    }

    /// Stops the video and lets go of the open update's file.
    fn release_media(&self) {
        self.held.set(false);
        if let Some(clip) = self.clip.take() {
            clip.close();
        }
        drop(self.media_hold.take());
    }

    /// Starts the progress timer once the open photo or video is really on
    /// screen. While it is not, the spinner stays and time does not run.
    fn media_started(self: &Rc<Self>, index: usize) {
        if self.closed.get() || index != self.index.get() || !self.waiting.get() {
            return;
        }
        self.stop_patience();
        self.set_waiting(false);
        self.start_timer();
    }

    /// The open update cannot be shown; say so and keep the thread moving.
    fn media_failed(self: &Rc<Self>, index: usize) {
        if self.closed.get() || index != self.index.get() {
            return;
        }
        self.release_media();
        self.picture.set_paintable(None::<&gtk::gdk::Paintable>);
        self.show_message(&gettext("This status could not be shown"));
        self.stop_patience();
        if self.waiting.replace(false) {
            self.set_waiting(false);
            self.start_timer();
        }
    }

    /// Stops waiting for the full file: the preview stays if there is one,
    /// otherwise a message replaces the spinner, and the thread moves on.
    fn give_up(self: &Rc<Self>) {
        if self.closed.get() || !self.waiting.get() {
            return;
        }
        self.stop_patience();
        self.set_waiting(false);
        if !self.previewed.get() {
            self.show_message(&gettext("This status could not be shown"));
        }
        self.start_timer();
    }

    fn set_waiting(&self, waiting: bool) {
        self.waiting.set(waiting);
        self.loading.set_visible(waiting);
        if waiting {
            self.loading.start();
        } else {
            self.loading.stop();
        }
    }

    fn show_caption(&self, caption: Option<&str>) {
        match caption.filter(|caption| !caption.trim().is_empty()) {
            Some(caption) => {
                self.caption.set_label(caption);
                self.caption_scroll.set_visible(true);
            }
            None => {
                self.caption.set_label("");
                self.caption_scroll.set_visible(false);
            }
        }
    }

    fn update_reactions(&self, item: &StatusItem) {
        while let Some(child) = self.reaction_row.first_child() {
            self.reaction_row.remove(&child);
        }
        if self.from_me {
            let seen =
                gettext("Seen by {count}").replace("{count}", &item.viewers.len().to_string());
            self.seen_label.set_label(&seen);
            self.seen_label.set_visible(true);
            let mut emojis: std::collections::HashMap<&str, usize> =
                std::collections::HashMap::new();
            for reaction in &item.reactions {
                *emojis.entry(reaction.emoji.as_str()).or_default() += 1;
            }
            let mut emojis: Vec<(&str, usize)> = emojis.into_iter().collect();
            emojis.sort_by(|left, right| right.1.cmp(&left.1).then(left.0.cmp(right.0)));
            let has_reactions = !emojis.is_empty();
            for (emoji, count) in emojis {
                let chip = gtk::Label::new(Some(&format!("{emoji} {count}")));
                chip.add_css_class("zaptide-status-chip");
                self.reaction_row.append(&chip);
            }
            self.reaction_row.set_visible(has_reactions);
            self.reply_entry.set_visible(false);
            self.reply_send.set_visible(false);
            self.like_button.set_visible(false);
            self.emoji_button.set_visible(false);
        } else {
            self.seen_label.set_visible(false);
            self.reaction_row.set_visible(false);
            self.reply_entry.set_visible(true);
            self.reply_send.set_visible(true);
            self.like_button.set_visible(true);
            self.emoji_button.set_visible(true);
            let mine = item
                .reactions
                .iter()
                .find(|reaction| reaction.from_me)
                .map(|reaction| reaction.emoji.as_str());
            if mine == Some("❤️") {
                self.like_button.add_css_class("liked");
            } else {
                self.like_button.remove_css_class("liked");
            }
            // Another emoji replaces the face on the picker's button.
            match mine {
                Some(emoji) if emoji != "❤️" => self.emoji_button.set_label(emoji),
                _ => self.emoji_button.set_icon_name("face-smile-symbolic"),
            }
        }
    }

    /// Milliseconds the open update plays: the video's own length once
    /// known, otherwise what the update's kind calls for.
    fn dwell_millis(&self) -> u32 {
        self.dwell_override.get().unwrap_or_else(|| {
            self.current_item()
                .map(|item| item.dwell_millis())
                .unwrap_or(STATUS_PHOTO_MILLIS)
        })
    }

    /// Whether the user is busy with the reply box or a popup, which holds
    /// the progress still.
    fn interacting(&self) -> bool {
        self.paused.get() || self.hidden.get() || self.busy()
    }

    /// Whether a popup or the reply box has the keyboard.
    fn busy(&self) -> bool {
        let popup_open =
            |button: &gtk::MenuButton| button.popover().is_some_and(|popover| popover.is_visible());
        self.reply_entry
            .state_flags()
            .contains(gtk::StateFlags::FOCUS_WITHIN)
            || popup_open(&self.emoji_button)
            || popup_open(&self.menu_button)
    }

    /// Whether a button has the keyboard, which Space and arrows then drive.
    fn button_focused(&self) -> bool {
        self.widget
            .root()
            .and_then(|root| gtk::prelude::RootExt::focus(&root))
            .is_some_and(|focus| focus.ancestor(gtk::Button::static_type()).is_some())
    }

    /// Stops the video while the reply box or a popup has the user's
    /// attention, as the progress bar does, and resumes it afterwards.
    fn hold_clip(&self, hold: bool) {
        if self.held.get() == hold {
            return;
        }
        let clip = self.clip.borrow();
        let Some(clip) = clip.as_ref().filter(|clip| clip.is_prepared()) else {
            return;
        };
        self.held.set(hold);
        if hold {
            clip.pause();
        } else if !self.paused.get() {
            clip.play();
        }
    }

    /// Holds the update while the window is off screen, and goes on when it
    /// is back, unless the user had paused it.
    pub(super) fn set_hidden(&self, hidden: bool) {
        if self.closed.get() || self.hidden.replace(hidden) == hidden {
            return;
        }
        self.hold_clip(hidden || self.busy());
    }

    /// Whether playback is held still.
    pub(super) fn is_paused(&self) -> bool {
        self.paused.get()
    }

    /// Holds playback still, or lets it go on from where it stopped.
    pub(super) fn set_paused(&self, paused: bool) {
        if self.closed.get() || self.paused.replace(paused) == paused {
            return;
        }
        self.pause_icon.set_visible(paused);
        // Resuming may restart a held clip: the next tick holds it again.
        self.held.set(false);
        if let Some(clip) = self.clip.borrow().as_ref()
            && clip.is_prepared()
        {
            if paused {
                clip.pause();
            } else {
                clip.play();
            }
        }
    }

    fn start_timer(self: &Rc<Self>) {
        if self.closed.get() {
            return;
        }
        let weak = Rc::downgrade(self);
        let id = gtk::glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
            let Some(this) = weak.upgrade() else {
                return gtk::glib::ControlFlow::Break;
            };
            if this.closed.get() {
                this.timer.set(None);
                return gtk::glib::ControlFlow::Break;
            }
            this.hold_clip(this.hidden.get() || this.busy());
            if this.interacting() {
                return gtk::glib::ControlFlow::Continue;
            }
            let dwell = this.dwell_millis().max(1);
            let elapsed = this.elapsed_ms.get().saturating_add(100);
            this.elapsed_ms.set(elapsed);
            if let Some(bar) = this.bars.borrow().get(this.index.get()) {
                bar.set_fraction((f64::from(elapsed) / f64::from(dwell)).min(1.0));
            }
            if elapsed < dwell {
                return gtk::glib::ControlFlow::Continue;
            }
            let next = this.index.get() + 1;
            let live = this.items.borrow().len();
            // Leave the source before touching the viewer: opening the next
            // update or thread replaces it, and a source must not remove
            // itself from inside its own callback.
            this.timer.set(None);
            gtk::glib::idle_add_local_once(move || {
                if this.closed.get() {
                    return;
                }
                if next < live {
                    this.show(next);
                } else {
                    (this.actions.on_finished)();
                }
            });
            gtk::glib::ControlFlow::Break
        });
        if let Some(previous) = self.timer.replace(Some(id)) {
            previous.remove();
        }
    }

    fn stop_timer(&self) {
        if let Some(id) = self.timer.take() {
            id.remove();
        }
    }

    /// Starts the clock on a load that may never finish.
    fn arm_patience(self: &Rc<Self>, index: usize) {
        let weak = Rc::downgrade(self);
        let id = gtk::glib::timeout_add_seconds_local_once(LOAD_PATIENCE_SECS, move || {
            let Some(this) = weak.upgrade() else {
                return;
            };
            // A one-shot source is gone once it ran; forget its id so
            // nobody removes it again.
            this.patience.set(None);
            if index == this.index.get() {
                this.give_up();
            }
        });
        if let Some(previous) = self.patience.replace(Some(id)) {
            previous.remove();
        }
    }

    fn stop_patience(&self) {
        if let Some(id) = self.patience.take() {
            id.remove();
        }
    }
}

impl Drop for StatusViewer {
    fn drop(&mut self) {
        self.stop_timer();
        self.stop_patience();
        self.decode.cancel();
        if let Some(clip) = self.clip.take() {
            clip.close();
        }
        // Providers are global to the display; one per closed viewer would
        // pile up and restyle the whole app on every later CSS load.
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_remove_provider_for_display(&display, &self.text_css);
        }
    }
}

/// Wraps the label, long links included, and scrolls what does not fit.
fn scrolling(label: &gtk::Label) -> gtk::ScrolledWindow {
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(label)
        .build()
}

/// Goes back to the first line for the next update.
fn rewind(scroll: &gtk::ScrolledWindow) {
    // Turning it off is what stops a flick that is still moving.
    scroll.set_kinetic_scrolling(false);
    scroll.set_kinetic_scrolling(true);
    scroll.vadjustment().set_value(0.0);
}

/// A round, translucent arrow over the media's edge.
fn nav_button(icon: &str, label: &str, side: gtk::Align) -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(label)
        .halign(side)
        .valign(gtk::Align::Center)
        .margin_start(12)
        .margin_end(12)
        .css_classes(["circular", "zaptide-viewer-nav"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    button
}

/// Display time for a video of `duration_micros`, bounded so a stream that
/// reports nonsense neither flashes by nor blocks the thread.
fn video_dwell_millis(duration_micros: i64) -> Option<u32> {
    let millis = duration_micros / 1_000;
    (millis > 0).then(|| {
        u32::try_from(millis)
            .unwrap_or(u32::MAX)
            .clamp(MIN_VIDEO_MILLIS, MAX_VIDEO_MILLIS)
    })
}

/// Whether two copies of one update draw the same content. The viewed flag,
/// the reactions and the viewers are deliberately absent: they change while
/// the update plays and must not restart it.
fn display_same(left: &StatusItem, right: &StatusItem) -> bool {
    left.id == right.id
        && left.from_me == right.from_me
        && left.timestamp == right.timestamp
        && left.content == right.content
        && left.thumbnail == right.thumbnail
        && left.background == right.background
}

/// A quick opacity pulse that acknowledges a like without moving layout.
fn pulse_like(button: &gtk::Button) {
    const STEPS: u32 = 6;
    button.set_opacity(0.45);
    let weak = button.downgrade();
    let mut step = 0;
    gtk::glib::timeout_add_local(std::time::Duration::from_millis(28), move || {
        let Some(button) = weak.upgrade() else {
            return gtk::glib::ControlFlow::Break;
        };
        step += 1;
        let progress = f64::from(step) / f64::from(STEPS);
        button.set_opacity(0.45 + 0.55 * progress);
        if step >= STEPS {
            button.set_opacity(1.0);
            gtk::glib::ControlFlow::Break
        } else {
            gtk::glib::ControlFlow::Continue
        }
    });
}

/// Live updates of one thread, oldest first.
fn live_items(thread: &StatusThread) -> Vec<StatusItem> {
    let now = util::now();
    thread
        .items
        .iter()
        .filter(|item| !item.is_expired(now))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_video_plays_for_its_own_length_within_bounds() {
        assert_eq!(video_dwell_millis(12_000_000), Some(12_000));
        assert_eq!(video_dwell_millis(200_000), Some(MIN_VIDEO_MILLIS));
        assert_eq!(video_dwell_millis(500), None);
        assert_eq!(video_dwell_millis(0), None);
        assert_eq!(video_dwell_millis(-5_000_000), None);
        assert_eq!(video_dwell_millis(i64::MAX), Some(MAX_VIDEO_MILLIS));
    }
}
