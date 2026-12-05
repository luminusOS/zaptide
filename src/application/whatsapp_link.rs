#[derive(Debug, PartialEq, Eq)]
pub(super) struct WhatsAppLink {
    pub(super) phone: Option<String>,
    pub(super) text: Option<String>,
}

pub(super) fn parse(input: &str) -> Option<WhatsAppLink> {
    let url = url::Url::parse(input).ok()?;
    if url.scheme() != "whatsapp"
        || url.host_str() != Some("send")
        || !matches!(url.path(), "" | "/")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
    {
        return None;
    }

    let mut phone = None;
    let mut text = None;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "phone" if phone.is_none() => {
                if !(7..=15).contains(&value.len())
                    || !value.bytes().all(|byte| byte.is_ascii_digit())
                {
                    return None;
                }
                phone = Some(value.into_owned());
            }
            "text" if text.is_none() => {
                if value.contains('\0') {
                    return None;
                }
                text = Some(value.into_owned());
            }
            "phone" | "text" => return None,
            _ => {}
        }
    }
    if phone.is_none() && text.as_deref().is_none_or(str::is_empty) {
        return None;
    }
    Some(WhatsAppLink { phone, text })
}

impl super::NativeApplication {
    pub(super) fn composer_has_text(&self) -> bool {
        !self.draft.is_empty() || self.composer_buffer.char_count() != 0
    }
    pub(super) fn process_waiting_shared_links(&mut self, sender: &relm4::ComponentSender<Self>) {
        if !self.link.is_connected() || !self.link_ready_accounts.contains(&self.active_account) {
            return;
        }
        let mut waiting = std::mem::take(&mut self.waiting_shared_links);
        while let Some((account, uri)) = waiting.pop_front() {
            if account == self.active_account {
                sender.input(super::Input::OpenWhatsAppLink(uri));
            } else {
                self.waiting_shared_links.push_back((account, uri));
            }
        }
    }
    pub(super) fn begin_link_lookup(
        &mut self,
        phone: String,
        text: Option<String>,
        sender: &relm4::ComponentSender<Self>,
    ) {
        if self.link_lookup.is_some() {
            self.toast(&super::gettext("The link is saved for later"));
            return;
        }
        self.link_lookup = Some((0, self.active_account, phone, text));
        self.retry_link_lookup(sender);
    }

    pub(super) fn retry_link_lookup(&mut self, sender: &relm4::ComponentSender<Self>) {
        let Some((request, account, phone, _)) = &mut self.link_lookup else {
            return;
        };
        if *account != self.active_account {
            return;
        }
        self.link_lookup_sequence = self.link_lookup_sequence.wrapping_add(1);
        *request = self.link_lookup_sequence;
        self.link_lookup_inflight = true;
        if let Some(backend) = &self.backend {
            backend.send(crate::backend::Command::CheckLinkPhone {
                phone: phone.clone(),
                request: *request,
            });
            self.status = super::gettext("Checking contact on WhatsApp");
        }
        let account = *account;
        let request = *request;
        let sender = sender.clone();
        gtk::glib::timeout_add_local_once(std::time::Duration::from_secs(15), move || {
            sender.input(super::Input::LinkLookupTimedOut(account, request));
        });
    }

