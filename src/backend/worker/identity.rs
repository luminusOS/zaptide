use super::*;

impl Worker {
    pub(super) fn learn_lid(&mut self, lid: &str, pn: &str) {
        if lid.is_empty() || pn.is_empty() {
            return;
        }
        if self
            .identity
            .lid_to_pn
            .get(lid)
            .is_some_and(|known| known == pn)
        {
            return;
        }
        let alias = format!("{lid}@lid");
        let canonical = format!("{pn}@s.whatsapp.net");
        let active: Vec<_> = self
            .archived_sends
            .iter()
            .filter(|(id, _)| {
                let id = self.canonical_str(id);
                id == alias || id == canonical
            })
            .map(|(id, send)| (id.clone(), *send))
            .collect();
        let intents: Vec<_> = match (
            self.archive.archive_intent(&alias),
            self.archive.archive_intent(&canonical),
        ) {
            (Ok(alias_intent), Ok(canonical_intent)) => [
                alias_intent.map(|intent| (alias.clone(), intent)),
                canonical_intent.map(|intent| (canonical.clone(), intent)),
            ]
            .into_iter()
            .flatten()
            .collect(),
            _ => {
                self.emit(Event::Error(
                    crate::backend::ARCHIVE_REMOTE_UNCERTAIN.into(),
                ));
                return;
            }
        };
        let latest = intents
            .iter()
            .map(|(_, intent)| *intent)
            .chain(
                active
                    .iter()
                    .filter(|(_, send)| !send.invalidated)
                    .map(|(_, send)| crate::archive::ArchiveIntent {
                        sequence: send.sequence,
                        archived: send.intended,
                        local: send.local,
                    }),
            )
            .max_by_key(|intent| intent.sequence);
        let mut confirmed_revokes = Vec::new();
        for (chat, id) in self.pending_revokes.keys() {
            let other = if chat == &alias {
                &canonical
            } else if chat == &canonical {
                &alias
            } else {
                continue;
            };
            if !self
                .pending_revokes
                .contains_key(&(other.clone(), id.clone()))
                && self
                    .archive
                    .message(other, id)
                    .ok()
                    .flatten()
                    .is_some_and(|message| matches!(message.content, Content::Revoked))
            {
                confirmed_revokes.push((chat.clone(), id.clone()));
            }
        }
        let followup = latest.is_some_and(|intent| intent.local)
            && (active.len() > 1
                || intents.len() > 1
                || active.iter().any(|(_, send)| send.invalidated));
        let merged = if let Some(intent) = latest {
            self.archive
                .put_lid_with_archived(lid, pn, intent.archived, followup)
        } else {
            self.archive.put_lid(lid, pn)
        };
        match merged {
            Ok(changed) => {
                if let Some(intent) = latest {
                    for (id, _) in &active {
                        if let Some(send) = self.archived_sends.get_mut(id) {
                            send.intended = intent.archived;
                            if followup {
                                send.pending = Some(intent.archived);
                            } else if !intent.local {
                                send.pending = None;
                            }
                            send.sequence = intent.sequence;
                            send.local = intent.local;
                        }
                    }
                }
                for key in confirmed_revokes {
                    self.pending_revokes.remove(&key);
                }
                if let Some(old_pn) = self.identity.lid_to_pn.get(lid)
                    && old_pn != pn
                    && self
                        .identity
                        .pn_to_lid
                        .get(old_pn)
                        .is_some_and(|old| old == lid)
                {
                    self.identity.pn_to_lid.remove(old_pn);
                }
                self.identity
                    .lid_to_pn
                    .insert(lid.to_owned(), pn.to_owned());
                self.identity
                    .pn_to_lid
                    .insert(pn.to_owned(), lid.to_owned());
                if followup
                    && active.is_empty()
                    && let Some(intent) = latest
                {
                    self.defer_archived_until_commit(canonical.clone(), intent.archived);
                } else if latest.is_some_and(|intent| !intent.local) && !active.is_empty() {
                    self.emit(Event::Error(
                        crate::backend::ARCHIVE_REMOTE_UNCERTAIN.into(),
                    ));
                }
                self.emit(Event::ChatIdentity {
                    alias: format!("{lid}@lid"),
                    canonical: format!("{pn}@s.whatsapp.net"),
                });
                self.refresh_custom_list_alias(lid);
                if self.identity.address_book.contains(&format!("{lid}@lid")) {
                    self.set_in_address_book(&format!("{pn}@s.whatsapp.net"), true);
                }
                if let Ok(Some(contact)) = self.archive.contact(&format!("{pn}@s.whatsapp.net")) {
                    self.emit(Event::Contacts(vec![contact]));
                }
                if changed || followup {
                    self.emit_chats();
                    self.emit(Event::RefreshTranscript);
                    self.emit_pin(&canonical);
                }
            }
            Err(error) => {
                log::warn!("could not remember an id mapping: {error}");
                if latest.is_some() {
                    self.emit(Event::Error(
                        crate::backend::ARCHIVE_REMOTE_UNCERTAIN.into(),
                    ));
                }
            }
        }
    }

