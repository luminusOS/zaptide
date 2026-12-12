//! WhatsApp status (stories) store and sending.
//!
//! Statuses arrive as ordinary messages with `status@broadcast` as the chat
//! and are filtered out of the chat transcript on purpose; this module keeps
//! them in a live store, mirrored in the encrypted archive so they survive a
//! restart, and expires them after 24 hours. Media downloads reuse the chat
//! download machinery with a status-scoped completion, and outgoing posts go
//! through `client.status()`. Snapshots handed to the UI are
//! `crate::model::status` types, never protobufs.

use std::collections::HashMap;

use super::downloads::spawn_media_fetch;
use super::outbound::{encode_jpeg, thumbnail_jpeg};
use super::status_audience::post_recipients;
use super::*;
use crate::model::status::{STATUS_TTL_SECS, StatusAudience, StatusItem, StatusThread};

/// Muted senders, kept so a restart does not unmute them.
const MUTED_META: &str = "status_muted";

/// A change shown before WhatsApp confirmed it.
pub(super) struct Pending<T> {
    before: T,
    in_flight: usize,
}

/// Remembers what to go back to if the round trips for `key` fail.
fn begin<K: std::hash::Hash + Eq, T>(map: &mut HashMap<K, Pending<T>>, key: K, before: T) {
    map.entry(key)
        .or_insert(Pending {
            before,
            in_flight: 0,
        })
        .in_flight += 1;
}

/// Ends one round trip; returns the value to restore when the last one failed.
fn settle<K: std::hash::Hash + Eq, T>(
    map: &mut HashMap<K, Pending<T>>,
    key: &K,
    failed: bool,
) -> Option<T> {
    let pending = map.get_mut(key)?;
    pending.in_flight = pending.in_flight.saturating_sub(1);
    if pending.in_flight > 0 {
        return None;
    }
    let pending = map.remove(key)?;
    failed.then_some(pending.before)
}

/// Display order: own thread first, muted last, unseen before fully seen,
/// then newest update first inside each group.
fn order_threads(mut threads: Vec<StatusThread>, now: i64) -> Vec<StatusThread> {
    threads.sort_by(|left, right| {
        right
            .from_me
            .cmp(&left.from_me)
            .then_with(|| left.muted.cmp(&right.muted))
            .then_with(|| right.has_unseen(now).cmp(&left.has_unseen(now)))
            .then_with(|| right.latest(now).cmp(&left.latest(now)))
    });
    threads
}

/// One live update with everything the worker needs to download, react,
/// reply, revoke, or report it, without touching the archive.
pub(super) struct StatusRecord {
    pub id: String,
    pub from_me: bool,
    pub timestamp: i64,
    pub content: Content,
    pub thumbnail: Option<Vec<u8>>,
    pub raw: Vec<u8>,
    pub background: Option<u32>,
    pub viewed: bool,
    pub reactions: Vec<Reaction>,
    pub viewers: Vec<String>,
    /// Canonical recipient ids of our own posts, for revokes.
    pub recipients: Vec<String>,
}

impl StatusRecord {
    fn is_expired(&self, now_secs: i64) -> bool {
        now_secs.saturating_sub(self.timestamp) > STATUS_TTL_SECS
    }

    fn snapshot(&self, sender: &str, sender_name: Option<String>) -> StatusItem {
        StatusItem {
            id: self.id.clone(),
            sender: sender.to_owned(),
            sender_name,
            from_me: self.from_me,
            timestamp: self.timestamp,
            content: self.content.clone(),
            thumbnail: self.thumbnail.clone(),
            background: self.background,
            viewed: self.viewed,
            reactions: self.reactions.clone(),
            viewers: self.viewers.clone(),
        }
    }
}

/// Live threads by canonical sender id, oldest update first. Mutes ride
/// alongside so the list can group muted threads at the end.
#[derive(Default)]
pub(super) struct StatusStore {
    pub(super) threads: HashMap<String, Vec<StatusRecord>>,
    pub(super) muted: HashMap<String, bool>,
    pending_mutes: HashMap<String, Pending<bool>>,
    /// Our own reaction before the change, by sender and update id.
    pending_reactions: HashMap<(String, String), Pending<Option<Reaction>>>,
}

impl StatusStore {
    /// Inserts or updates one update; returns true when the store changed.
    pub(super) fn upsert(&mut self, sender: String, mut record: StatusRecord) -> bool {
        let thread = self.threads.entry(sender).or_default();
        if let Some(existing) = thread.iter_mut().find(|item| item.id == record.id) {
            // A redelivery carries nothing of what happened here since.
            record.viewed |= existing.viewed;
            if record.reactions.is_empty() {
                record.reactions = existing.reactions.clone();
            }
            if record.viewers.is_empty() {
                record.viewers = existing.viewers.clone();
            }
            if record.recipients.is_empty() {
                record.recipients = existing.recipients.clone();
            }
            if record.thumbnail.is_none() {
                record.thumbnail = existing.thumbnail.clone();
            }
            if let Some(path) = existing
                .content
                .media()
                .and_then(|media| media.path.clone())
                && let Some(media) = record.content.media_mut()
                && media.path.is_none()
            {
                media.path = Some(path);
            }
            if existing.raw == record.raw
                && existing.content == record.content
                && existing.viewed == record.viewed
            {
                return false;
            }
            *existing = record;
        } else {
            thread.push(record);
            thread.sort_by_key(|item| item.timestamp);
        }
        true
    }

    pub(super) fn remove(&mut self, sender: &str, id: &str) -> Option<StatusRecord> {
        let thread = self.threads.get_mut(sender)?;
        let index = thread.iter().position(|item| item.id == id)?;
        let record = thread.remove(index);
        if thread.is_empty() {
            self.threads.remove(sender);
        }
        Some(record)
    }

    /// The thread holding update `id`, if whoever revokes it wrote it. Our own
    /// updates match on being ours: the revoke from the phone may name us by
    /// another address than the thread was stored under.
    fn revocable(
        &self,
        id: &str,
        from_me: bool,
        is_author: impl Fn(&str) -> bool,
    ) -> Option<String> {
        self.threads
            .iter()
            .find(|(sender, thread)| {
                thread.iter().any(|item| {
                    item.id == id && item.from_me == from_me && (from_me || is_author(sender))
                })
            })
            .map(|(sender, _)| sender.clone())
    }

    pub(super) fn get(&self, sender: &str, id: &str) -> Option<&StatusRecord> {
        self.threads
            .get(sender)
            .and_then(|thread| thread.iter().find(|item| item.id == id))
    }

    pub(super) fn get_mut(&mut self, sender: &str, id: &str) -> Option<&mut StatusRecord> {
        self.threads
            .get_mut(sender)
            .and_then(|thread| thread.iter_mut().find(|item| item.id == id))
    }

