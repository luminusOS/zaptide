use super::*;

impl Worker {
    /// Whether this event is a snapshot mutation from a full app-state
    /// sync, as opposed to a live change from another device.
    fn is_full_sync_mutation(event: &wa_events::Event) -> bool {
        use wa_events::Event as E;
        match event {
            E::ArchiveUpdate(update) => update.from_full_sync,
            E::PinUpdate(update) => update.from_full_sync,
            E::MuteUpdate(update) => update.from_full_sync,
            E::StarUpdate(update) => update.from_full_sync,
            E::ClearChatUpdate(update) => update.from_full_sync,
            E::DeleteChatUpdate(update) => update.from_full_sync,
            E::DeleteMessageForMeUpdate(update) => update.from_full_sync,
            E::DisableLinkPreviewsUpdate(update) => update.from_full_sync,
            E::LockChatUpdate(update) => update.from_full_sync,
            E::MarkChatAsReadUpdate(update) => update.from_full_sync,
            E::ContactUpdate(update) => update.from_full_sync,
            E::FavoriteStickerUpdate(update) => update.from_full_sync,
            E::RemoveRecentStickerUpdate(update) => update.from_full_sync,
            E::LabelEditUpdate(update) => update.from_full_sync,
            E::LabelAssociationUpdate(update) => update.from_full_sync,
            E::UserStatusMuteUpdate(update) => update.from_full_sync,
            E::StatusPrivacyUpdate(update) => update.from_full_sync,
            _ => false,
        }
    }

    /// Whether `event` changes what the archive holds. The connection's own
    /// events must not act once the client is stopped: a sign-out would clear
    /// the archive and start a new client. The next connection reports it.
    pub(super) fn is_filed_after_stop(event: &wa_events::Event) -> bool {
        use wa_events::Event as E;
        match event {
            E::Messages(_)
            | E::UndecryptableMessage(_)
            | E::Receipt(_)
            | E::HistorySync(_)
            | E::GroupUpdate(_)
            | E::DisappearingModeChanged(_)
            | E::MissedCall(_)
            | E::ContactUpdate(_)
            | E::ContactRemoved(_)
            | E::ArchiveUpdate(_)
            | E::PinUpdate(_)
            | E::MuteUpdate(_)
            | E::StarUpdate(_)
            | E::LockChatUpdate(_)
            | E::MarkChatAsReadUpdate(_)
            | E::ClearChatUpdate(_)
            | E::DeleteChatUpdate(_)
            | E::DeleteMessageForMeUpdate(_)
            | E::FavoriteStickerUpdate(_)
            | E::RemoveRecentStickerUpdate(_)
            | E::UserStatusMuteUpdate(_)
            | E::StatusPrivacyUpdate(_) => true,
            // Replayed full-sync calls are filtered with state that is gone.
            E::CallLogSync(sync) => !sync.from_full_sync,
            _ => false,
        }
    }

