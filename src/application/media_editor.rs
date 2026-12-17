//! Pre-send photo editing for chat attachments.
//!
//! The shared photo editor flattens its stack to a PNG in the drafts
//! folder; the staged original is only replaced through the app input
//! that owns attachment state, so cancel and account switches stay simple.

use super::status_editor::{CHAT_HD_MAX_EDGE, PhotoEditor};
use super::*;
use crate::i18n::gettext;
use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Where an edit started from, so its result replaces the right stage.
#[derive(Clone, Debug)]
pub enum EditSource {
    File(std::path::PathBuf),
    Clipboard,
}

static EDIT_COUNTER: AtomicU64 = AtomicU64::new(0);

fn edited_png_path(directory: &std::path::Path) -> Option<std::path::PathBuf> {
    std::fs::create_dir_all(directory).ok()?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    let counter = EDIT_COUNTER.fetch_add(1, Ordering::Relaxed);
    Some(directory.join(format!("edited-{stamp}-{counter}.png")))
}

/// Builds the shared editor dialog chrome: the editor on top, a footer
/// with a spacer, Cancel and the confirm button. The caller wires the
/// confirm button and prepends any extra footer controls.
fn editor_dialog(
    parent: &adw::ApplicationWindow,
    title: &str,
    editor: &Rc<PhotoEditor>,
    confirm_label: &str,
) -> (adw::Dialog, gtk::Button, gtk::Button, gtk::Box) {
    let cancel = gtk::Button::builder()
        .label(gettext("Cancel"))
        .css_classes(["pill"])
        .build();
    let confirm = gtk::Button::builder()
        .label(confirm_label)
        .css_classes(["pill", "suggested-action"])
        .build();
    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    footer.append(&spacer);
    footer.append(&cancel);
    footer.append(&confirm);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.append(editor.widget());
    content.append(&footer);

    let dialog = adw::Dialog::builder()
        .title(title)
        .content_width(560)
        .content_height(640)
        .child(&content)
        .build();
    cancel.connect_clicked({
        let dialog = dialog.clone();
        move |_| {
            dialog.close();
        }
    });
    let _ = parent;
    (dialog, cancel, confirm, footer)
}

/// Writes a texture as PNG off the UI thread and reports its path.
fn save_texture_png_async(
    texture: gtk::gdk::Texture,
    drafts_dir: &std::path::Path,
    on_done: Rc<dyn Fn(Option<std::path::PathBuf>)>,
) {
    let Some(dest) = edited_png_path(drafts_dir) else {
        on_done(None);
        return;
    };
    let (sender, receiver) = async_channel::bounded(1);
    let target = dest.clone();
    let spawned = std::thread::Builder::new()
        .name("zaptide-photo-export".into())
        .spawn(move || {
            let _ = sender.send_blocking(texture.save_to_png(&target).is_ok());
        });
    if spawned.is_err() {
        let _ = std::fs::remove_file(&dest);
        on_done(None);
        return;
    }
    glib::spawn_future_local(async move {
        let saved = receiver.recv().await.unwrap_or(false);
        if saved {
            on_done(Some(dest));
        } else {
            let _ = std::fs::remove_file(&dest);
            on_done(None);
        }
    });
}