    /// Drops expired updates and returns them, so their files can go too.
    pub(super) fn prune(&mut self, now_secs: i64) -> Vec<StatusRecord> {
        let mut removed = Vec::new();
        for thread in self.threads.values_mut() {
            let (expired, live) = std::mem::take(thread)
                .into_iter()
                .partition::<Vec<_>, _>(|item| item.is_expired(now_secs));
            removed.extend(expired);
            *thread = live;
        }
        self.threads.retain(|_, thread| !thread.is_empty());
        removed
    }
}

impl Worker {
    /// Writes one live update to the encrypted archive, so it survives a
    /// restart even though WhatsApp does not deliver it again.
    pub(super) fn persist_status(&self, sender: &str, record: &StatusRecord) {
        let status = crate::archive::StoredStatus {
            sender: sender.to_owned(),
            id: record.id.clone(),
            from_me: record.from_me,
            timestamp: record.timestamp,
            content: record.content.clone(),
            thumbnail: record.thumbnail.clone(),
            raw: record.raw.clone(),
            background: record.background,
            viewed: record.viewed,
            reactions: record.reactions.clone(),
            viewers: record.viewers.clone(),
            recipients: record.recipients.clone(),
        };
        if let Err(error) = self.archive.save_status(&status) {
            log::warn!("could not store a status update: {error}");
        }
    }

    /// Deletes the file behind an update, but only one ZapTide made: a
    /// download in the account's media cache or a composer draft. Files the
    /// user picked, or saved to their own download folder, stay.
    fn discard_status_file(&self, content: &Content) {
        let Some(path) = content.media().and_then(|media| media.path.as_deref()) else {
            return;
        };
        crate::media_retention::remove_contained(&self.dirs.media_cache_dir(), path);
        crate::media_retention::remove_contained(&self.dirs.status_drafts_dir(), path);
    }

    /// Removes drafts that outlived any update they could have become.
    fn sweep_status_drafts(&self) {
        let drafts = self.dirs.status_drafts_dir();
        let Ok(entries) = std::fs::read_dir(&drafts) else {
            return;
        };
        let used: HashSet<&std::ffi::OsStr> = self
            .statuses
            .threads
            .values()
            .flatten()
            .filter_map(|item| item.content.media()?.path.as_deref()?.file_name())
            .collect();
        let lifetime = std::time::Duration::from_secs(STATUS_TTL_SECS.unsigned_abs());
        for entry in entries.flatten() {
            let old = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .is_ok_and(|time| time.elapsed().is_ok_and(|age| age > lifetime));
            if old && !used.contains(entry.file_name().as_os_str()) {
                crate::media_retention::remove_contained(&drafts, &entry.path());
            }
        }
    }

    fn save_status_mutes(&self) {
        let mut muted: Vec<&String> = self
            .statuses
            .muted
            .iter()
            .filter_map(|(sender, muted)| muted.then_some(sender))
            .collect();
        muted.sort();
        let stored = serde_json::to_string(&muted)
            .map_err(|error| error.to_string())
            .and_then(|json| {
                self.archive
                    .set_meta(MUTED_META, &json)
                    .map_err(|error| error.to_string())
            });
        if let Err(error) = stored {
            log::warn!("could not store muted status senders: {error}");
        }
    }

    /// Applies a mute made here or on another device.
    pub(super) fn set_status_muted(&mut self, sender: String, muted: bool) {
        self.statuses.muted.insert(sender, muted);
        self.save_status_mutes();
        self.emit_statuses();
    }

    /// Reloads the updates still inside their 24 hour lifetime.
    pub(super) fn restore_statuses(&mut self) {
        // The audience used to be kept here in plain text.
        let _ = std::fs::remove_file(self.dirs.state.join("status-privacy.json"));
        if let Some(muted) = self
            .archive
            .meta(MUTED_META)
            .ok()
            .flatten()
            .and_then(|json| serde_json::from_str::<Vec<String>>(&json).ok())
        {
            self.statuses.muted = muted.into_iter().map(|sender| (sender, true)).collect();
        }
        let stored = match self.archive.statuses() {
            Ok(statuses) => statuses,
            Err(error) => {
                log::warn!("could not restore status updates: {error}");
                return;
            }
        };
        let now = crate::util::now();
        let cutoff = now.saturating_sub(STATUS_TTL_SECS);
        for status in stored {
            if status.timestamp < cutoff {
                self.discard_status_file(&status.content);
                continue;
            }
            let record = StatusRecord {
                id: status.id,
                from_me: status.from_me,
                timestamp: status.timestamp,
                content: status.content,
                thumbnail: status.thumbnail,
                raw: status.raw,
                background: status.background,
                viewed: status.viewed,
                reactions: status.reactions,
                viewers: status.viewers,
                recipients: status.recipients,
            };
            // Our own thread keeps the address it was posted under. For
            // anyone else the privacy id may have gained a phone number since
            // the update was stored, and one person must not get two rows.
            let sender = if status.from_me {
                status.sender
            } else {
                self.canonical_str(&status.sender)
            };
            let thread = self.statuses.threads.entry(sender).or_default();
            if thread.iter().all(|item| item.id != record.id) {
                thread.push(record);
            }
        }
        for thread in self.statuses.threads.values_mut() {
            thread.sort_by_key(|item| item.timestamp);
        }
        if let Err(error) = self.archive.prune_statuses(cutoff) {
            log::warn!("could not prune stored status updates: {error}");
        }
        self.sweep_status_drafts();
        if !self.statuses.threads.is_empty() {
            self.emit_statuses();
        }
    }

