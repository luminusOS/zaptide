use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
};

use adw::{prelude::*, subclass::prelude::*};
use gtk4::{self as gtk, gdk, gio, glib, prelude::*};
use libadwaita as adw;

use crate::i18n::gettext;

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
    pub(super) clipboard_preview: Option<gdk::Texture>,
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
    pub(super) enter_sends: Rc<Cell<bool>>,
    pub(super) recording_meter_area: gtk::DrawingArea,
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

type OutputCallback = Rc<dyn Fn(ComposerViewOutput)>;

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(resource = "/org/luminusos/ZapTide/ui/shell/composer-view.ui")]
    pub struct ComposerView {
        #[template_child]
        pub(super) input_modes: TemplateChild<gtk::Stack>,
        #[template_child]
        pub(super) recording_discard_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) recording_indicator: TemplateChild<gtk::Image>,
        #[template_child]
        pub(super) recording_time_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) recording_meter_slot: TemplateChild<adw::Bin>,
        #[template_child]
        pub(super) recording_send_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) context_bar: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) context_title_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) context_preview_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) context_cancel_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) attachments_tray: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) attachments_header: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) attachments_summary_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) hd_toggle: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub(super) remove_all_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) remove_all_content: TemplateChild<adw::ButtonContent>,
        #[template_child]
        pub(super) attachment_list: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) attach_button: TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub(super) attach_popover: TemplateChild<gtk::Popover>,
        #[template_child]
        pub(super) emoji_tile: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) sticker_tile: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) gallery_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) files_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) poll_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) mention_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) contact_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) emoji_button: TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub(super) sticker_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) composer: TemplateChild<gtk::TextView>,
        #[template_child]
        pub(super) voice_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) send_button: TemplateChild<gtk::Button>,

        pub(super) state: RefCell<ComposerState>,
        pub(super) buffer: OnceCell<gtk::TextBuffer>,
        pub(super) mention_popover: OnceCell<gtk::Popover>,
        pub(super) mention_list: OnceCell<gtk::ListBox>,
        pub(super) preview: RefCell<PreviewState>,
        pub(super) on_output: OnceCell<OutputCallback>,
        pub(super) hd_handler: OnceCell<glib::SignalHandlerId>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ComposerView {
        const NAME: &'static str = "ZapTideComposerView";
        type Type = super::ComposerView;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            super::super::runtime::ensure_resources_registered();
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for ComposerView {
        fn constructed(&self) {
            self.parent_constructed();
            self.recording_discard_button
                .set_tooltip_text(Some(&gettext("Discard recording")));
            self.recording_indicator
                .update_property(&[gtk::accessible::Property::Label(&gettext("Recording"))]);
            self.recording_send_button
                .set_child(Some(&super::super::paper_plane_icon()));
            let send_voice = gettext("Send voice message");
            self.recording_send_button
                .set_tooltip_text(Some(&send_voice));
            self.recording_send_button
                .update_property(&[gtk::accessible::Property::Label(&send_voice)]);
            self.context_cancel_button
                .set_tooltip_text(Some(&gettext("Cancel")));
            self.hd_toggle
                .set_tooltip_text(Some(&gettext("Send photos and videos in HD")));
            self.remove_all_content.set_label(&gettext("Remove All"));
            self.attach_button
                .set_tooltip_text(Some(&gettext("Attach")));
            self.emoji_tile.set_child(Some(&super::super::attach_tile(
                "face-smile-symbolic",
                &gettext("Emoji"),
                "emoji",
            )));
            self.sticker_tile.set_child(Some(&super::super::attach_tile(
                "emoji-nature-symbolic",
                &gettext("Sticker"),
                "sticker",
            )));
            self.gallery_button
                .set_child(Some(&super::super::attach_tile(
                    "image-x-generic-symbolic",
                    &gettext("Gallery"),
                    "gallery",
                )));
            self.gallery_button
                .set_tooltip_text(Some(&gettext("Send photos and videos")));
            self.files_button.set_child(Some(&super::super::attach_tile(
                "text-x-generic-symbolic",
                &gettext("Files"),
                "files",
            )));
            self.files_button
                .set_tooltip_text(Some(&gettext("Send any file as a document")));
            self.poll_button.set_child(Some(&super::super::attach_tile(
                "view-list-bullet-symbolic",
                &gettext("Poll"),
                "poll",
            )));
            self.poll_button
                .set_tooltip_text(Some(&gettext("Create a poll")));
            self.mention_button
                .set_child(Some(&super::super::attach_tile(
                    "avatar-default-symbolic",
                    &gettext("Mention"),
                    "mention",
                )));
            self.mention_button
                .set_tooltip_text(Some(&gettext("Mention a participant")));
            self.contact_button
                .set_child(Some(&super::super::attach_tile(
                    "avatar-default-symbolic",
                    &gettext("Contact"),
                    "contact",
                )));
            let share_contact = gettext("Share a contact");
            self.contact_button.set_tooltip_text(Some(&share_contact));
            self.contact_button
                .update_property(&[gtk::accessible::Property::Label(&share_contact)]);
            self.emoji_button.set_tooltip_text(Some(&gettext("Emoji")));
            self.sticker_button
                .set_tooltip_text(Some(&gettext("Sticker")));
            self.composer.update_property(&[
                gtk::accessible::Property::Label(&gettext("Message composer")),
                gtk::accessible::Property::Description(&gettext(
                    "Write a message. Return inserts a line; use Send to submit when using IME. Ctrl+B, Ctrl+I and Ctrl+U format the selection.",
                )),
            ]);
            self.voice_button
                .set_tooltip_text(Some(&gettext("Record voice message")));
            self.send_button
                .set_child(Some(&super::super::paper_plane_icon()));
        }

        fn dispose(&self) {
            if let Some(popover) = self.mention_popover.get() {
                popover.unparent();
            }
        }
    }

    impl WidgetImpl for ComposerView {}
    impl BinImpl for ComposerView {}
}

