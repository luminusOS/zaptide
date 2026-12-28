use crate::i18n::gettext;
use gtk::prelude::*;
use relm4::prelude::*;

mod link_preview;

#[cfg(test)]
mod tests;

use self::link_preview::{AttachmentRemoval, PreviewState, link_preview_tile, loading_tile};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ComposerState {
    pub(super) active: bool,
    pub(super) recording: bool,
    pub(super) recording_blink: f64,
    pub(super) recording_time: String,
    pub(super) recording_send_enabled: bool,
    pub(super) context: Option<(String, String)>,
    pub(super) attachment_count: usize,
    pub(super) attachment_paths: Vec<std::path::PathBuf>,
    pub(super) clipboard_preview: Option<gtk::gdk::Texture>,
    pub(super) can_attach: bool,
    /// Polls also go to channels, which accept no uploaded files.
    pub(super) can_poll: bool,
    pub(super) can_mention: bool,
    pub(super) mention_candidates: Vec<crate::native_composer::MentionCandidate>,
    pub(super) editable: bool,
    pub(super) editing: bool,
    pub(super) draft_empty: bool,
    pub(super) can_send_voice: bool,
    pub(super) can_send: bool,
    pub(super) link_previews: bool,
    /// Whether a staged photo or video can be sent larger.
    pub(super) hd_offered: bool,
    pub(super) hd: bool,
}

impl Default for ComposerState {
    fn default() -> Self {
        Self {
            active: false,
            recording: false,
            recording_blink: 1.0,
            recording_time: String::new(),
            recording_send_enabled: false,
            context: None,
            attachment_count: 0,
            attachment_paths: Vec::new(),
            clipboard_preview: None,
            can_attach: false,
            can_poll: false,
            can_mention: false,
            mention_candidates: Vec::new(),
            editable: false,
            editing: false,
            draft_empty: true,
            can_send_voice: false,
            can_send: false,
            link_previews: true,
            hd_offered: false,
            hd: false,
        }
    }
}

pub(super) struct ComposerViewInit {
    pub(super) state: ComposerState,
    pub(super) buffer: gtk::TextBuffer,
    pub(super) enter_sends: std::rc::Rc<std::cell::Cell<bool>>,
    pub(super) recording_meter_area: gtk::DrawingArea,
}

pub(super) struct ComposerView {
    state: ComposerState,
    buffer: gtk::TextBuffer,
    text_view: Option<gtk::TextView>,
    attach_button: Option<gtk::MenuButton>,
    sticker_button: Option<gtk::Button>,
    attachment_list: Option<gtk::Box>,
    mention_popover: gtk::Popover,
    mention_list: gtk::ListBox,
    preview: PreviewState,
}

#[derive(Debug)]
pub(super) enum ComposerViewInput {
    Sync(ComposerState),
    DraftChanged(String),
    LoadPreview {
        generation: u64,
        url: String,
    },
    PreviewLoaded {
        generation: u64,
        url: String,
        preview: Option<crate::link_preview::Preview>,
    },
    Send(String),
    InsertEmoji(String),
    RemoveLinkPreview,
}

#[derive(Debug)]
pub(super) enum ComposerViewOutput {
    DraftChanged(String),
    SendText {
        text: String,
        link_preview: Option<crate::model::LinkPreview>,
    },
    PickAttachments {
        gallery: bool,
    },
    ClearAttachments,
    RemoveAttachment(std::path::PathBuf),
    SetHd(bool),
    CancelReply,
    CancelEdit,
    Recording(crate::native_voice::RecordingIntent),
    InsertMention,
    SelectMention(crate::native_composer::MentionCandidate),
    ShowStickerPicker,
    ShowPollCreator,
    ShowContactPicker,
    InsertEmoji(String),
}

impl ComposerView {
    pub(super) fn is_synced(&self, state: &ComposerState) -> bool {
        self.state == *state
    }

    pub(super) fn text_view(&self) -> gtk::TextView {
        self.text_view
            .as_ref()
            .expect("composer text view initialized")
            .clone()
    }

    pub(super) fn focus_text_view(&self) {
        let _ = self.text_view().grab_focus();
    }

    fn preview_for(&self, text: &str) -> Option<crate::model::LinkPreview> {
        self.state
            .link_previews
            .then(|| self.preview.loaded.clone())
            .flatten()
            .filter(|preview| crate::link_preview::matches_text(text, preview))
    }

    /// The button that leads to the stickers.
    pub(super) fn sticker_anchor(&self) -> gtk::Widget {
        let button = self
            .sticker_button
            .as_ref()
            .expect("composer sticker button initialized");
        if button.is_visible() {
            return button.clone().upcast();
        }
        self.attach_button
            .as_ref()
            .expect("composer attach button initialized")
            .clone()
            .upcast()
    }
}

#[relm4::component(pub(super))]
impl SimpleComponent for ComposerView {
    type Init = ComposerViewInit;
    type Input = ComposerViewInput;
    type Output = ComposerViewOutput;