    /// Removes the status update an incoming revoke names, and says whether it
    /// did. Every incoming message is offered here, because a status revoke is
    /// not necessarily addressed to `status@broadcast`.
    pub(super) fn apply_status_revoke(
        &mut self,
        message: &wa::Message,
        info: &MessageInfo,
    ) -> bool {
        use wa::message::protocol_message::Type;

        let Some(protocol) = base_message(message).protocol_message.as_option() else {
            return false;
        };
        if protocol.r#type != Some(Type::REVOKE) {
            return false;
        }
        let Some(target) = protocol.key.as_option().and_then(|key| key.id.as_deref()) else {
            return false;
        };
        let revoker = self.canonical(&info.source.sender);
        let Some(author) = self
            .statuses
            .revocable(target, info.source.is_from_me, |sender| {
                self.canonical_str(sender) == revoker
            })
        else {
            return false;
        };
        if let Some(record) = self.statuses.remove(&author, target) {
            self.discard_status_file(&record.content);
        }
        if let Err(error) = self.archive.delete_status(&author, target) {
            log::warn!("could not delete a stored status update: {error}");
        }
        log::debug!("status revoked: from_me={}", info.source.is_from_me);
        self.emit_statuses();
        true
    }

    /// Routes one incoming `status@broadcast` message into the live store.
    /// Reactions to our updates attach to the item; revokes are handled by
    /// [`Self::apply_status_revoke`]; anything but text, photo or video is
    /// ignored.
    pub(super) fn ingest_status(&mut self, message: &Arc<wa::Message>, info: &MessageInfo) {
        self.learn_source(&info.source);
        let from_me = info.source.is_from_me;
        let sender = if from_me {
            self.me()
        } else {
            self.canonical(&info.source.sender)
        };
        let timestamp = info.timestamp.as_secs();
        let base = base_message(message);
        if !from_me {
            // Senders we never chatted with are known by this name only.
            self.remember_push_name(&sender, &info.push_name);
        }

        if let Some(reaction) = base.reaction_message.as_option() {
            let target = reaction
                .key
                .as_option()
                .and_then(|key| key.id.clone())
                .filter(|id| !id.is_empty());
            let author = reaction
                .key
                .as_option()
                .and_then(|key| key.participant.clone())
                .map(|participant| self.canonical_str(&participant));
            if let (Some(target), Some(author)) = (target, author)
                && self.is_me(&author)
            {
                let reactor = sender.clone();
                let emoji =
                    reaction_emoji(reaction.text.as_deref(), reaction.grouping_key.as_deref())
                        .unwrap_or_default();
                if let Some(record) = self.statuses.get_mut(&author, &target) {
                    record.reactions.retain(|item| item.sender != reactor);
                    if !emoji.is_empty() {
                        record.reactions.push(Reaction {
                            sender: reactor,
                            from_me: false,
                            emoji,
                        });
                    }
                }
                if let Some(record) = self.statuses.get(&author, &target) {
                    self.persist_status(&author, record);
                }
                self.emit_statuses();
            }
            return;
        }

        let Some(content) = classify(message) else {
            log::debug!("status stanza ignored: no visible content");
            return;
        };
        if !matches!(
            content,
            Content::Text { .. } | Content::Image { .. } | Content::Video { .. }
        ) {
            log::debug!("status stanza ignored: kind is not text, photo or video");
            return;
        }
        let kind = match &content {
            Content::Text { .. } => "text",
            Content::Image { .. } => "photo",
            _ => "video",
        };
        let id = info.id.to_string();
        let record = StatusRecord {
            id: id.clone(),
            from_me,
            timestamp,
            content,
            thumbnail: thumbnail_of(base),
            raw: message.encode_to_vec(),
            background: base
                .extended_text_message
                .as_option()
                .and_then(|extended| extended.background_argb),
            viewed: false,
            reactions: Vec::new(),
            viewers: Vec::new(),
            recipients: Vec::new(),
        };
        if self.statuses.upsert(sender.clone(), record) {
            if let Some(record) = self.statuses.get(&sender, &id) {
                self.persist_status(&sender, record);
            }
            log::debug!("status stored: {kind}, from_me={from_me}");
            self.emit_statuses();
        } else {
            log::debug!("status already stored: {kind}, from_me={from_me}");
        }
    }

    /// Snapshot for the UI: own thread first, then by newest live update,
    /// muted threads at the end.
    pub(super) fn snapshot_statuses(&self) -> Vec<StatusThread> {
        let now = crate::util::now();
        let threads: Vec<StatusThread> = self
            .statuses
            .threads
            .iter()
            .filter_map(|(sender, items)| {
                let live: Vec<StatusItem> = items
                    .iter()
                    .filter(|item| !item.is_expired(now))
                    .map(|item| {
                        let name = (!item.from_me).then(|| self.name_for(sender)).flatten();
                        item.snapshot(sender, name)
                    })
                    .collect();
                if live.is_empty() {
                    return None;
                }
                // A restored own thread must read as ours before the link has
                // told us our own address.
                let from_me = self.is_me(sender) || live.iter().any(|item| item.from_me);
                Some(StatusThread {
                    name: if from_me {
                        crate::i18n::gettext("You")
                    } else {
                        self.name_for(sender).unwrap_or_else(|| sender.clone())
                    },
                    sender: sender.clone(),
                    from_me,
                    muted: self.statuses.muted.get(sender).copied().unwrap_or(false),
                    items: live,
                })
            })
            .collect();
        // Own thread first, unmuted before muted, unseen before fully seen,
        // then newest update first.
        order_threads(threads, now)
    }

    /// Prunes expired updates, on disk as well as in memory, and emits the
    /// snapshot.
    pub(super) fn emit_statuses(&mut self) {
        let now = crate::util::now();
        for record in self.statuses.prune(now) {
            self.discard_status_file(&record.content);
        }
        if let Err(error) = self
            .archive
            .prune_statuses(now.saturating_sub(STATUS_TTL_SECS))
        {
            log::warn!("could not prune stored status updates: {error}");
        }
        let snapshot = self.snapshot_statuses();
        log::debug!("status snapshot emitted: {} sender threads", snapshot.len());
        self.emit(Event::Statuses(snapshot));
    }

    /// Re-sends the snapshot when a contact name changed, so rows do not keep
    /// showing a phone number after the name is learned. The window drops a
    /// snapshot equal to the one it has.
    pub(super) fn refresh_status_names(&self) {
        if !self.statuses.threads.is_empty() {
            self.emit(Event::Statuses(self.snapshot_statuses()));
        }
    }

    /// Drops the live store, its stored copies and its cached media on unlink.
    pub(super) fn clear_statuses(&mut self) {
        let store = std::mem::take(&mut self.statuses);
        for item in store.threads.values().flatten() {
            self.discard_status_file(&item.content);
        }
        let _ = std::fs::remove_dir_all(self.dirs.status_drafts_dir());
        let _ = std::fs::remove_file(self.dirs.state.join("status-privacy.json"));
        if let Err(error) = self.archive.clear_statuses() {
            log::warn!("could not forget stored status updates: {error}");
        }
        self.emit(Event::Statuses(Vec::new()));
    }

    fn fail_status_post(&mut self, message: &str) {
        self.emit(Event::Error(message.to_owned()));
        self.emit(Event::StatusFinished {
            op: StatusOp::Posted,
            sender: String::new(),
            id: String::new(),
            success: false,
        });
    }

    pub(super) fn send_status_text(
        &mut self,
        text: String,
        background: u32,
        audience: StatusAudience,
    ) {
        use whatsapp_rust::StatusSendOptions;
        use whatsapp_rust::prelude::wa::message::extended_text_message::FontType;

        let Some(client) = self.client.clone().filter(|_| self.status.is_connected()) else {
            self.fail_status_post("Not connected to WhatsApp");
            return;
        };
        let (audience, privacy) = self.status_recipients(&audience);
        let lid_to_pn = self.identity.lid_to_pn.clone();
        let options = from_default!(StatusSendOptions { privacy });
        let session_generation = self.session_generation;
        let commands = self.commands.clone();
        let me = self.me();
        tokio::spawn(async move {
            let sent = match post_recipients(&client, audience, &lid_to_pn).await {
                Ok((audience, recipients)) => client
                    .status()
                    .send_text(&text, background, FontType::SYSTEM, &recipients, options)
                    .await
                    .map(|result| (result, audience))
                    .map_err(|error| sanitize_status_error(&error)),
                Err(error) => Err(error),
            };
            let error = match sent {
                Ok((result, audience)) => {
                    let id = result.message_id.clone().into_string();
                    let raw = result.message.encode_to_vec();
                    let content = Content::Text {
                        text: text.clone(),
                        preview: None,
                    };
                    let _ = Completion {
                        generation: session_generation,
                        done: Done::StatusPosted {
                            sender: me,
                            id,
                            raw,
                            content,
                            thumbnail: None,
                            background: Some(background),
                            recipients: audience,
                        },
                    }
                    .send(&commands);
                    return;
                }
                Err(error) => error,
            };
            let _ = Completion {
                generation: session_generation,
                done: Done::StatusFinished {
                    op: StatusOp::Posted,
                    sender: String::new(),
                    id: String::new(),
                    error: Some(error),
                },
            }
            .send(&commands);
        });
    }
}