    /// Learns an identity pair from the SDK cache when the archive does not
    /// know it yet. Returns whether the SDK was consulted. Known pairs are
    /// answered from the archive maps: the SDK backend has no index by
    /// phone number, so a cold-cache lookup per chat scans its whole
    /// mapping table, which dominated startup before Connected.
    pub(super) async fn learn_cached_identity(&mut self, jid: &Jid) -> bool {
        if !jid.is_lid() && !jid.is_pn() {
            return false;
        }
        let known = if jid.is_lid() {
            self.identity.lid_to_pn.contains_key(jid.user_base())
        } else {
            self.identity.pn_to_lid.contains_key(jid.user_base())
        };
        if known {
            return false;
        }
        let Some(client) = self.client.clone() else {
            return false;
        };
        match client.get_lid_pn_entry(jid).await {
            Ok(Some(entry)) => self.learn_lid(&entry.lid, &entry.phone_number),
            Ok(None) => {}
            Err(_) => log::warn!("could not read a cached identity mapping"),
        }
        true
    }

    pub(super) fn learn_pair(&mut self, a: &Jid, b: &Jid) {
        if a.is_lid() && b.is_pn() {
            self.learn_lid(a.user_base(), b.user_base());
        } else if a.is_pn() && b.is_lid() {
            self.learn_lid(b.user_base(), a.user_base());
        }
    }

    pub(super) fn learn_source(&mut self, source: &MessageSource) {
        if let Some(alt) = &source.sender_alt {
            let sender = source.sender.clone();
            self.learn_pair(&sender, alt);
        }
        if let Some(alt) = &source.recipient_alt {
            let chat = source
                .recipient
                .clone()
                .unwrap_or_else(|| source.chat.clone());
            self.learn_pair(&chat, alt);
        }
    }

    /// Returns the archive id for a JID, resolving known privacy ids.
    pub(super) fn canonical(&self, jid: &Jid) -> String {
        if jid.is_lid()
            && let Some(pn) = self.identity.lid_to_pn.get(jid.user_base())
        {
            let pn = format!("{pn}@s.whatsapp.net");
            return if self.is_me(&pn) { self.me() } else { pn };
        }
        let id = jid.to_non_ad_string();
        if self.is_me(&id) {
            return self.me();
        }
        id
    }

    pub(super) fn canonical_str(&self, id: &str) -> String {
        match id.parse::<Jid>() {
            Ok(jid) => self.canonical(&jid),
            Err(_) => id.to_owned(),
        }
    }

    pub(super) fn jid_of(id: &str) -> Option<Jid> {
        id.parse().ok()
    }

    // --- names -----------------------------------------------------------
}

impl Worker {
    pub(super) fn saved_name(&self, id: &str) -> Option<String> {
        self.identity
            .contacts
            .get(id)
            .and_then(|contact| contact.full_name.clone())
            .or_else(|| {
                self.archive
                    .contact(id)
                    .ok()
                    .flatten()
                    .and_then(|contact| contact.full_name)
            })
            .filter(|name| !name.trim().is_empty())
    }

    pub(super) fn contact_name(&self, id: &str) -> Option<String> {
        self.identity
            .contacts
            .get(id)
            .and_then(Contact::label)
            .or_else(|| {
                self.archive
                    .contact(id)
                    .ok()
                    .flatten()
                    .and_then(|contact| contact.label())
            })
    }

    /// The name of a channel, which signs its posts unless an admin is named.
    pub(super) fn channel_name(&self, id: &str) -> Option<String> {
        self.newsletter_names.get(id).cloned().or_else(|| {
            self.archive
                .chat_name_kind(id)
                .ok()
                .flatten()
                .map(|(name, _)| name)
        })
    }

    /// Resolves a name for a quote or mention.
    pub(super) fn name_for(&self, id: &str) -> Option<String> {
        if self.is_me(id) || id == self.me() {
            return Some("You".to_owned());
        }
        if let Some(name) = self.contact_name(id) {
            return Some(name);
        }
        crate::model::phone_of(id).map(crate::util::phone)
    }