glib::wrapper! {
    pub struct ComposerView(ObjectSubclass<imp::ComposerView>)
        @extends adw::Bin, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl ComposerView {
    pub(super) fn new(
        init: ComposerViewInit,
        on_output: impl Fn(ComposerViewOutput) + 'static,
    ) -> Self {
        let view: Self = glib::Object::new();
        let imp = view.imp();
        let emit: OutputCallback = Rc::new(on_output);
        let _ = imp.on_output.set(emit.clone());
        let _ = imp.buffer.set(init.buffer.clone());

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
        mention_popover.set_parent(&*imp.composer);
        let _ = imp.mention_popover.set(mention_popover.clone());
        let _ = imp.mention_list.set(mention_list.clone());

        imp.recording_meter_slot
            .set_child(Some(&init.recording_meter_area));
        imp.composer.set_buffer(Some(&init.buffer));

        init.buffer.tag_table().add(
            &gtk::TextTag::builder()
                .name(LINK_TAG)
                .underline(gtk::pango::Underline::Single)
                .foreground_rgba(&adw::StyleManager::default().accent_color_rgba())
                .build(),
        );
        crate::native_composer::formatting::install(&init.buffer);
        crate::native_composer::formatting::refresh(&init.buffer);
        init.buffer.connect_changed({
            let weak_view = view.downgrade();
            let emit = emit.clone();
            move |buffer| {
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
                if let Some(view) = weak_view.upgrade() {
                    view.draft_changed(&text);
                }
                emit(ComposerViewOutput::DraftChanged(text));
                #[cfg(test)]
                crate::native_composer::formatting::probe::event("draft_send_exit", 0);
                #[cfg(test)]
                crate::native_composer::formatting::probe::changed(false);
            }
        });

        // Escape hides suggestions until the text before the caret changes.
        let dismissed = Rc::new(RefCell::new(None::<String>));
        let mention_keys = gtk::EventControllerKey::new();
        mention_keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        mention_keys.connect_key_pressed({
            let mention_buffer = init.buffer.clone();
            let key_popover = mention_popover.clone();
            let key_list = mention_list.clone();
            let key_dismissed = dismissed.clone();
            move |controller, key, _, modifiers| {
                let cursor = mention_buffer.iter_at_mark(&mention_buffer.get_insert());
                let before = mention_buffer
                    .text(&mention_buffer.start_iter(), &cursor, true)
                    .to_string();
                if key_popover.is_visible()
                    && modifiers
                        .difference(gdk::ModifierType::LOCK_MASK)
                        .is_empty()
                    && crate::native_composer::active_mention_query(&before).is_some()
                {
                    let selected = key_list.selected_row().map_or(0, |row| row.index());
                    match key {
                        gdk::Key::Up | gdk::Key::Down => {
                            let step = if key == gdk::Key::Up { -1 } else { 1 };
                            if let Some(row) = key_list.row_at_index(selected + step) {
                                key_list.select_row(Some(&row));
                                if let Some(widget) = controller.widget() {
                                    widget.update_relation(&[
                                        gtk::accessible::Relation::ActiveDescendant(
                                            row.upcast_ref(),
                                        ),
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
                            return glib::Propagation::Stop;
                        }
                        gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::Tab => {
                            if let Some(row) = key_list
                                .row_at_index(selected)
                                .and_downcast::<adw::ActionRow>()
                            {
                                adw::prelude::ActionRowExt::activate(&row);
                            }
                            return glib::Propagation::Stop;
                        }
                        gdk::Key::Escape => {
                            key_dismissed.replace(Some(before));
                            key_popover.popdown();
                            return glib::Propagation::Stop;
                        }
                        _ => {}
                    }
                }
                glib::Propagation::Proceed
            }
        });
        imp.composer.add_controller(mention_keys);

        let composer_keys = gtk::EventControllerKey::new();
        composer_keys.set_propagation_phase(gtk::PropagationPhase::Bubble);
        composer_keys.connect_key_pressed({
            let enter_buffer = init.buffer.clone();
            let enter_setting = init.enter_sends;
            let weak_view = view.downgrade();
            move |controller, key, _, modifiers| {
                if !controller
                    .widget()
                    .and_downcast::<gtk::TextView>()
                    .is_some_and(|view| view.is_editable())
                {
                    return glib::Propagation::Proceed;
                }
                // Typing a space just before a closing marker leaves the
                // formatted word instead of trapping the cursor between the
                // markers; the space is then inserted after the marker.
                let modifiers = modifiers.difference(gdk::ModifierType::LOCK_MASK);
                if key == gdk::Key::space && modifiers.is_empty() {
                    skip_closing_marker(&enter_buffer);
                }
                // WhatsApp formatting shortcuts. The raw markers stay in the
                // buffer; the formatting tags only preview them.
                if modifiers == gdk::ModifierType::CONTROL_MASK {
                    let marker = match key {
                        gdk::Key::b | gdk::Key::B => Some("*"),
                        gdk::Key::i | gdk::Key::I => Some("_"),
                        gdk::Key::u | gdk::Key::U => Some("~"),
                        _ => None,
                    };
                    if let Some(marker) = marker
                        && wrap_selection(&enter_buffer, marker)
                    {
                        return glib::Propagation::Stop;
                    }
                }
                if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
                    && super::should_send_on_enter(
                        enter_setting.get(),
                        modifiers.contains(gdk::ModifierType::CONTROL_MASK),
                        modifiers.contains(gdk::ModifierType::SHIFT_MASK),
                    )
                {
                    let text = enter_buffer
                        .text(&enter_buffer.start_iter(), &enter_buffer.end_iter(), true)
                        .to_string();
                    if let Some(view) = weak_view.upgrade() {
                        view.send_draft(text);
                    }
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        });
        imp.composer.add_controller(composer_keys);

        // GTK skips viewport adjustment during animated scrolling. Reallocate after its
        // final value change if wrapping resized the viewport while it was animating.
        if let Some(adjustment) = imp.composer.vadjustment() {
            let composer = imp.composer.downgrade();
            adjustment.connect_value_changed(move |adjustment| {
                if let Some(composer) = composer.upgrade() {
                    let height = f64::from(composer.visible_rect().height());
                    if height > 0.0 && (adjustment.page_size() - height).abs() > 0.5 {
                        composer.queue_allocate();
                    }
                }
            });
        }

        // Suggestions follow the caret and close once it leaves the `@query`
        // or the composer loses focus.
        let follow_caret = Rc::new({
            let popover = mention_popover.clone();
            let list = mention_list.clone();
            let text_view = imp.composer.get();
            let dismissed = dismissed.clone();
            move |buffer: &gtk::TextBuffer, caret: &gtk::TextIter| {
                let before = buffer.text(&buffer.start_iter(), caret, true).to_string();
                if crate::native_composer::active_mention_query(&before).is_none() {
                    popover.popdown();
                } else if list.row_at_index(0).is_some()
                    && dismissed.borrow().as_deref() != Some(before.as_str())
                {
                    point_at_caret(&popover, &text_view, caret);
                    popover.popup();
                }
            }
        });
        init.buffer.connect_mark_set({
            let follow_caret = follow_caret.clone();
            move |buffer, iter, mark| {
                if mark == &buffer.get_insert() {
                    follow_caret(buffer, iter);
                }
            }
        });
        let focus = gtk::EventControllerFocus::new();
        focus.connect_leave({
            let focus_popover = mention_popover.clone();
            move |_| focus_popover.popdown()
        });
        focus.connect_enter({
            let focus_buffer = init.buffer;
            move |_| {
                follow_caret(
                    &focus_buffer,
                    &focus_buffer.iter_at_mark(&focus_buffer.get_insert()),
                );
            }
        });
        imp.composer.add_controller(focus);

        imp.recording_discard_button.connect_clicked({
            let emit = emit.clone();
            move |_| {
                emit(ComposerViewOutput::Recording(
                    crate::native_voice::RecordingIntent::Cancel,
                ));
            }
        });
        imp.recording_send_button.connect_clicked({
            let emit = emit.clone();
            move |_| {
                emit(ComposerViewOutput::Recording(
                    crate::native_voice::RecordingIntent::Send,
                ));
            }
        });
        imp.context_cancel_button.connect_clicked({
            let emit = emit.clone();
            move |_| {
                emit(ComposerViewOutput::CancelReply);
                emit(ComposerViewOutput::CancelEdit);
            }
        });
        let hd_handler = imp.hd_toggle.connect_clicked({
            let emit = emit.clone();
            move |button| emit(ComposerViewOutput::SetHd(button.is_active()))
        });
        let _ = imp.hd_handler.set(hd_handler);
        imp.remove_all_button.connect_clicked({
            let emit = emit.clone();
            move |_| emit(ComposerViewOutput::ClearAttachments)
        });

        let popover = imp.attach_popover.get();
        crate::native_popover::scroll(&popover);
        imp.emoji_tile.connect_clicked({
            let weak_view = view.downgrade();
            let emit = emit.clone();
            let popover = popover.clone();
            let attach_button = imp.attach_button.get();
            move |_| {
                popover.popdown();
                if let Some(view) = weak_view.upgrade() {
                    show_emoji_picker(&attach_button, &view, &emit);
                }
            }
        });
        imp.sticker_tile.connect_clicked({
            let emit = emit.clone();
            let popover = popover.clone();
            move |_| {
                popover.popdown();
                emit(ComposerViewOutput::ShowStickerPicker);
            }
        });
        imp.gallery_button.connect_clicked({
            let emit = emit.clone();
            let popover = popover.clone();
            move |_| {
                popover.popdown();
                emit(ComposerViewOutput::PickAttachments { gallery: true });
            }
        });
        imp.files_button.connect_clicked({
            let emit = emit.clone();
            let popover = popover.clone();
            move |_| {
                popover.popdown();
                emit(ComposerViewOutput::PickAttachments { gallery: false });
            }
        });
        imp.poll_button.connect_clicked({
            let emit = emit.clone();
            let popover = popover.clone();
            move |_| {
                popover.popdown();
                emit(ComposerViewOutput::ShowPollCreator);
            }
        });
        imp.mention_button.connect_clicked({
            let emit = emit.clone();
            let popover = popover.clone();
            move |_| {
                popover.popdown();
                emit(ComposerViewOutput::InsertMention);
            }
        });
        imp.contact_button.connect_clicked({
            let emit = emit.clone();
            move |_| {
                popover.popdown();
                emit(ComposerViewOutput::ShowContactPicker);
            }
        });

        imp.emoji_button
            .set_popover(Some(&emoji_picker(&view, &emit)));

        imp.sticker_button.connect_clicked({
            let emit = emit.clone();
            move |_| emit(ComposerViewOutput::ShowStickerPicker)
        });
        imp.voice_button.connect_clicked({
            let emit = emit.clone();
            move |_| {
                emit(ComposerViewOutput::Recording(
                    crate::native_voice::RecordingIntent::Start,
                ));
            }
        });
        imp.send_button.connect_clicked({
            let weak_view = view.downgrade();
            let composer = imp.composer.get();
            move |_| {
                let buffer = composer.buffer();
                let text = buffer
                    .text(&buffer.start_iter(), &buffer.end_iter(), true)
                    .to_string();
                if let Some(view) = weak_view.upgrade() {
                    view.send_draft(text);
                }
            }
        });

        view.apply_state(init.state, true);
        view
    }

    pub(super) fn is_synced(&self, state: &ComposerState) -> bool {
        *self.imp().state.borrow() == *state
    }

    pub(super) fn sync(&self, state: ComposerState) {
        if self.is_synced(&state) {
            return;
        }
        self.apply_state(state, false);
    }

    pub(super) fn text_view(&self) -> gtk::TextView {
        self.imp().composer.get()
    }

    pub(super) fn focus_text_view(&self) {
        let _ = self.text_view().grab_focus();
    }

    pub(super) fn compact_at(&self, breakpoint: &adw::Breakpoint) {
        let imp = self.imp();
        let buttons: [&gtk::Widget; 2] = [
            imp.emoji_button.upcast_ref(),
            imp.sticker_button.upcast_ref(),
        ];
        for button in buttons {
            breakpoint.add_setter(button, "visible", Some(&false.to_value()));
        }
        for tile in [&*imp.emoji_tile, &*imp.sticker_tile] {
            breakpoint.add_setter(tile, "visible", Some(&true.to_value()));
        }
    }

    pub(super) fn sticker_anchor(&self) -> gtk::Widget {
        let imp = self.imp();
        if imp.sticker_button.is_visible() {
            imp.sticker_button.get().upcast()
        } else {
            imp.attach_button.get().upcast()
        }
    }

    fn preview_for(&self, text: &str) -> Option<crate::model::LinkPreview> {
        self.imp()
            .state
            .borrow()
            .link_previews
            .then(|| self.imp().preview.borrow().loaded.clone())
            .flatten()
            .filter(|preview| crate::link_preview::matches_text(text, preview))
    }

    fn send_draft(&self, text: String) {
        let link_preview = self.preview_for(&text);
        if let Some(emit) = self.imp().on_output.get() {
            emit(ComposerViewOutput::SendText { text, link_preview });
        }
    }

    fn apply_state(&self, state: ComposerState, initial: bool) {
        let imp = self.imp();
        let (staged_changed, mentions_changed, previews_changed) = {
            let prev = imp.state.borrow();
            (
                initial
                    || state.attachment_paths != prev.attachment_paths
                    || state.clipboard_preview != prev.clipboard_preview,
                initial || state.mention_candidates != prev.mention_candidates,
                !initial && state.link_previews != prev.link_previews,
            )
        };

        self.set_visible(state.active);
        imp.input_modes.set_visible_child_name(if state.recording {
            "recording"
        } else {
            "writing"
        });
        imp.recording_indicator.set_opacity(state.recording_blink);
        imp.recording_time_label.set_label(&state.recording_time);
        imp.recording_send_button
            .set_sensitive(state.recording_send_enabled);

        imp.context_bar.set_visible(state.context.is_some());
        imp.context_title_label
            .set_label(state.context.as_ref().map_or("", |context| &context.0));
        imp.context_preview_label
            .set_label(state.context.as_ref().map_or("", |context| &context.1));
        imp.context_preview_label
            .set_visible(state.context.as_ref().is_some_and(|c| !c.1.is_empty()));

        imp.attachments_header
            .set_visible(state.attachment_count > 0);
        imp.attachments_summary_label
            .set_label(&super::attachment_summary(&[], state.attachment_count));
        imp.hd_toggle.set_visible(state.hd_offered);
        if let Some(handler) = imp.hd_handler.get() {
            glib::signal_handler_block(&*imp.hd_toggle, handler);
            imp.hd_toggle.set_active(state.hd);
            glib::signal_handler_unblock(&*imp.hd_toggle, handler);
        } else {
            imp.hd_toggle.set_active(state.hd);
        }

        imp.gallery_button.set_sensitive(state.can_attach);
        imp.files_button.set_sensitive(state.can_attach);
        imp.poll_button.set_sensitive(state.can_poll);
        imp.mention_button.set_sensitive(state.can_mention);
        imp.contact_button.set_sensitive(state.can_attach);
        imp.sticker_button.set_sensitive(state.can_attach);
        imp.sticker_tile.set_sensitive(state.can_attach);

        imp.composer.set_editable(state.editable);
        imp.composer.set_tooltip_text(Some(
            &(if state.editing {
                gettext("Edit message")
            } else {
                gettext("Write a message")
            }),
        ));
        imp.voice_button
            .set_visible(state.draft_empty && !state.editing);
        imp.voice_button.set_sensitive(state.can_send_voice);
        let send_label = if state.editing {
            gettext("Save edit")
        } else {
            gettext("Send")
        };
        imp.send_button.set_tooltip_text(Some(&send_label));
        imp.send_button
            .update_property(&[gtk::accessible::Property::Label(&send_label)]);
        imp.send_button.set_sensitive(state.can_send);

        *imp.state.borrow_mut() = state;

        if staged_changed {
            self.rebuild_attachments();
        }
        if previews_changed && let Some(buffer) = imp.buffer.get() {
            let text = buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), true)
                .to_string();
            self.draft_changed(&text);
        }
        if mentions_changed {
            self.rebuild_mentions();
        }
        self.sync_attachments_tray_visibility();
    }

    fn sync_attachments_tray_visibility(&self) {
        let imp = self.imp();
        let count = imp.state.borrow().attachment_count;
        let preview = imp.preview.borrow();
        imp.attachments_tray
            .set_visible(count > 0 || preview.loading || preview.loaded.is_some());
    }

    fn draft_changed(&self, text: &str) {
        let url = self
            .imp()
            .state
            .borrow()
            .link_previews
            .then(|| crate::link_preview::first_url(text))
            .flatten();
        let changed = self.imp().preview.borrow_mut().set_url(url.clone());
        if !changed {
            return;
        }
        self.rebuild_attachments();
        self.sync_attachments_tray_visibility();
        let Some(url) = url else {
            return;
        };
        let generation = self.imp().preview.borrow().generation;
        let weak_view = self.downgrade();
        glib::timeout_add_local_once(std::time::Duration::from_millis(400), move || {
            let Some(view) = weak_view.upgrade() else {
                return;
            };
            view.load_preview(generation, url);
        });
    }

    fn load_preview(&self, generation: u64, url: String) {
        let should_fetch = {
            let preview = self.imp().preview.borrow();
            preview.generation == generation
                && preview.url.as_deref() == Some(url.as_str())
                && preview.loading
        };
        if !should_fetch {
            return;
        }
        let (tx, rx) = async_channel::bounded(1);
        let fetch_url = url.clone();
        std::thread::spawn(move || {
            let _ = tx.send_blocking(crate::link_preview::fetch(&fetch_url));
        });
        let weak_view = self.downgrade();
        glib::MainContext::default().spawn_local(async move {
            let Ok(fetched) = rx.recv().await else {
                return;
            };
            let Some(view) = weak_view.upgrade() else {
                return;
            };
            view.preview_loaded(generation, url, fetched);
        });
    }

    fn preview_loaded(
        &self,
        generation: u64,
        url: String,
        fetched: Option<crate::link_preview::Preview>,
    ) {
        let matched = {
            let mut preview = self.imp().preview.borrow_mut();
            if preview.generation == generation && preview.url.as_deref() == Some(url.as_str()) {
                preview.loading = false;
                preview.loaded = fetched.map(|preview| crate::model::LinkPreview {
                    url,
                    title: preview.title,
                    description: preview.description,
                    thumbnail: preview.thumbnail,
                });
                true
            } else {
                false
            }
        };
        if matched {
            self.rebuild_attachments();
            self.sync_attachments_tray_visibility();
        }
    }

    fn dismiss_link_preview(&self) {
        self.imp().preview.borrow_mut().dismiss();
        self.rebuild_attachments();
        self.sync_attachments_tray_visibility();
    }

    /// Suggestion popover anchored at the caret, reusing the mention dialog rows.
    fn rebuild_mentions(&self) {
        let imp = self.imp();
        let (Some(list), Some(popover), Some(buffer), Some(emit)) = (
            imp.mention_list.get(),
            imp.mention_popover.get(),
            imp.buffer.get(),
            imp.on_output.get(),
        ) else {
            return;
        };
        list.remove_all();
        let candidates = imp.state.borrow().mention_candidates.clone();
        if candidates.is_empty() {
            popover.popdown();
            return;
        }
        let text_view = imp.composer.get();
        for candidate in &candidates {
            let phone = crate::model::phone_of(&candidate.id).map(crate::util::phone);
            let (row, avatar) = super::dialogs::mention_row(&candidate.label, phone.as_deref());
            if let Some(path) = &candidate.avatar {
                avatar.set_custom_image(super::dialogs::cached_texture(path).as_ref());
            }
            row.set_focusable(false);
            let candidate = candidate.clone();
            let emit = emit.clone();
            adw::prelude::ActionRowExt::connect_activated(&row, move |_| {
                emit(ComposerViewOutput::SelectMention(candidate.clone()));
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
            popover,
            &text_view,
            &buffer.iter_at_mark(&buffer.get_insert()),
        );
        popover.popup();
    }

    /// One card per staged item; rebuilt only when the staged set changes.
    fn rebuild_attachments(&self) {
        let imp = self.imp();
        let list = imp.attachment_list.get();
        while let Some(child) = list.first_child() {
            list.remove(&child);
        }
        {
            let preview = imp.preview.borrow();
            if preview.loading {
                list.append(&self.attachment_card(
                    &loading_tile(preview.url.as_deref().unwrap_or_default()),
                    &gettext("Loading link preview"),
                    AttachmentRemoval::LinkPreview,
                ));
            } else if let Some(preview) = &preview.loaded {
                list.append(&self.attachment_card(
                    &link_preview_tile(preview),
                    preview.title.as_deref().unwrap_or(&preview.url),
                    AttachmentRemoval::LinkPreview,
                ));
            }
        }
        let state = imp.state.borrow();
        if let Some(texture) = &state.clipboard_preview {
            let picture = gtk::Picture::for_paintable(texture);
            picture.set_alternative_text(Some(&gettext("Clipboard image")));
            list.append(&self.attachment_card(
                &thumbnail(picture),
                &gettext("Clipboard image"),
                AttachmentRemoval::Clear,
            ));
        }
        for path in &state.attachment_paths {
            let name = path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            );
            let content_type = gio::content_type_guess(Some(path), None).0;
            let content = if content_type.starts_with("image/") {
                let picture = gtk::Picture::for_filename(path);
                picture.set_alternative_text(Some(&name));
                thumbnail(picture)
            } else {
                let description = gio::content_type_get_description(&content_type);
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
            list.append(&self.attachment_card(
                &content,
                &name,
                AttachmentRemoval::File(path.clone()),
            ));
        }
    }

    fn attachment_card(
        &self,
        content: &gtk::Widget,
        name: &str,
        removal: AttachmentRemoval,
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
        let weak_view = self.downgrade();
        remove.connect_clicked(move |_| {
            let Some(view) = weak_view.upgrade() else {
                return;
            };
            match &removal {
                AttachmentRemoval::File(path) => {
                    if let Some(emit) = view.imp().on_output.get() {
                        emit(ComposerViewOutput::RemoveAttachment(path.clone()));
                    }
                }
                AttachmentRemoval::Clear => {
                    if let Some(emit) = view.imp().on_output.get() {
                        emit(ComposerViewOutput::ClearAttachments);
                    }
                }
                AttachmentRemoval::LinkPreview => {
                    view.dismiss_link_preview();
                }
            }
        });
        card.add_overlay(&remove);
        card
    }
}

const CARD_EDGE: i32 = 72;

fn emoji_picker(view: &ComposerView, emit: &OutputCallback) -> gtk::Popover {
    let weak_view = view.downgrade();
    let emit = emit.clone();
    crate::native_emoji::picker(move |emoji| {
        emit(ComposerViewOutput::InsertEmoji(emoji.to_owned()));
        let weak_view = weak_view.clone();
        glib::idle_add_local_once(move || {
            if let Some(view) = weak_view.upgrade() {
                view.focus_text_view();
            }
        });
    })
}

fn show_emoji_picker(anchor: &gtk::MenuButton, view: &ComposerView, emit: &OutputCallback) {
    let picker = emoji_picker(view, emit);
    picker.set_position(gtk::PositionType::Top);
    picker.set_parent(anchor);
    picker.connect_closed(|picker| {
        let picker = picker.clone();
        glib::idle_add_local_once(move || picker.unparent());
    });
    picker.popup();
}

// ponytail: re-presented on caret moves only; a window resize while the
// popover is open keeps the old position until the next keystroke.
fn point_at_caret(popover: &gtk::Popover, view: &gtk::TextView, caret: &gtk::TextIter) {
    let rect = view.iter_location(caret);
    let (x, y) = view.buffer_to_window_coords(gtk::TextWindowType::Widget, rect.x(), rect.y());
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x, y, 1, rect.height())));
    if popover.is_visible() {
        popover.present();
    }
}

/// A square cover-cropped preview; the clamps stop the picture's natural
/// size from growing the card.
fn thumbnail(picture: gtk::Picture) -> gtk::Widget {
    picture.set_content_fit(gtk::ContentFit::Cover);
    picture.set_can_shrink(true);
    picture.set_size_request(CARD_EDGE, CARD_EDGE);
    let clamp = |child: &gtk::Widget, orientation| {
        adw::Clamp::builder()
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
            .gicon(&gio::content_type_get_symbolic_icon(content_type))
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