    view! {
        gtk::Box {
            set_orientation: gtk::Orientation::Vertical,
            #[watch]
            set_visible: model.state.active,

            append = &gtk::Box {
                set_margin_start: 12,
                set_margin_end: 12,
                set_margin_top: 6,
                set_spacing: 6,
                set_valign: gtk::Align::Center,
                #[watch]
                set_visible: model.state.recording,
                append = &gtk::Button {
                    // Every button here leaves the focus in the text. Without it
                    // the on-screen keyboard closes, and the button moves away
                    // from the finger before the tap ends.
                    set_focus_on_click: false,
                    set_icon_name: "user-trash-symbolic",
                    set_tooltip_text: Some(&gettext("Discard recording")),
                    add_css_class: "flat",
                    add_css_class: "circular",
                    connect_clicked[sender] => move |_| sender.output(ComposerViewOutput::Recording(crate::native_voice::RecordingIntent::Cancel)).unwrap(),
                },
                append = &gtk::Image {
                    set_icon_name: Some("media-record-symbolic"),
                    update_property: &[gtk::accessible::Property::Label(&gettext("Recording"))],
                    add_css_class: "error",
                    #[watch]
                    set_opacity: model.state.recording_blink,
                },
                append = &gtk::Label {
                    add_css_class: "numeric",
                    #[watch]
                    set_label: &model.state.recording_time,
                },
                #[local_ref]
                recording_meter_area -> gtk::DrawingArea {},
                append = &gtk::Button {
                    set_focus_on_click: false,
                    #[wrap(Some)]
                    set_child = &super::paper_plane_icon() -> gtk::DrawingArea {},
                    set_tooltip_text: Some(&gettext("Send voice message")),
                    update_property: &[gtk::accessible::Property::Label(&gettext("Send voice message"))],
                    add_css_class: "suggested-action",
                    add_css_class: "circular",
                    #[watch]
                    set_sensitive: model.state.recording_send_enabled,
                    connect_clicked[sender] => move |_| sender.output(ComposerViewOutput::Recording(crate::native_voice::RecordingIntent::Send)).unwrap(),
                },
            },

            append = &gtk::Box {
                set_margin_start: 12,
                set_margin_end: 12,
                set_margin_top: 6,
                set_spacing: 6,
                #[watch]
                set_visible: model.state.context.is_some(),
                append = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    add_css_class: "zaptide-quote",
                    set_hexpand: true,
                    append = &gtk::Label {
                        add_css_class: "heading",
                        set_xalign: 0.0,
                        set_ellipsize: gtk::pango::EllipsizeMode::End,
                        #[watch]
                        set_label: model.state.context.as_ref().map_or("", |context| &context.0),
                    },
                    append = &gtk::Label {
                        add_css_class: "dim-label",
                        set_xalign: 0.0,
                        set_ellipsize: gtk::pango::EllipsizeMode::End,
                        set_single_line_mode: true,
                        #[watch]
                        set_label: model.state.context.as_ref().map_or("", |context| &context.1),
                        #[watch]
                        set_visible: model.state.context.as_ref().is_some_and(|context| !context.1.is_empty()),
                    },
                },
                append = &gtk::Button {
                    set_focus_on_click: false,
                    set_icon_name: "window-close-symbolic",
                    set_tooltip_text: Some(&gettext("Cancel")),
                    add_css_class: "flat",
                    add_css_class: "circular",
                    connect_clicked[sender] => move |_| {
                        sender.output(ComposerViewOutput::CancelReply).unwrap();
                        sender.output(ComposerViewOutput::CancelEdit).unwrap();
                    },
                },
            },

            append = &gtk::Box {
                set_orientation: gtk::Orientation::Vertical,
                set_margin_start: 12,
                set_margin_end: 12,
                set_margin_top: 6,
                set_spacing: 6,
                add_css_class: "zaptide-attachments",
                #[watch]
                set_visible: model.state.attachment_count > 0
                    || model.preview.loading
                    || model.preview.loaded.is_some(),
                append = &gtk::Box {
                    set_spacing: 6,
                    #[watch]
                    set_visible: model.state.attachment_count > 0,
                    append = &gtk::Label {
                        set_hexpand: true,
                        set_xalign: 0.0,
                        set_ellipsize: gtk::pango::EllipsizeMode::End,
                        set_margin_start: 2,
                        add_css_class: "caption-heading",
                        add_css_class: "dim-label",
                        #[watch]
                        set_label: &super::attachment_summary(&[], model.state.attachment_count),
                    },
                    append = &gtk::ToggleButton {
                        set_focus_on_click: false,
                        set_label: "HD",
                        set_tooltip_text: Some(&gettext("Send photos and videos in HD")),
                        set_valign: gtk::Align::Center,
                        add_css_class: "flat",
                        add_css_class: "zaptide-tray-action",
                        #[watch]
                        set_visible: model.state.hd_offered,
                        #[watch]
                        set_active: model.state.hd,
                        connect_clicked[sender] => move |button| {
                            sender.output(ComposerViewOutput::SetHd(button.is_active())).unwrap();
                        },
                    },
                    append = &gtk::Button {
                        set_focus_on_click: false,
                        #[wrap(Some)]
                        set_child = &libadwaita::ButtonContent {
                            set_icon_name: "edit-clear-all-symbolic",
                            set_label: &gettext("Remove All"),
                        },
                        set_valign: gtk::Align::Center,
                        add_css_class: "flat",
                        add_css_class: "zaptide-tray-action",
                        connect_clicked[sender] => move |_| sender.output(ComposerViewOutput::ClearAttachments).unwrap(),
                    },
                },
                append = &gtk::ScrolledWindow {
                    set_vscrollbar_policy: gtk::PolicyType::Never,
                    set_propagate_natural_height: true,
                    #[name = "attachment_list"]
                    #[wrap(Some)]
                    set_child = &gtk::Box {
                        set_spacing: 8,
                        set_margin_top: 2,
                        set_margin_bottom: 4,
                        set_margin_start: 2,
                        set_margin_end: 2,
                    },
                },
            },

            append = &gtk::Box {
                set_spacing: 6,
                set_margin_top: 6,
                set_margin_bottom: 6,
                set_margin_start: 6,
                set_margin_end: 6,

                #[name = "attach_button"]
                append = &gtk::MenuButton {
                    set_focus_on_click: false,
                    set_icon_name: "mail-attachment-symbolic",
                    set_tooltip_text: Some(&gettext("Attach")),
                    set_valign: gtk::Align::End,
                    add_css_class: "flat",
                    add_css_class: "circular",
                    set_direction: gtk::ArrowType::Up,
                    #[wrap(Some)]
                    #[name = "attach_popover"]
                    set_popover = &gtk::Popover {
                        add_css_class: "menu",
                        #[wrap(Some)]
                        set_child = &gtk::Grid {
                            set_column_spacing: 4,
                            set_row_spacing: 4,
                            set_column_homogeneous: true,
                            #[name = "emoji_tile"]
                            attach[0, 0, 1, 1] = &gtk::Button {
                                set_visible: false,
                                set_child: Some(&super::attach_tile("face-smile-symbolic", &gettext("Emoji"), "emoji")),
                                add_css_class: "flat",
                                add_css_class: "zaptide-attach-tile",
                                connect_clicked[sender, attach_popover, attach_button] => move |_| {
                                    attach_popover.popdown();
                                    show_emoji_picker(&attach_button, &sender);
                                },
                            },
                            #[name = "sticker_tile"]
                            attach[1, 0, 1, 1] = &gtk::Button {
                                set_visible: false,
                                set_child: Some(&super::attach_tile("emoji-nature-symbolic", &gettext("Sticker"), "sticker")),
                                add_css_class: "flat",
                                add_css_class: "zaptide-attach-tile",
                                #[watch]
                                set_sensitive: model.state.can_attach,
                                connect_clicked[sender, attach_popover] => move |_| { attach_popover.popdown(); sender.output(ComposerViewOutput::ShowStickerPicker).unwrap() },
                            },
                            attach[0, 1, 1, 1] = &gtk::Button {
                                set_child: Some(&super::attach_tile("image-x-generic-symbolic", &gettext("Gallery"), "gallery")),
                                set_tooltip_text: Some(&gettext("Send photos and videos")),
                                add_css_class: "flat",
                                add_css_class: "zaptide-attach-tile",
                                #[watch]
                                set_sensitive: model.state.can_attach,
                                connect_clicked[sender, attach_popover] => move |_| { attach_popover.popdown(); sender.output(ComposerViewOutput::PickAttachments { gallery: true }).unwrap() },
                            },
                            attach[1, 1, 1, 1] = &gtk::Button {
                                set_child: Some(&super::attach_tile("text-x-generic-symbolic", &gettext("Files"), "files")),
                                set_tooltip_text: Some(&gettext("Send any file as a document")),
                                add_css_class: "flat",
                                add_css_class: "zaptide-attach-tile",
                                #[watch]
                                set_sensitive: model.state.can_attach,
                                connect_clicked[sender, attach_popover] => move |_| { attach_popover.popdown(); sender.output(ComposerViewOutput::PickAttachments { gallery: false }).unwrap() },
                            },
                            attach[0, 2, 1, 1] = &gtk::Button {
                                set_child: Some(&super::attach_tile("view-list-bullet-symbolic", &gettext("Poll"), "poll")),
                                set_tooltip_text: Some(&gettext("Create a poll")),
                                add_css_class: "flat",
                                add_css_class: "zaptide-attach-tile",
                                #[watch]
                                set_sensitive: model.state.can_poll,
                                connect_clicked[sender, attach_popover] => move |_| { attach_popover.popdown(); sender.output(ComposerViewOutput::ShowPollCreator).unwrap() },
                            },
                            attach[1, 2, 1, 1] = &gtk::Button {
                                set_child: Some(&super::attach_tile("avatar-default-symbolic", &gettext("Mention"), "mention")),
                                set_tooltip_text: Some(&gettext("Mention a participant")),
                                add_css_class: "flat",
                                add_css_class: "zaptide-attach-tile",
                                #[watch]
                                set_sensitive: model.state.can_mention,
                                connect_clicked[sender, attach_popover] => move |_| { attach_popover.popdown(); sender.output(ComposerViewOutput::InsertMention).unwrap() },
                            },
                            attach[0, 3, 2, 1] = &gtk::Button {
                                set_child: Some(&super::attach_tile("avatar-default-symbolic", &gettext("Contact"), "contact")),
                                set_tooltip_text: Some(&gettext("Share a contact")),
                                update_property: &[gtk::accessible::Property::Label(&gettext("Share a contact"))],
                                add_css_class: "flat",
                                add_css_class: "zaptide-attach-tile",
                                #[watch]
                                set_sensitive: model.state.can_attach,
                                connect_clicked[sender, attach_popover] => move |_| { attach_popover.popdown(); sender.output(ComposerViewOutput::ShowContactPicker).unwrap() },
                            },
                        },
                    },
                },

                #[name = "emoji_button"]
                append = &gtk::MenuButton {
                    set_focus_on_click: false,
                    set_icon_name: "face-smile-symbolic",
                    set_tooltip_text: Some(&gettext("Emoji")),
                    set_valign: gtk::Align::End,
                    add_css_class: "flat",
                    add_css_class: "circular",
                    set_popover: Some(&emoji_picker(&sender)),
                },

                #[name = "sticker_button"]
                append = &gtk::Button {
                    set_focus_on_click: false,
                    set_icon_name: "emoji-nature-symbolic",
                    set_tooltip_text: Some(&gettext("Sticker")),
                    set_valign: gtk::Align::End,
                    add_css_class: "flat",
                    add_css_class: "circular",
                    #[watch]
                    set_sensitive: model.state.can_attach,
                    connect_clicked[sender] => move |_| sender.output(ComposerViewOutput::ShowStickerPicker).unwrap(),
                },

                append = &gtk::ScrolledWindow {
                    add_css_class: "zaptide-composer",
                    set_hexpand: true,
                    set_hscrollbar_policy: gtk::PolicyType::Never,
                    // An automatic scrollbar reserves its own minimum height,
                    // which made the empty box about twice the buttons' height.
                    set_vscrollbar_policy: gtk::PolicyType::External,
                    set_propagate_natural_height: true,
                    set_max_content_height: 160,
                    #[name = "composer"]
                    #[wrap(Some)]
                    set_child = &gtk::TextView {
                        set_wrap_mode: gtk::WrapMode::WordChar,
                        set_top_margin: 8,
                        set_bottom_margin: 8,
                        set_left_margin: 12,
                        set_right_margin: 12,
                        set_buffer: Some(&model.buffer),
                        update_property: &[gtk::accessible::Property::Label(&gettext("Message composer"))],
                        update_property: &[gtk::accessible::Property::Description(&gettext("Write a message. Return inserts a line; use Send to submit when using IME. Ctrl+B, Ctrl+I and Ctrl+U format the selection."))],
                        #[watch]
                        set_editable: model.state.editable,
                        #[watch]
                        set_tooltip_text: Some(&(if model.state.editing {
                            gettext("Edit message")
                        } else {
                            gettext("Write a message")
                        })),
                    },
                },

                append = &gtk::Button {
                    set_focus_on_click: false,
                    set_icon_name: "audio-input-microphone-symbolic",
                    set_tooltip_text: Some(&gettext("Record voice message")),
                    set_valign: gtk::Align::End,
                    add_css_class: "flat",
                    add_css_class: "circular",
                    #[watch]
                    set_visible: model.state.draft_empty && !model.state.editing,
                    #[watch]
                    set_sensitive: model.state.can_send_voice,
                    connect_clicked[sender] => move |_| sender.output(ComposerViewOutput::Recording(crate::native_voice::RecordingIntent::Start)).unwrap(),
                },

                append = &gtk::Button {
                    set_focus_on_click: false,
                    #[wrap(Some)]
                    set_child = &super::paper_plane_icon() -> gtk::DrawingArea {},
                    set_valign: gtk::Align::End,
                    add_css_class: "circular",
                    add_css_class: "suggested-action",
                    #[watch]
                    set_tooltip_text: Some(&(if model.state.editing {
                            gettext("Save edit")
                        } else {
                            gettext("Send")
                        })),
                    #[watch]
                    update_property: &[gtk::accessible::Property::Label(&(if model.state.editing {
                                gettext("Save edit")
                            } else {
                                gettext("Send")
                            }))],
                    #[watch]
                    set_sensitive: model.state.can_send,
                    connect_clicked[sender, composer] => move |_| {
                        let buffer = composer.buffer();
                        let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true).to_string();
                        sender.input(ComposerViewInput::Send(text));
                    },
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        _root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let mention_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .propagate_natural_width(true)
            .max_content_height(320)
            .build();
        let mention_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Single)
            .css_classes(["navigation-sidebar"])
            .width_request(300)
            .build();
        mention_list.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Mention suggestions",
        ))]);
        // Not autohide and not focusable, so typing stays in the composer.
        let mention_popover = gtk::Popover::builder()
            .position(gtk::PositionType::Top)
            .autohide(false)
            .can_focus(false)
            .css_classes(["zaptide-mention-popover"])
            .child(&mention_scroll)
            .build();
        mention_scroll.set_child(Some(&mention_list));
        mention_list.set_adjustment(Some(&mention_scroll.vadjustment()));
        let mut model = Self {
            state: init.state,
            buffer: init.buffer,
            text_view: None,
            attach_button: None,
            sticker_button: None,
            attachment_list: None,
            mention_popover,
            mention_list,
            preview: PreviewState::default(),
        };
        let enter_setting = init.enter_sends;
        let input = sender.clone();
        let component_input = sender.clone();
        model.buffer.tag_table().add(
            &gtk::TextTag::builder()
                .name(LINK_TAG)
                .underline(gtk::pango::Underline::Single)
                .foreground_rgba(&libadwaita::StyleManager::default().accent_color_rgba())
                .build(),
        );
        crate::native_composer::formatting::install(&model.buffer);
        crate::native_composer::formatting::refresh(&model.buffer);
        model.buffer.connect_changed(move |buffer| {
            #[cfg(test)]
            crate::native_composer::formatting::probe::changed(true);
            highlight_links(buffer);
            crate::native_composer::formatting::refresh(buffer);
            #[cfg(test)]
            crate::native_composer::formatting::probe::event("draft_copy_enter", 0);
            let text = buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), true)
                .to_string();
            #[cfg(test)]
            crate::native_composer::formatting::probe::event("draft_copy_exit", text.len());
            #[cfg(test)]
            crate::native_composer::formatting::probe::event("draft_send_enter", 0);
            component_input.input(ComposerViewInput::DraftChanged(text.clone()));
            input
                .output(ComposerViewOutput::DraftChanged(text))
                .unwrap();
            #[cfg(test)]
            crate::native_composer::formatting::probe::event("draft_send_exit", 0);
            #[cfg(test)]
            crate::native_composer::formatting::probe::changed(false);
        });
        let enter_buffer = model.buffer.clone();
        let send_sender = sender.clone();
        let (key_popover, key_list) = (model.mention_popover.clone(), model.mention_list.clone());
        // Escape hides suggestions until the text before the caret changes.
        let dismissed = std::rc::Rc::new(std::cell::RefCell::new(None::<String>));
        let key_dismissed = dismissed.clone();
        // Capture phase: the text view would otherwise take arrows and Return.
        let mention_buffer = model.buffer.clone();
        let mention_keys = gtk::EventControllerKey::new();
        mention_keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        mention_keys.connect_key_pressed(move |controller, key, _, modifiers| {
            let cursor = mention_buffer.iter_at_mark(&mention_buffer.get_insert());
            let before = mention_buffer
                .text(&mention_buffer.start_iter(), &cursor, true)
                .to_string();
            if key_popover.is_visible()
                && modifiers
                    .difference(gtk::gdk::ModifierType::LOCK_MASK)
                    .is_empty()
                && crate::native_composer::active_mention_query(&before).is_some()
            {
                let selected = key_list.selected_row().map_or(0, |row| row.index());
                match key {
                    gtk::gdk::Key::Up | gtk::gdk::Key::Down => {
                        let step = if key == gtk::gdk::Key::Up { -1 } else { 1 };
                        if let Some(row) = key_list.row_at_index(selected + step) {
                            key_list.select_row(Some(&row));
                            if let Some(view) = controller.widget() {
                                view.update_relation(&[
                                    gtk::accessible::Relation::ActiveDescendant(row.upcast_ref()),
                                ]);
                            }
                            if let Some(bounds) = row.compute_bounds(&key_list)
                                && let Some(adjustment) = key_list.adjustment()
                            {
                                adjustment.clamp_page(
                                    f64::from(bounds.y()),
                                    f64::from(bounds.y() + bounds.height()),
                                );
                            }
                        }
                        return gtk::glib::Propagation::Stop;
                    }
                    gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter | gtk::gdk::Key::Tab => {
                        if let Some(row) = key_list
                            .row_at_index(selected)
                            .and_downcast::<adw::ActionRow>()
                        {
                            adw::prelude::ActionRowExt::activate(&row);
                        }
                        return gtk::glib::Propagation::Stop;
                    }
                    gtk::gdk::Key::Escape => {
                        key_dismissed.replace(Some(before));
                        key_popover.popdown();
                        return gtk::glib::Propagation::Stop;
                    }
                    _ => {}
                }
            }
            gtk::glib::Propagation::Proceed
        });
        let composer_keys = gtk::EventControllerKey::new();
        composer_keys.set_propagation_phase(gtk::PropagationPhase::Bubble);
        composer_keys.connect_key_pressed(move |controller, key, _, modifiers| {
            if !controller
                .widget()
                .and_downcast::<gtk::TextView>()
                .is_some_and(|view| view.is_editable())
            {
                return gtk::glib::Propagation::Proceed;
            }
            // Typing a space just before a closing marker leaves the
            // formatted word instead of trapping the cursor between the
            // markers; the space is then inserted after the marker.
            let modifiers = modifiers.difference(gtk::gdk::ModifierType::LOCK_MASK);
            if key == gtk::gdk::Key::space && modifiers.is_empty() {
                skip_closing_marker(&enter_buffer);
            }
            // WhatsApp formatting shortcuts. The raw markers stay in the
            // buffer; the formatting tags only preview them.
            if modifiers == gtk::gdk::ModifierType::CONTROL_MASK {
                let marker = match key {
                    gtk::gdk::Key::b | gtk::gdk::Key::B => Some("*"),
                    gtk::gdk::Key::i | gtk::gdk::Key::I => Some("_"),
                    gtk::gdk::Key::u | gtk::gdk::Key::U => Some("~"),
                    _ => None,
                };
                if let Some(marker) = marker
                    && wrap_selection(&enter_buffer, marker)
                {
                    return gtk::glib::Propagation::Stop;
                }
            }
            if matches!(key, gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter)
                && super::should_send_on_enter(
                    enter_setting.get(),
                    modifiers.contains(gtk::gdk::ModifierType::CONTROL_MASK),
                    modifiers.contains(gtk::gdk::ModifierType::SHIFT_MASK),
                )
            {
                let text = enter_buffer
                    .text(&enter_buffer.start_iter(), &enter_buffer.end_iter(), true)
                    .to_string();
                send_sender.input(ComposerViewInput::Send(text));
                return gtk::glib::Propagation::Stop;
            }
            gtk::glib::Propagation::Proceed
        });
        let recording_meter_area = &init.recording_meter_area;
        let widgets = view_output!();
        crate::native_popover::scroll(&widgets.attach_popover);
        let composer = widgets.composer.downgrade();
        // GTK skips viewport adjustment during animated scrolling. Reallocate after its
        // final value change if wrapping resized the viewport while it was animating.
        if let Some(adjustment) = widgets.composer.vadjustment() {
            adjustment.connect_value_changed(move |adjustment| {
                if let Some(composer) = composer.upgrade() {
                    let height = f64::from(composer.visible_rect().height());
                    if height > 0.0 && (adjustment.page_size() - height).abs() > 0.5 {
                        composer.queue_allocate();
                    }
                }
            });
        }
        widgets.composer.add_controller(mention_keys);
        // Suggestions follow the caret and close once it leaves the `@query`
        // or the composer loses focus.
        let follow_caret = {
            let (popover, list, view) = (
                model.mention_popover.clone(),
                model.mention_list.clone(),
                widgets.composer.clone(),
            );
            let dismissed = dismissed.clone();
            move |buffer: &gtk::TextBuffer, caret: &gtk::TextIter| {
                let before = buffer.text(&buffer.start_iter(), caret, true).to_string();
                if crate::native_composer::active_mention_query(&before).is_none() {
                    popover.popdown();
                } else if list.row_at_index(0).is_some()
                    && dismissed.borrow().as_deref() != Some(before.as_str())
                {
                    point_at_caret(&popover, &view, caret);
                    popover.popup();
                }
            }
        };
        let caret_follow = follow_caret.clone();
        model.buffer.connect_mark_set(move |buffer, iter, mark| {
            if mark == &buffer.get_insert() {
                caret_follow(buffer, iter);
            }
        });
        let focus = gtk::EventControllerFocus::new();
        let focus_popover = model.mention_popover.clone();
        focus.connect_leave(move |_| focus_popover.popdown());
        let focus_buffer = model.buffer.clone();
        focus.connect_enter(move |_| {
            follow_caret(
                &focus_buffer,
                &focus_buffer.iter_at_mark(&focus_buffer.get_insert()),
            );
        });
        widgets.composer.add_controller(focus);
        widgets.composer.add_controller(composer_keys);
        model.text_view = Some(widgets.composer.clone());
        model.attach_button = Some(widgets.attach_button.clone());
        model.sticker_button = Some(widgets.sticker_button.clone());
        model.attachment_list = Some(widgets.attachment_list.clone());
        model.mention_popover.set_parent(&widgets.composer);
        model.rebuild_attachments(&sender);
        ComponentParts { model, widgets }
    }

    fn update(&mut self, input: Self::Input, sender: ComponentSender<Self>) {
        match input {
            ComposerViewInput::Sync(state) => {
                let staged_changed = state.attachment_paths != self.state.attachment_paths
                    || state.clipboard_preview != self.state.clipboard_preview;
                let mentions_changed = state.mention_candidates != self.state.mention_candidates;
                let previews_changed = state.link_previews != self.state.link_previews;
                self.state = state;
                if staged_changed {
                    self.rebuild_attachments(&sender);
                }
                if previews_changed {
                    let text = self
                        .buffer
                        .text(&self.buffer.start_iter(), &self.buffer.end_iter(), true)
                        .to_string();
                    self.draft_changed(text, &sender);
                }
                if mentions_changed {
                    self.rebuild_mentions(&sender);
                }
            }
            ComposerViewInput::DraftChanged(text) => self.draft_changed(text, &sender),
            ComposerViewInput::LoadPreview { generation, url } => {
                if self.preview.generation == generation
                    && self.preview.url.as_deref() == Some(url.as_str())
                    && self.preview.loading
                {
                    let input = sender.clone();
                    std::thread::spawn(move || {
                        let preview = crate::link_preview::fetch(&url);
                        input.input(ComposerViewInput::PreviewLoaded {
                            generation,
                            url,
                            preview,
                        });
                    });
                }
            }
            ComposerViewInput::PreviewLoaded {
                generation,
                url,
                preview,
            } => {
                if self.preview.generation == generation
                    && self.preview.url.as_deref() == Some(url.as_str())
                {
                    self.preview.loading = false;
                    self.preview.loaded = preview.map(|preview| crate::model::LinkPreview {
                        url,
                        title: preview.title,
                        description: preview.description,
                        thumbnail: preview.thumbnail,
                    });
                    self.rebuild_attachments(&sender);
                }
            }
            ComposerViewInput::Send(text) => {
                let link_preview = self.preview_for(&text);
                sender
                    .output(ComposerViewOutput::SendText { text, link_preview })
                    .unwrap();
            }
            ComposerViewInput::InsertEmoji(emoji) => {
                sender
                    .output(ComposerViewOutput::InsertEmoji(emoji))
                    .unwrap();
                self.focus_text_view();
            }
            ComposerViewInput::RemoveLinkPreview => {
                self.preview.dismiss();
                self.rebuild_attachments(&sender);
            }
        }
    }

    fn shutdown(&mut self, _widgets: &mut Self::Widgets, _output: relm4::Sender<Self::Output>) {
        self.mention_popover.unparent();
    }
}