/// Sanitized status failure for the UI; protocol details stay in the log.
fn sanitize_status_error(error: &whatsapp_rust::send::SendError) -> String {
    use whatsapp_rust::send::SendError;
    log::warn!("status send failed: {error:?}");
    match error {
        SendError::NotLoggedIn => "Not connected to WhatsApp".to_owned(),
        SendError::InvalidRequest(_) => "WhatsApp refused the status update".to_owned(),
        _ => "The status could not be posted".to_owned(),
    }
}

impl Worker {
    /// Posts a photo or video status from a local file.
    pub(super) fn post_status_media(
        &mut self,
        path: std::path::PathBuf,
        caption: Option<String>,
        video: bool,
        audience: StatusAudience,
    ) {
        let drafts = self.dirs.status_drafts_dir();
        let Some(client) = self.client.clone().filter(|_| self.status.is_connected()) else {
            crate::media_retention::remove_contained(&drafts, &path);
            self.fail_status_post("Not connected to WhatsApp");
            return;
        };
        let (audience, privacy) = self.status_recipients(&audience);
        let lid_to_pn = self.identity.lid_to_pn.clone();
        let session_generation = self.session_generation;
        let commands = self.commands.clone();
        let me = self.me();
        tokio::spawn(async move {
            let posted = match post_recipients(&client, audience, &lid_to_pn).await {
                Ok((audience, recipients)) => {
                    post_status_file(&client, &path, caption, video, &recipients, privacy)
                        .await
                        .map(|posted| (posted, audience))
                }
                Err(error) => Err(error),
            };
            let done = match posted {
                Ok(((id, raw, content, thumbnail), audience)) => Done::StatusPosted {
                    sender: me,
                    id,
                    raw,
                    content,
                    thumbnail,
                    background: None,
                    recipients: audience,
                },
                Err(error) => {
                    crate::media_retention::remove_contained(&drafts, &path);
                    Done::StatusFinished {
                        op: StatusOp::Posted,
                        sender: String::new(),
                        id: String::new(),
                        error: Some(error),
                    }
                }
            };
            let _ = Completion {
                generation: session_generation,
                done,
            }
            .send(&commands);
        });
    }

    /// Reacts to someone's status update with one emoji.
    pub(super) fn react_status(&mut self, sender: String, id: String, emoji: String) {
        let Some(client) = self.client.clone() else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let Some(record) = self.statuses.get(&sender, &id) else {
            return;
        };
        let from_me = record.from_me;
        let Some(sender_jid) = Self::jid_of(&sender) else {
            return;
        };
        // Show our reaction at once; the network copy is not echoed back.
        let me = self.me();
        let before = record.reactions.iter().find(|item| item.from_me).cloned();
        begin(
            &mut self.statuses.pending_reactions,
            (sender.clone(), id.clone()),
            before,
        );
        if let Some(record) = self.statuses.get_mut(&sender, &id) {
            record.reactions.retain(|reaction| !reaction.from_me);
            if !emoji.is_empty() {
                record.reactions.push(Reaction {
                    sender: me,
                    from_me: true,
                    emoji: emoji.clone(),
                });
            }
        }
        if let Some(record) = self.statuses.get(&sender, &id) {
            self.persist_status(&sender, record);
        }
        self.emit_statuses();
        let session_generation = self.session_generation;
        let commands = self.commands.clone();
        tokio::spawn(async move {
            let chat = whatsapp_rust::Jid::status_broadcast();
            let error = match whatsapp_rust::MessageId::new(&id)
                .map_err(|error| error.to_string())
                .and_then(|message_id| {
                    whatsapp_rust::MessageRef::new(&chat, message_id, Some(&sender_jid), from_me)
                        .map_err(|error| error.to_string())
                }) {
                Ok(target) => match client.send_reaction(&target, &emoji).await {
                    Ok(_) => None,
                    Err(error) => {
                        log::warn!("status reaction failed: {error:?}");
                        Some("The reaction could not be sent".to_owned())
                    }
                },
                Err(error) => {
                    log::warn!("status reaction target invalid: {error}");
                    Some("The reaction could not be sent".to_owned())
                }
            };
            let _ = Completion {
                generation: session_generation,
                done: Done::StatusFinished {
                    op: StatusOp::Reacted,
                    sender,
                    id,
                    error,
                },
            }
            .send(&commands);
        });
    }

