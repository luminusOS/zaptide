//! Following, creating and managing WhatsApp channels from the Updates tab.

use super::*;
use crate::backend::{ChannelEdit, PictureEdit};
use crate::i18n::gettext;
use std::{cell::RefCell, rc::Rc};

#[derive(Default)]
pub(super) struct ChannelUi {
    /// The latest invite lookup; older answers are ignored.
    invite_request: u64,
    menu: Option<gtk::PopoverMenu>,
}

impl ChannelUi {
    pub(super) fn reset(&mut self) {
        self.invite_request = self.invite_request.wrapping_add(1);
        if let Some(menu) = self.menu.take() {
            menu.popdown();
            menu.unparent();
        }
    }
}

/// The public link of a channel, when the server shared its invite code.
fn channel_link(chat: &crate::model::Chat) -> Option<String> {
    let code = chat.channel.as_ref()?.invite_code.as_deref()?;
    Some(format!("https://whatsapp.com/channel/{code}"))
}

/// "Channel" followed by the follower count when known.
pub(super) fn channel_summary(chat: &crate::model::Chat) -> String {
    match chat
        .channel
        .as_ref()
        .filter(|channel| channel.subscriber_count > 0)
    {
        Some(channel) => gettext("Channel · {followers}").replace(
            "{followers}",
            &super::status::format_follower_count(channel.subscriber_count),
        ),
        None => gettext("Channel"),
    }
}

impl NativeApplication {
    /// A channel previewed from a link, before following it.
    pub(super) fn previewing_channel(&self) -> bool {
        self.message_selection.is_none()
            && self
                .selected_chat()
                .is_some_and(|chat| chat.is_channel() && !chat.is_following_channel())
    }

    /// Whether the open channel hides the composer: followers only read.
    pub(super) fn channel_read_only(&self) -> bool {
        self.selected_chat()
            .is_some_and(|chat| chat.is_channel() && !chat.can_send())
    }

    pub(super) fn follow_open_channel(&mut self) {
        if self.previewing_channel()
            && let Some(chat) = self.open_chat.active_chat.clone()
        {
            self.follow_channel(chat);
        }
    }

    /// Opens a channel from the Updates tab, which stays on screen.
    pub(super) fn show_channel(&mut self, chat: String) {
        if !self.status_ui.tab {
            self.show_status_tab(true);
        }
        self.open_channel(chat);
    }

    pub(super) fn show_follow_channel(&mut self, sender: &AppSender) {
        let entry = gtk::Entry::builder()
            .activates_default(true)
            .placeholder_text("https://whatsapp.com/channel/…")
            .build();
        entry.update_property(&[gtk::accessible::Property::Label(&gettext("Channel link"))]);
        let dialog = adw::AlertDialog::new(
            Some(&gettext("Follow Channel")),
            Some(&gettext("Paste the link someone shared with you.")),
        );
        dialog.set_extra_child(Some(&entry));
        dialog.add_responses(&[
            ("cancel", &gettext("Cancel")),
            ("open", &gettext("Open Channel")),
        ]);
        dialog.set_response_appearance("open", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("open"));
        dialog.set_close_response("cancel");
        dialog.set_response_enabled("open", false);
        entry.connect_changed({
            let dialog = dialog.downgrade();
            move |entry| {
                if let Some(dialog) = dialog.upgrade() {
                    let valid =
                        crate::backend::extract_channel_invite_code(&entry.text()).is_some();
                    dialog.set_response_enabled("open", valid);
                }
            }
        });
        let sender = sender.clone();
        dialog.connect_response(None, move |_, response| {
            if response == "open" {
                sender.input(Input::PreviewChannelInvite(entry.text().to_string()));
            }
        });
        dialog.present(Some(&self.window));
    }

    pub(super) fn preview_channel_invite(&mut self, invite: String) {
        let Some(backend) = &self.backend else {
            return;
        };
        self.channel_ui.invite_request = self.channel_ui.invite_request.wrapping_add(1);
        backend.send(crate::backend::Command::PreviewChannelInvite {
            invite,
            request: self.channel_ui.invite_request,
        });
        self.status = gettext("Looking up the channel");
    }

