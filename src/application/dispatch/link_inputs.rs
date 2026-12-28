use super::*;
use crate::i18n::gettext;

impl NativeApplication {
    pub(super) fn open_external_whatsapp_link(&mut self, uri: String, sender: &AppSender) {
        self.window.present();
        if let Some(link) = whatsapp_link::parse(&uri) {
            if link.text.as_deref().is_some_and(|text| !text.is_empty()) {
                self.waiting_unsaved_shared_links
                    .push_back((self.active_account, uri.clone()));
                self.save_shared_link(self.active_account, uri, sender);
            } else {
                self.waiting_shared_links
                    .push_back((self.active_account, uri));
                self.process_waiting_shared_links(sender);
            }
        }
    }

    pub(super) fn request_saved_shared_links(&mut self, sender: &AppSender) {
        if self
            .waiting_unsaved_shared_links
            .iter()
            .any(|(account, _)| *account == self.active_account)
        {
            self.show_unsaved_link(sender);
        } else if let Some(backend) = &self.backend {
            backend.send(crate::backend::Command::LoadSharedLinks);
        }
    }

    pub(super) fn unsaved_link_response(
        &mut self,
        account: crate::account::AccountId,
        uri: String,
        response: String,
        sender: &AppSender,
    ) {
        self.unsaved_link_dialog_open = false;
        if response == "retry" {
            self.save_shared_link(account, uri, sender);
        } else if response == "copy" {
            if let Some(text) = whatsapp_link::parse(&uri).and_then(|link| link.text) {
                crate::native_portals::NativePortals::write_clipboard_text(
                    &self.window.clipboard(),
                    &text,
                );
            }
            if let Some(index) = self
                .waiting_unsaved_shared_links
                .iter()
                .position(|item| item.0 == account && item.1 == uri)
            {
                self.waiting_unsaved_shared_links.remove(index);
            }
            self.show_unsaved_link(sender);
        }
    }

    pub(super) fn shared_link_save_timed_out(
        &mut self,
        account: crate::account::AccountId,
        request: u64,
        sender: &AppSender,
    ) {
        if let Some(index) = self
            .shared_link_saves_inflight
            .iter()
            .position(|item| item.0 == account && item.2 == request)
        {
            self.shared_link_saves_inflight.remove(index);
            self.show_unsaved_link(sender);
        }
    }

    pub(super) fn open_saved_shared_link(
        &mut self,
        account: crate::account::AccountId,
        uri: String,
        sender: &AppSender,
    ) {
        if account == self.active_account {
            self.waiting_shared_links.push_back((account, uri));
            self.process_waiting_shared_links(sender);
            if !self.link.is_connected() || !self.link_ready_accounts.contains(&account) {
                self.toast(&gettext("The link is saved until you connect"));
            }
        }
    }

    pub(super) fn remove_saved_shared_link(
        &mut self,
        account: crate::account::AccountId,
        index: usize,
        uri: String,
    ) {
        if account == self.active_account
            && let Some(backend) = &self.backend
        {
            backend.send(crate::backend::Command::RemoveSharedLink(index, uri));
        }
    }

    pub(super) fn handle_link_lookup_response(
        &mut self,
        account: crate::account::AccountId,
        request: u64,
        response: String,
        sender: &AppSender,
    ) {
        if self.link_lookup.as_ref().is_some_and(|lookup| {
            lookup.0 == request && lookup.1 == account && account == self.active_account
        }) {
            self.link_lookup_response(&response, sender);
        }
    }

    pub(super) fn handle_link_lookup_timed_out(
        &mut self,
        account: crate::account::AccountId,
        request: u64,
        sender: &AppSender,
    ) {
        if let Some((pending, owner, phone, _)) = self.link_lookup.clone()
            && pending == request
            && owner == account
            && account == self.active_account
        {
            self.finish_link_lookup(
                phone,
                request,
                crate::backend::LinkPhoneStatus::Uncertain,
                sender,
            );
        }
    }

    pub(super) fn open_whatsapp_link(&mut self, uri: String, sender: AppSender) {
        self.window.present();
        let Some(link) = whatsapp_link::parse(&uri) else {
            return;
        };
        if let Some(phone) = link.phone {
            let id = format!("{phone}@s.whatsapp.net");
            if self.chat_snapshots.iter().any(|chat| chat.id == id) {
                if self.open_chat.active_chat.as_deref() != Some(id.as_str()) {
                    self.handle_input(Input::OpenChatId(id.clone()), sender.clone());
                }
                if let Some(text) = link.text {
                    if self.open_chat.active_chat.as_deref() == Some(&id)
                        && self.open_chat.editing.is_none()
                        && !self.composer_has_text()
                        && !self
                            .pending_link_texts
                            .iter()
                            .any(|(account, _, _)| *account == self.active_account)
                    {
                        self.composer_buffer.set_text(&text);
                    } else {
                        self.pending_link_texts
                            .push_back((self.active_account, id, text));
                        if self.open_chat.editing.is_none() {
                            self.show_link_text_dialog(&sender);
                        } else {
                            self.notify_pending_link_text(&sender);
                        }
                    }
                }
            } else if self.link_lookup.is_some() {
                self.waiting_shared_links
                    .push_back((self.active_account, uri));
            } else {
                self.begin_link_lookup(phone, link.text, &sender);
            }
        } else if let Some(text) = link.text {
            self.pending_link_recipients
                .push_back((self.active_account, text));
            self.show_link_recipient_picker(&sender);
        }
    }

    pub(super) fn review_link_text(&mut self, sender: &AppSender) {
        if self
            .pending_link_texts
            .iter()
            .any(|(account, _, _)| *account == self.active_account)
        {
            self.show_link_text_dialog(sender);
        } else {
            self.show_link_recipient_picker(sender);
        }
    }

    pub(super) fn handle_link_text_response(
        &mut self,
        account: crate::account::AccountId,
        response: String,
        sender: &AppSender,
    ) {
        if account == self.active_account {
            self.resolve_link_text(&response, sender);
        } else {
            self.link_text_dialog_open = false;
        }
    }

    pub(super) fn handle_link_recipient_chosen(
        &mut self,
        account: crate::account::AccountId,
        chat: String,
        sender: &AppSender,
    ) {
        if account == self.active_account {
            self.choose_link_recipient(chat, sender);
        }
    }

    pub(super) fn handle_link_picker_closed(&mut self, sender: &AppSender) {
        self.link_picker_open = false;
        if !self.pending_link_recipients.is_empty() {
            self.notify_pending_link_text(sender);
        }
    }
}