    /// Replies to someone's status update with text in their direct chat,
    /// quoting the update like the official client does.
    pub(super) fn reply_status(&mut self, sender: String, id: String, text: String) {
        use whatsapp_rust::wacore::proto_helpers::build_quote_context_with_info;

        let (Some(client), Some(dm_jid)) = (self.client.clone(), Self::jid_of(&sender)) else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let Some(record) = self.statuses.get(&sender, &id) else {
            self.emit(Event::Error(
                "That status is no longer available".to_owned(),
            ));
            return;
        };
        let Ok(status_message) = wa::Message::decode_from_slice(&record.raw) else {
            self.emit(Event::Error(
                "That status is no longer available".to_owned(),
            ));
            return;
        };
        let summary = record.content.summary();
        self.ensure_chat(&sender, None);
        let status_chat = whatsapp_rust::Jid::status_broadcast();
        let context = build_quote_context_with_info(
            id.clone(),
            &dm_jid,
            &status_chat,
            &dm_jid,
            &status_message,
        );
        let mut message = outgoing_text(text.clone(), Some(context), &[]);
        let expiration = self.apply_ephemeral(&sender, &mut message);
        let message_id = client.generate_message_id().into_string();
        let session_generation = self.session_generation;
        let session_generation_shared = self.session_generation_shared.clone();
        let row = Message {
            id: message_id.clone(),
            chat: sender.clone(),
            sender: self.me(),
            sender_name: None,
            from_me: true,
            timestamp: crate::util::now(),
            content: Content::text(text),
            status: Delivery::Pending,
            delivered_at: None,
            read_at: None,
            quoted: Some(Quoted {
                id,
                sender: sender.clone(),
                sender_name: Some(self.name_for(&sender).unwrap_or_else(|| sender.clone())),
                summary,
                mentions: Vec::new(),
            }),
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        };
        self.store_message_with_expiry(row, Some(message.encode_to_vec()), None, expiration);
        let session = OutgoingSession {
            client,
            commands: self.commands.clone(),
            generation: session_generation,
            generation_shared: session_generation_shared,
        };
        tokio::spawn(async move {
            send_outgoing(session, sender, dm_jid, message_id, message, expiration).await;
        });
    }

    /// Deletes one of our posted status updates for everyone.
    pub(super) fn revoke_status(&mut self, id: String) {
        use whatsapp_rust::{MessageId, StatusSendOptions};

        let Some(client) = self.client.clone() else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let me = self.me();
        let Some(record) = self.statuses.get(&me, &id) else {
            return;
        };
        if !record.from_me {
            return;
        }
        // An update posted from another device has no recipient list of
        // ours: fall back to the saved contacts.
        let known: Vec<String> = if record.recipients.is_empty() {
            self.saved_status_contacts().into_iter().collect()
        } else {
            record.recipients.clone()
        };
        let recipients: Vec<whatsapp_rust::Jid> = known
            .iter()
            .filter_map(|id| Self::jid_of(id.as_str()))
            .collect();
        if recipients.is_empty() {
            self.emit(Event::Error(
                "No contacts to share the status with".to_owned(),
            ));
            return;
        }
        let Ok(message_id) = MessageId::new(&id) else {
            return;
        };
        let session_generation = self.session_generation;
        let commands = self.commands.clone();
        tokio::spawn(async move {
            let error = match client
                .status()
                .revoke(message_id, &recipients, StatusSendOptions::default())
                .await
            {
                Ok(_) => None,
                Err(error) => {
                    log::warn!("status revoke failed: {error:?}");
                    Some("The status could not be deleted".to_owned())
                }
            };
            let _ = Completion {
                generation: session_generation,
                done: Done::StatusFinished {
                    op: StatusOp::Revoked,
                    sender: me,
                    id,
                    error,
                },
            }
            .send(&commands);
        });
    }

    /// Mutes or unmutes a sender's status updates across devices.
    pub(super) fn mute_status(&mut self, sender: String, muted: bool) {
        let Some(client) = self.client.clone() else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let Some(jid) = Self::jid_of(&sender) else {
            return;
        };
        let before = self.statuses.muted.get(&sender).copied().unwrap_or(false);
        begin(&mut self.statuses.pending_mutes, sender.clone(), before);
        self.set_status_muted(sender.clone(), muted);
        let session_generation = self.session_generation;
        let commands = self.commands.clone();
        tokio::spawn(async move {
            let error = match client
                .chat_actions()
                .set_user_status_mute(&jid, muted)
                .await
            {
                Ok(()) => None,
                Err(error) => {
                    log::warn!("status mute failed: {error:?}");
                    Some("The status mute could not be synced".to_owned())
                }
            };
            let _ = Completion {
                generation: session_generation,
                done: Done::StatusFinished {
                    op: StatusOp::Muted,
                    sender,
                    id: String::new(),
                    error,
                },
            }
            .send(&commands);
        });
    }

    /// Marks someone's update viewed and, when read receipts are on here and
    /// on the account, tells them it was seen.
    pub(super) fn mark_status_viewed(&mut self, sender: String, id: String, receipts: bool) {
        let Some(record) = self.statuses.get_mut(&sender, &id) else {
            return;
        };
        if record.viewed || record.from_me {
            return;
        }
        record.viewed = true;
        if let Err(error) = self.archive.set_status_viewed(&sender, &id, true) {
            log::warn!("could not store that a status update was viewed: {error}");
        }
        self.emit_statuses();
        if !receipts {
            return;
        }
        let (Some(client), Some(author)) = (self.client.clone(), Self::jid_of(&sender)) else {
            return;
        };
        let commands = self.commands.clone();
        let session_generation = self.session_generation;
        tokio::spawn(async move {
            if !receipts_allowed(&client, &author, &commands, session_generation).await {
                return;
            }
            let chat = whatsapp_rust::Jid::status_broadcast();
            if let Err(error) = client
                .mark_as_read(&chat, Some(&author), &[id.as_str()])
                .await
            {
                log::debug!("status viewed receipt not sent: {error:?}");
            }
        });
    }

