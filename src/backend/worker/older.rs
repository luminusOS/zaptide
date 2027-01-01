use super::*;

impl Worker {
    pub(super) fn index_hd_image(
        &self,
        chat: &str,
        id: &str,
        raw: &[u8],
    ) -> rusqlite::Result<bool> {
        let parent = wa::Message::decode_from_slice(raw)
            .ok()
            .and_then(|message| {
                let key = protocol::hd_image_parent(&message)?;
                if key
                    .remote_jid
                    .as_deref()
                    .filter(|jid| !jid.is_empty())
                    .is_some_and(|jid| self.canonical_str(jid) != chat)
                {
                    return None;
                }
                key.id
                    .as_ref()
                    .filter(|parent| parent.as_str() != id)
                    .cloned()
            });
        self.archive
            .set_hd_image_parent(chat, id, raw, parent.as_deref())
    }

    /// Shows a downloaded HD file in place of the standard one and tells the
    /// transcript the copy exists. The standard file stays in the archive.
    pub(super) fn polish_hd(&self, message: &mut Message) {
        if !matches!(message.content, Content::Image { .. }) {
            return;
        }
        let Some(child) = self
            .archive
            .hd_image_child(message)
            .ok()
            .flatten()
            .and_then(|id| self.archive.message(&message.chat, &id).ok().flatten())
        else {
            return;
        };
        let Content::Image { media: hd, .. } = child.content else {
            return;
        };
        let path = hd.path.filter(|path| path.is_file());
        self.emit(Event::HdCopy {
            chat: message.chat.clone(),
            message: message.id.clone(),
            copy: crate::model::HdCopy {
                id: child.id,
                size: hd.size,
                downloaded: path.is_some(),
            },
        });
        if let Content::Image { media, .. } = &mut message.content
            && path.is_some()
        {
            media.path = path;
        }
    }

    /// Refreshes the standard photo when `id` is its HD copy.
    pub(super) fn emit_hd_parent(&self, chat: &str, id: &str) {
        let parent = self
            .archive
            .message(chat, id)
            .ok()
            .flatten()
            .and_then(|message| self.archive.hd_image_parent_of(&message).ok().flatten());
        if let Some(parent) = parent {
            self.emit_message(chat, &parent);
        }
    }

    /// Complete only requests identified by the phone's response session id.
    pub(super) fn answer_older(
        &mut self,
        filed: Vec<(ChatId, usize, Option<bool>)>,
        protocol_id: Option<String>,
    ) {
        let Some(protocol_id) = protocol_id else {
            // ON_DEMAND type alone cannot identify which local retry produced this chunk.
            return;
        };
        for (chat, count, more_on_phone) in filed {
            let canonical = self.canonical_str(&chat);
            let matching: Vec<_> = self
                .older
                .pending_older
                .keys()
                .filter(|known| self.canonical_str(known) == canonical)
                .cloned()
                .collect();
            for chat in matching {
                let Some(request) = self.older.pending_older.get_mut(&chat) else {
                    continue;
                };
                if request.protocol_id.as_deref() == Some(protocol_id.as_str()) {
                    self.record_older_response(chat, count, more_on_phone);
                } else if request.protocol_id.is_none() {
                    if let Some(early) = request.early_responses.get_mut(&protocol_id) {
                        early.received_count = early.received_count.saturating_add(count);
                        if let Some(more_on_phone) = more_on_phone {
                            early.more_on_phone = Some(more_on_phone);
                        }
                    } else if request.early_responses.len() < MAX_EARLY_HISTORY_IDS {
                        let mut early = EarlyOlderResponse {
                            received_count: count,
                            ..Default::default()
                        };
                        early.more_on_phone = more_on_phone;
                        request.early_responses.insert(protocol_id.clone(), early);
                    } else {
                        log::warn!(
                            "too many unrelated history IDs arrived before request registration"
                        );
                    }
                }
            }
        }
    }

    pub(super) fn record_older_response(
        &mut self,
        chat: ChatId,
        count: usize,
        more_on_phone: Option<bool>,
    ) {
        let Some(request) = self.older.pending_older.get_mut(&chat) else {
            return;
        };
        request.received_count = request.received_count.saturating_add(count);
        // `more_on_phone` comes from EndOfHistoryTransferType and marks the target chat's final chunk.
        if let Some(more_on_phone) = more_on_phone {
            request.more_on_phone = Some(more_on_phone);
        }
        if request.more_on_phone.is_some() {
            let request = self
                .older
                .pending_older
                .remove(&chat)
                .expect("request still present");
            self.finish_older_request(
                chat.clone(),
                request.received_count,
                request.more_on_phone,
                request.before,
                request.request,
            );
            if let Some((queued, before)) = request.queued {
                self.finish_older_request(
                    chat,
                    request.received_count,
                    request.more_on_phone,
                    before,
                    queued,
                );
            }
        }
    }