impl ComposerViewWidgets {
    /// Leaves more room for the text at `breakpoint`: emoji and stickers move
    /// into the attachment menu.
    pub(super) fn compact_at(&self, breakpoint: &adw::Breakpoint) {
        let buttons: [&gtk::Widget; 2] = [
            self.emoji_button.upcast_ref(),
            self.sticker_button.upcast_ref(),
        ];
        for button in buttons {
            breakpoint.add_setter(button, "visible", Some(&false.to_value()));
        }
        for tile in [&self.emoji_tile, &self.sticker_tile] {
            breakpoint.add_setter(tile, "visible", Some(&true.to_value()));
        }
    }
}

fn emoji_picker(sender: &ComponentSender<ComposerView>) -> gtk::Popover {
    let sender = sender.clone();
    crate::native_emoji::picker(move |emoji| {
        sender.input(ComposerViewInput::InsertEmoji(emoji.to_owned()));
    })
}

fn show_emoji_picker(anchor: &gtk::MenuButton, sender: &ComponentSender<ComposerView>) {
    let picker = emoji_picker(sender);
    picker.set_position(gtk::PositionType::Top);
    picker.set_parent(anchor);
    picker.connect_closed(|picker| {
        let picker = picker.clone();
        gtk::glib::idle_add_local_once(move || picker.unparent());
    });
    picker.popup();
}