    pub(super) fn channel_invite_previewed(
        &mut self,
        request: u64,
        result: Result<Box<crate::model::Chat>, String>,
    ) {
        if request != self.channel_ui.invite_request {
            return;
        }
        match result {
            Ok(chat) => {
                self.status.clear();
                self.show_channel(chat.id);
            }
            Err(error) => {
                let text = if error.contains("Not connected") {
                    gettext("Not connected to WhatsApp")
                } else if error.contains("not found") || error.contains("valid") {
                    gettext("Channel not found. Check the link and try again.")
                } else {
                    gettext("The channel could not be loaded. Try again later.")
                };
                self.status = text.clone();
                self.toast(&text);
            }
        }
    }

    pub(super) fn follow_channel(&mut self, chat: String) {
        if let Some(backend) = &self.backend {
            backend.send(crate::backend::Command::FollowChannel { chat });
            self.status = gettext("Following channel");
        }
    }

    pub(super) fn set_channel_muted(&mut self, chat: String, muted: bool) {
        if let Some(backend) = &self.backend {
            backend.send(crate::backend::Command::SetMuted(chat, muted.then_some(0)));
        }
    }

    pub(super) fn confirm_unfollow_channel(&mut self, chat: String, sender: &AppSender) {
        let Some(known) = self.chat_snapshots.iter().find(|known| known.id == chat) else {
            return;
        };
        let dialog = adw::AlertDialog::new(
            Some(&gettext("Unfollow “{name}”?").replace("{name}", &known.name)),
            Some(&gettext(
                "Its updates will no longer appear here. You can follow it again from its link.",
            )),
        );
        dialog.add_responses(&[
            ("cancel", &gettext("Cancel")),
            ("unfollow", &gettext("Unfollow")),
        ]);
        dialog.set_response_appearance("unfollow", adw::ResponseAppearance::Destructive);
        dialog.set_close_response("cancel");
        let sender = sender.clone();
        dialog.connect_response(None, move |_, response| {
            if response == "unfollow" {
                sender.input(Input::UnfollowChannel(chat.clone()));
            }
        });
        dialog.present(Some(&self.window));
    }

    pub(super) fn unfollow_channel(&mut self, chat: String) {
        if let Some(backend) = &self.backend {
            backend.send(crate::backend::Command::UnfollowChannel { chat });
        }
    }

    pub(super) fn confirm_delete_channel(&mut self, chat: String, sender: &AppSender) {
        let Some(known) = self.chat_snapshots.iter().find(|known| known.id == chat) else {
            return;
        };
        let dialog = adw::AlertDialog::new(
            Some(&gettext("Delete “{name}”?").replace("{name}", &known.name)),
            Some(&gettext(
                "The channel and its updates will be deleted for all followers. This cannot be undone.",
            )),
        );
        dialog.add_responses(&[
            ("cancel", &gettext("Cancel")),
            ("delete", &gettext("Delete Channel")),
        ]);
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        dialog.set_close_response("cancel");
        let sender = sender.clone();
        dialog.connect_response(None, move |_, response| {
            if response == "delete" {
                sender.input(Input::DeleteChannel(chat.clone()));
            }
        });
        dialog.present(Some(&self.window));
    }

    pub(super) fn delete_channel(&mut self, chat: String) {
        if let Some(backend) = &self.backend {
            backend.send(crate::backend::Command::DeleteChannel { chat });
        }
    }

    /// Creates a channel when `chat` is `None`, otherwise edits it.
    pub(super) fn show_channel_editor(&mut self, chat: Option<String>, sender: &AppSender) {
        let known = chat
            .as_deref()
            .and_then(|id| self.chat_snapshots.iter().find(|known| known.id == id))
            .cloned();
        if chat.is_some() && known.as_ref().is_none_or(|known| !known.can_send()) {
            return;
        }
        let picture = known
            .as_ref()
            .and_then(|known| self.avatars.get(&known.id))
            .cloned();
        self.close_chat_info();
        present_channel_editor(&self.window, known.as_deref(), picture, sender);
    }

