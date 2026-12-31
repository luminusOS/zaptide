//! Status tab and viewer control: opening, closing, snapshots, and toasts.

use super::Input;
use super::status_viewer::{StatusViewer, StatusViewerActions};
use crate::backend::{Command, StatusOp};
use crate::i18n::gettext;
use gtk::prelude::*;
use gtk4 as gtk;

/// Applies saved and removed contacts to a copy of the address book.
pub(super) fn apply_address_book(
    book: &mut std::collections::HashSet<String>,
    changes: Vec<(String, bool)>,
) {
    for (id, saved) in changes {
        if saved {
            book.insert(id);
        } else {
            book.remove(&id);
        }
    }
}

impl super::NativeApplication {
    /// Shows the Updates tab instead of chats or calls.
    pub(super) fn show_status_tab(&mut self, on: bool) {
        self.close_status_viewer();
        self.close_media_viewer();
        let mut targets = self.chat_targets.borrow_mut();
        targets.switch_tab(&mut self.status_ui.tab, on);
        if on {
            targets.switch_tab(&mut self.calls.tab, false);
        }
        drop(targets);
        if on {
            self.sidebar_visible = true;
            self.sync_updates_channels();
            // The list may be stale after snapshots that arrived while the
            // tab or the viewer hid it.
            self.status_ui.rebuild(&self.avatars);
        }
        self.sync_sidebar();
    }

    /// Opens the thread viewer for one status sender and remembers the list
    /// order from there, so finishing a thread continues down the row.
    pub(super) fn open_status(&mut self, sender: String) {
        let Some(position) = self
            .status_threads
            .iter()
            .position(|thread| thread.sender == sender)
        else {
            return;
        };
        self.status_playback = self
            .status_threads
            .iter()
            .skip(position)
            .map(|thread| thread.sender.clone())
            .collect();
        self.open_status_viewer(sender);
    }

    fn open_status_viewer(&mut self, sender: String) {
        let Some(thread) = self
            .status_threads
            .iter()
            .find(|thread| thread.sender == sender)
            .cloned()
        else {
            return;
        };
        self.close_media_viewer();
        let input = self.pointer_sender.clone();
        let viewer = StatusViewer::new(
            &thread,
            StatusViewerActions {
                on_close: {
                    let input = input.clone();
                    Box::new(move || input.input(Input::CloseStatusViewer))
                },
                on_finished: {
                    let input = input.clone();
                    Box::new(move || input.input(Input::NextStatusThread))
                },
                on_previous: {
                    let input = input.clone();
                    Box::new(move || input.input(Input::PreviousStatusThread))
                },
                on_react: {
                    let input = input.clone();
                    Box::new(move |sender, id, emoji| {
                        input.input(Input::ReactStatus { sender, id, emoji })
                    })
                },
                on_reply: {
                    let input = input.clone();
                    Box::new(move |sender, id, text| {
                        input.input(Input::ReplyStatus { sender, id, text })
                    })
                },
                on_viewed: {
                    let input = input.clone();
                    Box::new(move |sender, id| input.input(Input::MarkStatusViewed { sender, id }))
                },
                on_download: {
                    let input = input.clone();
                    Box::new(move |sender, id| input.input(Input::FetchStatusMedia { sender, id }))
                },
                on_delete: {
                    let input = input.clone();
                    Box::new(move |sender, id| input.input(Input::DeleteStatus { sender, id }))
                },
                on_mute: {
                    let input = input.clone();
                    Box::new(move |sender, muted| input.input(Input::MuteStatus { sender, muted }))
                },
                on_open_chat: {
                    let input = input.clone();
                    Box::new(move |sender| input.input(Input::OpenChatId(sender)))
                },
            },
        );
        viewer.set_avatar(
            self.avatars
                .get(&thread.sender)
                .map(std::path::PathBuf::as_path),
        );
        while let Some(child) = self.status_viewer_host.first_child() {
            self.status_viewer_host.remove(&child);
        }
        self.status_viewer_host.append(&viewer.widget);
        // The page only becomes visible after this update; focus it then so
        // the arrow keys step through the thread.
        let focus = std::rc::Rc::clone(&viewer);
        gtk::glib::idle_add_local_once(move || focus.focus());
        self.status_viewer = Some(viewer);
        self.sidebar_visible = false;
    }