    pub(super) fn finish_link_lookup(
        &mut self,
        phone: String,
        request: u64,
        status: crate::backend::LinkPhoneStatus,
        sender: &relm4::ComponentSender<Self>,
    ) {
        let Some((pending, account, expected, text)) = self.link_lookup.clone() else {
            return;
        };
        if !self.link_lookup_inflight
            || pending != request
            || account != self.active_account
            || expected != phone
        {
            return;
        }
        self.link_lookup_inflight = false;
        if status == crate::backend::LinkPhoneStatus::Registered {
            self.link_lookup = None;
            let id = format!("{phone}@s.whatsapp.net");
            if !self.chat_snapshots.iter().any(|chat| chat.id == id) {
                self.apply_chat_changes(vec![super::ChatChange::Update(crate::model::Chat::new(
                    id,
                    phone.clone(),
                ))]);
            }
            let mut uri = url::Url::parse("whatsapp://send").expect("static URL");
            uri.query_pairs_mut().append_pair("phone", &phone);
            if let Some(text) = text {
                uri.query_pairs_mut().append_pair("text", &text);
            }
            sender.input(super::Input::OpenWhatsAppLink(uri.to_string()));
            self.process_waiting_shared_links(sender);
            return;
        }
        let missing = status == crate::backend::LinkPhoneStatus::NotRegistered;
        let dialog = adw::AlertDialog::builder()
            .heading(if missing {
                super::gettext("Number Not on WhatsApp")
            } else {
                super::gettext("Could Not Check Number")
            })
            .body(if missing {
                super::gettext("This number is not registered on WhatsApp.")
            } else {
                super::gettext("The number could not be checked. Try again when connected.")
            })
            .build();
        dialog.add_response("close", &super::gettext("Close"));
        if text.as_deref().is_some_and(|text| !text.is_empty()) {
            dialog.add_response("copy", &super::gettext("Copy Shared Text"));
        }
        if !missing {
            dialog.add_response("retry", &super::gettext("Try Again"));
        }
        dialog.set_close_response("close");
        let sender = sender.clone();
        dialog.connect_response(None, move |_, response| {
            sender.input(super::Input::LinkLookupResponse(
                account,
                request,
                response.to_owned(),
            ));
        });
        dialog.present(Some(&self.window));
    }

    pub(super) fn link_lookup_response(
        &mut self,
        response: &str,
        sender: &relm4::ComponentSender<Self>,
    ) {
        if response == "retry" {
            self.retry_link_lookup(sender);
            return;
        }
        if let Some((_, account, _, text)) = self.link_lookup.take()
            && account == self.active_account
            && response == "copy"
            && let Some(text) = text
        {
            crate::native_portals::NativePortals::write_clipboard_text(
                &self.window.clipboard(),
                &text,
            );
        }
        self.process_waiting_shared_links(sender);
    }

    pub(super) fn save_shared_link(
        &mut self,
        account: crate::account::AccountId,
        uri: String,
        sender: &relm4::ComponentSender<Self>,
    ) {
        if self
            .shared_link_saves_inflight
            .iter()
            .any(|item| item.0 == account && item.1 == uri)
        {
            return;
        }
        self.shared_link_save_sequence = self.shared_link_save_sequence.wrapping_add(1);
        let request = self.shared_link_save_sequence;
        let backend = if account == self.active_account {
            self.backend.as_ref()
        } else {
            self.accounts
                .get(&account)
                .and_then(|session| session.backend.as_ref())
        };
        if backend.is_some_and(|backend| backend.send_shared_link(uri.clone(), request).is_ok()) {
            self.shared_link_saves_inflight
                .push((account, uri, request));
            let sender = sender.clone();
            gtk::glib::timeout_add_local_once(std::time::Duration::from_secs(15), move || {
                sender.input(super::Input::SharedLinkSaveTimedOut(account, request));
            });
        } else {
            self.show_unsaved_link(sender);
        }
    }

    pub(super) fn shared_link_saved(
        &mut self,
        account: crate::account::AccountId,
        uri: String,
        request: u64,
        saved: bool,
        sender: &relm4::ComponentSender<Self>,
    ) {
        let Some(index) = self
            .shared_link_saves_inflight
            .iter()
            .position(|item| item.0 == account && item.1 == uri && item.2 == request)
        else {
            return;
        };
        self.shared_link_saves_inflight.remove(index);
        if saved {
            if let Some(index) = self
                .waiting_unsaved_shared_links
                .iter()
                .position(|item| item == &(account, uri.clone()))
            {
                self.waiting_unsaved_shared_links.remove(index);
            }
            self.waiting_shared_links.push_back((account, uri.clone()));
            self.process_waiting_shared_links(sender);
            if self
                .waiting_unsaved_shared_links
                .contains(&(account, uri.clone()))
            {
                self.save_shared_link(account, uri, sender);
            }
        } else {
            self.show_unsaved_link(sender);
        }
    }