const CARD_EDGE: i32 = 72;

// ponytail: re-presented on caret moves only; a window resize while the
// popover is open keeps the old position until the next keystroke.
fn point_at_caret(popover: &gtk::Popover, view: &gtk::TextView, caret: &gtk::TextIter) {
    let rect = view.iter_location(caret);
    let (x, y) = view.buffer_to_window_coords(gtk::TextWindowType::Widget, rect.x(), rect.y());
    popover.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x, y, 1, rect.height())));
    if popover.is_visible() {
        popover.present();
    }
}

impl ComposerView {
    fn draft_changed(&mut self, text: String, sender: &ComponentSender<Self>) {
        let url = self
            .state
            .link_previews
            .then(|| crate::link_preview::first_url(&text))
            .flatten();
        if !self.preview.set_url(url.clone()) {
            return;
        }
        self.rebuild_attachments(sender);
        let Some(url) = url else {
            return;
        };
        let generation = self.preview.generation;
        let input = sender.clone();
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(400), move || {
            input.input(ComposerViewInput::LoadPreview { generation, url });
        });
    }

    /// Suggestion popover anchored at the caret, reusing the mention dialog rows.
    fn rebuild_mentions(&self, sender: &ComponentSender<Self>) {
        let list = &self.mention_list;
        list.remove_all();
        let candidates = &self.state.mention_candidates;
        let Some(text_view) = self.text_view.as_ref().filter(|_| !candidates.is_empty()) else {
            self.mention_popover.popdown();
            return;
        };
        for candidate in candidates {
            let phone = crate::model::phone_of(&candidate.id).map(crate::util::phone);
            let (row, avatar) = super::dialogs::mention_row(&candidate.label, phone.as_deref());
            if let Some(path) = &candidate.avatar {
                avatar.set_custom_image(super::dialogs::cached_texture(path).as_ref());
            }
            row.set_focusable(false);
            let candidate = candidate.clone();
            let sender = sender.clone();
            adw::prelude::ActionRowExt::connect_activated(&row, move |_| {
                sender
                    .output(ComposerViewOutput::SelectMention(candidate.clone()))
                    .unwrap();
            });
            list.append(&row);
        }
        if let Some(first) = list.row_at_index(0) {
            list.select_row(Some(&first));
            text_view.update_relation(&[gtk::accessible::Relation::ActiveDescendant(
                first.upcast_ref(),
            )]);
        }
        point_at_caret(
            &self.mention_popover,
            text_view,
            &self.buffer.iter_at_mark(&self.buffer.get_insert()),
        );
        self.mention_popover.popup();
    }

    /// One card per staged item; rebuilt only when the staged set changes.
    fn rebuild_attachments(&self, sender: &ComponentSender<Self>) {
        let Some(list) = &self.attachment_list else {
            return;
        };
        while let Some(child) = list.first_child() {
            list.remove(&child);
        }
        if self.preview.loading {
            list.append(&attachment_card(
                &loading_tile(self.preview.url.as_deref().unwrap_or_default()),
                &gettext("Loading link preview"),
                AttachmentRemoval::LinkPreview,
                sender,
            ));
        } else if let Some(preview) = &self.preview.loaded {
            list.append(&attachment_card(
                &link_preview_tile(preview),
                preview.title.as_deref().unwrap_or(&preview.url),
                AttachmentRemoval::LinkPreview,
                sender,
            ));
        }
        if let Some(texture) = &self.state.clipboard_preview {
            let picture = gtk::Picture::for_paintable(texture);
            picture.set_alternative_text(Some(&gettext("Clipboard image")));
            list.append(&attachment_card(
                &thumbnail(picture),
                &gettext("Clipboard image"),
                AttachmentRemoval::Clear,
                sender,
            ));
        }
        for path in &self.state.attachment_paths {
            let name = path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            );
            let content_type = gtk::gio::content_type_guess(Some(path), None).0;
            let content = if content_type.starts_with("image/") {
                let picture = gtk::Picture::for_filename(path);
                picture.set_alternative_text(Some(&name));
                thumbnail(picture)
            } else {
                let description = gtk::gio::content_type_get_description(&content_type);
                let detail = if content_type.starts_with("video/") {
                    match std::fs::metadata(path).map(|metadata| metadata.len()) {
                        Ok(size) => format!("{} · {description}", crate::util::bytes(size)),
                        Err(_) => description.to_string(),
                    }
                } else {
                    description.to_string()
                };
                file_tile(&name, &content_type, &detail)
            };
            list.append(&attachment_card(
                &content,
                &name,
                AttachmentRemoval::File(path.clone()),
                sender,
            ));
        }
    }
}