/// Shows the photo editor over `texture`. Confirming renders the stack to
/// a PNG in `drafts_dir` off the UI thread and reports its path with the
/// HD choice; cancelling reports nothing and writes no file.
pub(super) fn show_photo_editor(
    parent: &adw::ApplicationWindow,
    texture: gtk::gdk::Texture,
    stickers: Vec<std::path::PathBuf>,
    hd: bool,
    drafts_dir: std::path::PathBuf,
    on_done: Rc<dyn Fn(Option<std::path::PathBuf>, bool)>,
) {
    let editor = PhotoEditor::new(stickers);
    editor.set_max_edge(if hd { CHAT_HD_MAX_EDGE } else { 1920.0 });
    editor.load(texture);

    let (dialog, _cancel, confirm, footer) = editor_dialog(
        parent,
        &gettext("Edit photo"),
        &editor,
        &gettext("Use photo"),
    );

    let hd_toggle = gtk::ToggleButton::builder()
        .label(gettext("HD"))
        .tooltip_text(gettext("Send photos and videos in HD"))
        .css_classes(["flat"])
        .active(hd)
        .build();
    hd_toggle.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Send photos and videos in HD",
    ))]);
    let hd_editor = Rc::clone(&editor);
    hd_toggle.connect_toggled(move |button| {
        hd_editor.set_max_edge(if button.is_active() {
            CHAT_HD_MAX_EDGE
        } else {
            1920.0
        });
    });
    footer.prepend(&hd_toggle);

    confirm.connect_clicked({
        let (editor, dialog, parent) = (Rc::clone(&editor), dialog.clone(), parent.clone());
        let hd_toggle = hd_toggle.clone();
        let drafts_dir = drafts_dir.clone();
        let on_done = Rc::clone(&on_done);
        move |_| {
            let Some(rendered) = editor.render() else {
                show_toast(&parent, &gettext("The photo could not be prepared"));
                return;
            };
            let hd = hd_toggle.is_active();
            let (on_done, dialog, parent) = (Rc::clone(&on_done), dialog.clone(), parent.clone());
            save_texture_png_async(
                rendered,
                &drafts_dir,
                Rc::new(move |saved| {
                    if let Some(dest) = saved {
                        on_done(Some(dest), hd);
                        dialog.close();
                    } else {
                        show_toast(&parent, &gettext("The photo could not be prepared"));
                    }
                }),
            );
        }
    });
    dialog.present(Some(parent));
}

/// Shows the photo editor over a video's first frame to draw the still
/// image that will be laid over every sent frame. Confirming exports
/// only the placed items, without the frame underneath.
pub(super) fn show_overlay_editor(
    parent: &adw::ApplicationWindow,
    texture: gtk::gdk::Texture,
    stickers: Vec<std::path::PathBuf>,
    drafts_dir: std::path::PathBuf,
    on_done: Rc<dyn Fn(Option<std::path::PathBuf>)>,
) {
    let editor = PhotoEditor::new(stickers);
    editor.set_crop_available(false);
    editor.set_max_edge(1920.0);
    editor.load(texture);

    let (dialog, _cancel, confirm, _footer) = editor_dialog(
        parent,
        &gettext("Edit overlay"),
        &editor,
        &gettext("Use overlay"),
    );

    confirm.connect_clicked({
        let (editor, dialog, parent) = (Rc::clone(&editor), dialog.clone(), parent.clone());
        let drafts_dir = drafts_dir.clone();
        let on_done = Rc::clone(&on_done);
        move |_| {
            let Some(rendered) = editor.render_overlay() else {
                show_toast(&parent, &gettext("The photo could not be prepared"));
                return;
            };
            let (on_done, dialog, parent) = (Rc::clone(&on_done), dialog.clone(), parent.clone());
            save_texture_png_async(
                rendered,
                &drafts_dir,
                Rc::new(move |saved| {
                    if let Some(dest) = saved {
                        on_done(Some(dest));
                        dialog.close();
                    } else {
                        show_toast(&parent, &gettext("The photo could not be prepared"));
                    }
                }),
            );
        }
    });
    dialog.present(Some(parent));
}