    /// Goes back to the sender above the open one; stays on the first.
    pub(super) fn previous_status_thread(&mut self) {
        let Some(current) = self
            .status_viewer
            .clone()
            .map(|viewer| viewer.sender().to_owned())
        else {
            return;
        };
        let now = crate::util::now();
        let Some(position) = self
            .status_threads
            .iter()
            .position(|thread| thread.sender == current)
        else {
            return;
        };
        let previous = self.status_threads[..position]
            .iter()
            .rev()
            .find(|thread| thread.items.iter().any(|item| !item.is_expired(now)))
            .map(|thread| thread.sender.clone());
        if let Some(sender) = previous {
            self.status_playback = self
                .status_threads
                .iter()
                .skip_while(|thread| thread.sender != sender)
                .map(|thread| thread.sender.clone())
                .collect();
            self.open_status_viewer(sender);
        }
    }

    /// Advances to the next sender in the playback order, or closes at the last.
    pub(super) fn next_status_thread(&mut self) {
        let Some(current) = self
            .status_viewer
            .clone()
            .map(|viewer| viewer.sender().to_owned())
        else {
            return;
        };
        let now = crate::util::now();
        let position = self
            .status_playback
            .iter()
            .position(|sender| *sender == current)
            .unwrap_or(0);
        let next_sender = self
            .status_playback
            .iter()
            .skip(position + 1)
            .find_map(|sender| {
                self.status_threads
                    .iter()
                    .find(|thread| {
                        &thread.sender == sender
                            && thread.items.iter().any(|item| !item.is_expired(now))
                    })
                    .map(|thread| thread.sender.clone())
            });
        if let Some(sender) = next_sender {
            self.open_status_viewer(sender);
        } else {
            self.close_status_viewer();
        }
    }

    /// Closes the status viewer and returns to the conversation.
    pub(super) fn close_status_viewer(&mut self) {
        let Some(viewer) = self.status_viewer.take() else {
            return;
        };
        // Stops the timer and the video before the widgets go away; nothing
        // else may keep a closed viewer playing.
        viewer.close();
        while let Some(child) = self.status_viewer_host.first_child() {
            self.status_viewer_host.remove(&child);
        }
        self.status_playback.clear();
        if self.status_ui.tab {
            self.sidebar_visible = true;
            self.status_ui.rebuild(&self.avatars);
        }
        self.sync_sidebar();
    }

    /// Opens the dialog for posting a status update.
    pub(super) fn new_status(&mut self) {
        self.open_status_composer(false);
    }

    /// Opens the status composer directly on the photo or video page.
    pub(super) fn new_status_media(&mut self) {
        self.open_status_composer(true);
    }

    fn open_status_composer(&mut self, start_with_media: bool) {
        let input = self.pointer_sender.clone();
        // The lists offer address book contacts, plus whoever is already on one so
        // they can be taken off.
        let privacy = self.status_privacy.clone();
        let mut contacts: Vec<(String, String)> = self
            .contacts
            .values()
            .filter(|contact| {
                self.address_book.contains(&contact.id)
                    || privacy.except.contains(&contact.id)
                    || privacy.only.contains(&contact.id)
            })
            .map(|contact| {
                let name = contact.display_name().map_or_else(
                    || contact.id.split('@').next().unwrap_or_default().to_owned(),
                    str::to_owned,
                );
                (contact.id.clone(), name)
            })
            .collect();
        contacts.sort_by_key(|(_, name)| name.to_lowercase());
        // Stickers that carry a sound cannot be placed on a photo.
        let mut stickers: Vec<std::path::PathBuf> = Vec::new();
        for path in self.recent_stickers.iter().chain(&self.favorite_stickers) {
            if !stickers.contains(path)
                && super::sticker_picker::picker_sound_sidecar(path).is_none()
            {
                stickers.push(path.clone());
            }
        }
        // The updates behind the dialog stand still while it is open.
        let held = self
            .status_viewer
            .as_ref()
            .filter(|viewer| !viewer.is_paused())
            .map(std::rc::Rc::downgrade);
        if let Some(viewer) = held.as_ref().and_then(std::rc::Weak::upgrade) {
            viewer.set_paused(true);
        }
        let on_privacy = {
            let input = input.clone();
            Box::new(move |privacy: crate::model::status::StatusPrivacy| {
                input.input(Input::SetStatusPrivacy(privacy))
            })
        };
        let context = super::status_composer::ComposerContext {
            contacts,
            stickers,
            privacy,
            on_privacy,
            drafts_dir: self.active_dirs.status_drafts_dir(),
            start_with_media,
            on_closed: Box::new(move || {
                if let Some(viewer) = held.as_ref().and_then(std::rc::Weak::upgrade) {
                    viewer.set_paused(false);
                }
            }),
        };
        super::status_composer::show_status_composer(&self.window, context, move |post| {
            input.input(Input::PostStatus(post))
        });
    }