/// A square cover-cropped preview; the clamps stop the picture's natural
/// size from growing the card.
fn thumbnail(picture: gtk::Picture) -> gtk::Widget {
    picture.set_content_fit(gtk::ContentFit::Cover);
    picture.set_can_shrink(true);
    picture.set_size_request(CARD_EDGE, CARD_EDGE);
    let clamp = |child: &gtk::Widget, orientation| {
        libadwaita::Clamp::builder()
            .orientation(orientation)
            .maximum_size(CARD_EDGE)
            .tightening_threshold(CARD_EDGE)
            .child(child)
            .build()
    };
    let wide = clamp(picture.upcast_ref(), gtk::Orientation::Horizontal);
    clamp(wide.upcast_ref(), gtk::Orientation::Vertical).upcast()
}

/// File type icon beside the file name and detail, for non-image files.
fn file_tile(name: &str, content_type: &str, detail: &str) -> gtk::Widget {
    let tile = gtk::Box::builder()
        .spacing(8)
        .height_request(CARD_EDGE)
        .css_classes(["zaptide-attachment-file"])
        .build();
    tile.append(
        &gtk::Image::builder()
            .gicon(&gtk::gio::content_type_get_symbolic_icon(content_type))
            .pixel_size(24)
            .build(),
    );
    let text = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::Center)
        .build();
    text.append(
        &gtk::Label::builder()
            .label(name)
            .xalign(0.0)
            .max_width_chars(18)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build(),
    );
    text.append(
        &gtk::Label::builder()
            .label(detail)
            .xalign(0.0)
            .max_width_chars(18)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["caption", "dim-label"])
            .build(),
    );
    tile.append(&text);
    tile.upcast()
}

