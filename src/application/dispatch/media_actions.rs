use super::*;
use crate::i18n::gettext;

impl NativeApplication {
    fn viewer_details(
        &self,
        message: &crate::model::Message,
    ) -> crate::native_media_widgets::viewer::ViewerDetails {
        let mut details = crate::native_media_widgets::viewer::ViewerDetails::of(message);
        let own = if message.from_me {
            self.registry
                .entry(self.active_account)
                .and_then(|entry| entry.phone.as_deref())
                .map(super::super::accounts::own_jid)
        } else {
            None
        };
        let sender = if message.from_me {
            own.as_deref()
        } else {
            Some(message.sender.as_str())
        };
        details.avatar = sender
            .and_then(|id| self.avatars.get(id))
            .and_then(|path| super::super::dialogs::cached_texture(path));
        details
    }

    pub(super) fn handle_media_action(
        &mut self,
        action: crate::native_media::NativeMediaAction,
        sender: AppSender,
    ) {
        match action {
            crate::native_media::NativeMediaAction::ViewPhotos {
                chat,
                messages,
                start,
            } => {
                use crate::native_media_widgets::viewer::{PhotoItem, build_photo};
                if self.open_chat.active_chat.as_deref() != Some(&chat) {
                    return;
                }
                let target = messages.get(start).cloned();
                let (messages, items): (Vec<_>, Vec<_>) = messages
                    .iter()
                    .filter_map(|id| {
                        let message = self.open_chat.message_snapshots.get(id)?;
                        let path = copy_image_path(message)?.to_owned();
                        Some((
                            id.clone(),
                            PhotoItem {
                                path,
                                details: self.viewer_details(message),
                            },
                        ))
                    })
                    .unzip();
                if items.is_empty() {
                    return;
                }
                let start = target
                    .and_then(|target| messages.iter().position(|id| *id == target))
                    .unwrap_or(0);
                self.close_media_viewer();
                self.close_status_viewer();
                let output = sender.clone();
                let back = sender.clone();
                let page = build_photo(
                    &self.window,
                    std::rc::Rc::new(items),
                    start,
                    std::rc::Rc::new(move |action| output.input(Input::MediaAction(action))),
                    std::rc::Rc::new(move || back.input(Input::CloseMediaViewer)),
                );
                self.present_media_viewer(page, messages);
            }
            crate::native_media::NativeMediaAction::ViewVideo { chat, message } => {
                use crate::native_media_widgets::viewer::build_video;
                if self.open_chat.active_chat.as_deref() != Some(&chat) {
                    return;
                }
                let Some(snapshot) = self.open_chat.message_snapshots.get(&message) else {
                    return;
                };
                let crate::model::Content::Video { media, .. } = &snapshot.content else {
                    return;
                };
                let Some(path) = media.path.clone() else {
                    return;
                };
                let details = self.viewer_details(snapshot);
                self.close_media_viewer();
                self.close_status_viewer();
                let output = sender.clone();
                let back = sender.clone();
                let page = build_video(
                    &self.window,
                    &path,
                    &details,
                    std::rc::Rc::new(move |action| output.input(Input::MediaAction(action))),
                    std::rc::Rc::new(move || back.input(Input::CloseMediaViewer)),
                );
                self.present_media_viewer(page, vec![message]);
            }
            crate::native_media::NativeMediaAction::CopyContactPhone(number) => {
                crate::native_portals::NativePortals::write_clipboard_text(
                    &self.window.clipboard(),
                    &number,
                );
                self.toast(&gettext("Phone number copied"));
            }
            crate::native_media::NativeMediaAction::OpenContact(contact) => {
                self.open_contact(contact, &sender)
            }
            crate::native_media::NativeMediaAction::MessageContact { id, name } => {
                if crate::contact_cards::ContactCard::from_saved(&id, &name).is_some() {
                    sender.input(Input::StartChat { id, name });
                }
            }
            crate::native_media::NativeMediaAction::Download { message, .. } => {
                self.activate_attachment(&message)
            }
            crate::native_media::NativeMediaAction::ToggleStickerSound { chat, message } => {
                self.toggle_sticker_sound(&chat, &message, &sender);
            }
            crate::native_media::NativeMediaAction::VotePoll {
                chat,
                message,
                mut choices,
            } => {
                if self.open_chat.active_chat.as_deref() != Some(chat.as_str()) {
                    return;
                }
                let Some(current) = self.open_chat.message_snapshots.get(&message) else {
                    return;
                };
                let crate::model::Content::Poll { options, state, .. } = &current.content else {
                    return;
                };
                choices.sort_unstable();
                choices.dedup();
                if current.chat != chat
                    || state.quiz
                    || !state.can_vote
                    || state.selectable == 0
                    || choices.len() > state.selectable
                    || choices.iter().any(|&choice| choice >= options.len())
                {
                    return;
                }
                if let Some(backend) = &self.backend {
                    backend.send(crate::backend::Command::VotePoll {
                        chat,
                        message,
                        choices,
                    });
                } else {
                    self.toast(&gettext("Backend unavailable"));
                }
            }
            crate::native_media::NativeMediaAction::VoteQuiz {
                chat,
                message,
                choice,
            } => {
                if let Some(backend) = &self.backend {
                    backend.send(crate::backend::Command::VotePoll {
                        chat,
                        message,
                        choices: vec![choice],
                    });
                } else {
                    self.status = gettext("Backend unavailable");
                }
            }
            crate::native_media::NativeMediaAction::AnswerButton {
                chat,
                message,
                button,
            } => {
                if let Some(backend) = &self.backend {
                    backend.send(crate::backend::Command::AnswerButton {
                        chat,
                        message,
                        button,
                    });
                } else {
                    self.status = gettext("Backend unavailable");
                }
            }
            crate::native_media::NativeMediaAction::AnswerListRow { chat, message, row } => {
                if let Some(backend) = &self.backend {
                    backend.send(crate::backend::Command::AnswerListRow { chat, message, row });
                } else {
                    self.status = gettext("Backend unavailable");
                }
            }
            crate::native_media::NativeMediaAction::Save(path) => {
                self.save_attachment_copy(&path, &sender);
            }
            crate::native_media::NativeMediaAction::Open(path) => {
                self.close_media_viewer();
                self.close_status_viewer();
                if let Some(id) = self
                    .open_chat
                    .message_snapshots
                    .values()
                    .find(|message| {
                        message
                            .content
                            .media()
                            .and_then(|media| media.path.as_ref())
                            == Some(&path)
                    })
                    .map(|message| message.id.clone())
                {
                    self.activate_attachment(&id);
                }
            }
        }
    }
}
