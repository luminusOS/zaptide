mod registration;

use super::*;
use crate::contact_cards::ContactCard;

fn contact_message(contact: &ContactCard, context: Option<wa::ContextInfo>) -> wa::Message {
    from_default!(wa::Message {
        contact_message: MessageField::some(from_default!(wa::message::ContactMessage {
            display_name: Some(contact.name.clone()),
            vcard: Some(contact.vcard.clone()),
            context_info: context.map_or_else(MessageField::none, MessageField::some),
        })),
    })
}

impl Worker {
    pub(super) fn send_contact(
        &mut self,
        chat: ChatId,
        contact: ContactCard,
        quoting: Option<String>,
    ) {
        // Re-parse at the backend boundary instead of trusting renderer metadata.
        let cards = crate::contact_cards::parse(&contact.vcard);
        let [contact] = cards.as_slice() else {
            self.emit(Event::Error("Choose one valid contact to send".into()));
            return;
        };
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            self.emit(Event::Error("Not connected to WhatsApp".into()));
            return;
        };
        let (context, quoted) = self.quote_context(&chat, quoting.as_deref());
        let mut message = contact_message(contact, context);
        let expiration = self.apply_ephemeral(&chat, &mut message);
        let id = client.generate_message_id().into_string();
        let row = Message {
            id: id.clone(),
            chat: chat.clone(),
            sender: self.me(),
            sender_name: None,
            from_me: true,
            timestamp: crate::util::now(),
            content: Content::Contact {
                display_name: contact.name.clone(),
                vcard: contact.vcard.clone(),
            },
            status: Delivery::Pending,
            delivered_at: None,
            read_at: None,
            quoted,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        };
        self.store_message_with_expiry(row, Some(message.encode_to_vec()), None, expiration);
        tokio::spawn(send_outgoing_with_kind(
            OutgoingSession {
                client,
                commands: self.commands.clone(),
                generation: self.session_generation,
                generation_shared: self.session_generation_shared.clone(),
            },
            chat,
            jid,
            id,
            message,
            expiration,
            true,
        ));
    }
}

impl Worker {
    pub(super) fn on_contact_update(&mut self, update: &wa_events::ContactUpdate) {
        if let (Some(lid), Some(pn)) = (&update.action.lid_jid, &update.action.pn_jid)
            && let (Some(lid), Some(pn)) = (Self::jid_of(lid), Self::jid_of(pn))
        {
            self.learn_pair(&lid, &pn);
        }
        let id = self.canonical(&update.jid);
        let name = update
            .action
            .full_name
            .clone()
            .or_else(|| update.action.first_name.clone())
            .filter(|name| !name.is_empty());
        let contact = self
            .identity
            .contacts
            .entry(id.clone())
            .or_insert_with(|| Contact {
                id: id.clone(),
                full_name: None,
                push_name: None,
            });
        let changed = contact.full_name != name;
        // History may already have given this name to the contact, so the
        // address book is recorded even when the name does not change.
        self.set_in_address_book(&id, name.is_some());
        if !changed {
            return;
        }
        let Some(contact) = self.identity.contacts.get_mut(&id) else {
            return;
        };
        contact.full_name = name;
        let contact = contact.clone();
        if let Err(error) = self.archive.upsert_contact(&contact) {
            log::warn!("could not save a contact: {error}");
        }
        self.emit(Event::Contacts(vec![contact]));
        self.refresh_chat_name(&id);
        self.refresh_status_names();
    }
}

/// Set once the address book has been read from the account.
const ADDRESS_BOOK_META: &str = "address_book_synced_v1";

impl Worker {
    pub(super) fn set_in_address_book(&mut self, id: &str, saved: bool) {
        let changed = if saved {
            self.identity.address_book.insert(id.to_owned())
        } else {
            self.identity.address_book.remove(id)
        };
        if !changed {
            return;
        }
        if let Err(error) = self.archive.set_in_address_book(id, saved) {
            log::warn!("could not store an address book entry: {error}");
        }
        self.emit(Event::AddressBook(vec![(id.to_owned(), saved)]));
    }

    /// Asks once for the whole contact collection. A device linked before the
    /// address book was kept apart would otherwise only learn of later edits.
    pub(super) fn recover_address_book(&mut self) {
        use whatsapp_rust::{AppStateResyncMode, WAPatchName};

        if self
            .archive
            .meta(ADDRESS_BOOK_META)
            .ok()
            .flatten()
            .is_some()
        {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let sender = self.wa_sender.clone();
        let generation = self.session_generation;
        tokio::spawn(async move {
            let name = WAPatchName::CriticalUnblockLow;
            let synced = client
                .resync_app_state([name], AppStateResyncMode::Snapshot)
                .await
                .is_ok_and(|report| report.all_synced() && report.synced.contains(&name));
            // The same queue as the replayed contacts, so they land first.
            let _ = sender.send(RuntimeEvent::AddressBookRecovered { generation, synced });
        });
    }

    pub(super) fn address_book_recovered(&mut self, generation: u64, synced: bool) {
        // An empty answer is not trusted: the next connection asks again.
        if generation != self.session_generation || !synced || self.identity.address_book.is_empty()
        {
            return;
        }
        if let Err(error) = self.archive.set_meta(ADDRESS_BOOK_META, "complete") {
            log::warn!("could not remember the address book sync: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_wire_round_trip_preserves_vcard_quote_and_expiration() {
        let contact = ContactCard::from_saved("15555550123@s.whatsapp.net", "Ada Example").unwrap();
        let context = from_default!(wa::ContextInfo {
            stanza_id: Some("QUOTED".into()),
        });
        let mut wire = contact_message(&contact, Some(context));
        assert_eq!(
            apply_ephemeral_expiration(&mut wire, Some(3600)),
            Some(3600)
        );
        let decoded = wa::Message::decode(&mut wire.encode_to_vec().as_slice()).unwrap();
        assert_eq!(
            classify(&decoded),
            Some(Content::Contact {
                display_name: contact.name,
                vcard: contact.vcard
            })
        );
        let context = &decoded.contact_message.as_option().unwrap().context_info;
        assert_eq!(context.stanza_id.as_deref(), Some("QUOTED"));
        assert_eq!(context.expiration, Some(3600));
    }
}