fn attachment_card(
    content: &gtk::Widget,
    name: &str,
    removal: AttachmentRemoval,
    sender: &ComponentSender<ComposerView>,
) -> gtk::Overlay {
    let card = gtk::Overlay::builder()
        .child(content)
        .tooltip_text(name)
        .overflow(gtk::Overflow::Hidden)
        .valign(gtk::Align::Center)
        .css_classes(["card", "zaptide-attachment"])
        .build();
    let label = gettext("Remove {name}").replace("{name}", name);
    let remove = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .tooltip_text(&label)
        .halign(gtk::Align::End)
        .valign(gtk::Align::Start)
        .margin_top(4)
        .margin_end(4)
        .css_classes(["circular", "osd", "zaptide-attachment-remove"])
        .focus_on_click(false)
        .build();
    remove.update_property(&[gtk::accessible::Property::Label(&label)]);
    let sender = sender.clone();
    remove.connect_clicked(move |_| match &removal {
        AttachmentRemoval::File(path) => sender
            .output(ComposerViewOutput::RemoveAttachment(path.clone()))
            .unwrap(),
        AttachmentRemoval::Clear => sender.output(ComposerViewOutput::ClearAttachments).unwrap(),
        AttachmentRemoval::LinkPreview => {
            sender.input(ComposerViewInput::RemoveLinkPreview);
        }
    });
    card.add_overlay(&remove);
    card
}

