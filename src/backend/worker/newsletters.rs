//! WhatsApp channel (`@newsletter`) operations: metadata sync, history paging,
//! live reaction/poll updates, invite previews, following and administration.

use super::*;
use crate::backend::{
    ChannelEdit, ChannelMetadataEntry, FetchedChannelAddOn, FetchedChannelPost, PictureEdit,
};
use crate::model::{ChannelInfo, ChannelRole};

const CHANNEL_PAGE_SIZE: u32 = 50;
const CHANNEL_ADDONS_LIMIT: u32 = 100;

pub(super) struct PendingChannelInvite {
    request: u64,
    // The invite's channel ID is unknown until the lookup completes.
    removed: HashSet<ChatId>,
}

impl PendingChannelInvite {
    pub(super) fn new(request: u64) -> Self {
        Self {
            request,
            removed: HashSet::new(),
        }
    }
}

pub(super) async fn confirmed_channel_send<E>(
    client: &Client,
    jid: &Jid,
    send: impl Future<Output = Result<whatsapp_rust::StanzaId, E>>,
) -> Option<String> {
    // The ACK can arrive before the send future returns its stanza ID.
    let (handler, events) = wa_events::ChannelEventHandler::new();
    let interest = wa_events::EventInterest::of(&[wa_events::EventKind::ServerAck]);
    let _subscription = client.subscribe(interest, handler);
    await_channel_ack(jid, send, events, Duration::from_secs(30)).await
}

pub(super) async fn await_channel_ack<E>(
    jid: &Jid,
    send: impl Future<Output = Result<whatsapp_rust::StanzaId, E>>,
    events: async_channel::Receiver<Arc<wa_events::Event>>,
    timeout: Duration,
) -> Option<String> {
    tokio::time::timeout(timeout, async {
        let stanza = send.await.ok()?;
        while let Ok(event) = events.recv().await {
            if let wa_events::Event::ServerAck(ack) = event.as_ref()
                && stanza.matches_message_ack(ack)
                && ack.from.as_ref().is_none_or(|from| from == jid)
            {
                return ack.error.is_none().then(|| stanza.into_string());
            }
        }
        None
    })
    .await
    .ok()
    .flatten()
}

/// Extracts a WhatsApp channel invite code from a full link or bare token.
pub(crate) fn extract_channel_invite_code(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(url) = url::Url::parse(trimmed) {
        let code = match (url.scheme(), url.host_str()) {
            ("https" | "http", Some("whatsapp.com" | "www.whatsapp.com")) => {
                let mut segments = url.path_segments()?;
                if segments.next()? != "channel" {
                    return None;
                }
                segments.next()?
            }
            ("whatsapp", Some("channel")) => url.path().trim_matches('/'),
            _ => return None,
        };
        return validate_invite_token(code);
    }
    if let Some(rest) = trimmed
        .strip_prefix("whatsapp.com/channel/")
        .or_else(|| trimmed.strip_prefix("www.whatsapp.com/channel/"))
    {
        let code = rest.split(['/', '?', '#']).next().unwrap_or_default();
        return validate_invite_token(code);
    }
    validate_invite_token(trimmed)
}

fn validate_invite_token(token: &str) -> Option<String> {
    let clean = token.trim();
    if !(6..=64).contains(&clean.len()) {
        return None;
    }
    clean
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        .then(|| clean.to_owned())
}

fn map_role(role: Option<whatsapp_rust::features::NewsletterRole>) -> ChannelRole {
    use whatsapp_rust::features::NewsletterRole as R;
    match role {
        Some(R::Owner) => ChannelRole::Owner,
        Some(R::Admin) => ChannelRole::Admin,
        Some(R::Subscriber) => ChannelRole::Subscriber,
        Some(R::Guest) | None => ChannelRole::Guest,
        _ => ChannelRole::Subscriber,
    }
}

fn metadata_entry(
    entry: whatsapp_rust::features::NewsletterMetadata,
    default_role: ChannelRole,
) -> ChannelMetadataEntry {
    let role = match &entry.role {
        Some(_) => map_role(entry.role),
        None => default_role,
    };
    let verified = matches!(
        entry.verification,
        whatsapp_rust::features::NewsletterVerification::Verified
    );
    ChannelMetadataEntry {
        id: entry.jid.to_non_ad_string(),
        name: entry.name,
        info: ChannelInfo {
            description: entry
                .description
                .map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty()),
            subscriber_count: entry.subscriber_count,
            verified,
            invite_code: entry
                .invite_code
                .map(|code| code.trim().to_owned())
                .filter(|code| !code.is_empty()),
            role,
            picture_path: entry.picture_url.filter(|path| !path.is_empty()),
            preview_path: entry.preview_url.filter(|path| !path.is_empty()),
        },
        muted: entry.muted,
    }
}