    pub(super) fn show_unsaved_link(&mut self, sender: &relm4::ComponentSender<Self>) {
        if self.unsaved_link_dialog_open {
            return;
        }
        let Some((account, uri)) = self
            .waiting_unsaved_shared_links
            .iter()
            .find(|item| {
                item.0 == self.active_account
                    && !self
                        .shared_link_saves_inflight
                        .iter()
                        .any(|inflight| inflight.0 == item.0 && inflight.1 == item.1)
            })
            .cloned()
        else {
            return;
        };
        self.unsaved_link_dialog_open = true;
        let dialog = adw::AlertDialog::builder()
            .heading(super::gettext("Could Not Save Shared Text"))
            .body(super::gettext(
                "This text is not saved. Try again, or copy it before quitting.",
            ))
            .build();
        dialog.add_response("keep", &super::gettext("Not Now"));
        dialog.add_response("retry", &super::gettext("Try Again"));
        dialog.add_response("copy", &super::gettext("Copy and Remove"));
        dialog.set_close_response("keep");
        dialog.set_default_response(Some("retry"));
        let sender = sender.clone();
        dialog.connect_response(None, move |_, response| {
            sender.input(super::Input::UnsavedLinkResponse(
                account,
                uri.clone(),
                response.to_owned(),
            ));
        });
        dialog.present(Some(&self.window));
    }

    pub(super) fn show_saved_shared_links(
        &mut self,
        links: Option<Vec<String>>,
        sender: &relm4::ComponentSender<Self>,
    ) {
        if self.saved_link_dialog_open {
            return;
        }
        let Some(links) = links else {
            self.toast(&super::gettext("Could not load saved shared texts"));
            return;
        };
        self.saved_link_dialog_open = true;
        let dialog = adw::Dialog::builder()
            .title(super::gettext("Saved Shared Texts"))
            .content_width(400)
            .content_height(480)
            .build();
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .margin_start(12)
            .margin_end(12)
            .margin_top(12)
            .margin_bottom(12)
            .build();
        list.set_placeholder(Some(&gtk::Label::new(Some(&super::gettext(
            "No saved shared texts",
        )))));
        for (index, uri) in links.into_iter().enumerate() {
            let Some(link) = parse(&uri) else { continue };
            let row = adw::ActionRow::builder()
                .title(
                    link.phone
                        .as_deref()
                        .unwrap_or(&super::gettext("Choose a chat")),
                )
                .subtitle(link.text.as_deref().unwrap_or(""))
                .use_markup(false)
                .activatable(true)
                .build();
            let remove = gtk::Button::from_icon_name("user-trash-symbolic");
            remove.set_tooltip_text(Some(&super::gettext("Remove saved text")));
            remove.update_property(&[gtk::accessible::Property::Label(&super::gettext(
                "Remove saved text",
            ))]);
            let input = sender.clone();
            let account = self.active_account;
            let close = dialog.downgrade();
            let removed_uri = uri.clone();
            remove.connect_clicked(move |_| {
                if let Some(dialog) = close.upgrade() {
                    dialog.close();
                }
                input.input(super::Input::RemoveSavedSharedLink(
                    account,
                    index,
                    removed_uri.clone(),
                ));
            });
            row.add_suffix(&remove);
            if let Some(text) = link.text {
                let copy = gtk::Button::from_icon_name("edit-copy-symbolic");
                copy.set_tooltip_text(Some(&super::gettext("Copy Shared Text")));
                copy.update_property(&[gtk::accessible::Property::Label(&super::gettext(
                    "Copy Shared Text",
                ))]);
                let window = self.window.downgrade();
                copy.connect_clicked(move |_| {
                    if let Some(window) = window.upgrade() {
                        crate::native_portals::NativePortals::write_clipboard_text(
                            &window.clipboard(),
                            &text,
                        );
                    }
                });
                row.add_suffix(&copy);
            }
            let input = sender.clone();
            let close = dialog.downgrade();
            row.connect_activated(move |_| {
                if let Some(dialog) = close.upgrade() {
                    dialog.close();
                }
                input.input(super::Input::OpenSavedSharedLink(account, uri.clone()));
            });
            list.append(&row);
        }
        let scroll = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .child(&list)
            .build();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        toolbar.set_content(Some(&scroll));
        dialog.set_child(Some(&toolbar));
        let sender = sender.clone();
        dialog.connect_closed(move |_| sender.input(super::Input::SavedLinkDialogClosed));
        dialog.present(Some(&self.window));
    }