    /// Downloads a status photo or video into the media cache.
    pub(super) fn download_status(&mut self, sender: String, id: String) {
        let Some(client) = self.client.clone() else {
            self.emit(Event::StatusMedia {
                sender,
                id,
                result: Err(DownloadFailure::Other(
                    "Not connected to WhatsApp".to_owned(),
                )),
            });
            return;
        };
        let Some(record) = self.statuses.get(&sender, &id) else {
            return;
        };
        if let Some(path) = record
            .content
            .media()
            .and_then(|media| media.path.clone())
            .filter(|path| path.is_file())
        {
            self.emit(Event::StatusMedia {
                sender,
                id,
                result: Ok(path),
            });
            return;
        }
        let Ok(message) = wa::Message::decode_from_slice(&record.raw) else {
            self.emit(Event::StatusMedia {
                sender,
                id,
                result: Err(DownloadFailure::Other(
                    "Attachment download keys are missing".to_owned(),
                )),
            });
            return;
        };
        let base = base_message(&message).clone();
        let (downloadable, mime): (Box<dyn Downloadable>, String) =
            if let Some(image) = base.image_message.as_option() {
                (
                    Box::new(image.clone()),
                    image.mimetype.clone().unwrap_or_default(),
                )
            } else if let Some(video) = base
                .video_message
                .as_option()
                .or(base.ptv_message.as_option())
            {
                (
                    Box::new(video.clone()),
                    video.mimetype.clone().unwrap_or_default(),
                )
            } else {
                self.emit(Event::StatusMedia {
                    sender,
                    id,
                    result: Err(DownloadFailure::Other(
                        "This message has no downloadable file".to_owned(),
                    )),
                });
                return;
            };
        let media_key = base
            .image_message
            .as_option()
            .and_then(|media| media.media_key.clone())
            .or_else(|| {
                base.video_message
                    .as_option()
                    .or(base.ptv_message.as_option())
                    .and_then(|media| media.media_key.clone())
            })
            .unwrap_or_default();
        let raw_fingerprint = super::message_raw_fingerprint(&record.raw);
        // Always the account's cache, even with a custom download folder:
        // these files are deleted when the update goes.
        let dir = self.dirs.media_cache_dir();
        let destination = media_path(&dir, &sender, &id, &mime, None);
        let from_me = record.from_me;
        let status_jid = whatsapp_rust::Jid::status_broadcast();
        let retry_allowed = !media_key.is_empty();
        let reupload_client = client.clone();
        let reupload_id = id.clone();
        let reupload_sender = sender.clone();
        let mut fresh_base = base.clone();
        spawn_media_fetch(
            client,
            self.commands.clone(),
            self.session_generation,
            self.session_generation_shared.clone(),
            self.session_cache_lock.clone(),
            dir,
            downloadable,
            retry_allowed,
            destination,
            raw_fingerprint,
            move || async move {
                let media_key: &[u8; 32] = media_key.as_slice().try_into().ok()?;
                let author = Self::jid_of(reupload_sender.as_str())?;
                let target =
                    match whatsapp_rust::MessageId::new(&reupload_id).and_then(|message_id| {
                        whatsapp_rust::MessageRef::new(
                            &status_jid,
                            message_id,
                            Some(&author),
                            from_me,
                        )
                    }) {
                        Ok(target) => target,
                        Err(error) => {
                            log::info!("media re-upload has no valid target: {error}");
                            return None;
                        }
                    };
                let request = whatsapp_rust::MediaReuploadRequest { target, media_key };
                match reupload_client.media_reupload().request(&request).await {
                    Ok(whatsapp_rust::MediaRetryResult::Success { direct_path, .. }) => {
                        Some(direct_path)
                    }
                    Ok(_) => None,
                    Err(_error) => {
                        log::info!("media re-upload was not granted");
                        None
                    }
                }
            },
            move |direct: String| {
                if let Some(media) = fresh_base.image_message.as_option_mut() {
                    media.direct_path = Some(direct);
                    media.url = None;
                    return Some(Box::new(media.clone()) as Box<dyn Downloadable>);
                }
                if let Some(media) = fresh_base
                    .video_message
                    .as_option_mut()
                    .or(fresh_base.ptv_message.as_option_mut())
                {
                    media.direct_path = Some(direct);
                    media.url = None;
                    return Some(Box::new(media.clone()) as Box<dyn Downloadable>);
                }
                None
            },
            |destination, result, raw_fingerprint| Done::StatusDownloaded {
                sender,
                id,
                raw_fingerprint,
                destination,
                result,
            },
        );
    }

    /// Files a finished status download: promotes the staged file, records
    /// the path, and tells the UI.
    pub(super) fn finish_status_download(
        &mut self,
        sender: String,
        id: String,
        raw_fingerprint: [u8; 32],
        destination: std::path::PathBuf,
        result: &mut Result<std::path::PathBuf, DownloadFailure>,
    ) {
        let current_raw = self
            .statuses
            .get(&sender, &id)
            .map(|record| record.raw.clone());
        let Some(raw) = current_raw else {
            if let Ok(path) = &result {
                let _ = std::fs::remove_file(path);
            }
            return;
        };
        if super::message_raw_fingerprint(&raw) != raw_fingerprint {
            if let Ok(path) = &result {
                let _ = std::fs::remove_file(path);
            }
            return;
        }
        if let Ok(staged) = &result {
            let recorded = self
                .statuses
                .get(&sender, &id)
                .and_then(|record| record.content.media()?.path.clone());
            match super::media_cache::promote_download(staged, &destination, recorded.as_deref()) {
                Ok(promoted) => {
                    if let Some(record) = self.statuses.get_mut(&sender, &id)
                        && let Some(media) = record.content.media_mut()
                    {
                        media.path = Some(promoted.clone());
                    }
                    if let Some(record) = self.statuses.get(&sender, &id) {
                        self.persist_status(&sender, record);
                    }
                    *result = Ok(promoted);
                }
                Err(_error) => {
                    let _ = std::fs::remove_file(staged);
                    *result = Err(DownloadFailure::Other(
                        "The attachment could not be saved".to_owned(),
                    ));
                }
            }
        }
        let event_result = match result {
            Ok(path) => Ok(path.clone()),
            Err(error) => Err(error.clone()),
        };
        if result.is_ok() {
            self.emit_statuses();
        }
        self.emit(Event::StatusMedia {
            sender,
            id,
            result: event_result,
        });
    }

    /// Takes back a reaction WhatsApp did not accept.
    fn restore_status_reaction(&mut self, sender: &str, id: &str, before: Option<Reaction>) {
        let Some(record) = self.statuses.get_mut(sender, id) else {
            return;
        };
        record.reactions.retain(|reaction| !reaction.from_me);
        record.reactions.extend(before);
        if let Some(record) = self.statuses.get(sender, id) {
            self.persist_status(sender, record);
        }
        self.emit_statuses();
    }

    /// Files a finished status round trip: posts and revokes change the
    /// store, everything else only toasts or reports errors.
    pub(super) fn finish_status_op(
        &mut self,
        op: StatusOp,
        sender: String,
        id: String,
        error: Option<String>,
    ) {
        match (op, error) {
            (StatusOp::Posted, Some(error)) | (StatusOp::Revoked, Some(error)) => {
                if error == crate::media_metadata::REFUSED {
                    self.emit(Event::Info(crate::media_metadata::status_notice()));
                } else {
                    self.emit(Event::Error(error));
                }
                self.emit(Event::StatusFinished {
                    op,
                    sender,
                    id,
                    success: false,
                });
            }
            (StatusOp::Revoked, None) => {
                if let Some(record) = self.statuses.remove(&sender, &id) {
                    self.discard_status_file(&record.content);
                }
                let _ = self.archive.delete_status(&sender, &id);
                self.emit_statuses();
                self.emit(Event::StatusFinished {
                    op,
                    sender,
                    id,
                    success: true,
                });
            }
            (StatusOp::Posted, None) => {
                self.emit(Event::StatusFinished {
                    op,
                    sender,
                    id,
                    success: true,
                });
            }
            (StatusOp::Reacted, error) => {
                let key = (sender, id);
                let before = settle(&mut self.statuses.pending_reactions, &key, error.is_some());
                if let Some(before) = before {
                    self.restore_status_reaction(&key.0, &key.1, before);
                }
                if error.is_some() {
                    self.emit(Event::Error("The message could not be sent".to_owned()));
                }
            }
            (StatusOp::Replied, Some(_)) => {
                self.emit(Event::Error("The message could not be sent".to_owned()));
            }
            (StatusOp::Replied, None) => {}
            (StatusOp::Muted, error) => {
                let before = settle(&mut self.statuses.pending_mutes, &sender, error.is_some());
                if let Some(before) = before {
                    self.set_status_muted(sender, before);
                }
                if let Some(error) = error {
                    self.emit(Event::Error(error));
                }
            }
            (StatusOp::Viewed, _) => {}
        }
    }
}