    pub(super) fn finish_older_request(
        &mut self,
        chat: ChatId,
        count: usize,
        more_on_phone: Option<bool>,
        (before_time, before_id): super::PageKey,
        request: u64,
    ) {
        let archived_chat = self.canonical_str(&chat);
        let mut more = count > 0 && more_on_phone != Some(false);
        match self
            .archive
            .visible_messages(&archived_chat, Some((before_time, &before_id)), 501)
        {
            Ok(mut messages) => {
                if messages.len() > 500 {
                    messages.remove(0);
                    more = true;
                }
                for message in &mut messages {
                    self.polish(message);
                }
                self.emit(Event::Messages {
                    request: Some(request),
                    chat: chat.clone(),
                    messages,
                    keep_states: Vec::new(),
                    older: true,
                    complete: crate::model::is_channel_id(&chat) && !more,
                })
            }
            Err(error) => log::warn!("could not read older messages: {error}"),
        }
        self.emit(Event::OlderFetched {
            chat,
            more,
            request,
        });
    }

    pub(super) fn older_request_started(
        &mut self,
        chat: ChatId,
        request_id: u64,
        protocol_id: String,
    ) {
        let Some(request) = self.older.pending_older.get_mut(&chat) else {
            return;
        };
        if request.request_id != request_id {
            return;
        }
        request.protocol_id = Some(protocol_id.clone());
        let early = request.early_responses.remove(&protocol_id);
        if let Some(early) = early {
            self.record_older_response(chat, early.received_count, early.more_on_phone);
        }
    }

    /// Times out unanswered phone-history requests.
    pub(super) fn expire_older_requests(&mut self) {
        let expired: Vec<ChatId> = self
            .older
            .pending_older
            .iter()
            .filter(|(_, request)| request.asked.elapsed() > PHONE_PATIENCE)
            .map(|(chat, _)| chat.clone())
            .collect();
        for chat in expired {
            let pending = self
                .older
                .pending_older
                .remove(&chat)
                .expect("request still present");

            self.emit(Event::OlderFetched {
                chat: chat.clone(),
                more: true,
                request: pending.request,
            });
            if let Some((request, before)) = pending.queued {
                self.retry_queued_older(chat.clone(), request, before);
            }
            // Report the timeout once per chat; later retries back off silently.
            if self.older.older_warned.insert(chat) {
                self.emit(Event::Error(
                    "Your phone did not send older messages. Check that it is online".to_owned(),
                ));
            }
        }
    }

    pub(super) fn retry_queued_older(
        &mut self,
        chat: ChatId,
        request: u64,
        before: super::PageKey,
    ) {
        self.fetch_older(chat, request, Some(before));
    }

    pub(super) fn fetch_older(
        &mut self,
        chat: ChatId,
        request: u64,
        before: Option<super::PageKey>,
    ) {
        if self.archive_cleanup_failed {
            return;
        }
        if crate::model::is_channel_id(&chat) {
            self.fetch_older_channel_posts(chat, request, before);
            return;
        }
        // An answer the window did not wait for is already archived; asking
        // the phone for what precedes it would leave a gap in the transcript.
        if let Some(before) = &before
            && self
                .archive
                .visible_messages(&self.canonical_str(&chat), Some((before.0, &before.1)), 1)
                .is_ok_and(|messages| !messages.is_empty())
        {
            self.finish_older_request(chat, 1, Some(true), before.clone(), request);
            return;
        }

        if self.older.pending_older.contains_key(&chat) {
            let before = before.unwrap_or_else(|| (i64::MAX, String::new()));
            self.older.pending_older.get_mut(&chat).unwrap().queued = Some((request, before));

            return;
        }
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            // Offline requests retry after reconnection; the banner shows state.
            self.emit(Event::OlderFetched {
                chat,
                more: true,
                request,
            });
            return;
        };
        // Chats without messages request history from the current time.
        let (id, from_me, timestamp) = match self.archive.oldest(&chat) {
            Ok(Some(oldest)) => (oldest.id, oldest.from_me, oldest.timestamp),
            _ => (String::new(), false, crate::util::now()),
        };
        let asked = Instant::now();
        self.older.next_older_request_id = self.older.next_older_request_id.wrapping_add(1);
        let request_id = self.older.next_older_request_id;
        self.older.pending_older.insert(
            chat.clone(),
            PendingOlder {
                request,
                queued: None,
                request_id,
                asked,
                before: (timestamp, id.clone()),
                protocol_id: None,
                received_count: 0,
                more_on_phone: None,
                early_responses: HashMap::new(),
            },
        );
        let commands = self.commands.clone();
        let session_generation = self.session_generation;
        tokio::spawn(async move {
            // The pinned library documents the returned stanza ID as the
            // correlation value carried by peerDataRequestSessionId.
            match client
                // Despite its `Ms` name, the protocol field takes Unix seconds.
                // https://github.com/tulir/whatsmeow/commit/54650307d891f89ab346a57953d316106caee371
                .fetch_message_history(&jid, &id, from_me, timestamp, PHONE_BATCH)
                .await
            {
                Ok(protocol_id) => {
                    let _ = Completion {
                        generation: session_generation,
                        done: Done::OlderStarted {
                            request_id,
                            chat,
                            protocol_id,
                        },
                    }
                    .send(&commands);
                }
                Err(error) => {
                    log::warn!("could not request older messages");
                    let _ = Completion {
                        generation: session_generation,
                        done: Done::OlderFailed {
                            request_id,
                            chat: chat.clone(),
                            error: format!(
                                "Could not request older messages from your phone: {error}"
                            ),
                        },
                    }
                    .send(&commands);
                }
            }
        });
    }
}