fn parse_channel_post(
    msg: whatsapp_rust::features::NewsletterMessage,
) -> Option<FetchedChannelPost> {
    use whatsapp_rust::wacore::types::message::EditAttribute;

    let id = msg
        .message_id
        .map(|id| id.into_string())
        .unwrap_or_else(|| format!("srv-{}", msg.server_id));
    let timestamp = i64::try_from(msg.original_timestamp.unwrap_or(msg.timestamp)).unwrap_or(0);
    let sender_name = msg
        .admin_profile
        .as_ref()
        .map(|profile| profile.name.trim().to_owned())
        .filter(|name| !name.is_empty());
    let reactions: Vec<(String, u64)> = msg
        .reactions
        .into_iter()
        .map(|reaction| (reaction.code, reaction.count))
        .collect();
    let poll_tallies: Vec<([u8; 32], u64)> = msg
        .votes
        .into_iter()
        .map(|vote| (vote.option_hash, vote.count))
        .collect();

    if matches!(
        msg.edit,
        EditAttribute::AdminRevoke | EditAttribute::SenderRevoke
    ) {
        return Some(FetchedChannelPost {
            id,
            server_id: msg.server_id,
            timestamp,
            from_me: msg.is_sender,
            sender_name,
            content: Content::Revoked,
            edited: false,
            forwarded: false,
            mentions: Vec::new(),
            thumbnail: None,
            raw: None,
            reactions,
            poll_tallies,
        });
    }

    let proto = msg.message.as_ref()?;
    let mut content = classify(proto)?;
    if let Content::Poll { options, state, .. } = &mut content {
        let hashes: Vec<[u8; 32]> = options
            .iter()
            .map(|option| whatsapp_rust::wacore::poll::compute_option_hash(option))
            .collect();
        let mut counts = vec![0_usize; options.len()];
        for (option_hash, tally) in &poll_tallies {
            if let Some(index) = hashes.iter().position(|hash| hash == option_hash) {
                counts[index] = usize::try_from(*tally).unwrap_or(usize::MAX);
            }
        }
        state.voters = counts
            .iter()
            .fold(0_usize, |acc, &count| acc.saturating_add(count));
        state.counts = counts;
        state.can_vote = true;
        state.history_complete = true;
    }

    let base = base_message(proto);
    let edited = matches!(
        msg.edit,
        EditAttribute::AdminEdit | EditAttribute::MessageEdit
    ) || msg.last_edit_timestamp_ms.is_some();

    Some(FetchedChannelPost {
        id,
        server_id: msg.server_id,
        timestamp,
        from_me: msg.is_sender,
        sender_name,
        content,
        edited,
        forwarded: forwarded_of(base),
        mentions: mentioned_of(base),
        thumbnail: thumbnail_of(base),
        raw: Some(proto.encode_to_vec()),
        reactions,
        poll_tallies,
    })
}

impl Worker {
    pub(super) fn clear_newsletter_state(&mut self) {
        self.newsletter_names.clear();
        self.newsletter_requested.clear();
        self.newsletter_queue.clear();
        self.newsletter_running = false;
        self.newsletter_list_running = false;
        self.newsletter_list_pending = false;
        self.newsletter_retry.clear();
        self.newsletter_tries.clear();
        self.newsletter_live_until.clear();
        self.newsletter_fetching.clear();
        self.channel_reactions_sending.clear();
        self.newsletter_invite = None;
        self.newsletter_open_chat = None;
        self.newsletter_history_end = false;
    }

    fn newsletter_retry_delay(tries: u32) -> Duration {
        Duration::from_secs(30 * 2u64.pow(tries.saturating_sub(1).min(5)))
            .min(Duration::from_secs(600))
    }

    pub(super) fn request_newsletter_info(&mut self, id: &str) {
        if !self.newsletter_names.contains_key(id)
            && self.newsletter_requested.insert(id.to_owned())
        {
            self.newsletter_queue.push_back(id.to_owned());
        }
    }

    pub(super) fn fetch_subscribed_newsletters(&mut self) {
        self.newsletter_list_pending = true;
        self.newsletter_tries.retain(|id, tries| {
            if *tries > 7 {
                self.newsletter_requested.remove(id);
                false
            } else {
                true
            }
        });
        let Some(client) = self.client.clone() else {
            return;
        };
        if let Ok(chats) = self.archive.chats() {
            for chat in chats {
                if chat.id.ends_with("@newsletter") {
                    self.request_newsletter_info(&chat.id);
                }
            }
        }
        if self.newsletter_running || self.newsletter_list_running {
            return;
        }
        self.newsletter_list_pending = false;
        let commands = self.commands.clone();
        let generation = self.session_generation;
        self.newsletter_list_running = true;
        tokio::spawn(async move {
            let (entries, list_succeeded) = match tokio::time::timeout(
                Duration::from_secs(30),
                client.newsletter().list_subscribed(),
            )
            .await
            {
                Ok(Ok(entries)) => (
                    entries
                        .into_iter()
                        .map(|entry| metadata_entry(entry, ChannelRole::Subscriber))
                        .collect(),
                    true,
                ),
                _ => {
                    log::warn!("could not fetch subscribed channel metadata");
                    (Vec::new(), false)
                }
            };
            let _ = Completion {
                generation,
                done: Done::NewsletterMetadata {
                    entries,
                    requested: None,
                    list_succeeded,
                },
            }
            .send(&commands);
        });
    }