/// A status this device just posted, ready to join our own thread.
pub(super) struct PostedStatus {
    pub sender: String,
    pub id: String,
    pub raw: Vec<u8>,
    pub content: Content,
    pub thumbnail: Option<Vec<u8>>,
    pub background: Option<u32>,
    pub recipients: Vec<String>,
}

impl Worker {
    /// Records a posted update in our thread with its audience for revokes.
    pub(super) fn finish_status_post(&mut self, posted: PostedStatus) {
        let sender = posted.sender;
        let id = posted.id.clone();
        let record = StatusRecord {
            id: posted.id,
            from_me: true,
            timestamp: crate::util::now(),
            content: posted.content,
            thumbnail: posted.thumbnail,
            raw: posted.raw,
            background: posted.background,
            viewed: false,
            reactions: Vec::new(),
            viewers: Vec::new(),
            recipients: posted.recipients,
        };
        self.statuses.upsert(sender.clone(), record);
        if let Some(record) = self.statuses.get(&sender, &id) {
            self.persist_status(&sender, record);
        }
        self.emit_statuses();
    }
}

/// Uploads a local photo or video and posts it as a status update.
/// Returns the content id, the sent bytes, the row content, and the
/// thumbnail for the new thread item.
async fn post_status_file(
    client: &whatsapp_rust::Client,
    path: &std::path::Path,
    caption: Option<String>,
    video: bool,
    recipients: &[whatsapp_rust::Jid],
    privacy: whatsapp_rust::StatusPrivacySetting,
) -> Result<(String, Vec<u8>, Content, Option<Vec<u8>>), String> {
    use whatsapp_rust::StatusSendOptions;
    use whatsapp_rust::download::MediaType;
    use whatsapp_rust::upload::UploadOptions;

    use crate::model::status::{
        STATUS_PHOTO_MAX_BYTES, STATUS_VIDEO_MAX_BYTES, STATUS_VIDEO_MAX_SECONDS,
    };

    let size = std::fs::metadata(path)
        .map_err(|_| "The status file could not be read".to_owned())?
        .len();
    let limit = if video {
        STATUS_VIDEO_MAX_BYTES
    } else {
        STATUS_PHOTO_MAX_BYTES
    };
    if size > limit {
        return Err("The status file is too large".to_owned());
    }
    let bytes = std::fs::read(path).map_err(|_| "The status file could not be read".to_owned())?;
    let status = client.status();
    let options = || from_default!(StatusSendOptions { privacy });
    if video {
        let seconds = video_seconds(path).await;
        if seconds > STATUS_VIDEO_MAX_SECONDS {
            return Err("The video is too long for a status".to_owned());
        }
        let bytes = tokio::task::spawn_blocking(move || {
            let mut file = std::io::Cursor::new(bytes);
            let length =
                crate::media_metadata::scrub(&mut file).map_err(crate::media_metadata::failure)?;
            let mut bytes = file.into_inner();
            bytes.truncate(length as usize);
            Ok::<_, String>(bytes)
        })
        .await
        .map_err(|_| "The video could not be prepared".to_owned())??;
        let upload = client
            .upload(bytes.clone(), MediaType::Video, UploadOptions::default())
            .await
            .map_err(|error| {
                log::warn!("status video upload failed: {error:?}");
                "The video could not be uploaded".to_owned()
            })?;
        let mime = mime_guess::from_path(path)
            .first_or_octet_stream()
            .to_string();
        let result = status
            .send_video(
                upload,
                Vec::new(),
                seconds,
                caption.as_deref(),
                recipients,
                options(),
            )
            .await
            .map_err(|error| sanitize_status_error(&error))?;
        let id = result.message_id.clone().into_string();
        let raw = result.message.encode_to_vec();
        let content = Content::Video {
            caption,
            media: media(Some(&mime), Some(bytes.len() as u64), None, None),
            seconds: Some(seconds),
            gif: false,
        };
        return Ok((id, raw, with_local_media(content, path), None));
    }
    let decoded = image::load_from_memory(&bytes)
        .map_err(|_| "That file is not a readable photo".to_owned())?;
    let (width, height) = (decoded.width(), decoded.height());
    let jpeg = if mime_guess::from_path(path)
        .first_or_octet_stream()
        .essence_str()
        == "image/jpeg"
    {
        bytes
    } else {
        encode_jpeg(&decoded, 88).map_err(|_| "The photo could not be prepared".to_owned())?
    };
    let thumbnail = thumbnail_jpeg(&decoded);
    let upload = client
        .upload(jpeg.clone(), MediaType::Image, UploadOptions::default())
        .await
        .map_err(|error| {
            log::warn!("status photo upload failed: {error:?}");
            "The photo could not be uploaded".to_owned()
        })?;
    let result = status
        .send_image(
            upload,
            thumbnail.clone().unwrap_or_default(),
            caption.as_deref(),
            recipients,
            options(),
        )
        .await
        .map_err(|error| sanitize_status_error(&error))?;
    let id = result.message_id.clone().into_string();
    let raw = result.message.encode_to_vec();
    let content = Content::Image {
        caption,
        media: media(
            Some(&"image/jpeg".to_owned()),
            Some(jpeg.len() as u64),
            Some(width),
            Some(height),
        ),
    };
    Ok((id, raw, with_local_media(content, path), thumbnail))
}

/// Duration reported for a posted video status, rounded up to whole seconds.
///
/// WhatsApp needs seconds of metadata and the viewer needs an auto-advance
/// delay. A file GStreamer cannot read falls back to the 30 seconds the
/// viewer already uses for videos without metadata.
async fn video_seconds(path: &std::path::Path) -> u32 {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || crate::video_probe::duration_seconds(&path))
        .await
        .ok()
        .flatten()
        .map(|seconds| seconds.ceil().max(1.0) as u32)
        .unwrap_or(30)
}