    /// Stores a fresh snapshot and refreshes the list and the open viewer.
    pub(super) fn statuses_loaded(&mut self, threads: Vec<crate::model::status::StatusThread>) {
        if self.status_threads == threads {
            return;
        }
        self.apply_statuses(threads);
    }

    /// Puts another account's snapshot on screen. The previous account's
    /// viewer, playback order and requests must not outlive the switch, and
    /// an empty snapshot still has to repaint the list.
    pub(super) fn reset_statuses(&mut self, threads: Vec<crate::model::status::StatusThread>) {
        self.close_status_viewer();
        self.status_avatar_asked.clear();
        self.status_downloads.clear();
        self.status_playback.clear();
        self.apply_statuses(threads);
    }

    fn apply_statuses(&mut self, threads: Vec<crate::model::status::StatusThread>) {
        if threads.is_empty() {
            self.status_avatar_asked.clear();
            self.status_downloads.clear();
        }
        self.status_threads = threads;
        // The tab badge and the empty state read this copy, so it is kept
        // current even while the list itself is hidden.
        self.status_ui.set_threads(self.status_threads.clone());
        // The list is hidden while the viewer plays and while another tab is
        // open; rebuilding it there only costs frames.
        if self.status_ui.tab && self.status_viewer.is_none() {
            self.status_ui.rebuild(&self.avatars);
        }
        self.sync_sidebar();
        if let Some(viewer) = self.status_viewer.clone() {
            if let Some(thread) = self
                .status_threads
                .iter()
                .find(|thread| thread.sender == viewer.sender())
            {
                viewer.sync(thread);
            } else {
                self.close_status_viewer();
            }
        }
        let missing: Vec<String> = self
            .status_threads
            .iter()
            .filter(|thread| {
                !self.avatars.contains_key(&thread.sender)
                    && !self.status_avatar_asked.contains(&thread.sender)
            })
            .map(|thread| thread.sender.clone())
            .collect();
        for sender in missing {
            self.status_avatar_asked.insert(sender.clone());
            self.request_avatar(&sender);
        }
    }

    /// Repaints one status or channel row when its picture arrives.
    pub(super) fn refresh_status_avatars(&mut self, sender: &str) {
        self.status_ui.avatar_loaded(sender, &self.avatars);
        if let Some(viewer) = self.status_viewer.clone()
            && viewer.sender() == sender
        {
            viewer.set_avatar(self.avatars.get(sender).map(std::path::PathBuf::as_path));
        }
    }