/// Wraps the selection in a WhatsApp formatting marker, or removes the
/// markers when the selection already wears them. Without a selection,
/// inserts an empty pair and leaves the cursor between the markers.
fn wrap_selection(buffer: &gtk::TextBuffer, marker: &str) -> bool {
    let marker_len = marker.chars().count() as i32;
    buffer.begin_user_action();
    if let Some((start, mut end)) = buffer.selection_bounds() {
        let start_offset = start.offset();
        let end_offset = end.offset();
        let forward = buffer.cursor_position() == end_offset;
        // The selection sits inside its markers after wrapping, so a second
        // shortcut unwraps by checking the neighbours, not the selection.
        let wrapped = start_offset >= marker_len
            && end_offset + marker_len <= buffer.char_count()
            && buffer.text(
                &buffer.iter_at_offset(start_offset - marker_len),
                &start,
                false,
            ) == marker
            && buffer.text(&end, &buffer.iter_at_offset(end_offset + marker_len), false) == marker;
        let shift = if wrapped {
            buffer.delete(
                &mut end,
                &mut buffer.iter_at_offset(end_offset + marker_len),
            );
            buffer.delete(
                &mut buffer.iter_at_offset(start_offset - marker_len),
                &mut buffer.iter_at_offset(start_offset),
            );
            -marker_len
        } else {
            buffer.insert(&mut end, marker);
            buffer.insert(&mut buffer.iter_at_offset(start_offset), marker);
            marker_len
        };
        let first = buffer.iter_at_offset(start_offset + shift);
        let last = buffer.iter_at_offset(end_offset + shift);
        if forward {
            buffer.select_range(&last, &first);
        } else {
            buffer.select_range(&first, &last);
        }
    } else {
        let cursor = buffer.cursor_position();
        buffer.insert_at_cursor(&format!("{marker}{marker}"));
        buffer.place_cursor(&buffer.iter_at_offset(cursor + marker_len));
    }
    buffer.end_user_action();
    true
}