    pub(super) async fn handle_wa_event(&mut self, event: Arc<wa_events::Event>) {
        use wa_events::Event as E;
        // A full-sync snapshot arrives as a flood of per-chat mutations.
        // Hold their chat updates and emit in batches on the tick instead
        // of paying a full chat query per mutation on this thread.
        if Self::is_full_sync_mutation(&event) && self.deferred_snapshots.is_none() {
            self.deferred_snapshots = Some(DeferredSnapshots::default());
        }
        match &*event {
            E::PairingQrCode(qr) => {
                self.qr = Some(qr.code.clone());
                let status = self.unlinked();
                self.set_status(status);
            }
            E::PairingCode(code) => {
                self.pair_code = Some(code.code.clone());
                let status = self.unlinked();
                self.set_status(status);
            }
            E::PairingCodeError(error) => {
                self.pair_code = None;
                self.pairing_phone = None;
                self.emit(Event::Error(format!(
                    "Could not link by phone number: {}",
                    error.error
                )));
                let status = self.unlinked();
                self.set_status(status);
            }
            E::PairingQrCodesExhausted(exhausted) => {
                self.qr = None;
                let status = self.unlinked();
                self.set_status(status);
                if exhausted.disconnected
                    && let Some(client) = self.client.clone()
                {
                    tokio::spawn(async move { client.reconnect_immediately().await });
                }
            }
            E::PairSuccess(pair) => {
                let pn = pair.id.to_non_ad_string();
                let lid = pair.lid.to_non_ad_string();
                if !self.archive_matches_account(Some(&pn), Some(&lid)) {
                    self.emit(Event::Error(
                        "This archive belongs to another account; clearing it before linking."
                            .to_owned(),
                    ));
                    self.on_logged_out().await;
                    return;
                }
                self.qr = None;
                self.pair_code = None;
                self.pairing_phone = None;
                self.mark_new_link_for_lists();
                self.remember_identity(Some(pair.id.clone()), Some(pair.lid.clone()), None);
                self.set_status(LinkStatus::Connecting);
            }
            E::Connected(_) => {
                let (pn, lid, name) = match &self.client {
                    Some(client) => (client.pn(), client.lid(), Some(client.push_name())),
                    None => (None, None, None),
                };
                let pn_label = pn.as_ref().map(Jid::to_non_ad_string);
                let lid_label = lid.as_ref().map(Jid::to_non_ad_string);
                if !self.archive_matches_account(pn_label.as_deref(), lid_label.as_deref()) {
                    self.emit(Event::Error(
                        "This archive belongs to another account; clearing it before linking."
                            .to_owned(),
                    ));
                    self.on_logged_out().await;
                    return;
                }
                self.remember_identity(pn, lid, name);
                let identity_started = Instant::now();
                let mut known = 0usize;
                let mut consulted = 0usize;
                if let Ok(chats) = self.archive.chats() {
                    for chat in chats {
                        if let Some(jid) = Self::jid_of(&chat.id) {
                            if self.learn_cached_identity(&jid).await {
                                consulted += 1;
                            } else {
                                known += 1;
                            }
                        }
                    }
                }
                log::info!(
                    "connected identity pass: {known} known, {consulted} consulted in {:?}",
                    identity_started.elapsed()
                );
                self.set_status(LinkStatus::Connected);
                self.emit_status_privacy();
                self.fetch_subscribed_newsletters();
                self.fetch_group_names();
                self.refresh_legacy_preferences();
                self.recover_address_book();
                self.retry_avatars();
                self.pump_read_sync();
                self.emit_calls();
                self.poll_history.reconnect(Instant::now());
                let _ = self.archive.retry_poll_votes();
                self.pump_poll_votes();
                self.renew_presence();
                if let Some(client) = self.client.clone() {
                    let me = self.identity.me_pn.clone().and_then(|pn| Self::jid_of(&pn));
                    let commands = self.commands.clone();
                    let session_generation = self.session_generation;
                    tokio::spawn(async move {
                        // whatsapp-rust also enforces the account privacy setting.
                        match client.fetch_privacy_settings().await {
                            Ok(settings) => {
                                let disabled = !account_allows_receipts(&settings);
                                let _ = Completion {
                                    generation: session_generation,
                                    done: Done::ReceiptsPrivacy { disabled },
                                }
                                .send(&commands);
                            }
                            Err(error) => log::debug!("privacy settings not fetched: {error}"),
                        }
                        if let Some(me) = me {
                            match client
                                .contacts()
                                .get_user_info(std::slice::from_ref(&me))
                                .await
                            {
                                Ok(info) => {
                                    let about = info
                                        .get(&me)
                                        .and_then(|info| info.status.clone())
                                        .filter(|about| !about.is_empty());
                                    let _ = Completion {
                                        generation: session_generation,
                                        done: Done::MeInfo { about },
                                    }
                                    .send(&commands);
                                }
                                Err(error) => log::debug!("own info not fetched: {error}"),
                            }
                        }
                    });
                }
                self.refresh_custom_lists().await;
            }
            E::LabelEditUpdate(_) | E::LabelAssociationUpdate(_) => {
                if !self.defers_label_reread() {
                    self.refresh_custom_lists().await;
                }
            }
            E::AppStateSyncFailed(_) => {
                self.refresh_custom_lists().await;
            }
            E::Disconnected(disconnected) => {
                if matches!(self.status, LinkStatus::Connected | LinkStatus::Connecting) {
                    self.set_status(LinkStatus::Disconnected {
                        reason: disconnected.reason.to_string(),
                    });
                }
            }
            E::LoggedOut(logged_out) => match logged_out.reason {
                wa_events::ConnectFailureReason::LoggedOut => self.on_logged_out().await,
                wa_events::ConnectFailureReason::AccountLocked => {
                    self.on_connection_stopped(LinkStatus::AccountLocked).await;
                }
                reason => {
                    log::warn!(
                        "session ended without unlink ({reason:?}); preserving local archive"
                    );
                    self.on_connection_stopped(LinkStatus::Failed(format!(
                        "WhatsApp closed the session ({reason:?})"
                    )))
                    .await;
                }
            },
            E::ConnectFailure(failure) => {
                if !failure.reason.is_logged_out() {
                    let detail = failure
                        .message
                        .as_ref()
                        .map(|message| format!(": {message}"))
                        .unwrap_or_default();
                    self.emit(Event::Error(format!(
                        "WhatsApp connection failed ({:?}){detail}",
                        failure.reason
                    )));
                }
            }
            E::StreamReplaced(_) => {
                self.emit(Event::Error(
                    "Another WhatsApp Web session replaced this one".to_owned(),
                ));
            }
            E::TemporaryBan(ban) => {
                let reason = match ban.code {
                    wa_events::TempBanReason::SentToTooManyPeople => {
                        crate::backend::BanReason::SentToTooManyPeople
                    }
                    wa_events::TempBanReason::BlockedByUsers => {
                        crate::backend::BanReason::BlockedByUsers
                    }
                    wa_events::TempBanReason::CreatedTooManyGroups => {
                        crate::backend::BanReason::CreatedTooManyGroups
                    }
                    wa_events::TempBanReason::SentTooManySameMessage => {
                        crate::backend::BanReason::SentTooManySameMessage
                    }
                    wa_events::TempBanReason::BroadcastList => {
                        crate::backend::BanReason::BroadcastList
                    }
                    wa_events::TempBanReason::Unknown(_) => crate::backend::BanReason::Other,
                };
                let until = i64::try_from(ban.expire.as_secs())
                    .ok()
                    .filter(|secs| *secs > 0)
                    .and_then(|secs| crate::util::now().checked_add(secs));
                self.on_connection_stopped(LinkStatus::TemporarilyBanned { reason, until })
                    .await;
            }
            E::ClientOutdated(_) => {
                self.set_status(LinkStatus::Failed(
                    "WhatsApp rejected this version of ZapTide. Update the app".to_owned(),
                ));
            }
            E::Messages(batch) => {
                // Offline batches used to emit a full chat query and a full
                // status snapshot per message. Hold both until the batch
                // is filed, then emit once per chat and once overall.
                self.deferred_snapshots
                    .get_or_insert_with(DeferredSnapshots::default);
                for inbound in batch.messages.iter() {
                    let _ = self.learn_cached_identity(&inbound.info.source.chat).await;
                    if self.apply_status_revoke(&inbound.message, &inbound.info) {
                        continue;
                    }
                    if inbound.info.source.chat.is_status_broadcast() {
                        self.learn_source(&inbound.info.source);
                        // Sender-level statuses never enter the chat transcript.
                        self.ingest_status(&inbound.message, &inbound.info);
                        continue;
                    }
                    self.ingest(&inbound.message, &inbound.info);
                }
                self.flush_snapshots();
            }
            E::UndecryptableMessage(undecryptable) => {
                // A view-once body is never delivered to a linked device, so
                // say what it was rather than a generic wait.
                let what = if undecryptable.unavailable_type
                    == whatsapp_rust::types::events::UnavailableType::ViewOnce
                {
                    crate::model::unsupported::VIEW_ONCE
                } else {
                    crate::model::unsupported::UNDECRYPTED
                };
                self.ingest_unavailable(&undecryptable.info, what);
            }
            E::Receipt(receipt) => self.on_receipt(receipt),
            E::ChatPresence(presence) => {
                self.learn_source(&presence.source);
                // Match WhatsApp: only other participants appear as typing,
                // including when our presence arrives from a linked device.
                if self.is_me(&self.canonical(&presence.source.sender)) {
                    return;
                }
                self.emit(Event::Typing {
                    chat: self.canonical(&presence.source.chat),
                    sender: self.canonical(&presence.source.sender),
                    composing: matches!(
                        presence.state,
                        ChatActivity::Typing | ChatActivity::RecordingAudio
                    ),
                });
            }
            E::DisableLinkPreviewsUpdate(update)
                if !update.from_full_sync
                    || (!self.drops_replayed_mutation(true) && self.can_seed_link_previews()) =>
            {
                self.emit(Event::LinkPreviewsChanged(!update.previews_disabled));
            }
            E::Presence(presence) => {
                self.emit(Event::Presence {
                    id: self.canonical(&presence.from),
                    online: presence.status
                        == whatsapp_rust::types::presence::PresenceStatus::Available,
                    last_seen: presence.last_seen.map(|when| when.as_secs()),
                });
            }
            E::ContactUpdate(update) => self.on_contact_update(update),
            E::ContactRemoved(removed) => self.on_contact_removed(removed).await,
            E::GroupUpdate(update) => {
                let chat = self.canonical(&update.group_jid);
                if let whatsapp_rust::wacore::stanza::groups::GroupNotificationAction::Ephemeral {
                    expiration,
                    ..
                } = &*update.action
                {
                    self.ensure_chat(&chat, None);
                    let timestamp = update.timestamp.as_secs();
                    let accepted = self
                        .archive
                        .set_ephemeral(&chat, *expiration, timestamp)
                        .unwrap_or(false);
                    log::debug!(
                        target: "zaptide::disappearing",
                        "group timer update: duration={expiration}s timestamp={timestamp} accepted={accepted}"
                    );
                    if accepted {
                        if !self.syncing {
                            let participant =
                                update.participant.as_ref().map(|jid| self.canonical(jid));
                            let from_me = participant.as_deref() == Some(self.me().as_str());
                            let id = format!(
                                "timer-{}-{}",
                                update
                                    .notification_id
                                    .clone()
                                    .unwrap_or_else(|| timestamp.to_string()),
                                update.action_index
                            );
                            self.store_system_line(
                                &chat,
                                &id,
                                participant.unwrap_or_else(|| chat.clone()),
                                update.notify.clone(),
                                from_me,
                                timestamp,
                                crate::model::SystemEvent::Timer {
                                    seconds: *expiration,
                                },
                            );
                        }
                        self.emit_chat(&chat);
                    }
                }
                self.request_group_info(&chat, true);
            }
            E::ArchiveUpdate(update) => {
                let chat = self.canonical(&update.jid);
                let archived = update.action.archived.unwrap_or(false);
                let active = self
                    .archived_sends
                    .iter()
                    .filter(|(id, send)| !send.invalidated && self.canonical_str(id) == chat)
                    .map(|(_, send)| send)
                    .max_by_key(|send| send.sequence);
                if let Some(active) = active {
                    if archived != active.intended
                        || !matches!(self.archive.chat(&chat), Ok(Some(row)) if row.archived == active.intended)
                    {
                        self.emit(Event::Error(
                            crate::backend::ARCHIVE_REMOTE_UNCERTAIN.into(),
                        ));
                    }
                } else {
                    if self
                        .archive
                        .observe_remote_archived(&chat, &self.chat_name(&chat, None), archived)
                        .is_err()
                    {
                        self.emit(Event::Error(
                            crate::backend::ARCHIVE_REMOTE_UNCERTAIN.into(),
                        ));
                    }
                    self.emit_chat(&chat);
                }
            }
            E::StarUpdate(update) => {
                let chat = self.canonical(&update.chat_jid);
                let starred = update.action.starred.unwrap_or(false);
                let applied = self.archive.set_starred(
                    &chat,
                    &update.message_id,
                    starred,
                    update.timestamp.as_millis(),
                );
                if applied.unwrap_or(false) {
                    self.emit(Event::StarChanged {
                        chat,
                        id: update.message_id.clone(),
                        starred,
                        local: false,
                    });
                    // The star may be on a sticker, which the picker lists.
                    // Downloads are centralised in flush_stickers so a
                    // flood of stars does not re-list them per event.
                    self.stickers_dirty = true;
                }
            }
            E::FavoriteStickerUpdate(update) => {
                self.apply_favorite_sticker(update);
            }
            E::RemoveRecentStickerUpdate(update) => {
                self.apply_remove_recent_sticker(update);
            }
            E::PinUpdate(update) => {
                let chat = self.canonical(&update.jid);
                self.ensure_chat(&chat, None);
                let _ = self.archive.set_pinned_at(
                    &chat,
                    update.action.pinned.unwrap_or(false),
                    update.timestamp.as_millis(),
                );
                self.emit_chat(&chat);
            }
            E::MuteUpdate(update) => {
                let chat = self.canonical(&update.jid);
                self.ensure_chat(&chat, None);
                let until = if update.action.muted.unwrap_or(false) {
                    Some(seconds(update.action.mute_end_timestamp.unwrap_or(0)))
                } else {
                    None
                };
                let _ = self
                    .archive
                    .set_muted_at(&chat, until, update.timestamp.as_millis());
                self.emit_chat(&chat);
            }
            E::UserStatusMuteUpdate(update) => {
                let sender = self.canonical(&update.jid);
                self.set_status_muted(sender, update.muted);
            }
            E::StatusPrivacyUpdate(update) => {
                self.emit_status_privacy_from(Some(&update.action));
            }
            E::LockChatUpdate(update) => {
                let chat = self.canonical(&update.jid);
                self.ensure_chat(&chat, None);
                let locked = update.action.locked.unwrap_or(false);
                let _ = self
                    .archive
                    .set_locked_at(&chat, locked, update.timestamp.as_millis());
                self.emit_chat(&chat);
            }
            E::DeleteChatUpdate(update) => {
                let chat = self.canonical(&update.jid);
                let Some(through) = deletion_bound(
                    update
                        .action
                        .message_range
                        .as_option()
                        .and_then(|range| range.last_message_timestamp),
                ) else {
                    log::warn!("ignored a chat deletion that names no bound");
                    return;
                };
                if self.archive.delete_chat(&chat, through).unwrap_or(false) {
                    self.invalidate_archived(&chat);
                    self.emit(Event::ChatDeleted(chat));
                } else {
                    self.emit(Event::RefreshTranscript);
                    self.emit_chat(&chat);
                    self.emit_pin(&chat);
                }
            }
            E::ClearChatUpdate(update) => {
                let chat = self.canonical(&update.jid);
                let Some(through) = deletion_bound(
                    update
                        .action
                        .message_range
                        .as_option()
                        .and_then(|range| range.last_message_timestamp),
                ) else {
                    log::warn!("ignored a chat clear that names no bound");
                    return;
                };
                let _ = self
                    .archive
                    .clear_chat_messages(&chat, through, !update.delete_starred);
                self.emit(Event::RefreshTranscript);
                self.emit_chat(&chat);
                self.emit_pin(&chat);
            }
            E::DeleteMessageForMeUpdate(update) => {
                let chat = self.canonical(&update.chat_jid);
                if self
                    .archive
                    .delete_message(&chat, &update.message_id)
                    .unwrap_or(false)
                {
                    self.emit(Event::MessageDeleted {
                        chat: chat.clone(),
                        id: update.message_id.clone(),
                    });
                    self.emit_chat(&chat);
                    self.emit_pin(&chat);
                }
            }
            E::MarkChatAsReadUpdate(update) => {
                let chat = self.canonical(&update.jid);
                self.ensure_chat(&chat, None);
                let through = update
                    .action
                    .message_range
                    .as_option()
                    .and_then(|range| range.last_message_timestamp)
                    .map(seconds);
                let _ = self.archive.apply_read_update(
                    &chat,
                    update.action.read.unwrap_or(true),
                    through,
                );
                self.emit_chat(&chat);
            }
            E::HistorySync(lazy) => self.on_history_sync(lazy).await,
            E::DisappearingModeChanged(update) => {
                // This is a contact's default for new conversations, not a
                // timer change in an existing chat. Per-chat changes arrive
                // as EPHEMERAL_SETTING or a typed group Ephemeral action.
                let id = self.canonical(&update.from);
                let timestamp = update.setting_timestamp.as_secs();
                if self.is_me(&id) {
                    let stored = self
                        .archive
                        .meta("default_ephemeral_setting_timestamp")
                        .ok()
                        .flatten()
                        .and_then(|value| value.parse::<i64>().ok())
                        .unwrap_or_default();
                    if timestamp >= stored {
                        let _ = self
                            .archive
                            .set_meta("default_ephemeral_expiration", &update.duration.to_string());
                        let _ = self.archive.set_meta(
                            "default_ephemeral_setting_timestamp",
                            &timestamp.to_string(),
                        );
                    }
                }
            }
            E::PictureUpdate(update) => {
                let id = self.canonical(&update.jid);
                self.invalidate_avatar_generations(&id);
                {
                    let _cache_guard = self.session_cache_lock.lock().await;
                    for full in [false, true] {
                        self.remove_avatar_files(&id, full);
                    }
                }
                if update.removed {
                    self.emit(Event::Avatar {
                        id: id.clone(),
                        full: false,
                        path: None,
                    });
                    self.emit(Event::Avatar {
                        id,
                        full: true,
                        path: None,
                    });
                } else {
                    self.fetch_avatar(id.clone(), false);
                    self.fetch_avatar(id, true);
                }
            }
            E::SelfPushNameUpdated(update) => {
                self.identity.me_name = Some(update.new_name.clone());
                let _ = self.archive.set_meta("me_name", &update.new_name);
                self.emit_profile();
                self.renew_presence();
            }
            E::OfflineSyncCompleted(_) => {
                // The full chat list supersedes held per-chat updates, but
                // nothing else would emit a status snapshot that was held.
                let held_statuses = self
                    .deferred_snapshots
                    .take()
                    .is_some_and(|held| held.statuses);
                self.full_chats_pending = false;
                self.emit_chats();
                if held_statuses {
                    self.emit_statuses();
                }
                self.flush_call_history();
                self.refresh_custom_lists().await;
            }
            E::NewsletterLiveUpdate(update) => {
                self.on_newsletter_live_update(update);
            }
            E::IncomingCall(call) => self.on_call_signal(call),
            E::MissedCall(missed) => self.on_missed_call(missed),
            E::CallEndedElsewhere(ended) => self.on_call_elsewhere(ended),
            E::CallLogSync(sync) if !self.drops_replayed_mutation(sync.from_full_sync) => {
                self.on_call_log(sync);
            }
            _ => {}
        }
    }
}

impl Worker {
    fn can_seed_link_previews(&self) -> bool {
        // A snapshot timestamp can be the time of receipt. Use a full sync
        // only to seed the preference, never to replace a saved local value.
        self.archive
            .meta(LOCAL_LINK_PREVIEWS)
            .is_ok_and(|value| value.is_none())
            && self
                .dirs
                .account_settings_file()
                .try_exists()
                .is_ok_and(|saved| !saved)
            && self
                .dirs
                .settings_file()
                .try_exists()
                .is_ok_and(|saved| !saved)
    }
}

fn deletion_bound(range_end: Option<i64>) -> Option<i64> {
    range_end.map(seconds).filter(|bound| *bound > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_message_range_bounds_a_deletion() {
        assert_eq!(deletion_bound(Some(100)), Some(100));
    }

    #[test]
    fn millisecond_bounds_are_read_as_seconds() {
        assert_eq!(deletion_bound(Some(1_700_000_000_000)), Some(1_700_000_000));
    }

    #[test]
    fn an_unknown_reach_deletes_nothing() {
        assert_eq!(deletion_bound(None), None);
        assert_eq!(deletion_bound(Some(0)), None);
        assert_eq!(deletion_bound(Some(-5)), None);
    }
}
