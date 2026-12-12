use super::*;

impl Worker {
    pub(in crate::backend::worker) fn save_contact(
        &mut self,
        session_generation: Option<u64>,
        id: String,
        full_name: String,
        first_name: Option<String>,
        to_phone: bool,
    ) {
        if !self.privacy.privacy_ready
            || self.archive_cleanup_failed
            || session_generation.is_some_and(|generation| generation != self.session_generation)
        {
            self.emit(Event::Error(
                "Contact cannot be saved until account sync is ready.".to_owned(),
            ));
            return;
        }
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&id)) else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let commands = self.commands.clone();
        let session_generation = self.session_generation;
        tokio::spawn(async move {
            let error = client
                .chat_actions()
                .save_contact(&jid, Some(full_name.clone()), first_name, to_phone)
                .await
                .err()
                .map(|error| error.to_string());
            let _ = Completion {
                generation: session_generation,
                done: Done::ContactSaved {
                    id,
                    name: full_name,
                    error,
                },
            }
            .send(&commands);
        });
    }

    pub(in crate::backend::worker) fn contact_saved(
        &mut self,
        id: String,
        name: String,
        error: Option<String>,
    ) {
        if let Some(error) = error {
            self.emit(Event::Error(format!("Could not save contact: {error}")));
            return;
        }
        let contact = Contact {
            id: id.clone(),
            full_name: Some(name.clone()),
            push_name: None,
        };
        if let Err(error) = self.archive.upsert_contact(&contact) {
            log::warn!("could not store the contact: {error}");
        }
        self.set_in_address_book(&id, true);
        // Preserve the stored push name during contact updates.
        let stored = self.archive.contact(&id).ok().flatten().unwrap_or(contact);
        self.emit(Event::Contacts(vec![stored]));
        self.emit(Event::Info(format!("Added {name} to contacts")));
        self.emit_chat(&id);
    }

    pub(in crate::backend::worker) fn check_new_contact(
        &mut self,
        phone: String,
        full_name: Option<String>,
        first_name: Option<String>,
        to_phone: bool,
    ) {
        if !self.privacy.privacy_ready || self.archive_cleanup_failed {
            self.emit(Event::Error(
                "Wait for account sync to finish before adding a contact.".to_owned(),
            ));
            return;
        }
        let Some(client) = self.client.clone() else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let commands = self.commands.clone();
        let jid = Jid::pn(&phone);
        let session_generation = self.session_generation;
        tokio::spawn(async move {
            // Use WhatsApp's registration check before opening the chat.
            match client.contacts().is_on_whatsapp(&[jid]).await {
                Ok(results) => {
                    let registered = results.iter().any(|result| result.is_registered);
                    let lid = results
                        .iter()
                        .find(|result| {
                            result.is_registered
                                && result.jid.user_base() == phone
                                && result.jid.is_pn()
                        })
                        .and_then(|result| result.lid.as_ref())
                        .filter(|lid| lid.is_lid())
                        .map(|lid| lid.user_base().to_owned());
                    let _ = Completion {
                        generation: session_generation,
                        done: Done::ContactChecked {
                            phone,
                            full_name,
                            first_name,
                            to_phone,
                            registered,
                            lid,
                        },
                    }
                    .send(&commands);
                }
                Err(_) => {
                    log::debug!("number registration check failed");
                    let _ = Completion {
                        generation: session_generation,
                        done: Done::ContactCheckFailed {},
                    }
                    .send(&commands);
                }
            }
        });
    }

    pub(in crate::backend::worker) fn contact_checked(
        &mut self,
        session_generation: u64,
        phone: String,
        names: (Option<String>, Option<String>),
        to_phone: bool,
        registered: bool,
        lid: Option<String>,
    ) {
        let (full_name, first_name) = names;
        if !self.privacy.privacy_ready || self.archive_cleanup_failed {
            return;
        }
        if !registered {
            self.emit(Event::Error(format!(
                "{} is not on WhatsApp",
                crate::util::phone(&phone)
            )));
            return;
        }
        let id = format!("{phone}@s.whatsapp.net");
        if let Some(lid) = lid {
            self.learn_lid(&lid, &phone);
        }
        if let Some(full_name) = full_name.clone() {
            let _ = self.commands.send(Command::SaveContact {
                session_generation: Some(session_generation),
                id: id.clone(),
                full_name,
                first_name,
                to_phone,
            });
        }
        self.emit(Event::ContactReady {
            id,
            name: full_name,
        });
    }
}