    pub(super) fn submit_channel(&mut self, chat: Option<String>, edit: ChannelEdit) {
        let Some(backend) = &self.backend else {
            return;
        };
        match chat {
            None => {
                let Some(name) = edit.name else {
                    return;
                };
                backend.send(crate::backend::Command::CreateChannel {
                    name,
                    description: edit.description.filter(|text| !text.trim().is_empty()),
                    picture: match edit.picture {
                        PictureEdit::Set(path) => Some(path),
                        PictureEdit::Keep | PictureEdit::Remove => None,
                    },
                });
                self.status = gettext("Creating channel");
            }
            Some(chat) => {
                backend.send(crate::backend::Command::UpdateChannel { chat, edit });
                self.status = gettext("Saving channel");
            }
        }
    }

    pub(super) fn channel_feedback(&mut self, error: Option<String>, success: String) {
        self.status = match error {
            Some(error) => sanitized_error_feedback(&error),
            None => success,
        };
        self.toast(&self.status);
    }

    pub(super) fn channel_created(&mut self, result: Result<String, String>) {
        self.channel_feedback(result.as_ref().err().cloned(), gettext("Channel created"));
        if let Ok(chat) = result {
            self.show_channel(chat);
        }
    }

    /// The context menu of a channel row in the Updates tab.
    pub(super) fn show_channel_menu(&mut self, chat: String, x: f64, y: f64, sender: &AppSender) {
        let Some(known) = self
            .chat_snapshots
            .iter()
            .find(|known| known.id == chat)
            .cloned()
        else {
            return;
        };
        if let Some(menu) = self.channel_ui.menu.take() {
            menu.unparent();
        }
        let muted = known.muted(crate::util::now());
        let model = gtk::gio::Menu::new();
        let section = gtk::gio::Menu::new();
        section.append(Some(&gettext("_Channel Info")), Some("channel.info"));
        model.append_section(None, &section);
        let section = gtk::gio::Menu::new();
        section.append(
            Some(&if known.pinned {
                gettext("Un_pin Channel")
            } else {
                gettext("_Pin Channel")
            }),
            Some("channel.pin"),
        );
        section.append(
            Some(&if muted {
                gettext("_Unmute Notifications")
            } else {
                gettext("_Mute Notifications")
            }),
            Some("channel.mute"),
        );
        model.append_section(None, &section);
        let section = gtk::gio::Menu::new();
        if known.is_channel_owner() {
            section.append(Some(&gettext("_Delete Channel…")), Some("channel.delete"));
        } else {
            section.append(Some(&gettext("_Unfollow…")), Some("channel.unfollow"));
        }
        model.append_section(None, &section);

        let actions = gtk::gio::SimpleActionGroup::new();
        let add = |name: &str, input: Input| {
            let action = gtk::gio::SimpleAction::new(name, None);
            let sender = sender.clone();
            let input = RefCell::new(Some(input));
            action.connect_activate(move |_, _| {
                if let Some(input) = input.borrow_mut().take() {
                    sender.input(input);
                }
            });
            actions.add_action(&action);
        };
        add("info", Input::ShowChannelInfo(chat.clone()));
        add("pin", Input::SetChannelPinned(chat.clone(), !known.pinned));
        add("mute", Input::SetChannelMuted(chat.clone(), !muted));
        if known.is_channel_owner() {
            add("delete", Input::ConfirmDeleteChannel(chat.clone()));
        } else {
            add("unfollow", Input::ConfirmUnfollowChannel(chat.clone()));
        }

        let menu = gtk::PopoverMenu::from_model(Some(&model));
        menu.insert_action_group("channel", Some(&actions));
        menu.set_parent(&self.status_ui.list);
        menu.set_has_arrow(false);
        menu.set_halign(gtk::Align::Start);
        menu.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        crate::native_popover::fit_menu(&menu);
        menu.popup();
        self.channel_ui.menu = Some(menu);
    }

