use super::*;

/// `message` with the text or caption `row` shows. An edit changes only the
/// archived content: the raw protobuf keeps the body from before it, together
/// with the attachment keys and the secret that later events refer to.
pub(super) fn with_current_text(mut message: wa::Message, row: &Message) -> wa::Message {
    if !row.edited {
        return message;
    }
    let preview_before = match classify(&message) {
        Some(Content::Text { preview, .. }) => preview,
        _ => None,
    };
    let base = base_message_mut(&mut message);
    match &row.content {
        Content::Text { text, preview } => {
            let preview = preview.clone();
            if let Some(extended) = base.extended_text_message.as_option_mut() {
                if preview.is_none() || preview != preview_before {
                    // The old card belongs to a link the text may have lost.
                    let old = std::mem::take(extended);
                    extended.text_argb = old.text_argb;
                    extended.background_argb = old.background_argb;
                    extended.font = old.font;
                    extended.context_info = old.context_info;
                    if let Some(preview) = preview {
                        extended.matched_text = Some(preview.url);
                        extended.title = preview.title;
                        extended.description = preview.description;
                    }
                }
                extended.text = Some(text.clone());
                base.conversation = None;
            } else {
                // Plain text, or the answer to a button the edit replaced.
                let wire = outgoing_text(text.clone(), context_of(base).cloned(), &[]);
                *base = match preview {
                    Some(preview) => with_link_preview(wire, text, preview, None, None),
                    None => wire,
                };
            }
        }
        Content::Image { caption, .. } => {
            if let Some(image) = base.image_message.as_option_mut() {
                image.caption = caption.clone();
            }
        }
        Content::Video { caption, .. } => {
            if let Some(video) = base.video_message.as_option_mut() {
                video.caption = caption.clone();
            } else if let Some(video) = base.ptv_message.as_option_mut() {
                video.caption = caption.clone();
            }
        }
        Content::Document { caption, .. } => {
            if let Some(document) = base.document_message.as_option_mut() {
                document.caption = caption.clone();
            }
        }
        _ => {}
    }
    message
}