    pub(super) fn pump_newsletter_info(&mut self) {
        let now = Instant::now();
        if let Some(open) = self.newsletter_open_chat.clone()
            && self
                .newsletter_live_until
                .get(&open)
                .is_none_or(|&until| until <= now)
        {
            self.subscribe_channel_live_updates(&open);
        }
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.newsletter_retry)
            .into_iter()
            .partition(|(at, _)| *at <= now);
        self.newsletter_retry = later;
        for (_, id) in due {
            if !self.newsletter_names.contains_key(&id) {
                self.newsletter_queue.push_back(id);
            }
        }
        if self.newsletter_running
            || self.newsletter_list_running
            || !matches!(self.status, LinkStatus::Connected)
        {
            return;
        }
        if self.newsletter_list_pending {
            self.fetch_subscribed_newsletters();
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let id = loop {
            let Some(id) = self.newsletter_queue.pop_front() else {
                return;
            };
            if self.newsletter_open_chat.as_ref() == Some(&id)
                || !self.newsletter_names.contains_key(&id)
            {
                break id;
            }
        };
        let Some(jid) = Self::jid_of(&id) else { return };
        self.newsletter_running = true;
        let commands = self.commands.clone();
        let generation = self.session_generation;
        tokio::spawn(async move {
            let entries = match tokio::time::timeout(
                Duration::from_secs(30),
                client.newsletter().get_metadata(&jid),
            )
            .await
            {
                Ok(Ok(entry)) => vec![metadata_entry(entry, ChannelRole::Guest)],
                _ => {
                    log::warn!("could not fetch channel metadata");
                    Vec::new()
                }
            };
            let _ = Completion {
                generation,
                done: Done::NewsletterMetadata {
                    entries,
                    requested: Some(id),
                    list_succeeded: false,
                },
            }
            .send(&commands);
        });
    }

    pub(super) fn apply_newsletter_names(
        &mut self,
        names: Vec<(ChatId, String)>,
        requested: Option<ChatId>,
    ) {
        if let Some(id) = requested {
            self.newsletter_running = false;
            if !names
                .iter()
                .any(|(name_id, name)| name_id == &id && !name.trim().is_empty())
            {
                let tries = self.newsletter_tries.entry(id.clone()).or_insert(0);
                *tries += 1;
                if *tries <= 7 {
                    self.newsletter_retry
                        .push((Instant::now() + Self::newsletter_retry_delay(*tries), id));
                }
            } else {
                self.newsletter_tries.remove(&id);
            }
        } else {
            self.newsletter_list_running = false;
        }
        for (id, name) in names {
            if !id.ends_with("@newsletter") || name.trim().is_empty() {
                continue;
            }
            self.newsletter_names.insert(id.clone(), name.clone());
            if self
                .archive
                .chat(&id)
                .ok()
                .flatten()
                .is_some_and(|chat| chat.name != name)
                && self.archive.rename_chat(&id, &name).is_ok()
            {
                self.emit_chat(&id);
            }
        }
    }

    pub(super) fn apply_newsletter_metadata(
        &mut self,
        entries: Vec<ChannelMetadataEntry>,
        requested: Option<ChatId>,
        list_succeeded: bool,
    ) {
        if self.newsletter_list_pending {
            if requested.is_some() {
                self.newsletter_running = false;
            } else {
                self.newsletter_list_running = false;
            }
            return;
        }
        if let Some(id) = requested.as_ref() {
            self.newsletter_running = false;
            if !entries
                .iter()
                .any(|entry| &entry.id == id && !entry.name.trim().is_empty())
            {
                let tries = self.newsletter_tries.entry(id.clone()).or_insert(0);
                *tries += 1;
                if *tries <= 7 {
                    self.newsletter_retry.push((
                        Instant::now() + Self::newsletter_retry_delay(*tries),
                        id.clone(),
                    ));
                }
            } else {
                self.newsletter_tries.remove(id);
            }
        } else {
            self.newsletter_list_running = false;
        }

        let mut subscribed_ids = HashSet::new();
        for entry in entries {
            if !crate::model::is_channel_id(&entry.id) {
                continue;
            }
            if !entry.name.trim().is_empty() {
                self.newsletter_names
                    .insert(entry.id.clone(), entry.name.clone());
            }
            let changed = if requested.is_none() {
                subscribed_ids.insert(entry.id.clone());
                self.archive
                    .upsert_channel_info(&entry.id, &entry.name, &entry.info, entry.muted)
                    .is_ok()
            } else {
                self.archive
                    .update_existing_channel_info(
                        &entry.id,
                        Some(&entry.name),
                        &entry.info,
                        entry.muted,
                    )
                    .unwrap_or(false)
            };
            if changed {
                self.emit_chat(&entry.id);
                if entry.info.picture_path.is_some() || entry.info.preview_path.is_some() {
                    self.fetch_avatar(entry.id, false);
                }
            }
        }

        if requested.is_none()
            && list_succeeded
            && let Ok(removed) = self
                .archive
                .prune_unfollowed_channels(&subscribed_ids, self.newsletter_open_chat.as_deref())
        {
            for id in removed {
                self.invalidate_channel_invite(&id);
                self.emit(Event::ChatDeleted(id));
            }
            if let Some(open) = self.newsletter_open_chat.clone()
                && !subscribed_ids.contains(&open)
            {
                self.emit_chat(&open);
            }
        }
    }

    fn invalidate_newsletter_snapshot(&mut self) {
        if self.newsletter_list_running || self.newsletter_running {
            self.newsletter_list_pending = true;
        }
    }

    pub(super) fn on_open_channel(&mut self, chat: &str) {
        self.subscribe_channel_live_updates(chat);
        self.refresh_channel_messages(chat);
        self.newsletter_queue.retain(|id| id != chat);
        self.newsletter_queue.push_front(chat.to_owned());
        self.pump_newsletter_info();
    }