/// Shows the trim controls for a staged video: preview, range, mute and
/// HD, reporting the chosen stretch (or `None` for the whole clip).
pub(super) fn show_video_trim(
    parent: &adw::ApplicationWindow,
    path: std::path::PathBuf,
    info: StagedVideoInfo,
    current: Option<crate::backend::VideoTrim>,
    hd: bool,
    context: VideoTrimContext,
    on_done: Rc<dyn Fn(Option<crate::backend::VideoTrim>, bool)>,
) {
    let Some(duration) = info.duration.filter(|duration| *duration > 0.0) else {
        show_toast(parent, &gettext("The video could not be read"));
        return;
    };
    let (start0, end0) = match &current {
        Some(trim) => clamp_trim(trim.start, trim.end, duration),
        None => (0.0, duration),
    };
    let initial_mute = current.as_ref().is_some_and(|trim| trim.mute);
    let overlay_path: Rc<std::cell::RefCell<Option<std::path::PathBuf>>> = Rc::new(
        std::cell::RefCell::new(current.as_ref().and_then(|trim| trim.overlay.clone())),
    );
    let overlay_preview = gtk::Image::new();
    overlay_preview.set_pixel_size(64);
    overlay_preview.set_visible(false);
    let overlay_remove = gtk::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text(gettext("Remove overlay"))
        .css_classes(["flat", "circular"])
        .build();
    overlay_remove.update_property(&[gtk::accessible::Property::Label(&gettext("Remove overlay"))]);
    overlay_remove.set_visible(false);
    let overlay_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let overlay_label = gtk::Label::new(Some(&gettext("Overlay")));
    overlay_label.add_css_class("dim-label");
    overlay_label.set_xalign(0.0);
    overlay_row.append(&overlay_preview);
    overlay_row.append(&overlay_label);
    overlay_row.append(&overlay_remove);
    overlay_row.set_visible(false);
    let refresh_overlay: Rc<dyn Fn()> = {
        let (overlay_path, overlay_preview, overlay_remove, overlay_row) = (
            Rc::clone(&overlay_path),
            overlay_preview.clone(),
            overlay_remove.clone(),
            overlay_row.clone(),
        );
        Rc::new(move || match overlay_path.borrow().as_deref() {
            Some(path) => {
                overlay_preview.set_from_file(Some(path));
                overlay_preview.set_visible(true);
                overlay_remove.set_visible(true);
                overlay_row.set_visible(true);
            }
            None => {
                overlay_preview.set_visible(false);
                overlay_remove.set_visible(false);
                overlay_row.set_visible(false);
            }
        })
    };
    overlay_remove.connect_clicked({
        let (overlay_path, refresh_overlay) =
            (Rc::clone(&overlay_path), Rc::clone(&refresh_overlay));
        move |_| {
            if let Some(old) = overlay_path.borrow_mut().take() {
                let _ = std::fs::remove_file(old);
            }
            refresh_overlay();
        }
    });
    refresh_overlay();

    let video = gtk::Video::new();
    video.set_autoplay(true);
    video.set_loop(true);
    video.set_hexpand(true);
    video.set_vexpand(true);
    video.set_file(Some(&gtk::gio::File::for_path(&path)));

    let range = Rc::new(Cell::new((start0, end0)));
    let playhead = Rc::new(Cell::new(start0));
    let syncing = Rc::new(Cell::new(false));
    let duration_cell = Rc::new(Cell::new(duration));

    let timeline = gtk::DrawingArea::builder()
        .content_height(22)
        .hexpand(true)
        .build();
    timeline.update_property(&[gtk::accessible::Property::Label(&gettext("Video timeline"))]);
    {
        let (duration, range, playhead) = (
            Rc::clone(&duration_cell),
            Rc::clone(&range),
            Rc::clone(&playhead),
        );
        timeline.set_draw_func(move |area, cairo, width, height| {
            let total = duration.get();
            if total <= 0.0 {
                return;
            }
            let (w, h) = (f64::from(width), f64::from(height));
            let at = |seconds: f64| (seconds / total).clamp(0.0, 1.0) * w;
            let text = area.color();
            let accent = adw::StyleManager::default().accent_color_rgba();
            let (top, thickness) = (h / 2.0 - 5.0, 10.0);
            let (start, end) = range.get();
            cairo.set_source_rgba(
                f64::from(text.red()),
                f64::from(text.green()),
                f64::from(text.blue()),
                0.18,
            );
            cairo.rectangle(0.0, top, w, thickness);
            let _ = cairo.fill();
            cairo.set_source_rgba(
                f64::from(accent.red()),
                f64::from(accent.green()),
                f64::from(accent.blue()),
                1.0,
            );
            cairo.rectangle(
                at(start),
                top - 2.0,
                (at(end) - at(start)).max(2.0),
                thickness + 4.0,
            );
            let _ = cairo.fill();
            let line = at(playhead.get()).clamp(1.0, w - 1.0);
            cairo.set_source_rgba(
                f64::from(text.red()),
                f64::from(text.green()),
                f64::from(text.blue()),
                0.95,
            );
            cairo.rectangle(line - 1.0, 1.0, 2.0, h - 2.0);
            let _ = cairo.fill();
        });
    }
    if let Some(stream) = video.media_stream() {
        let (range, playhead, timeline) = (
            Rc::clone(&range),
            Rc::clone(&playhead),
            timeline.downgrade(),
        );
        stream.connect_timestamp_notify(move |stream| {
            let (start, end) = range.get();
            let now = stream.timestamp() as f64 / 1_000_000.0;
            playhead.set(now);
            if let Some(timeline) = timeline.upgrade() {
                timeline.queue_draw();
            }
            if stream.is_playing() && end > start && (now >= end || now < start - 0.5) {
                stream.seek((start * 1_000_000.0) as i64);
            }
        });
    }

    let start_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, duration, 0.1);
    let end_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, duration, 0.1);
    for scale in [&start_scale, &end_scale] {
        scale.set_draw_value(false);
        scale.set_hexpand(true);
    }
    start_scale.update_property(&[gtk::accessible::Property::Label(&gettext("Start"))]);
    end_scale.update_property(&[gtk::accessible::Property::Label(&gettext("End"))]);
    let start_value = gtk::Label::new(None);
    start_value.set_width_chars(5);
    let end_value = gtk::Label::new(None);
    end_value.set_width_chars(5);
    let estimate = gtk::Label::new(None);
    estimate.add_css_class("dim-label");
    estimate.set_hexpand(true);
    estimate.set_xalign(0.0);

    let hd_toggle = gtk::ToggleButton::builder()
        .label(gettext("HD"))
        .tooltip_text(gettext("Send photos and videos in HD"))
        .active(hd)
        .css_classes(["flat"])
        .build();
    hd_toggle.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Send photos and videos in HD",
    ))]);
    let mute_button = gtk::ToggleButton::builder()
        .icon_name(if initial_mute {
            "audio-volume-muted-symbolic"
        } else {
            "audio-volume-high-symbolic"
        })
        .tooltip_text(gettext("Send without sound"))
        .active(initial_mute)
        .css_classes(["flat", "circular"])
        .build();
    mute_button.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Send without sound",
    ))]);
    {
        let video = video.downgrade();
        mute_button.connect_toggled(move |button| {
            button.set_icon_name(if button.is_active() {
                "audio-volume-muted-symbolic"
            } else {
                "audio-volume-high-symbolic"
            });
            if let Some(stream) = video.upgrade().and_then(|video| video.media_stream()) {
                stream.set_muted(button.is_active());
            }
        });
    }
    if initial_mute && let Some(stream) = video.media_stream() {
        stream.set_muted(true);
    }

    let refresh: Rc<dyn Fn()> = {
        let range = Rc::clone(&range);
        let timeline = timeline.downgrade();
        let start_value = start_value.clone();
        let end_value = end_value.clone();
        let estimate = estimate.clone();
        let hd_toggle = hd_toggle.clone();
        Rc::new(move || {
            let (start, end) = range.get();
            start_value.set_label(&crate::util::duration(start as u32));
            end_value.set_label(&crate::util::duration(end as u32));
            estimate.set_label(&estimate_bytes(end - start, hd_toggle.is_active()));
            if let Some(timeline) = timeline.upgrade() {
                timeline.queue_draw();
            }
        })
    };
    {
        let (range, syncing, start_scale, end_scale, video, refresh) = (
            Rc::clone(&range),
            Rc::clone(&syncing),
            start_scale.clone(),
            end_scale.clone(),
            video.downgrade(),
            Rc::clone(&refresh),
        );
        start_scale.connect_value_changed(move |scale| {
            if syncing.get() {
                return;
            }
            let (start, end) = clamp_trim(scale.value(), range.get().1, duration);
            range.set((start, end));
            syncing.set(true);
            scale.set_value(start);
            end_scale.set_value(end);
            syncing.set(false);
            if let Some(stream) = video.upgrade().and_then(|video| video.media_stream()) {
                stream.seek((start * 1_000_000.0) as i64);
            }
            refresh();
        });
    }
    {
        let (range, syncing, start_scale, end_scale, refresh) = (
            Rc::clone(&range),
            Rc::clone(&syncing),
            start_scale.clone(),
            end_scale.clone(),
            Rc::clone(&refresh),
        );
        end_scale.connect_value_changed(move |scale| {
            if syncing.get() {
                return;
            }
            let (start, end) = clamp_trim(range.get().0, scale.value(), duration);
            range.set((start, end));
            syncing.set(true);
            start_scale.set_value(start);
            scale.set_value(end);
            syncing.set(false);
            refresh();
        });
    }
    {
        let refresh = Rc::clone(&refresh);
        hd_toggle.connect_toggled(move |_| refresh());
    }

    syncing.set(true);
    start_scale.set_value(start0);
    end_scale.set_value(end0);
    syncing.set(false);
    refresh();

    let info_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    info_row.append(&estimate);
    info_row.append(&mute_button);
    let trim_row = |title: String, scale: &gtk::Scale, value: &gtk::Label| {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let label = gtk::Label::new(Some(&title));
        label.set_width_chars(6);
        label.set_xalign(0.0);
        row.append(&label);
        row.append(scale);
        row.append(value);
        row
    };
    let cancel = gtk::Button::builder()
        .label(gettext("Cancel"))
        .css_classes(["pill"])
        .build();
    let confirm = gtk::Button::builder()
        .label(gettext("Use trim"))
        .css_classes(["pill", "suggested-action"])
        .build();
    let add_overlay = gtk::Button::builder()
        .label(gettext("Add overlay"))
        .css_classes(["pill"])
        .build();
    {
        let (parent, path, stickers, drafts_dir, overlay_path, refresh_overlay) = (
            parent.clone(),
            path.clone(),
            context.stickers.clone(),
            context.drafts_dir.clone(),
            Rc::clone(&overlay_path),
            Rc::clone(&refresh_overlay),
        );
        add_overlay.connect_clicked(move |_| {
            let token = crate::native_media::DecodeToken::default();
            let (parent, stickers, drafts_dir) =
                (parent.clone(), stickers.clone(), drafts_dir.clone());
            let (overlay_path, refresh_overlay) =
                (Rc::clone(&overlay_path), Rc::clone(&refresh_overlay));
            crate::native_media_widgets::decode_viewer_photo(
                path.clone(),
                1280,
                1280,
                &token,
                move |texture| {
                    show_overlay_editor(
                        &parent,
                        texture,
                        stickers,
                        drafts_dir,
                        Rc::new(move |saved| {
                            if let Some(new_path) = saved {
                                let old = overlay_path.borrow_mut().replace(new_path);
                                if let Some(old) = old {
                                    let _ = std::fs::remove_file(old);
                                }
                                refresh_overlay();
                            }
                        }),
                    );
                },
            );
        });
    }
    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    footer.append(&hd_toggle);
    footer.append(&add_overlay);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    footer.append(&spacer);
    footer.append(&cancel);
    footer.append(&confirm);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.append(&video);
    content.append(&info_row);
    content.append(&overlay_row);
    content.append(&timeline);
    content.append(&trim_row(gettext("Start"), &start_scale, &start_value));
    content.append(&trim_row(gettext("End"), &end_scale, &end_value));
    content.append(&footer);

    let dialog = adw::Dialog::builder()
        .title(gettext("Edit video"))
        .content_width(560)
        .content_height(640)
        .child(&content)
        .build();
    cancel.connect_clicked({
        let dialog = dialog.clone();
        move |_| {
            dialog.close();
        }
    });
    confirm.connect_clicked({
        let (range, mute_button, hd_toggle, dialog, overlay_path) = (
            Rc::clone(&range),
            mute_button.clone(),
            hd_toggle.clone(),
            dialog.clone(),
            Rc::clone(&overlay_path),
        );
        move |_| {
            let (start, end) = range.get();
            let mute = mute_button.is_active();
            let overlay = overlay_path.borrow().clone();
            let cut = if start <= 0.01 && !mute && end >= duration - 0.01 && overlay.is_none() {
                None
            } else {
                Some(crate::backend::VideoTrim {
                    start,
                    end,
                    mute,
                    overlay,
                })
            };
            on_done(cut, hd_toggle.is_active());
            dialog.close();
        }
    });
    dialog.present(Some(parent));
}