impl Worker {
    pub(super) fn forward_message(
        &mut self,
        from_chat: ChatId,
        message_id: String,
        to_chat: ChatId,
    ) {
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&to_chat)) else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let Ok(Some(source)) = self.archive.message(&from_chat, &message_id) else {
            self.emit(Event::Error(
                "This message is not stored on this computer".to_owned(),
            ));
            return;
        };
        if matches!(
            source.content,
            Content::Revoked
                | Content::System { .. }
                | Content::Unsupported { .. }
                | Content::Call { .. }
                | Content::Poll { .. }
                | Content::Buttons { .. }
                | Content::List { .. }
                | Content::Template { .. }
        ) {
            self.emit(Event::Error("This message cannot be forwarded".to_owned()));
            return;
        }
        let Ok(Some(raw)) = self.archive.raw(&from_chat, &message_id) else {
            self.emit(Event::Error(
                "The original message data is not available to forward".to_owned(),
            ));
            return;
        };
        let Ok(original) = wa::Message::decode_from_slice(&raw) else {
            self.emit(Event::Error(
                "The original message data could not be read".to_owned(),
            ));
            return;
        };
        let original = with_current_text(original, &source);
        // whatsapp-rust owns the forwarding rules: unwrap transient wrappers,
        // strip quote chains and secrets, and retain reusable media metadata.
        let (message, expiration) =
            outgoing_forward(&original, self.ephemeral_expiration(&to_chat));
        let id = client.generate_message_id().into_string();
        let session_generation = self.session_generation;
        let session_generation_shared = self.session_generation_shared.clone();
        let mentions = self.mentions_of(&mentioned_of(&message));
        let thumbnail = thumbnail_of(&message).or_else(|| {
            source
                .thumbnail
                .clone()
                .filter(|bytes| crate::native_media::is_inline_thumbnail(bytes))
        });
        let row = forwarded_row(
            source,
            to_chat.clone(),
            self.me(),
            id.clone(),
            crate::util::now(),
            mentions,
            thumbnail,
        );
        self.store_message_with_expiry(row, Some(message.encode_to_vec()), None, expiration);
        self.forward_tails.retain(|_, send| !send.is_finished());
        let previous = self.forward_tails.remove(&to_chat);
        let destination = to_chat.clone();
        let send = send_outgoing(
            OutgoingSession {
                client,
                commands: self.commands.clone(),
                generation: session_generation,
                generation_shared: session_generation_shared,
            },
            to_chat,
            jid,
            id,
            message,
            expiration,
        );
        let tail = tokio::spawn(async move {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            send.await
        });
        self.forward_tails.insert(destination, tail);
    }

    pub(super) fn send_text(
        &mut self,
        chat: ChatId,
        text: String,
        quoting: Option<String>,
        mentions: Vec<String>,
        link_preview: Option<crate::model::LinkPreview>,
    ) {
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            self.emit(Event::Sent {
                chat,
                success: false,
            });
            return;
        };
        let (context, quoted_row) = self.quote_context(&chat, quoting.as_deref());
        let mut message = outgoing_text(text.clone(), context, &mentions);
        let expiration = self.apply_ephemeral(&chat, &mut message);
        let mut link_preview =
            link_preview.filter(|preview| link_preview::matches_text(&text, preview));
        let thumbnail = link_preview
            .as_mut()
            .and_then(|preview| preview.thumbnail.take());
        if let Some(preview) = &link_preview {
            message = with_link_preview(
                message,
                &text,
                preview.clone(),
                thumbnail.clone(),
                expiration,
            );
        }
        let mentions = self.mentions_of(&mentions);
        let id = client.generate_message_id().into_string();
        let session_generation = self.session_generation;
        let session_generation_shared = self.session_generation_shared.clone();
        let row = Message {
            id: id.clone(),
            chat: chat.clone(),
            sender: self.me(),
            sender_name: None,
            from_me: true,
            timestamp: crate::util::now(),
            content: link_preview.as_ref().map_or_else(
                || Content::text(text.clone()),
                |preview| Content::Text {
                    text: text.clone(),
                    preview: Some(preview.clone()),
                },
            ),
            status: Delivery::Pending,
            delivered_at: None,
            read_at: None,
            quoted: quoted_row,
            reactions: Vec::new(),
            edited: false,
            mentions,
            forwarded: false,
            thumbnail,
        };
        self.store_message_with_expiry(row, Some(message.encode_to_vec()), None, expiration);
        let session = OutgoingSession {
            client,
            commands: self.commands.clone(),
            generation: session_generation,
            generation_shared: session_generation_shared,
        };
        tokio::spawn(
            async move { send_outgoing(session, chat, jid, id, message, expiration).await },
        );
    }

    pub(super) fn set_link_previews(&self, enabled: bool) {
        if self.archive.set_meta(LOCAL_LINK_PREVIEWS, "1").is_err() {
            log::warn!("could not record the local link-preview override");
        }
        let Some(client) = self.client.clone() else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        tokio::spawn(async move {
            if let Err(error) = client
                .app_state_settings()
                .set_link_previews_disabled(!enabled)
                .await
            {
                log::warn!("link-preview setting was not synced: {error}");
            }
        });
    }

    /// Builds protocol context and archive metadata for an available quoted message.
    pub(super) fn quote_context(
        &self,
        chat: &ChatId,
        quoting: Option<&str>,
    ) -> (Option<wa::ContextInfo>, Option<Quoted>) {
        let Some((context, row)) = quoting.and_then(|id| {
            let raw = self.archive.raw(chat, id).ok().flatten()?;
            let quoted = wa::Message::decode_from_slice(&raw).ok()?;
            let row = self.archive.message(chat, id).ok().flatten()?;
            let quoted = with_current_text(quoted, &row);
            let jid = Self::jid_of(chat)?;
            let sender = Self::jid_of(&row.sender).unwrap_or_else(|| jid.clone());
            let context = whatsapp_rust::wacore::proto_helpers::build_quote_context_with_info(
                row.id.clone(),
                &sender,
                &jid,
                &jid,
                &quoted,
            );
            Some((context, row))
        }) else {
            return (None, None);
        };
        let quoted = Quoted {
            mentions: row.mentions.clone(),
            id: row.id,
            sender_name: if row.from_me {
                Some("You".to_owned())
            } else {
                row.sender_name
                    .clone()
                    .or_else(|| self.name_for(&row.sender))
            },
            sender: row.sender,
            summary: row.content.summary(),
        };
        (Some(context), Some(quoted))
    }

    pub(super) fn begin_channel_edit(&mut self, chat: &str, id: &str) -> bool {
        // Edits and revokes reuse the post ID as their ACK identifier.
        let key = (chat.to_owned(), id.to_owned());
        !self.pending_revokes.contains_key(&key) && self.channel_edits_sending.insert(key)
    }

    pub(super) fn edit_text(
        &mut self,
        chat: ChatId,
        id: String,
        text: String,
        mentions: Vec<String>,
    ) {
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            self.emit(Event::Edited {
                chat,
                id,
                success: false,
            });
            return;
        };
        if jid.is_newsletter() && !self.begin_channel_edit(&chat, &id) {
            self.emit(Event::Edited {
                chat,
                id,
                success: false,
            });
            self.emit(Event::Error("Could not edit the message".to_owned()));
            return;
        }
        let content = Content::text(text.clone());
        let mention_rows = self.mentions_of(&mentions);
        let mut message = outgoing_text(text, None, &mentions);
        self.apply_ephemeral(&chat, &mut message);
        let commands = self.commands.clone();
        let subscription = jid
            .is_newsletter()
            .then(|| self.channel_subscription(&chat));
        let session_generation = self.session_generation;
        tokio::spawn(async move {
            let success = if jid.is_newsletter() {
                newsletters::confirmed_post_change(
                    &client,
                    &jid,
                    &id,
                    client.newsletter().edit_message_raw(&jid, &id, message),
                )
                .await
            } else {
                client
                    .edit_message_raw(jid, id.clone(), message, Default::default())
                    .await
                    .is_ok()
            };
            let _ = Completion {
                generation: session_generation,
                done: Done::Edited {
                    subscription,
                    chat,
                    id,
                    success,
                    content,
                    mentions: mention_rows,
                },
            }
            .send(&commands);
        });
    }
}