/// Points a posted update's media at our local file for the viewer.
fn with_local_media(content: Content, path: &std::path::Path) -> Content {
    let mut content = content;
    if let Some(media) = content.media_mut() {
        media.path = Some(path.to_owned());
    }
    content
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, viewed: bool) -> StatusRecord {
        StatusRecord {
            id: id.to_owned(),
            from_me: false,
            timestamp: 1_700_000_000,
            content: Content::Text {
                text: "synthetic".to_owned(),
                preview: None,
            },
            thumbnail: None,
            raw: vec![1, 2, 3],
            background: None,
            viewed,
            reactions: Vec::new(),
            viewers: Vec::new(),
            recipients: Vec::new(),
        }
    }

    #[test]
    fn a_redelivery_keeps_a_locally_viewed_status_viewed() {
        let mut store = StatusStore::default();
        assert!(store.upsert("synthetic@s.whatsapp.net".to_owned(), record("one", true)));

        // The server re-sends the same raw message unviewed after a reconnect.
        assert!(!store.upsert("synthetic@s.whatsapp.net".to_owned(), record("one", false)));

        let item = store.get("synthetic@s.whatsapp.net", "one").unwrap();
        assert!(item.viewed);
    }

    #[test]
    fn a_redelivery_keeps_what_happened_here() {
        let mut store = StatusStore::default();
        let mut first = record("one", false);
        first.recipients = vec!["synthetic@s.whatsapp.net".to_owned()];
        first.viewers = first.recipients.clone();
        first.thumbnail = Some(vec![4]);
        store.upsert("me".to_owned(), first);

        let mut again = record("one", false);
        again.raw = vec![9];
        assert!(store.upsert("me".to_owned(), again));

        let item = store.get("me", "one").unwrap();
        assert_eq!(item.recipients, ["synthetic@s.whatsapp.net"]);
        assert_eq!(item.viewers, item.recipients);
        assert_eq!(item.thumbnail, Some(vec![4]));
    }

    #[test]
    fn only_the_last_failed_round_trip_restores_the_old_value() {
        let mut map = HashMap::new();
        begin(&mut map, "one", false);
        begin(&mut map, "one", true);
        assert_eq!(settle(&mut map, &"one", true), None);
        assert_eq!(settle(&mut map, &"one", true), Some(false));
        begin(&mut map, "one", true);
        assert_eq!(settle(&mut map, &"one", false), None);
        assert!(map.is_empty());
    }

    #[test]
    fn only_the_author_can_revoke_an_update() {
        let mut store = StatusStore::default();
        store.upsert("synthetic@s.whatsapp.net".to_owned(), record("one", false));
        let mut own = record("two", false);
        own.from_me = true;
        store.upsert("me".to_owned(), own);

        assert_eq!(store.revocable("one", false, |_| false), None);
        assert_eq!(store.revocable("one", true, |_| true), None);
        assert_eq!(
            store.revocable("one", false, |_| true).as_deref(),
            Some("synthetic@s.whatsapp.net")
        );
        // Ours matches whatever address the revoke came from.
        assert_eq!(
            store.revocable("two", true, |_| false).as_deref(),
            Some("me")
        );
        assert_eq!(store.revocable("two", false, |_| true), None);
    }

    #[test]
    fn a_new_update_is_stored_and_an_unchanged_copy_is_not() {
        let mut store = StatusStore::default();
        assert!(store.upsert("synthetic@s.whatsapp.net".to_owned(), record("one", false)));
        assert!(!store.upsert("synthetic@s.whatsapp.net".to_owned(), record("one", false)));
        assert!(store.upsert("synthetic@s.whatsapp.net".to_owned(), record("two", false)));
        assert_eq!(store.threads["synthetic@s.whatsapp.net"].len(), 2);
    }
}

#[cfg(test)]
mod ordering_tests {
    use super::*;

    fn thread(
        sender: &str,
        from_me: bool,
        muted: bool,
        viewed: bool,
        timestamp: i64,
    ) -> StatusThread {
        let sender = format!("{sender}@s.whatsapp.net");
        StatusThread {
            sender: sender.clone(),
            name: sender.clone(),
            from_me,
            muted,
            items: vec![StatusItem {
                id: format!("{sender}-{timestamp}"),
                sender: sender.clone(),
                sender_name: None,
                from_me,
                timestamp,
                content: Content::Text {
                    text: "synthetic".to_owned(),
                    preview: None,
                },
                thumbnail: None,
                background: None,
                viewed,
                reactions: Vec::new(),
                viewers: Vec::new(),
            }],
        }
    }

    #[test]
    fn own_thread_then_unseen_then_seen_then_muted() {
        let now = 1_700_000_000;
        let threads = vec![
            thread("seen", false, false, true, now - 5),
            thread("unseen", false, false, false, now - 10),
            thread("muted", false, true, false, now - 1),
            thread("me", true, false, false, now - 20),
        ];
        let ordered = order_threads(threads, now);
        let order: Vec<&str> = ordered
            .iter()
            .map(|thread| thread.sender.as_str())
            .collect();
        assert_eq!(
            order,
            [
                "me@s.whatsapp.net",
                "unseen@s.whatsapp.net",
                "seen@s.whatsapp.net",
                "muted@s.whatsapp.net"
            ]
        );
    }
}

#[cfg(test)]
mod restore_tests {
    use super::*;
    use crate::archive::StoredStatus;
    use crate::model::Media;

    const SENDER: &str = "15550002222@s.whatsapp.net";

    fn stored(id: &str, timestamp: i64) -> StoredStatus {
        StoredStatus {
            sender: SENDER.to_owned(),
            id: id.to_owned(),
            from_me: false,
            timestamp,
            content: Content::Image {
                caption: None,
                media: Media {
                    mime: "image/jpeg".to_owned(),
                    size: 9,
                    width: None,
                    height: None,
                    path: None,
                    state: Default::default(),
                    view_once: false,
                },
            },
            thumbnail: None,
            raw: vec![1, 2, 3],
            background: None,
            viewed: false,
            reactions: Vec::new(),
            viewers: Vec::new(),
            recipients: Vec::new(),
        }
    }

    #[test]
    fn statuses_stored_before_a_restart_return_and_expired_ones_do_not() {
        let (mut worker, events, _inbox, _wa) = super::super::tests::worker();
        let now = crate::util::now();
        worker
            .archive
            .save_status(&stored("fresh", now - 60))
            .unwrap();
        worker
            .archive
            .save_status(&stored("expired", now - STATUS_TTL_SECS - 10))
            .unwrap();

        worker.restore_statuses();

        let thread = worker
            .statuses
            .threads
            .get(SENDER)
            .expect("restored thread");
        assert_eq!(thread.len(), 1);
        assert_eq!(thread[0].id, "fresh");
        let stored = worker.archive.statuses().unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].id, "fresh");
        assert!(matches!(
            events.try_recv(),
            Ok(Event::Statuses(threads)) if threads.len() == 1
        ));
    }

    #[test]
    fn an_empty_archive_restores_nothing_and_emits_nothing() {
        let (mut worker, events, _inbox, _wa) = super::super::tests::worker();
        worker.restore_statuses();
        assert!(worker.statuses.threads.is_empty());
        assert!(events.try_recv().is_err());
    }
}