    /// Returns the best current chat name.
    pub(super) fn chat_name(&self, id: &str, push_name: Option<&str>) -> String {
        if id == self.me() {
            return "You".to_owned();
        }
        if let Some(name) = self.saved_name(id) {
            return name;
        }
        if let Some(name) = push_name
            .filter(|name| !name.trim().is_empty())
            .or_else(|| {
                self.identity
                    .contacts
                    .get(id)?
                    .push_name
                    .as_deref()
                    .filter(|name| !name.trim().is_empty())
            })
        {
            return format!("~{name}");
        }
        fallback_name(id)
    }

    pub(super) fn remember_push_name(&mut self, id: &str, push_name: &str) {
        if let Some(contact) = self.learn_push_name(id, push_name) {
            self.emit(Event::Contacts(vec![contact]));
            self.refresh_chat_name(id);
            self.refresh_status_names();
        }
    }

    /// Saves a changed push name and returns the contact for the caller to
    /// send, so a history chunk can send all of its names in one event.
    pub(super) fn learn_push_name(&mut self, id: &str, push_name: &str) -> Option<Contact> {
        if push_name.is_empty() || id == self.me() {
            return None;
        }
        // The in-memory map is loaded from the archive at startup and
        // kept in step on every upsert, so a known contact needs no
        // archive round trip per message.
        if !self.identity.contacts.contains_key(id) {
            let archived = self.archive.contact(id).ok().flatten();
            self.identity.contacts.insert(
                id.to_owned(),
                archived.unwrap_or_else(|| Contact {
                    id: id.to_owned(),
                    full_name: None,
                    push_name: None,
                }),
            );
        }
        let contact = self
            .identity
            .contacts
            .get_mut(id)
            .expect("contact inserted");
        if contact.push_name.as_deref() == Some(push_name) {
            return None;
        }
        contact.push_name = Some(push_name.to_owned());
        let contact = contact.clone();
        if let Err(error) = self.archive.upsert_contact(&contact) {
            log::warn!("could not save a contact: {error}");
        }
        Some(contact)
    }

    /// Replaces a fallback chat name when a better one is known.
    pub(super) fn refresh_chat_name(&mut self, id: &str) {
        let Ok(Some(chat)) = self.archive.chat(id) else {
            return;
        };
        if chat.kind != ChatKind::Direct {
            return;
        }
        let name = self.chat_name(id, None);
        if name != chat.name {
            let _ = self.archive.rename_chat(id, &name);
            self.emit_chat(id);
        }
    }

    pub(super) fn ensure_chat(&mut self, id: &str, push_name: Option<&str>) {
        match self.archive.chat_name_kind(id) {
            Ok(Some((stored_name, kind))) => {
                if kind == "direct" {
                    let name = self.chat_name(id, push_name);
                    if name != stored_name {
                        let _ = self.archive.rename_chat(id, &name);
                    }
                }
            }
            Ok(None) => {
                let name = self
                    .newsletter_names
                    .get(id)
                    .or_else(|| self.group_info.pending_names.get(id))
                    .cloned()
                    .unwrap_or_else(|| self.chat_name(id, push_name));
                if self.archive.ensure_chat(id, &name).is_err() {
                    log::warn!("could not create a chat");
                }
            }
            Err(_error) => log::warn!("could not read a chat"),
        }
        if ChatKind::from_id(id) == ChatKind::Group {
            self.request_group_info(id, false);
        } else if id.ends_with("@newsletter") {
            self.request_newsletter_info(id);
        }
    }

    /// Queues a group metadata request, at the front when `force` is true.
    pub(super) fn remember_identity(
        &mut self,
        pn: Option<Jid>,
        lid: Option<Jid>,
        name: Option<String>,
    ) {
        if let Some(pn) = pn {
            let pn = pn.to_non_ad_string();
            let _ = self.archive.set_meta("me_pn", &pn);
            self.identity.me_pn = Some(pn);
        }
        if let Some(lid) = lid {
            let lid = lid.to_non_ad_string();
            let _ = self.archive.set_meta("me_lid", &lid);
            self.identity.me_lid = Some(lid);
        }
        if let (Some(pn), Some(lid)) = (self.identity.me_pn.clone(), self.identity.me_lid.clone())
            && let (Some(pn), Some(lid)) = (Self::jid_of(&pn), Self::jid_of(&lid))
        {
            self.learn_pair(&lid, &pn);
        }
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            let _ = self.archive.set_meta("me_name", &name);
            self.identity.me_name = Some(name);
        }
        self.emit_profile();
    }
}