    pub(super) fn subscribe_channel_live_updates(&mut self, chat: &str) {
        if !matches!(self.status, LinkStatus::Connected) {
            return;
        }
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(chat)) else {
            return;
        };
        self.newsletter_live_until
            .insert(chat.to_owned(), Instant::now() + Duration::from_secs(30));
        let commands = self.commands.clone();
        let generation = self.session_generation;
        let chat = chat.to_owned();
        tokio::spawn(async move {
            if let Ok(Ok(duration_secs)) = tokio::time::timeout(
                Duration::from_secs(15),
                client.newsletter().subscribe_live_updates(jid),
            )
            .await
            {
                let _ = Completion {
                    generation,
                    done: Done::ChannelLiveSubscribed {
                        chat,
                        duration_secs,
                    },
                }
                .send(&commands);
            }
        });
    }

    pub(super) fn refresh_channel_messages(&mut self, chat: &str) {
        if !matches!(self.status, LinkStatus::Connected) {
            return;
        }
        if !self.newsletter_fetching.insert(chat.to_owned()) {
            return;
        }
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(chat)) else {
            self.newsletter_fetching.remove(chat);
            return;
        };
        let commands = self.commands.clone();
        let generation = self.session_generation;
        let chat = chat.to_owned();
        tokio::spawn(async move {
            let messages_result = tokio::time::timeout(
                Duration::from_secs(30),
                client
                    .newsletter()
                    .get_messages(jid.clone(), CHANNEL_PAGE_SIZE, None),
            )
            .await;
            let addons = match tokio::time::timeout(
                Duration::from_secs(15),
                client
                    .newsletter()
                    .get_my_addons(&jid, CHANNEL_ADDONS_LIMIT),
            )
            .await
            {
                Ok(Ok(items)) => items
                    .into_iter()
                    .map(|item| FetchedChannelAddOn {
                        server_id: item.server_id,
                        reaction: item.reaction.map(|reaction| reaction.code),
                        poll_hashes: item.poll_vote.map(|vote| vote.option_hashes),
                    })
                    .collect(),
                _ => Vec::new(),
            };
            let done = match messages_result {
                Ok(Ok(raw_messages)) => {
                    let has_more = raw_messages.len() >= CHANNEL_PAGE_SIZE as usize;
                    let posts = raw_messages
                        .into_iter()
                        .filter_map(parse_channel_post)
                        .collect();
                    Done::ChannelHistoryFetched {
                        chat,
                        posts,
                        addons,
                        has_more,
                        older: None,
                    }
                }
                _ => Done::ChannelHistoryFailed {
                    chat,
                    older: None,
                    error: "Could not load channel posts".to_owned(),
                },
            };
            let _ = Completion { generation, done }.send(&commands);
        });
    }

    pub(super) fn fetch_older_channel_posts(
        &mut self,
        chat: ChatId,
        request: u64,
        before: Option<super::PageKey>,
    ) {
        let before_key = before.unwrap_or_else(|| match self.archive.oldest(&chat) {
            Ok(Some(oldest)) => (oldest.timestamp, oldest.id),
            _ => (i64::MAX, String::new()),
        });
        if !matches!(self.status, LinkStatus::Connected) {
            self.emit(Event::OlderFetched {
                chat,
                more: true,
                request,
            });
            return;
        }
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            self.emit(Event::OlderFetched {
                chat,
                more: true,
                request,
            });
            return;
        };
        let before_server_id = self.archive.oldest_channel_server_id(&chat).ok().flatten();
        let commands = self.commands.clone();
        let generation = self.session_generation;
        tokio::spawn(async move {
            let fetched = tokio::time::timeout(
                Duration::from_secs(30),
                client
                    .newsletter()
                    .get_messages(jid, CHANNEL_PAGE_SIZE, before_server_id),
            )
            .await;
            let done = match fetched {
                Ok(Ok(raw_messages)) => {
                    let has_more = raw_messages.len() >= CHANNEL_PAGE_SIZE as usize;
                    let posts = raw_messages
                        .into_iter()
                        .filter_map(parse_channel_post)
                        .collect();
                    Done::ChannelHistoryFetched {
                        chat,
                        posts,
                        addons: Vec::new(),
                        has_more,
                        older: Some((request, before_key)),
                    }
                }
                _ => Done::ChannelHistoryFailed {
                    chat,
                    older: Some((request, before_key)),
                    error: "Could not load older channel posts".to_owned(),
                },
            };
            let _ = Completion { generation, done }.send(&commands);
        });
    }

    pub(super) fn finish_channel_history(
        &mut self,
        chat: ChatId,
        posts: Vec<FetchedChannelPost>,
        addons: Vec<FetchedChannelAddOn>,
        has_more: bool,
        older: Option<(u64, super::PageKey)>,
    ) {
        if older.is_none() {
            self.newsletter_fetching.remove(&chat);
        }
        let addon_by_server: HashMap<u64, &FetchedChannelAddOn> =
            addons.iter().map(|item| (item.server_id, item)).collect();

        if !matches!(self.archive.chat(&chat), Ok(Some(_))) {
            return;
        }

        let mut stored_count = 0_usize;
        let me = self.me();
        let batch_ok = self
            .archive
            .atomic(|| {
                for post in &posts {
                    let id = self
                        .archive
                        .message_id_by_server_id(&chat, post.server_id)?
                        .unwrap_or_else(|| post.id.clone());
                    let mentions = self.mentions_of(&post.mentions);
                    let row = Message {
                        id: id.clone(),
                        chat: chat.clone(),
                        sender: if post.from_me {
                            me.clone()
                        } else {
                            chat.clone()
                        },
                        sender_name: if post.from_me {
                            None
                        } else {
                            post.sender_name.clone()
                        },
                        from_me: post.from_me,
                        timestamp: post.timestamp,
                        content: post.content.clone(),
                        status: if post.from_me {
                            Delivery::Sent
                        } else {
                            Delivery::None
                        },
                        delivered_at: None,
                        read_at: None,
                        quoted: None,
                        reactions: Vec::new(),
                        edited: post.edited,
                        mentions,
                        forwarded: post.forwarded,
                        thumbnail: post.thumbnail.clone(),
                    };
                    self.archive
                        .insert_message_with_expiry(&row, post.raw.as_deref(), None)?;
                    self.archive
                        .set_message_server_id(&chat, &id, post.server_id)?;
                    let addon = addon_by_server.get(&post.server_id).copied();
                    let my_reaction = addon.and_then(|item| item.reaction.as_deref());
                    if !post.reactions.is_empty() || my_reaction.is_some() {
                        let _ = self.archive.set_channel_reaction_counts(
                            &chat,
                            &id,
                            &post.reactions,
                            my_reaction,
                        )?;
                    }
                    let my_poll = addon.and_then(|item| item.poll_hashes.as_deref());
                    if !post.poll_tallies.is_empty() || my_poll.is_some() {
                        let _ = self.archive.set_channel_poll_tallies(
                            &chat,
                            &id,
                            &post.poll_tallies,
                            my_poll,
                        )?;
                    }
                    stored_count = stored_count.saturating_add(1);
                }
                for addon in &addons {
                    if posts.iter().any(|post| post.server_id == addon.server_id) {
                        continue;
                    }
                    let Some(id) = self
                        .archive
                        .message_id_by_server_id(&chat, addon.server_id)?
                    else {
                        continue;
                    };
                    if let Some(emoji) = addon.reaction.as_deref() {
                        let _ = self.archive.set_my_channel_reaction(&chat, &id, emoji)?;
                    }
                    if let Some(hashes) = addon.poll_hashes.as_deref() {
                        let _ =
                            self.archive
                                .set_channel_poll_tallies(&chat, &id, &[], Some(hashes))?;
                    }
                }
                Ok(())
            })
            .is_ok();

        if !batch_ok {
            log::warn!("could not store fetched channel history");
            self.fail_channel_history(chat, older, "Could not store channel posts".into());
            return;
        }
        if self.newsletter_open_chat.as_ref() == Some(&chat) && !has_more {
            self.newsletter_history_end = true;
        }
        self.emit_chat(&chat);

        if let Some((request, before)) = older {
            self.finish_older_request(chat, stored_count, Some(has_more), before, request);
        } else if self.newsletter_open_chat.as_deref() == Some(chat.as_str()) {
            self.send_page(&chat, None, None);
        }
    }

    pub(super) fn fail_channel_history(
        &mut self,
        chat: ChatId,
        older: Option<(u64, super::PageKey)>,
        error: String,
    ) {
        if let Some((request, _)) = older {
            self.emit(Event::OlderFetched {
                chat,
                more: true,
                request,
            });
            self.emit(Event::Error(error));
        } else {
            self.newsletter_fetching.remove(&chat);
        }
    }

    pub(super) fn on_newsletter_live_update(
        &mut self,
        update: &whatsapp_rust::types::events::NewsletterLiveUpdate,
    ) {
        let chat = update.newsletter_jid.to_non_ad_string();
        let mut updated_rows = Vec::new();
        for item in &update.messages {
            let Some(id) = self
                .archive
                .message_id_by_server_id(&chat, item.server_id)
                .ok()
                .flatten()
            else {
                continue;
            };
            let counts: Vec<(String, u64)> = item
                .reactions
                .iter()
                .map(|reaction| (reaction.code.clone(), reaction.count))
                .collect();
            let mut changed = self
                .archive
                .set_channel_reaction_counts(&chat, &id, &counts, None)
                .ok()
                .flatten()
                .is_some();
            if !item.votes.is_empty() {
                let tallies: Vec<([u8; 32], u64)> = item
                    .votes
                    .iter()
                    .map(|vote| (vote.option_hash, vote.count))
                    .collect();
                changed |= self
                    .archive
                    .set_channel_poll_tallies(&chat, &id, &tallies, None)
                    .ok()
                    .flatten()
                    .is_some();
            }
            if changed && let Some(message) = self.updated_message(&chat, &id) {
                updated_rows.push(message);
            }
        }
        self.emit_messages(updated_rows);
    }

    fn invalidate_channel_invite(&mut self, chat: &str) {
        if let Some(pending) = &mut self.newsletter_invite {
            pending.removed.insert(chat.to_owned());
        }
    }

    pub(super) fn preview_channel_invite(&mut self, invite: String, request: u64) {
        self.newsletter_invite = None;
        let Some(code) = extract_channel_invite_code(&invite) else {
            self.emit(Event::ChannelInvitePreview {
                request,
                result: Err("Enter a valid WhatsApp channel link or invite code.".into()),
            });
            return;
        };
        let Some(client) = self
            .client
            .clone()
            .filter(|_| matches!(self.status, LinkStatus::Connected))
        else {
            self.emit(Event::ChannelInvitePreview {
                request,
                result: Err("Not connected to WhatsApp.".into()),
            });
            return;
        };
        self.newsletter_invite = Some(PendingChannelInvite::new(request));
        let commands = self.commands.clone();
        let generation = self.session_generation;
        tokio::spawn(async move {
            let result = match tokio::time::timeout(
                Duration::from_secs(20),
                client.newsletter().get_metadata_by_invite(&code),
            )
            .await
            {
                Ok(Ok(meta)) => Ok(metadata_entry(meta, ChannelRole::Guest)),
                Ok(Err(whatsapp_rust::NewsletterError::NotFound(_))) => {
                    Err("Channel not found. Check the link and try again.".into())
                }
                _ => Err("Could not load the channel. Try again when connected.".into()),
            };
            let _ = Completion {
                generation,
                done: Done::ChannelInvitePreviewed { request, result },
            }
            .send(&commands);
        });
    }

    pub(super) fn finish_channel_invite_preview(
        &mut self,
        request: u64,
        result: Result<ChannelMetadataEntry, String>,
    ) {
        let Some(pending) = self
            .newsletter_invite
            .take_if(|pending| pending.request == request)
        else {
            return;
        };
        let result = result.and_then(|entry| {
            if pending.removed.contains(&entry.id) {
                return Err("Channel not found. Check the link and try again.".into());
            }
            let unavailable = "Could not load the channel. Try again when connected.";
            if let Some(chat) = self.archive.chat(&entry.id).map_err(|_| unavailable)?
                && chat.is_following_channel()
            {
                return Ok(Box::new(chat));
            }
            self.archive
                .upsert_channel_info(&entry.id, &entry.name, &entry.info, entry.muted)
                .map_err(|_| unavailable)?;
            let chat = self
                .archive
                .chat(&entry.id)
                .map_err(|_| unavailable)?
                .ok_or(unavailable)?;
            if !entry.name.trim().is_empty() {
                self.newsletter_names.insert(entry.id.clone(), entry.name);
            }
            self.fetch_avatar(entry.id, false);
            Ok(Box::new(chat))
        });
        if let Ok(chat) = &result {
            self.emit(Event::ChatUpdated(chat.clone()));
        }
        self.emit(Event::ChannelInvitePreview { request, result });
    }

    pub(super) fn follow_channel(&mut self, chat: ChatId) {
        let (Some(client), Some(jid)) = (
            self.client
                .clone()
                .filter(|_| matches!(self.status, LinkStatus::Connected)),
            Self::jid_of(&chat).filter(Jid::is_newsletter),
        ) else {
            self.emit(Event::ChannelFollowed {
                chat,
                error: Some("Not connected to WhatsApp.".into()),
            });
            return;
        };
        let commands = self.commands.clone();
        let generation = self.session_generation;
        tokio::spawn(async move {
            let result =
                match tokio::time::timeout(Duration::from_secs(20), client.newsletter().join(&jid))
                    .await
                {
                    Ok(Ok(meta)) => Ok(metadata_entry(meta, ChannelRole::Subscriber)),
                    _ => Err("Could not follow the channel. Try again later.".into()),
                };
            let _ = Completion {
                generation,
                done: Done::ChannelFollowed { chat, result },
            }
            .send(&commands);
        });
    }

    pub(super) fn finish_channel_followed(
        &mut self,
        chat: ChatId,
        result: Result<ChannelMetadataEntry, String>,
    ) {
        match result {
            Ok(entry) => {
                self.invalidate_newsletter_snapshot();
                if !entry.name.trim().is_empty() {
                    self.newsletter_names
                        .insert(entry.id.clone(), entry.name.clone());
                }
                let _ = self.archive.upsert_channel_info(
                    &entry.id,
                    &entry.name,
                    &entry.info,
                    entry.muted,
                );
                self.emit_chat(&entry.id);
                self.fetch_avatar(entry.id.clone(), false);
                self.refresh_channel_messages(&entry.id);
                self.emit(Event::ChannelFollowed {
                    chat: entry.id,
                    error: None,
                });
            }
            Err(error) => {
                self.emit(Event::Error(error.clone()));
                self.emit(Event::ChannelFollowed {
                    chat,
                    error: Some(error),
                });
            }
        }
    }

    pub(super) fn unfollow_channel(&mut self, chat: ChatId) {
        let (Some(client), Some(jid)) = (
            self.client
                .clone()
                .filter(|_| matches!(self.status, LinkStatus::Connected)),
            Self::jid_of(&chat).filter(Jid::is_newsletter),
        ) else {
            self.emit(Event::ChannelUnfollowed {
                chat,
                error: Some("Not connected to WhatsApp.".into()),
            });
            return;
        };
        let commands = self.commands.clone();
        let generation = self.session_generation;
        tokio::spawn(async move {
            let result = match tokio::time::timeout(
                Duration::from_secs(20),
                client.newsletter().leave(&jid),
            )
            .await
            {
                Ok(Ok(())) => Ok(()),
                _ => Err("Could not unfollow the channel. Try again later.".into()),
            };
            let _ = Completion {
                generation,
                done: Done::ChannelUnfollowed { chat, result },
            }
            .send(&commands);
        });
    }

    pub(super) fn finish_channel_unfollowed(&mut self, chat: ChatId, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.invalidate_newsletter_snapshot();
                self.invalidate_channel_invite(&chat);
                self.newsletter_names.remove(&chat);
                self.newsletter_live_until.remove(&chat);
                if self.newsletter_open_chat.as_deref() == Some(chat.as_str()) {
                    self.newsletter_open_chat = None;
                }
                let _ = self.archive.delete_chat(&chat, i64::MAX);
                self.emit(Event::ChatDeleted(chat.clone()));
                self.emit(Event::ChannelUnfollowed { chat, error: None });
            }
            Err(error) => {
                self.emit(Event::Error(error.clone()));
                self.emit(Event::ChannelUnfollowed {
                    chat,
                    error: Some(error),
                });
            }
        }
    }

    pub(super) fn create_channel(
        &mut self,
        name: String,
        description: Option<String>,
        picture: Option<PathBuf>,
    ) {
        let clean_name = name.trim().to_owned();
        if clean_name.is_empty() {
            self.emit(Event::ChannelCreated {
                result: Err("Enter a channel name.".into()),
            });
            return;
        }
        let Some(client) = self
            .client
            .clone()
            .filter(|_| matches!(self.status, LinkStatus::Connected))
        else {
            self.emit(Event::ChannelCreated {
                result: Err("Not connected to WhatsApp.".into()),
            });
            return;
        };
        let clean_desc = description
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty());
        let commands = self.commands.clone();
        let generation = self.session_generation;
        tokio::spawn(async move {
            let result = async {
                let jpeg = match picture {
                    Some(path) => Some(
                        tokio::task::spawn_blocking(move || super::profile::square_jpeg(&path))
                            .await
                            .map_err(|_| "Could not read the picture.".to_owned())?
                            .map_err(str::to_owned)?,
                    ),
                    None => None,
                };
                let mut meta = tokio::time::timeout(
                    Duration::from_secs(30),
                    client
                        .newsletter()
                        .create(&clean_name, clean_desc.as_deref()),
                )
                .await
                .map_err(|_| "Timed out while creating the channel.".to_owned())?
                .map_err(|_| "Could not create the channel. Try again later.".to_owned())?;

                if let Some(jpeg) = jpeg
                    && let Ok(Ok(with_pic)) = tokio::time::timeout(
                        Duration::from_secs(30),
                        client.newsletter().set_picture(&meta.jid, &jpeg),
                    )
                    .await
                {
                    meta = with_pic;
                }
                Ok(metadata_entry(meta, ChannelRole::Owner))
            }
            .await;
            let _ = Completion {
                generation,
                done: Done::ChannelCreated { result },
            }
            .send(&commands);
        });
    }

    pub(super) fn finish_channel_created(&mut self, result: Result<ChannelMetadataEntry, String>) {
        match result {
            Ok(mut entry) => {
                self.invalidate_newsletter_snapshot();
                if !entry.info.role.can_post() {
                    entry.info.role = ChannelRole::Owner;
                }
                if !entry.name.trim().is_empty() {
                    self.newsletter_names
                        .insert(entry.id.clone(), entry.name.clone());
                }
                let _ = self.archive.upsert_channel_info(
                    &entry.id,
                    &entry.name,
                    &entry.info,
                    entry.muted,
                );
                self.emit_chat(&entry.id);
                if entry.info.picture_path.is_some() || entry.info.preview_path.is_some() {
                    self.fetch_avatar(entry.id.clone(), false);
                }
                self.emit(Event::ChannelCreated {
                    result: Ok(entry.id),
                });
            }
            Err(error) => {
                self.emit(Event::Error(error.clone()));
                self.emit(Event::ChannelCreated { result: Err(error) });
            }
        }
    }

    pub(super) fn update_channel(&mut self, chat: ChatId, edit: ChannelEdit) {
        let (Some(client), Some(jid)) = (
            self.client
                .clone()
                .filter(|_| matches!(self.status, LinkStatus::Connected)),
            Self::jid_of(&chat).filter(Jid::is_newsletter),
        ) else {
            self.emit(Event::ChannelUpdated {
                chat,
                error: Some("Not connected to WhatsApp.".into()),
            });
            return;
        };
        let picture_changed = edit.picture != PictureEdit::Keep;
        let commands = self.commands.clone();
        let generation = self.session_generation;
        tokio::spawn(async move {
            let result = async {
                let name = edit
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty());
                let description = edit.description.as_deref().map(str::trim);
                let mut latest = None;
                if name.is_some() || description.is_some() {
                    let updated = tokio::time::timeout(
                        Duration::from_secs(30),
                        client.newsletter().update(&jid, name, description),
                    )
                    .await
                    .map_err(|_| "Timed out while saving channel details.".to_owned())?
                    .map_err(|_| "Could not update the channel.".to_owned())?;
                    latest = Some(updated);
                }
                match &edit.picture {
                    PictureEdit::Keep => {}
                    PictureEdit::Remove => {
                        let updated = tokio::time::timeout(
                            Duration::from_secs(30),
                            client.newsletter().remove_picture(&jid),
                        )
                        .await
                        .map_err(|_| "Timed out while removing the channel picture.".to_owned())?
                        .map_err(|_| "Could not remove the channel picture.".to_owned())?;
                        latest = Some(updated);
                    }
                    PictureEdit::Set(path) => {
                        let path = path.clone();
                        let jpeg =
                            tokio::task::spawn_blocking(move || super::profile::square_jpeg(&path))
                                .await
                                .map_err(|_| "Could not read the picture.".to_owned())?
                                .map_err(str::to_owned)?;
                        let updated = tokio::time::timeout(
                            Duration::from_secs(30),
                            client.newsletter().set_picture(&jid, &jpeg),
                        )
                        .await
                        .map_err(|_| "Timed out while saving the channel picture.".to_owned())?
                        .map_err(|_| "Could not save the channel picture.".to_owned())?;
                        latest = Some(updated);
                    }
                }
                let meta = match latest {
                    Some(meta) => meta,
                    None => client
                        .newsletter()
                        .get_metadata(&jid)
                        .await
                        .map_err(|_| "Could not refresh channel details.".to_owned())?,
                };
                Ok(metadata_entry(meta, ChannelRole::Admin))
            }
            .await;
            let _ = Completion {
                generation,
                done: Done::ChannelUpdated {
                    chat,
                    picture_changed,
                    result,
                },
            }
            .send(&commands);
        });
    }

    pub(super) async fn finish_channel_updated(
        &mut self,
        chat: ChatId,
        picture_changed: bool,
        result: Result<ChannelMetadataEntry, String>,
    ) {
        match result {
            Ok(mut entry) => {
                self.invalidate_newsletter_snapshot();
                if let Some(existing_role) = self
                    .archive
                    .chat(&entry.id)
                    .ok()
                    .flatten()
                    .and_then(|known| known.channel)
                    .map(|info| info.role)
                    && existing_role.can_post()
                    && !entry.info.role.can_post()
                {
                    entry.info.role = existing_role;
                }
                if !entry.name.trim().is_empty() {
                    self.newsletter_names
                        .insert(entry.id.clone(), entry.name.clone());
                }
                let _ = self.archive.update_existing_channel_info(
                    &entry.id,
                    Some(&entry.name),
                    &entry.info,
                    entry.muted,
                );
                if picture_changed {
                    self.invalidate_avatar_generations(&entry.id);
                    {
                        let _cache_guard = self.session_cache_lock.lock().await;
                        for full in [false, true] {
                            self.remove_avatar_files(&entry.id, full);
                        }
                    }
                    self.fetch_avatar(entry.id.clone(), false);
                    self.fetch_avatar(entry.id.clone(), true);
                }
                self.emit_chat(&entry.id);
                self.emit(Event::ChannelUpdated {
                    chat: entry.id,
                    error: None,
                });
            }
            Err(error) => {
                self.emit(Event::Error(error.clone()));
                self.emit(Event::ChannelUpdated {
                    chat,
                    error: Some(error),
                });
            }
        }
    }

    pub(super) fn delete_channel(&mut self, chat: ChatId) {
        let (Some(client), Some(jid)) = (
            self.client
                .clone()
                .filter(|_| matches!(self.status, LinkStatus::Connected)),
            Self::jid_of(&chat).filter(Jid::is_newsletter),
        ) else {
            self.emit(Event::ChannelDeleted {
                chat,
                error: Some("Not connected to WhatsApp.".into()),
            });
            return;
        };
        let commands = self.commands.clone();
        let generation = self.session_generation;
        tokio::spawn(async move {
            let result = match tokio::time::timeout(
                Duration::from_secs(25),
                client.newsletter().delete(&jid),
            )
            .await
            {
                Ok(Ok(())) => Ok(()),
                _ => Err("Could not delete the channel. Only the owner can delete it.".into()),
            };
            let _ = Completion {
                generation,
                done: Done::ChannelDeleted { chat, result },
            }
            .send(&commands);
        });
    }

    pub(super) async fn finish_channel_deleted(
        &mut self,
        chat: ChatId,
        result: Result<(), String>,
    ) {
        match result {
            Ok(()) => {
                self.invalidate_newsletter_snapshot();
                self.invalidate_channel_invite(&chat);
                self.newsletter_names.remove(&chat);
                self.newsletter_live_until.remove(&chat);
                if self.newsletter_open_chat.as_deref() == Some(chat.as_str()) {
                    self.newsletter_open_chat = None;
                }
                self.invalidate_avatar_generations(&chat);
                {
                    let _cache_guard = self.session_cache_lock.lock().await;
                    for full in [false, true] {
                        self.remove_avatar_files(&chat, full);
                    }
                }
                let _ = self.archive.delete_chat(&chat, i64::MAX);
                self.emit(Event::ChatDeleted(chat.clone()));
                self.emit(Event::ChannelDeleted { chat, error: None });
            }
            Err(error) => {
                self.emit(Event::Error(error.clone()));
                self.emit(Event::ChannelDeleted {
                    chat,
                    error: Some(error),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::extract_channel_invite_code;

    #[test]
    fn invite_codes_come_only_from_channel_links_or_bare_tokens() {
        let code = Some("0029VaSynthetic123".to_owned());
        for link in [
            "https://whatsapp.com/channel/0029VaSynthetic123",
            "https://www.whatsapp.com/channel/0029VaSynthetic123/",
            "whatsapp.com/channel/0029VaSynthetic123?utm=share",
            "whatsapp://channel/0029VaSynthetic123",
            "  0029VaSynthetic123  ",
        ] {
            assert_eq!(extract_channel_invite_code(link), code, "{link}");
        }
        for link in [
            "",
            "https://example.com/channel/0029VaSynthetic123",
            "https://whatsapp.com/send/0029VaSynthetic123",
            "https://chat.whatsapp.com/0029VaSynthetic123",
            "short",
            "has spaces in it",
        ] {
            assert_eq!(extract_channel_invite_code(link), None, "{link}");
        }
    }
}