    /// Files downloaded status media into the open thread and viewer.
    pub(super) fn status_media_ready(
        &mut self,
        sender: String,
        id: String,
        result: Result<std::path::PathBuf, crate::backend::DownloadFailure>,
    ) {
        self.status_downloads.remove(&(sender.clone(), id.clone()));
        match result {
            Ok(path) => {
                // Build the new snapshot from a copy. Mutating the stored list
                // first would make `statuses_loaded` see an equal snapshot and
                // skip the viewer sync, which re-requested the same file in a
                // loop.
                let mut threads = self.status_threads.clone();
                if let Some(thread) = threads.iter_mut().find(|thread| thread.sender == sender)
                    && let Some(item) = thread.items.iter_mut().find(|item| item.id == id)
                    && let Some(media) = item.content.media_mut()
                {
                    media.path = Some(path);
                }
                self.statuses_loaded(threads);
            }
            Err(failure) => {
                self.toast(&match failure {
                    crate::backend::DownloadFailure::Expired => {
                        gettext("WhatsApp no longer holds this status file")
                    }
                    crate::backend::DownloadFailure::Other(_) => {
                        gettext("The status could not be downloaded")
                    }
                });
                // Stop the viewer waiting for a file that is not coming.
                if let Some(viewer) = self.status_viewer.clone()
                    && viewer.sender() == sender
                {
                    viewer.media_unavailable(&id);
                }
            }
        }
    }

    /// Reports a finished status round trip.
    pub(super) fn status_finished(&mut self, op: StatusOp, success: bool) {
        if !success {
            return;
        }
        match op {
            StatusOp::Posted => self.toast(&gettext("Status posted")),
            StatusOp::Revoked => self.toast(&gettext("Status deleted")),
            StatusOp::Reacted | StatusOp::Replied | StatusOp::Muted | StatusOp::Viewed => {}
        }
    }

    /// Sends one status command to the worker.
    fn send_status(&self, command: Command) {
        if let Some(backend) = &self.backend {
            backend.send(command);
        }
    }

    /// Marks one update viewed, telling its sender unless read receipts are
    /// off.
    pub(super) fn mark_status_viewed(&self, sender: String, id: String) {
        self.send_status(Command::MarkStatusViewed {
            sender,
            id,
            receipts: self.settings.send_read_receipts && !self.account_receipts_off,
        });
    }

    /// Remembers the audience for the next updates.
    pub(super) fn set_status_privacy(&mut self, privacy: crate::model::status::StatusPrivacy) {
        self.status_privacy = privacy.clone();
        self.send_status(Command::SetStatusPrivacy(privacy));
    }

    /// Fetches a status photo or video into the media cache, once.
    pub(super) fn fetch_status_media(&mut self, sender: String, id: String) {
        if !self.status_downloads.insert((sender.clone(), id.clone())) {
            return;
        }
        self.send_status(Command::DownloadStatus { sender, id });
    }

    /// Reacts to a status update with one emoji.
    pub(super) fn react_status(&self, sender: String, id: String, emoji: String) {
        self.send_status(Command::ReactStatus { sender, id, emoji });
    }

    /// Replies to a status update with text in the sender's chat.
    pub(super) fn reply_status(&self, sender: String, id: String, text: String) {
        self.send_status(Command::ReplyStatus { sender, id, text });
    }

    /// Mutes or unmutes a sender's status updates across devices.
    pub(super) fn mute_status(&self, sender: String, muted: bool) {
        self.send_status(Command::MuteStatus { sender, muted });
    }

    /// Confirms deleting one of our status updates, then revokes it.
    pub(super) fn delete_status(&mut self, id: String) {
        let sender = self.pointer_sender.clone();
        super::dialogs::show_status_deletion_confirmation(&self.window, move || {
            sender.input(Input::RevokeStatus { id: id.clone() });
        });
    }

    /// Revokes one of our posted status updates for everyone.
    pub(super) fn revoke_status(&self, id: String) {
        self.send_status(Command::RevokeStatus { id });
    }

    /// Posts a status update from the composer dialog.
    pub(super) fn post_status(&self, post: super::StatusPost) {
        use super::StatusPost;
        match post {
            StatusPost::Text {
                text,
                background,
                audience,
            } => {
                self.send_status(Command::SendStatusText {
                    text,
                    background,
                    audience,
                });
            }
            StatusPost::Media {
                path,
                caption,
                video,
                audience,
            } => {
                if video {
                    self.send_status(Command::SendStatusVideo {
                        path,
                        caption,
                        audience,
                    });
                } else {
                    self.send_status(Command::SendStatusImage {
                        path,
                        caption,
                        audience,
                    });
                }
            }
        }
    }
}
