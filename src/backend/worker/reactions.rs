//! Reaction ingestion and decryption for live messages and history snapshots.

use super::*;

impl Worker {
    pub(super) fn store_plain_reaction(
        &mut self,
        chat: &str,
        sender: &str,
        from_me: bool,
        reaction: &wa::message::ReactionMessage,
    ) {
        let Some(target) = reaction
            .key
            .as_option()
            .and_then(|key| key.id.clone())
            .filter(|id| !id.is_empty())
        else {
            return;
        };
        let emoji = reaction_emoji(reaction.text.as_deref(), reaction.grouping_key.as_deref())
            .unwrap_or_default();
        self.store_reaction(chat, &target, sender, from_me, &emoji);
    }

    pub(super) fn store_enc_reaction(
        &mut self,
        chat: &str,
        sender: &str,
        from_me: bool,
        message: &wa::Message,
    ) {
        let Some(env) = extract_secret_encrypted(message) else {
            return;
        };
        if env.kind != SecretEncKind::EncReaction {
            return;
        }
        let Some(target) = env.target_id().filter(|id| !id.is_empty()) else {
            return;
        };
        let Some(emoji) =
            self.decrypt_enc_reaction(chat, target, sender, env.enc_payload, env.enc_iv, None)
        else {
            return;
        };
        self.store_reaction(chat, target, sender, from_me, &emoji);
    }

    fn store_reaction(
        &mut self,
        chat: &str,
        target: &str,
        sender: &str,
        from_me: bool,
        emoji: &str,
    ) {
        if let Ok(Some(updated)) = self
            .archive
            .set_reaction(chat, target, sender, from_me, emoji)
        {
            self.emit(Event::MessageUpdated(Box::new(updated)));
        }
    }

    pub(super) fn apply_history_reaction(
        &mut self,
        chat: &str,
        reaction: HistoryReaction,
        secrets: &HashMap<String, Vec<u8>>,
    ) {
        let sender = if reaction.from_me {
            self.me()
        } else {
            reaction
                .sender
                .as_deref()
                .map(|sender| self.canonical_str(sender))
                .unwrap_or_else(|| chat.to_owned())
        };
        let emoji = match reaction.body {
            HistoryReactionBody::Plain(emoji) => emoji,
            HistoryReactionBody::Encrypted { payload, iv } => {
                let Some(emoji) = self.decrypt_enc_reaction(
                    chat,
                    &reaction.target,
                    &sender,
                    &payload,
                    &iv,
                    Some(secrets),
                ) else {
                    return;
                };
                emoji
            }
        };
        self.store_reaction(chat, &reaction.target, &sender, reaction.from_me, &emoji);
    }

    fn decrypt_enc_reaction(
        &self,
        chat: &str,
        target: &str,
        reactor: &str,
        payload: &[u8],
        iv: &[u8],
        secrets: Option<&HashMap<String, Vec<u8>>>,
    ) -> Option<String> {
        let parent = self.archive.message(chat, target).ok().flatten()?;
        let secret = secrets
            .and_then(|secrets| secrets.get(target).cloned())
            .or_else(|| {
                self.archive
                    .poll_key(chat, target)
                    .ok()
                    .flatten()
                    .map(|(_, secret)| secret)
            })
            .or_else(|| {
                self.archive
                    .raw(chat, target)
                    .ok()
                    .flatten()
                    .as_deref()
                    .and_then(message_secret_from_raw)
            })?;
        let parent_jid = Self::jid_of(&parent.sender)?;
        let reactor_jid = Self::jid_of(reactor)?;
        let fallback_parent = self.alt_jid(&parent_jid);
        let fallback_reactor = self.alt_jid(&reactor_jid);
        let inner = decrypt_secret_encrypted_with_fallback(
            payload,
            iv,
            &secret,
            SecretEncKind::EncReaction,
            target,
            &parent_jid,
            &reactor_jid,
            fallback_parent.as_ref(),
            fallback_reactor.as_ref(),
        )
        .ok()?;
        let reaction = inner.reaction_message.as_option()?;
        Some(
            reaction_emoji(reaction.text.as_deref(), reaction.grouping_key.as_deref())
                .unwrap_or_default(),
        )
    }

    fn alt_jid(&self, jid: &Jid) -> Option<Jid> {
        if jid.is_lid() {
            let pn = self.identity.lid_to_pn.get(jid.user_base())?;
            format!("{pn}@s.whatsapp.net").parse().ok()
        } else {
            self.identity.lid_to_pn.iter().find_map(|(lid, pn)| {
                (*pn == jid.user_base())
                    .then(|| format!("{lid}@lid").parse().ok())
                    .flatten()
            })
        }
    }
}

impl Worker {
    pub(super) fn react(&mut self, chat: ChatId, id: String, emoji: String) {
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        if jid.is_newsletter() {
            let Some(server_id) = self.archive.message_server_id(&chat, &id).ok().flatten() else {
                self.emit(Event::Error(
                    "This channel post is still syncing. Try reacting again in a moment."
                        .to_owned(),
                ));
                return;
            };
            if !self
                .channel_reactions_sending
                .insert((chat.clone(), id.clone()))
            {
                return;
            }
            let generation = self.session_generation;
            let subscription = self.channel_subscription(&chat);
            let commands = self.commands.clone();
            tokio::spawn(async move {
                let accepted = newsletters::confirmed_channel_send(
                    &client,
                    &jid,
                    client
                        .newsletter()
                        .send_reaction_raw(&jid, server_id, &emoji),
                )
                .await
                .is_some();
                let _ = Completion {
                    generation,
                    done: Done::ChannelReacted {
                        subscription,
                        chat,
                        message: id,
                        emoji,
                        accepted,
                    },
                }
                .send(&commands);
            });
            return;
        }
        let Ok(Some(target)) = self.archive.message(&chat, &id) else {
            return;
        };
        let me = self.me();
        if let Ok(Some(updated)) = self.archive.set_reaction(&chat, &id, &me, true, &emoji) {
            self.emit(Event::MessageUpdated(Box::new(updated)));
        }
        let key = from_default!(wa::MessageKey {
            remote_jid: Some(chat.clone()),
            from_me: Some(target.from_me),
            id: Some(id),
            participant: (jid.is_group() && !target.from_me).then(|| target.sender.clone()),
        });
        tokio::spawn(async move {
            if client.send_reaction_raw(jid, key, &emoji).await.is_err() {
                log::warn!("could not send a reaction");
            }
        });
    }

    pub(super) fn finish_channel_reaction(
        &mut self,
        chat: ChatId,
        id: String,
        emoji: String,
        accepted: bool,
    ) {
        let key = (chat, id);
        if !self.channel_reactions_sending.remove(&key) {
            return;
        }
        if !accepted {
            self.emit(Event::Error("Could not send your reaction.".into()));
            return;
        }
        let (chat, id) = key;
        for refresh in self.channel_refreshes(&chat) {
            refresh.reactions.insert(id.clone());
        }
        match self.archive.set_my_channel_reaction(&chat, &id, &emoji) {
            Ok(Some(updated)) => self.emit(Event::MessageUpdated(Box::new(updated))),
            Ok(None) => {}
            Err(_) => self.emit(Event::Error("Could not save your reaction.".into())),
        }
    }
}
