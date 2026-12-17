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
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Where an edit started from, so its result replaces the right stage.
#[derive(Clone, Debug)]
pub(super) enum EditSource {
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

    let cancel = gtk::Button::builder()
        .label(gettext("Cancel"))
        .css_classes(["pill"])
        .build();
    let confirm = gtk::Button::builder()
        .label(gettext("Use photo"))
        .css_classes(["pill", "suggested-action"])
        .build();
    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    footer.append(&hd_toggle);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    footer.append(&spacer);
    footer.append(&cancel);
    footer.append(&confirm);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.append(editor.widget());
    content.append(&footer);

    let dialog = adw::Dialog::builder()
        .title(gettext("Edit photo"))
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
        let (editor, dialog, parent) = (Rc::clone(&editor), dialog.clone(), parent.clone());
        let hd_toggle = hd_toggle.clone();
        let drafts_dir = drafts_dir.clone();
        let on_done = Rc::clone(&on_done);
        move |_| {
            let Some(rendered) = editor.render() else {
                show_toast(&parent, &gettext("The photo could not be prepared"));
                return;
            };
            let Some(dest) = edited_png_path(&drafts_dir) else {
                show_toast(&parent, &gettext("The photo could not be prepared"));
                return;
            };
            let hd = hd_toggle.is_active();
            let (sender, receiver) = async_channel::bounded(1);
            let target = dest.clone();
            let spawned = std::thread::Builder::new()
                .name("zaptide-photo-export".into())
                .spawn(move || {
                    let _ = sender.send_blocking(rendered.save_to_png(&target).is_ok());
                });
            if spawned.is_err() {
                let _ = std::fs::remove_file(&dest);
                show_toast(&parent, &gettext("The photo could not be prepared"));
                return;
            }
            let (dialog, parent) = (dialog.clone(), parent.clone());
            let on_done = Rc::clone(&on_done);
            glib::spawn_future_local(async move {
                let saved = receiver.recv().await.unwrap_or(false);
                if saved {
                    on_done(Some(dest), hd);
                    dialog.close();
                } else {
                    let _ = std::fs::remove_file(&dest);
                    show_toast(&parent, &gettext("The photo could not be prepared"));
                }
            });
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