    pub(super) fn show_channel_info(&mut self, chat: String, sender: &AppSender) {
        let Some(known) = self
            .chat_snapshots
            .iter()
            .find(|known| known.id == chat)
            .cloned()
        else {
            return;
        };
        self.close_chat_info();
        let picture = self.avatars.get(&chat).map(std::path::PathBuf::as_path);
        let dialog = present_channel_info(&self.window, &known, picture, sender);
        self.chat_info.track(&dialog);
    }
}

/// Details of a channel, with the actions this account may take on it.
fn present_channel_info(
    parent: &adw::ApplicationWindow,
    chat: &crate::model::Chat,
    picture: Option<&std::path::Path>,
    sender: &AppSender,
) -> adw::Dialog {
    let builder = runtime::ui_builder("channels/info");
    let dialog: adw::Dialog = runtime::ui_object(&builder, "dialog");
    let avatar: adw::Avatar = runtime::ui_object(&builder, "avatar");
    let name: gtk::Label = runtime::ui_object(&builder, "name");
    let verified: gtk::Image = runtime::ui_object(&builder, "verified");
    let summary: gtk::Label = runtime::ui_object(&builder, "summary");
    let description_group: adw::PreferencesGroup =
        runtime::ui_object(&builder, "description_group");
    let description_label: gtk::Label = runtime::ui_object(&builder, "description_label");
    let details_group: adw::PreferencesGroup = runtime::ui_object(&builder, "details_group");
    let actions_group: adw::PreferencesGroup = runtime::ui_object(&builder, "actions_group");

    dialog.set_title(&gettext("Channel Info"));
    avatar.set_text(Some(&chat.name));
    avatar.set_custom_image(
        picture
            .and_then(crate::native_media_widgets::avatar_texture)
            .as_ref(),
    );
    name.set_label(&chat.name);
    if chat
        .channel
        .as_ref()
        .is_some_and(|channel| channel.verified)
    {
        let label = gettext("Verified channel");
        verified.set_tooltip_text(Some(&label));
        verified.update_property(&[gtk::accessible::Property::Label(&label)]);
        verified.set_visible(true);
    }
    summary.set_label(&channel_summary(chat));

    if let Some(description) = chat
        .channel
        .as_ref()
        .and_then(|channel| channel.description.as_deref())
    {
        description_group.set_title(&gettext("Description"));
        description_label.set_label(description);
        description_group.set_visible(true);
    }

    let close_then = |input: Input| {
        let dialog = dialog.downgrade();
        let sender = sender.clone();
        let input = Rc::new(RefCell::new(Some(input)));
        move || {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
            if let Some(input) = input.borrow_mut().take() {
                sender.input(input);
            }
        }
    };

    if let Some(link) = channel_link(chat) {
        let row = adw::ActionRow::builder()
            .title(gettext("Channel link"))
            .subtitle(&link)
            .subtitle_selectable(true)
            .css_classes(["property"])
            .build();
        let copy = gtk::Button::builder()
            .icon_name("edit-copy-symbolic")
            .tooltip_text(gettext("Copy link"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        copy.connect_clicked(move |button| {
            crate::native_portals::NativePortals::write_clipboard_text(&button.clipboard(), &link);
            button.set_icon_name("object-select-symbolic");
        });
        row.add_suffix(&copy);
        details_group.add(&row);
    }
    if chat.is_following_channel() {
        let mute = adw::SwitchRow::builder()
            .title(gettext("Mute notifications"))
            .active(chat.muted(crate::util::now()))
            .build();
        let (sender, id) = (sender.clone(), chat.id.clone());
        mute.connect_active_notify(move |row| {
            sender.input(Input::SetChannelMuted(id.clone(), row.is_active()));
        });
        details_group.add(&mute);
    }

    if !chat.is_following_channel() {
        let follow = adw::ButtonRow::builder()
            .title(gettext("Follow"))
            .css_classes(["suggested-action"])
            .build();
        let then = close_then(Input::FollowChannel(chat.id.clone()));
        follow.connect_activated(move |_| then());
        actions_group.add(&follow);
    }
    if chat.can_send() {
        let edit = adw::ButtonRow::builder()
            .title(gettext("Edit Channel…"))
            .build();
        let then = close_then(Input::ShowEditChannel(chat.id.clone()));
        edit.connect_activated(move |_| then());
        actions_group.add(&edit);
    }
    if chat.is_channel_owner() {
        let delete = adw::ButtonRow::builder()
            .title(gettext("Delete Channel…"))
            .css_classes(["destructive-action"])
            .build();
        let then = close_then(Input::ConfirmDeleteChannel(chat.id.clone()));
        delete.connect_activated(move |_| then());
        actions_group.add(&delete);
    } else if chat.is_following_channel() {
        let unfollow = adw::ButtonRow::builder()
            .title(gettext("Unfollow…"))
            .css_classes(["destructive-action"])
            .build();
        let then = close_then(Input::ConfirmUnfollowChannel(chat.id.clone()));
        unfollow.connect_activated(move |_| then());
        actions_group.add(&unfollow);
    }

    dialog.present(Some(parent));
    dialog
}

/// The form for a new channel or for the name, description and picture of
/// one this account administers.
fn present_channel_editor(
    parent: &adw::ApplicationWindow,
    chat: Option<&crate::model::Chat>,
    picture: Option<std::path::PathBuf>,
    sender: &AppSender,
) {
    let creating = chat.is_none();
    let old_name = chat.map(|chat| chat.name.clone()).unwrap_or_default();
    let old_description = chat
        .and_then(|chat| chat.channel.as_ref())
        .and_then(|channel| channel.description.clone())
        .unwrap_or_default();
    let picture_edit = Rc::new(RefCell::new(PictureEdit::Keep));

    let builder = runtime::ui_builder("channels/editor");
    let dialog: adw::Dialog = runtime::ui_object(&builder, "dialog");
    let page: gtk::Box = runtime::ui_object(&builder, "page");
    let avatar: adw::Avatar = runtime::ui_object(&builder, "avatar");
    let change: gtk::Button = runtime::ui_object(&builder, "change");
    let remove: gtk::Button = runtime::ui_object(&builder, "remove");
    let name: adw::EntryRow = runtime::ui_object(&builder, "name");
    let description: adw::EntryRow = runtime::ui_object(&builder, "description");
    let hint: gtk::Label = runtime::ui_object(&builder, "hint");
    let submit: gtk::Button = runtime::ui_object(&builder, "submit");

    dialog.set_title(&if creating {
        gettext("New Channel")
    } else {
        gettext("Edit Channel")
    });
    avatar.set_text(Some(&old_name));
    avatar.set_custom_image(
        picture
            .as_deref()
            .and_then(crate::native_media_widgets::avatar_texture)
            .as_ref(),
    );
    change.set_label(&gettext("Change Photo…"));
    remove.set_label(&gettext("Remove"));
    remove.set_visible(picture.is_some());
    name.set_title(&gettext("Name"));
    name.set_text(&old_name);
    description.set_title(&gettext("Description"));
    description.set_text(&old_description);
    hint.set_label(&gettext(
        "Anyone can see the name, photo and description of a channel.",
    ));
    submit.set_label(&if creating {
        gettext("Create Channel")
    } else {
        gettext("Save")
    });

    let refresh: Rc<dyn Fn()> = {
        let (name, description, submit, picture_edit) = (
            name.downgrade(),
            description.downgrade(),
            submit.downgrade(),
            picture_edit.clone(),
        );
        let (old_name, old_description) = (old_name.clone(), old_description.clone());
        Rc::new(move || {
            let (Some(name), Some(description), Some(submit)) =
                (name.upgrade(), description.upgrade(), submit.upgrade())
            else {
                return;
            };
            let text = name.text();
            let empty = text.trim().is_empty();
            if empty && !creating {
                name.add_css_class("error");
            } else {
                name.remove_css_class("error");
            }
            let changed = creating
                || text.trim() != old_name
                || description.text().trim() != old_description
                || *picture_edit.borrow() != PictureEdit::Keep;
            submit.set_sensitive(changed && !empty);
        })
    };
    for row in [&name, &description] {
        let refresh = refresh.clone();
        row.connect_changed(move |_| refresh());
    }
    {
        let (picture_edit, avatar, remove, refresh, dialog) = (
            picture_edit.clone(),
            avatar.clone(),
            remove.clone(),
            refresh.clone(),
            dialog.downgrade(),
        );
        let page = page.downgrade();
        change.connect_clicked(move |_| {
            let images = gtk::FileFilter::new();
            images.set_name(Some(&gettext("Images")));
            images.add_mime_type("image/*");
            let filters = gtk::gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&images);
            let chooser = gtk::FileDialog::builder()
                .title(gettext("Choose a Channel Photo"))
                .filters(&filters)
                .build();
            let Some(dialog) = dialog.upgrade() else {
                return;
            };
            let window = dialog.root().and_downcast::<gtk::Window>();
            let page = page.clone();
            let (picture_edit, avatar, remove, refresh) = (
                picture_edit.clone(),
                avatar.clone(),
                remove.clone(),
                refresh.clone(),
            );
            chooser.open(
                window.as_ref(),
                gtk::gio::Cancellable::NONE,
                move |picked| {
                    let Some(path) = picked.ok().and_then(|file| file.path()) else {
                        return;
                    };
                    let Some(page) = page.upgrade() else {
                        return;
                    };
                    page.set_sensitive(false);
                    crate::native_media_widgets::decode_avatar_async(
                        path.clone(),
                        crate::native_media::DecodeToken::default().issue(),
                        move |texture| {
                            page.set_sensitive(true);
                            if let Some(texture) = texture {
                                avatar.set_custom_image(Some(&texture));
                                remove.set_visible(true);
                                *picture_edit.borrow_mut() = PictureEdit::Set(path);
                                refresh();
                            }
                        },
                    );
                },
            );
        });
    }
    {
        let (picture_edit, avatar, refresh) =
            (picture_edit.clone(), avatar.clone(), refresh.clone());
        let had_picture = picture.is_some();
        remove.connect_clicked(move |button| {
            avatar.set_custom_image(gtk::gdk::Texture::NONE);
            button.set_visible(false);
            *picture_edit.borrow_mut() = if had_picture {
                PictureEdit::Remove
            } else {
                PictureEdit::Keep
            };
            refresh();
        });
    }
    {
        let chat = chat.map(|chat| chat.id.clone());
        let (sender, dialog_weak) = (sender.clone(), dialog.downgrade());
        submit.connect_clicked(move |_| {
            let text = name.text().trim().to_owned();
            let about = description.text().trim().to_owned();
            let edit = ChannelEdit {
                name: (creating || text != old_name).then_some(text),
                description: (creating || about != old_description).then_some(about),
                picture: picture_edit.borrow().clone(),
            };
            sender.input(Input::SubmitChannel(chat.clone(), edit));
            if let Some(dialog) = dialog_weak.upgrade() {
                dialog.close();
            }
        });
    }
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::{channel_link, channel_summary};
    use crate::model::Chat;

    #[test]
    fn a_channel_shows_its_followers_and_link_only_when_known() {
        let mut chat = Chat::new("42@newsletter".into(), "Synthetic News".into());
        assert_eq!(channel_summary(&chat), "Channel");
        assert_eq!(channel_link(&chat), None);

        let info = chat.channel.as_mut().unwrap();
        info.subscriber_count = 3;
        info.invite_code = Some("0029VaSynthetic123".into());
        assert_eq!(channel_summary(&chat), "Channel · 3 followers");
        assert_eq!(
            channel_link(&chat).as_deref(),
            Some("https://whatsapp.com/channel/0029VaSynthetic123")
        );
    }
}