/// Moves the cursor past a closing formatting marker when the word before
/// it opened with the same marker, as typed by `wrap_selection`.
fn skip_closing_marker(buffer: &gtk::TextBuffer) -> bool {
    let cursor = buffer.iter_at_mark(&buffer.get_insert());
    if buffer.has_selection() || !matches!(cursor.char(), '*' | '_' | '~' | '`') {
        return false;
    }
    let mut start = cursor;
    while start.backward_char() {
        if start.char().is_whitespace() {
            start.forward_char();
            break;
        }
    }
    if start.char() != cursor.char() || start.offset() + 1 >= cursor.offset() {
        return false;
    }
    let mut next = cursor;
    next.forward_char();
    buffer.place_cursor(&next);
    true
}

const LINK_TAG: &str = "zaptide-link";

fn highlight_links(buffer: &gtk::TextBuffer) {
    let (start, end) = buffer.bounds();
    #[cfg(test)]
    crate::native_composer::formatting::probe::event("link_remove_enter", 0);
    buffer.remove_tag_by_name(LINK_TAG, &start, &end);
    #[cfg(test)]
    crate::native_composer::formatting::probe::event("link_remove_exit", 0);
    #[cfg(test)]
    crate::native_composer::formatting::probe::event("link_text_enter", 0);
    let text = buffer.text(&start, &end, false);
    #[cfg(test)]
    crate::native_composer::formatting::probe::event("link_text_exit", text.len());
    #[cfg(test)]
    crate::native_composer::formatting::probe::event("link_scan_enter", 0);
    let ranges = crate::link_preview::link_ranges(&text);
    #[cfg(test)]
    crate::native_composer::formatting::probe::event("link_scan_exit", ranges.len());
    #[cfg(test)]
    crate::native_composer::formatting::probe::event("link_apply_enter", ranges.len());
    #[cfg(test)]
    let mut applied = 0usize;
    for (from, to) in ranges {
        buffer.apply_tag_by_name(
            LINK_TAG,
            &buffer.iter_at_offset(from as i32),
            &buffer.iter_at_offset(to as i32),
        );
        #[cfg(test)]
        {
            applied += 1;
            if applied.is_multiple_of(1024) {
                crate::native_composer::formatting::probe::event("link_apply_checkpoint", applied);
            }
        }
    }
    #[cfg(test)]
    crate::native_composer::formatting::probe::event("link_apply_exit", applied);
}

#[cfg(test)]
mod resource_validation;