impl NativeApplication {
    /// Opens the photo editor for a staged file or the clipboard image.
    pub(super) fn edit_attachment(&mut self, sender: &ComponentSender<Self>, source: EditSource) {
        let Some(chat) = self.open_chat.active_chat.clone() else {
            return;
        };
        let hd = self.send_hd.contains(&chat)
            || matches!(&source, EditSource::File(path) if self.hd_attachments.contains(&(chat.clone(), path.clone())));
        let stickers = self.editor_stickers();
        let drafts_dir = self.active_dirs.status_drafts_dir();
        let parent = self.window.clone();
        let done: Rc<dyn Fn(Option<std::path::PathBuf>, bool)> = {
            let sender = sender.clone();
            let chat = chat.clone();
            let done_source = source.clone();
            Rc::new(move |saved, edited_hd| {
                if let Some(path) = saved {
                    sender.input(Input::AttachmentEdited {
                        chat: chat.clone(),
                        source: done_source.clone(),
                        path,
                        hd: edited_hd,
                    });
                }
            })
        };
        match &source {
            EditSource::File(path) => {
                if gtk::gio::content_type_guess(Some(path), None)
                    .0
                    .starts_with("video/")
                {
                    self.show_video_trim_for(sender, chat, path.clone());
                    return;
                }
                let token = crate::native_media::DecodeToken::default();
                crate::native_media_widgets::decode_viewer_photo(
                    path.clone(),
                    1920,
                    1920,
                    &token,
                    move |texture| {
                        show_photo_editor(&parent, texture, stickers, hd, drafts_dir, done);
                    },
                );
            }
            EditSource::Clipboard => {
                let Some(image) = self.pending_clipboard_images.get(&chat) else {
                    return;
                };
                show_photo_editor(
                    &parent,
                    image.preview.clone(),
                    stickers,
                    hd,
                    drafts_dir,
                    done,
                );
            }
        }
    }