impl Worker {
    pub(super) fn load_chat(&mut self, chat: ChatId, before: Option<super::PageKey>, request: u64) {
        if before.is_none()
            && let Ok(ids) = self.archive.starred_ids(&chat)
        {
            self.emit(Event::StarredIds {
                chat: chat.clone(),
                ids,
            });
        }
        if before.is_none() {
            self.emit_pin(&chat);
        }
        if before.is_none() {
            self.newsletter_history_end = false;
            if crate::model::is_channel_id(&chat) {
                self.newsletter_open_chat = Some(chat.clone());
            } else {
                self.newsletter_open_chat = None;
            }
        }
        self.send_page(&chat, before.clone(), Some(request));
        if before.is_none() && crate::model::is_channel_id(&chat) {
            self.on_open_channel(&chat);
        }
        if before.is_none() && ChatKind::from_id(&chat) == ChatKind::Group {
            self.request_group_info(&chat, false);
        }
        if before.is_none()
            && ChatKind::from_id(&chat) == ChatKind::Direct
            && chat != self.me()
            && self.presence_subscribed.insert(chat.clone())
            && let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat))
        {
            tokio::spawn(async move {
                if let Err(error) = client.presence().subscribe(jid).await {
                    log::debug!("presence not subscribed: {error}");
                }
            });
        }
    }

    /// Sends one page of the archive, the newest one or the one before
    /// `before`.
    pub(super) fn send_page(
        &mut self,
        chat: &ChatId,
        before: Option<super::PageKey>,
        request: Option<u64>,
    ) {
        if self.withhold(WithheldPage::Page(chat.clone(), before.clone(), request)) {
            return;
        }
        if self.archive_cleanup_failed {
            self.emit(Event::Error(
                "Local conversation cleanup must finish before chats can be opened.".to_owned(),
            ));
            return;
        }
        match self.archive.visible_messages(
            chat,
            before.as_ref().map(|(time, id)| (*time, id.as_str())),
            PAGE + 1,
        ) {
            Ok(mut messages) => {
                let local_end = messages.len() <= PAGE;
                if !local_end {
                    messages.remove(0);
                }
                let remote_pending = self.newsletter_open_chat.as_ref() == Some(chat)
                    && !self.newsletter_history_end;
                if remote_pending
                    && messages.is_empty()
                    && let (Some(key), Some(request)) = (before.as_ref(), request)
                {
                    self.fetch_older_channel_posts(chat.clone(), request, Some(key.clone()));
                    return;
                }
                for message in &mut messages {
                    self.polish(message);
                }
                self.emit(Event::Messages {
                    request,
                    chat: chat.clone(),
                    messages,
                    keep_states: Vec::new(),
                    older: before.is_some(),
                    complete: local_end && !remote_pending,
                });
            }
            Err(error) => self.emit(Event::Error(format!("Could not read the chat: {error}"))),
        }
    }

    /// Keeps a transcript read for later while private content is withheld.
    /// Its answer would be dropped, and the interface, having asked once, would
    /// wait for it forever: a chat opened then stayed empty until a new message
    /// arrived.
    pub(super) fn withhold(&mut self, page: WithheldPage) -> bool {
        if self.privacy.privacy_ready {
            return false;
        }
        if !self.privacy.withheld_pages.contains(&page) {
            self.privacy.withheld_pages.push(page);
        }
        true
    }

    pub(super) fn load_until(&mut self, chat: ChatId, id: String, before: super::PageKey) {
        if self.withhold(WithheldPage::Until(
            chat.clone(),
            id.clone(),
            before.clone(),
        )) {
            return;
        }
        if self.archive_cleanup_failed {
            return;
        }
        let Ok(Some(target)) = self.archive.message(&chat, &id) else {
            self.emit(Event::Messages {
                request: None,
                chat: chat.clone(),
                messages: Vec::new(),
                keep_states: Vec::new(),
                older: true,
                complete: false,
            });
            self.emit(Event::Error(
                "This message is not stored on this computer".to_owned(),
            ));
            return;
        };
        match self
            .archive
            .messages_range(&chat, target.timestamp, (before.0, &before.1), 2000)
        {
            Ok(mut messages) => {
                for message in &mut messages {
                    self.polish(message);
                }
                self.emit(Event::Messages {
                    request: None,
                    chat,
                    messages,
                    keep_states: Vec::new(),
                    older: true,
                    complete: false,
                });
            }
            Err(error) => self.emit(Event::Error(format!("Could not read the chat: {error}"))),
        }
    }
}