    pub(super) fn show_link_recipient_picker(&mut self, sender: &relm4::ComponentSender<Self>) {
        let Some((account, _)) = self
            .pending_link_recipients
            .iter()
            .find(|(account, _)| *account == self.active_account)
        else {
            return;
        };
        if self.link_picker_open {
            return;
        }
        let account = *account;
        self.link_picker_open = true;
        let dialog = adw::Dialog::builder()
            .title(super::gettext("Share Text"))
            .content_width(400)
            .content_height(560)
            .build();
        let search = gtk::SearchEntry::builder()
            .placeholder_text(super::gettext("Search chats"))
            .margin_start(12)
            .margin_end(12)
            .margin_bottom(6)
            .build();
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .margin_start(12)
            .margin_end(12)
            .margin_top(12)
            .margin_bottom(12)
            .build();
        let placeholder = gtk::Label::builder()
            .label(super::gettext("No chats available"))
            .wrap(true)
            .margin_top(18)
            .margin_bottom(18)
            .build();
        list.set_placeholder(Some(&placeholder));
        let mut destinations = Vec::new();
        let mut ids = std::collections::HashSet::new();
        for chat in &self.chat_snapshots {
            ids.insert(chat.id.clone());
            if chat.can_send() {
                destinations.push((chat.id.clone(), chat.name.clone()));
            }
        }
        for (id, name, _) in super::new_chat_contacts(&self.contacts) {
            if ids.insert(id.clone()) {
                destinations.push((id, name));
            }
        }
        let rows = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        for (id, name) in destinations {
            let row = adw::ActionRow::builder()
                .title(&name)
                .use_markup(false)
                .activatable(true)
                .build();
            row.add_prefix(&adw::Avatar::new(32, Some(&name), true));
            rows.borrow_mut().push((row.clone(), name.to_lowercase()));
            let sender = sender.clone();
            let close = dialog.downgrade();
            row.connect_activated(move |_| {
                sender.input(super::Input::LinkRecipientChosen(account, id.clone()));
                if let Some(dialog) = close.upgrade() {
                    dialog.close();
                }
            });
            list.append(&row);
        }
        search.connect_search_changed(move |entry| {
            let needle = entry.text().trim().to_lowercase();
            for (row, key) in rows.borrow().iter() {
                row.set_visible(needle.is_empty() || key.contains(&needle));
            }
        });
        let scroll = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&list)
            .build();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        toolbar.add_top_bar(&search);
        toolbar.set_content(Some(&scroll));
        dialog.set_child(Some(&toolbar));
        dialog.set_focus(Some(&search));
        let sender = sender.clone();
        dialog.connect_closed(move |_| sender.input(super::Input::LinkPickerClosed));
        dialog.present(Some(&self.window));
    }

    pub(super) fn choose_link_recipient(
        &mut self,
        chat: String,
        sender: &relm4::ComponentSender<Self>,
    ) {
        let Some(index) = self
            .pending_link_recipients
            .iter()
            .position(|(account, _)| *account == self.active_account)
        else {
            return;
        };
        let (account, text) = self.pending_link_recipients[index].clone();
        if account != self.active_account || self.open_chat.editing.is_some() {
            return;
        }
        if let Some(existing) = self.chat_snapshots.iter().find(|item| item.id == chat) {
            if !existing.can_send() {
                return;
            }
        } else {
            let Some((_, name, _)) = super::new_chat_contacts(&self.contacts)
                .into_iter()
                .find(|(id, _, _)| *id == chat)
            else {
                return;
            };
            self.apply_chat_changes(vec![super::ChatChange::Update(crate::model::Chat::new(
                chat.clone(),
                name,
            ))]);
        }
        if self.open_chat.active_chat.as_deref() != Some(chat.as_str()) {
            self.handle_input(super::Input::OpenChatId(chat.clone()), sender.clone());
        }
        if self.open_chat.active_chat.as_deref() != Some(chat.as_str()) {
            return;
        }
        self.pending_link_recipients.remove(index);
        if !self.composer_has_text()
            && !self
                .pending_link_texts
                .iter()
                .any(|(account, _, _)| *account == self.active_account)
        {
            self.composer_buffer.set_text(&text);
        } else {
            self.pending_link_texts.push_back((account, chat, text));
            self.show_link_text_dialog(sender);
        }
    }

    pub(super) fn show_link_text_dialog(&mut self, sender: &relm4::ComponentSender<Self>) {
        if self.link_text_dialog_open
            || !self
                .pending_link_texts
                .iter()
                .any(|(account, _, _)| *account == self.active_account)
        {
            return;
        }
        self.link_text_dialog_open = true;
        let dialog = adw::AlertDialog::builder()
            .heading(super::gettext("Existing Draft"))
            .body(super::gettext("Add the shared text to the existing draft?"))
            .build();
        dialog.add_response("cancel", &super::gettext("Not Now"));
        dialog.add_response("copy", &super::gettext("Copy Shared Text"));
        dialog.add_response("append", &super::gettext("Add to Draft"));
        dialog.set_close_response("cancel");
        let sender = sender.clone();
        let account = self.active_account;
        dialog.connect_response(None, move |_, response| {
            sender.input(super::Input::LinkTextResponse(account, response.to_owned()));
        });
        dialog.present(Some(&self.window));
    }

    pub(super) fn resolve_link_text(
        &mut self,
        response: &str,
        sender: &relm4::ComponentSender<Self>,
    ) {
        self.link_text_dialog_open = false;
        let Some(index) = self
            .pending_link_texts
            .iter()
            .position(|(account, _, _)| *account == self.active_account)
        else {
            return;
        };
        let (account, chat, text) = self.pending_link_texts[index].clone();
        match response {
            "copy" => {
                crate::native_portals::NativePortals::write_clipboard_text(
                    &self.window.clipboard(),
                    &text,
                );
                self.pending_link_texts.remove(index);
            }
            "append" if account == self.active_account && self.open_chat.editing.is_none() => {
                if self.open_chat.active_chat.as_deref() != Some(chat.as_str()) {
                    self.handle_input(super::Input::OpenChatId(chat.clone()), sender.clone());
                }
                if self.open_chat.active_chat.as_deref() == Some(chat.as_str()) {
                    let buffer = &self.composer_buffer;
                    let draft = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
                    let combined = if draft.is_empty() {
                        text
                    } else {
                        format!("{draft}\n{text}")
                    };
                    self.composer_buffer.set_text(&combined);
                    self.pending_link_texts.remove(index);
                }
            }
            _ => {}
        }
        if !self.pending_link_texts.is_empty() || !self.pending_link_recipients.is_empty() {
            self.notify_pending_link_text(sender);
        }
    }

    pub(super) fn notify_pending_link_text(&self, sender: &relm4::ComponentSender<Self>) {
        let toast = adw::Toast::builder()
            .title(super::gettext("Shared text is waiting"))
            .button_label(super::gettext("Review"))
            .build();
        let sender = sender.clone();
        toast.connect_button_clicked(move |_| sender.input(super::Input::ReviewLinkText));
        super::add_window_toast(&self.window, toast);
    }
}
use super::{adw, gtk};
use adw::prelude::*;