    /// Replaces a staged file with its edited PNG, or stages the PNG in
    /// place of a clipboard image. Edited files are registered so they are
    /// deleted with the stage that created them.
    pub(super) fn apply_attachment_edit(
        &mut self,
        chat: String,
        source: EditSource,
        path: std::path::PathBuf,
        hd: bool,
    ) {
        match source {
            EditSource::File(original) => {
                let Some(paths) = self.pending_attachments.get_mut(&chat) else {
                    let _ = std::fs::remove_file(&path);
                    return;
                };
                let Some(slot) = paths.iter_mut().find(|staged| **staged == original) else {
                    let _ = std::fs::remove_file(&path);
                    return;
                };
                *slot = path.clone();
                self.edited_temps.insert(path.clone());
                self.document_attachments.remove(&(chat.clone(), original));
                if hd {
                    self.hd_attachments.insert((chat, path));
                }
            }
            EditSource::Clipboard => {
                self.pending_clipboard_images.remove(&chat);
                self.edited_temps.insert(path.clone());
                self.pending_attachments
                    .entry(chat.clone())
                    .or_default()
                    .push(path.clone());
                if hd {
                    self.hd_attachments.insert((chat, path));
                }
            }
        }
        self.sync_composer_view();
    }

    /// Deletes an editor-created file and forgets it.
    pub(super) fn delete_edited_temp(&mut self, path: &std::path::Path) {
        if self.edited_temps.remove(path) {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Opens the trim dialog for a staged video, probing it first when
    /// its info has not arrived yet.
    fn show_video_trim_for(
        &mut self,
        sender: &ComponentSender<Self>,
        chat: String,
        path: std::path::PathBuf,
    ) {
        let parent = self.window.clone();
        let drafts_dir = self.active_dirs.status_drafts_dir();
        let hd = self.send_hd.contains(&chat)
            || self.hd_attachments.contains(&(chat.clone(), path.clone()));
        let current = self.video_cuts.get(&(chat.clone(), path.clone())).cloned();
        let stickers = self.editor_stickers();
        let open: Rc<dyn Fn(Option<StagedVideoInfo>)> = {
            let sender = sender.clone();
            let parent = parent.clone();
            let open_chat = chat.clone();
            let open_path = path.clone();
            let open_stickers = stickers.clone();
            let open_drafts = drafts_dir.clone();
            Rc::new(move |info| {
                let Some(info) = info else {
                    show_toast(&parent, &gettext("The video could not be read"));
                    return;
                };
                sender.input(Input::VideoInfoArrived {
                    chat: open_chat.clone(),
                    path: open_path.clone(),
                    info: info.clone(),
                });
                let done: Rc<dyn Fn(Option<crate::backend::VideoTrim>, bool)> = {
                    let sender = sender.clone();
                    let chat = open_chat.clone();
                    let path = open_path.clone();
                    Rc::new(move |cut, edited_hd| {
                        sender.input(Input::VideoEdited {
                            chat: chat.clone(),
                            path: path.clone(),
                            cut,
                            hd: edited_hd,
                        });
                    })
                };
                show_video_trim(
                    &parent,
                    open_path.clone(),
                    info,
                    current.clone(),
                    hd,
                    VideoTrimContext {
                        stickers: open_stickers.clone(),
                        drafts_dir: open_drafts.clone(),
                    },
                    done,
                );
            })
        };
        if let Some(info) = self
            .staged_video_info
            .get(&(chat.clone(), path.clone()))
            .cloned()
        {
            open(Some(info));
        } else {
            probe_video(&path, &drafts_dir, open);
        }
    }

    /// Stores probed video info when its file is still staged; a poster
    /// that arrives late is deleted with its stage.
    pub(super) fn apply_video_info(
        &mut self,
        chat: String,
        path: std::path::PathBuf,
        info: StagedVideoInfo,
    ) {
        let Some(paths) = self.pending_attachments.get(&chat) else {
            if let Some(poster) = &info.poster {
                let _ = std::fs::remove_file(poster);
            }
            return;
        };
        if !paths.contains(&path) {
            if let Some(poster) = &info.poster {
                let _ = std::fs::remove_file(poster);
            }
            return;
        }
        if let Some(poster) = &info.poster {
            self.edited_temps.insert(poster.clone());
        }
        self.staged_video_info.insert((chat, path), info);
        self.sync_composer_view();
    }

    /// Applies a trim choice and the per-file HD choice for a staged video.
    pub(super) fn apply_video_edit(
        &mut self,
        chat: String,
        path: std::path::PathBuf,
        cut: Option<crate::backend::VideoTrim>,
        hd: bool,
    ) {
        match cut {
            Some(trim) => {
                self.video_cuts.insert((chat.clone(), path.clone()), trim);
            }
            None => {
                self.video_cuts.remove(&(chat.clone(), path.clone()));
            }
        }
        if hd {
            self.hd_attachments.insert((chat, path));
        } else {
            self.hd_attachments.remove(&(chat, path));
        }
        self.sync_composer_view();
    }

    /// Sticker files offered inside the editor, newest sources first.
    fn editor_stickers(&self) -> Vec<std::path::PathBuf> {
        let mut stickers: Vec<std::path::PathBuf> = Vec::new();
        for path in self
            .recent_stickers
            .iter()
            .chain(&self.favorite_stickers)
            .chain(&self.phone_favorite_stickers)
        {
            if path.exists() && !stickers.contains(path) {
                stickers.push(path.clone());
            }
        }
        stickers
    }
}

/// Size, duration and poster for a staged video, probed off the UI thread.
#[derive(Clone, Debug)]
pub struct StagedVideoInfo {
    pub size: u64,
    pub duration: Option<f64>,
    pub poster: Option<std::path::PathBuf>,
}

/// Extra editor inputs for the trim dialog, kept together so its
/// signature stays readable.
pub(super) struct VideoTrimContext {
    pub(super) stickers: Vec<std::path::PathBuf>,
    pub(super) drafts_dir: std::path::PathBuf,
}

/// Clamps a trim range to the clip, keeping at least a moment of video.
fn clamp_trim(start: f64, end: f64, duration: f64) -> (f64, f64) {
    if duration <= 0.0 {
        return (0.0, 0.0);
    }
    let start = start.clamp(0.0, duration);
    let end = end.clamp(start + 0.05, duration.max(start + 0.05));
    (start, end)
}

fn estimate_bytes(seconds: f64, hd: bool) -> String {
    let kbits = if hd { 4000.0 } else { 1500.0 };
    let bytes = (seconds * (kbits * 1000.0 / 8.0 + 16_000.0)) as u64;
    gettext("approx. {size}").replace("{size}", &crate::util::bytes(bytes))
}

/// Probes a video's size, duration and first frame off the UI thread and
/// reports them on the main thread. The poster is kept as a JPEG in the
/// drafts folder; the caller registers it with the staged file's temps.
pub(super) fn probe_video(
    path: &std::path::Path,
    drafts_dir: &std::path::Path,
    done: Rc<dyn Fn(Option<StagedVideoInfo>)>,
) {
    let (sender, receiver) = async_channel::bounded(1);
    let probe_path = path.to_path_buf();
    let poster_dir = drafts_dir.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("zaptide-video-probe".into())
        .spawn(move || {
            let size = std::fs::metadata(&probe_path)
                .map(|meta| meta.len())
                .unwrap_or(0);
            let duration = crate::video_probe::duration_seconds(&probe_path);
            let poster = crate::video_probe::poster(&probe_path).and_then(|picture| {
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_millis();
                let counter = EDIT_COUNTER.fetch_add(1, Ordering::Relaxed);
                std::fs::create_dir_all(&poster_dir).ok()?;
                let dest = poster_dir.join(format!("poster-{stamp}-{counter}.jpg"));
                image::DynamicImage::ImageRgba8(picture)
                    .thumbnail(480, 480)
                    .save_with_format(&dest, image::ImageFormat::Jpeg)
                    .ok()?;
                Some(dest)
            });
            let _ = sender.send_blocking(Some(StagedVideoInfo {
                size,
                duration,
                poster,
            }));
        });
    if spawned.is_err() {
        done(None);
        return;
    }
    glib::spawn_future_local(async move {
        let info = receiver.recv().await.ok().flatten();
        done(info);
    });
}

/// Kicks off a probe for a freshly staged video and reports its info back
/// as an app input, so the card can show its poster and length.
pub(super) fn probe_staged_video(
    application: &NativeApplication,
    sender: &ComponentSender<NativeApplication>,
    chat: String,
    path: std::path::PathBuf,
) {
    let drafts_dir = application.active_dirs.status_drafts_dir();
    let sender = sender.clone();
    let done_path = path.clone();
    probe_video(
        &path,
        &drafts_dir,
        Rc::new(move |info| {
            if let Some(info) = info {
                sender.input(Input::VideoInfoArrived {
                    chat: chat.clone(),
                    path: done_path.clone(),
                    info,
                });
            }
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_trim_keeps_a_valid_range_inside_the_clip() {
        assert_eq!(clamp_trim(-1.0, 99.0, 10.0), (0.0, 10.0));
        assert_eq!(clamp_trim(5.0, 3.0, 10.0).0, 5.0);
        assert!(clamp_trim(5.0, 3.0, 10.0).1 > 5.0);
        assert_eq!(clamp_trim(9.9, 10.0, 10.0), (9.9, 10.0));
        assert_eq!(clamp_trim(1.0, 2.0, 0.0), (0.0, 0.0));
    }

    #[test]
    fn estimate_grows_with_duration_and_hd() {
        assert!(estimate_bytes(10.0, false).contains("MB"));
        let standard = estimate_bytes(10.0, false);
        let hd = estimate_bytes(10.0, true);
        assert_ne!(standard, hd);
    }
}
