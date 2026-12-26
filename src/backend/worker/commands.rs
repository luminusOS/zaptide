//! Worker command routing.

use super::*;

const MAX_ARCHIVE_SENDS: usize = 1024;

impl Worker {
    fn report_archive_uncertainty(&mut self, chat: &str) {
        let chat = self.canonical_str(chat);
        match self.archive.mark_archive_uncertain(&chat) {
            Ok(true) => self.emit_chat(&chat),
            Ok(false) => {}
            Err(_) => self.emit(Event::Error(crate::backend::ARCHIVE_LOCAL_FAILED.into())),
        }
        self.emit(Event::Error(
            crate::backend::ARCHIVE_REMOTE_UNCERTAIN.into(),
        ));
    }

    pub(super) fn defer_archived_until_commit(&mut self, chat: ChatId, archived: bool) {
        if let Some(deferred) = &mut self.deferred_archived {
            if deferred.len() < MAX_ARCHIVE_SENDS || deferred.contains_key(&chat) {
                deferred.insert(chat, archived);
            } else {
                self.report_archive_uncertainty(&chat);
            }
        } else {
            self.send_archived(chat, archived);
        }
    }

    pub(super) fn send_archived(&mut self, chat: ChatId, archived: bool) {
        let sequence = match self.archive.archive_intent(&chat) {
            Ok(intent) => intent.map_or(0, |intent| intent.sequence),
            Err(_) => {
                self.report_archive_uncertainty(&chat);
                return;
            }
        };
        let active: Vec<_> = self
            .archived_sends
            .keys()
            .filter(|id| self.canonical_str(id) == chat)
            .cloned()
            .collect();
        if !active.is_empty() {
            for id in active {
                if let Some(send) = self.archived_sends.get_mut(&id) {
                    send.intended = archived;
                    send.pending = Some(archived);
                    send.sequence = sequence;
                    send.local = true;
                    send.invalidated = false;
                }
            }
            return;
        }
        if self.archived_sends.len() >= MAX_ARCHIVE_SENDS {
            self.report_archive_uncertainty(&chat);
            return;
        }
        #[cfg(test)]
        if let Some(requests) = &mut self.test_archived_requests {
            requests.push((chat.clone(), archived));
            self.archived_sends.insert(
                chat,
                ArchiveSend {
                    intended: archived,
                    pending: None,
                    sequence,
                    local: true,
                    invalidated: false,
                },
            );
            return;
        }
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            self.report_archive_uncertainty(&chat);
            return;
        };
        if !self.status.is_connected() || !self.privacy.privacy_ready || self.archive_cleanup_failed
        {
            self.report_archive_uncertainty(&chat);
            return;
        }
        // Other devices ignore an archive patch that names no message range.
        let through = self
            .archive
            .newest_message(&chat)
            .ok()
            .flatten()
            .map(|newest| newest.timestamp)
            .or_else(|| {
                self.archive
                    .chat(&chat)
                    .ok()
                    .flatten()
                    .map(|row| row.last_activity)
                    .filter(|activity| *activity > 0)
            });
        if through.is_none() {
            self.report_archive_uncertainty(&chat);
        }
        self.archived_sends.insert(
            chat.clone(),
            ArchiveSend {
                intended: archived,
                pending: None,
                sequence,
                local: true,
                invalidated: false,
            },
        );
        let commands = self.commands.clone();
        let generation = self.session_generation;
        let current_generation = self.session_generation_shared.clone();
        tokio::spawn(async move {
            if current_generation.load(Ordering::Acquire) != generation {
                return;
            }
            let range =
                through.map(|through| whatsapp_rust::message_range(through, None, Vec::new()));
            let success = if archived {
                client.chat_actions().archive_chat(&jid, range).await
            } else {
                client.chat_actions().unarchive_chat(&jid, range).await
            }
            .is_ok();
            let _ = Completion {
                generation,
                done: Done::ArchivedFinished { chat, success },
            }
            .send(&commands);
        });
    }

    fn finish_archived(&mut self, chat: ChatId, success: bool) {
        let Some(send) = self.archived_sends.remove(&chat) else {
            return;
        };
        if !success && !send.invalidated {
            self.report_archive_uncertainty(&chat);
        }
        let chat = self.canonical_str(&chat);
        if self
            .archived_sends
            .keys()
            .any(|id| self.canonical_str(id) == chat)
        {
            return;
        }
        if let Some(archived) = send.pending {
            if !matches!(self.archive.chat(&chat), Ok(Some(row)) if row.archived == archived) {
                self.report_archive_uncertainty(&chat);
                return;
            }
            self.send_archived(chat, archived);
        }
    }

    pub(super) fn invalidate_archived(&mut self, chat: &str) {
        let active: Vec<_> = self
            .archived_sends
            .keys()
            .filter(|id| self.canonical_str(id) == chat)
            .cloned()
            .collect();
        for id in &active {
            if let Some(send) = self.archived_sends.get_mut(id) {
                send.invalidated = true;
                send.pending = None;
            }
        }
        if !active.is_empty() {
            self.emit(Event::Error(
                crate::backend::ARCHIVE_REMOTE_UNCERTAIN.into(),
            ));
        }
    }

    pub(super) async fn handle_command(&mut self, command: Command) {
        if matches!(
            &command,
            Command::Completed(Completion {
                done: Done::MediaSwept(_),
                ..
            })
        ) {
            // A finished sweep releases the running slot even after an account change.
            self.retention.running = false;
        }
        let mut command = match command {
            Command::Completed(completion)
                if completion.generation != self.session_generation
                    || completion.done.subscription_expired() =>
            {
                completion.done.discard();
                return;
            }
            command => command,
        };
        let contact_completion = matches!(
            &command,
            Command::Completed(Completion {
                generation: _,
                done: Done::ContactSent { .. }
            })
        );
        let destination = match &mut command {
            Command::SendText { chat, .. }
            | Command::SendContact { chat, .. }
            | Command::SendVoice { chat, .. }
            | Command::SendFiles { chat, .. }
            | Command::SendImage { chat, .. }
            | Command::SendSticker { chat, .. }
            | Command::AnswerButton { chat, .. }
            | Command::AnswerListRow { chat, .. }
            | Command::CreatePoll { chat, .. } => Some(chat),
            Command::Forward { to_chat, .. } => Some(to_chat),
            _ => None,
        };
        if let Some(chat) = destination {
            *chat = self.canonical_str(chat);
            let chat = chat.clone();
            let writable = self.privacy.privacy_ready
                && match self.archive.chat(&chat) {
                    Ok(Some(chat)) => chat.can_send(),
                    Ok(None) => ChatKind::from_id(&chat) != ChatKind::Broadcast,
                    Err(_) => false,
                };
            if !writable {
                let error = "This conversation is read-only in ZapTide".to_owned();
                if matches!(&command, Command::CreatePoll { .. }) {
                    self.emit(Event::PollCreated {
                        chat: chat.clone(),
                        error: Some(error),
                    });
                } else {
                    self.emit(Event::Error(error));
                    if matches!(&command, Command::SendText { .. }) {
                        self.emit(Event::Sent {
                            chat: chat.clone(),
                            success: false,
                        });
                    }
                }
                return;
            }
        }
        match command {
            Command::SaveSharedLink(uri, request) => {
                let saved = !self.archive_cleanup_failed
                    && self.archive.add_shared_link_text(uri.clone()).is_ok();
                self.emit(Event::SharedLinkSaved {
                    uri,
                    request,
                    saved,
                });
            }
            Command::LoadSharedLinks => {
                let links = self.archive.shared_link_texts().ok();
                self.emit(Event::SharedLinksLoaded { links });
            }
            Command::RemoveSharedLink(index, expected) => {
                let links = self
                    .archive
                    .remove_shared_link_text(index, &expected)
                    .and_then(|_| self.archive.shared_link_texts())
                    .ok();
                self.emit(Event::SharedLinksLoaded { links });
            }
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::PollHistoryFailed {
                        chat,
                        message,
                        requested,
                    },
            }) => {
                self.poll_history
                    .fail(&chat, &message, requested, Instant::now());
                self.emit_message(&chat, &message);
                self.pump_poll_history();
            }
            Command::CreatePoll { chat, draft } => self.create_poll(chat, draft),
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::PollCreated {
                        chat,
                        draft,
                        result,
                    },
            }) => self.poll_created(chat, draft, result),
            Command::VotePoll {
                chat,
                message,
                choices,
            } => self.vote_poll(chat, message, choices),
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::PollVoted {
                        subscription: _,
                        chat,
                        message,
                        choices,
                        at,
                        result,
                    },
            }) => self.poll_voted(chat, message, choices, at, result),
            Command::Completed(Completion {
                generation: _,
                done: Done::PollDecoded { vote, choices },
            }) => self.poll_decoded(vote, choices),
            Command::SendText {
                chat,
                text,
                quoting,
                mentions,
                link_preview,
            } => self.send_text(chat, text, quoting, mentions, link_preview),
            Command::SetLinkPreviews(enabled) => self.set_link_previews(enabled),
            Command::SetOnline(online) => self.set_online(online),
            Command::SetMediaRetention(days) => self.set_media_retention(days),
            Command::SetCallDevices(devices) => self.calls.devices = devices,
            Command::SetMediaDownloadDir(dir) => self.set_media_download_dir(dir),
            Command::Completed(Completion {
                done: Done::MediaSwept(swept),
                ..
            }) => self.media_swept(swept),
            Command::SendContact {
                chat,
                contact,
                quoting,
            } => self.send_contact(chat, contact, quoting),
            Command::AnswerButton {
                chat,
                message,
                button,
            } => self.answer_choice(chat, message, button),
            Command::AnswerListRow { chat, message, row } => self.answer_choice(chat, message, row),
            Command::Forward {
                from_chat,
                message,
                to_chat,
            } => self.forward_message(from_chat, message, to_chat),
            Command::Composing { chat, composing } => {
                if crate::model::is_channel_id(&chat) {
                    return;
                }
                let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
                    return;
                };
                tokio::spawn(async move {
                    let result = if composing {
                        client.chatstate().send_composing(&jid).await
                    } else {
                        client.chatstate().send_paused(&jid).await
                    };
                    if let Err(error) = result {
                        log::debug!("chat state not sent: {error}");
                    }
                });
            }
            Command::MarkRead { chat, receipts } => self.mark_read(chat, receipts),
            Command::MarkUnread(chat) => {
                if !crate::model::is_channel_id(&chat) && self.archive.mark_unread(&chat).is_ok() {
                    self.emit_chat(&chat);
                    self.pump_read_sync();
                }
            }
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::ReadSyncFinished {
                        attempt_id,
                        chat,
                        through,
                        read,
                        success,
                    },
            }) => {
                if !self
                    .read_sync
                    .finish(attempt_id, &chat, through, success, Instant::now())
                {
                    return;
                }
                if success {
                    let _ = self.archive.finish_read_sync(&chat, through, read);
                    self.pump_read_sync();
                }
            }
            Command::LoadChat {
                chat,
                before,
                request,
            } => self.load_chat(chat, before, request),
            Command::FetchOlder {
                chat,
                request,
                before,
            } => self.fetch_older(chat, request, before),
            Command::LoadUntil { chat, id, before } => self.load_until(chat, id, before),
            Command::Download { chat, message } => self.download(chat, message),
            Command::FetchAvatar { id, full } => self.fetch_avatar(id, full),
            Command::FetchAvatarPreview { id, request } => self.fetch_avatar_preview(id, request),
            Command::EditText {
                chat,
                id,
                text,
                mentions,
            } => self.edit_text(chat, id, text, mentions),
            Command::Revoke { chat, id } => self.revoke(chat, id),
            Command::SetStarred { chat, id, starred } => self.set_starred(chat, id, starred),
            Command::SetKept { chat, id, kept } => self.set_kept(chat, id, kept),
            Command::LoadStarred(chat) => match self.archive.starred_messages(&chat, STARRED_LIMIT)
            {
                Ok(mut list) => {
                    for starred in &mut list {
                        self.polish(&mut starred.message);
                    }
                    self.emit(Event::StarredList(list));
                }
                Err(error) => log::warn!("could not list starred messages: {error}"),
            },
            Command::PinMessage { chat, id, seconds } => self.change_pin(chat, id, Some(seconds)),
            Command::UnpinMessage { chat, id } => self.change_pin(chat, id, None),
            Command::SetDisappearing { chat, seconds } => self.set_disappearing(chat, seconds),
            Command::Completed(Completion {
                done:
                    Done::PinFinished {
                        chat,
                        id,
                        pinned,
                        seconds,
                        at_ms,
                        result,
                    },
                ..
            }) => self.pin_finished(chat, id, pinned, seconds, at_ms, result),
            Command::Completed(Completion {
                done:
                    Done::DisappearingSet {
                        chat,
                        seconds,
                        at,
                        result,
                    },
                ..
            }) => self.disappearing_set(chat, seconds, at, result),
            Command::Completed(Completion {
                done:
                    Done::KeepSet {
                        chat,
                        id,
                        kept,
                        result,
                    },
                ..
            }) => self.keep_set(chat, id, kept, result),
            Command::DeleteLocal { chat, id } => self.delete_message_everywhere(chat, id),
            // Starred messages stay until #20 adds a user-facing choice.
            Command::ClearChat(chat) => self.clear_chat_everywhere(chat),
            Command::DeleteChat(chat) => self.delete_chat_everywhere(chat),
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::RemoteDeletionFinished {
                        attempt_id,
                        key,
                        bound,
                        success,
                    },
            }) => self.remote_deletion_finished(attempt_id, &key, bound, success),
            Command::Completed(Completion {
                generation: session_generation,
                done: Done::AttachmentRefused { converting },
            }) => {
                if session_generation == self.session_generation {
                    self.emit(Event::Info(if converting {
                        crate::media_metadata::conversion_notice()
                    } else {
                        crate::media_metadata::chat_notice()
                    }));
                }
            }
            Command::Completed(Completion {
                generation: session_generation,
                done: Done::UploadStarted { row },
            }) => {
                if session_generation == self.session_generation {
                    self.emit(Event::UploadStarted { row });
                }
            }
            Command::Completed(Completion {
                generation: session_generation,
                done: Done::UploadProgress { chat, id, percent },
            }) => {
                if session_generation == self.session_generation {
                    self.emit(Event::UploadProgress { chat, id, percent });
                }
            }
            Command::Completed(Completion {
                generation: _,
                done: Done::UploadEnded { chat, id },
            }) => self.emit(Event::UploadEnded { chat, id }),
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::AttachmentCompleted {
                        chat,

                        batch,
                        index,
                        total,
                        path,
                        success,
                    },
            }) => {
                self.emit(Event::AttachmentCompleted {
                    chat,
                    batch,
                    index,
                    total,
                    path,
                    success,
                });
            }
            Command::SendFiles {
                chat,
                paths,
                documents,
                caption,
                quoting,
                mentions,
                hd,
            } => {
                self.send_files(
                    chat,
                    FileSendRequest {
                        paths,
                        documents,
                        caption,
                        quoting,
                        mentions,
                        hd,
                    },
                );
            }
            Command::SendImage {
                chat,
                width,
                height,
                rgba,
                caption,
                quoting,
                mentions,
            } => self.send_pasted_image(
                chat,
                PastedImageRequest {
                    width,
                    height,
                    rgba,
                    caption,
                    quoting,
                    mentions,
                },
            ),
            Command::Completed(Completion {
                generation: session_generation,
                done: Done::Outbound { chat, row, raw },
            }) => self.outbound(chat, session_generation, *row, raw),
            Command::Completed(Completion {
                generation: session_generation,
                done:
                    Done::OutboundBatch {
                        chat,

                        row,
                        raw,
                        sent,
                    },
            }) => self.outbound_batch(chat, session_generation, *row, raw, sent),
            Command::SendSticker { chat, path } => self.send_sticker(chat, path),
            Command::SaveContact {
                session_generation,
                id,
                full_name,
                first_name,
                to_phone,
            } => self.save_contact(session_generation, id, full_name, first_name, to_phone),
            Command::Completed(Completion {
                generation: _,
                done: Done::ContactSaved { id, name, error },
            }) => self.contact_saved(id, name, error),
            Command::CheckLinkPhone { phone, request } => {
                if !self.privacy.privacy_ready || self.archive_cleanup_failed {
                    self.emit(Event::LinkPhoneChecked {
                        phone,
                        request,
                        status: LinkPhoneStatus::Uncertain,
                    });
                    return;
                }
                let Some(client) = self.client.clone() else {
                    self.emit(Event::LinkPhoneChecked {
                        phone,
                        request,
                        status: LinkPhoneStatus::Uncertain,
                    });
                    return;
                };
                let commands = self.commands.clone();
                let generation = self.session_generation;
                tokio::spawn(async move {
                    let (status, lid) = link_phone::check(&client, &phone).await;
                    let _ = Completion {
                        generation,
                        done: Done::LinkPhoneChecked {
                            phone,
                            request,
                            status,
                            lid,
                        },
                    }
                    .send(&commands);
                });
            }
            Command::Completed(Completion {
                done:
                    Done::LinkPhoneChecked {
                        phone,
                        request,
                        status,
                        lid,
                    },
                ..
            }) => {
                let status = if !self.privacy.privacy_ready || self.archive_cleanup_failed {
                    LinkPhoneStatus::Uncertain
                } else {
                    status
                };
                if status == LinkPhoneStatus::Registered
                    && let Some(lid) = lid
                {
                    self.learn_lid(&lid, &phone);
                }
                self.emit(Event::LinkPhoneChecked {
                    phone,
                    request,
                    status,
                });
            }
            Command::NewContact {
                phone,
                full_name,
                first_name,
                to_phone,
            } => self.check_new_contact(phone, full_name, first_name, to_phone),
            Command::Completed(Completion {
                generation: _,
                done: Done::ContactCheckFailed {},
            }) => {
                self.emit(Event::Error(
                    "Could not verify this phone number. Try again later.".to_owned(),
                ));
            }
            Command::Completed(Completion {
                generation: session_generation,
                done:
                    Done::ContactChecked {
                        phone,
                        full_name,
                        first_name,
                        to_phone,
                        registered,
                        lid,
                    },
            }) => self.contact_checked(
                session_generation,
                phone,
                (full_name, first_name),
                to_phone,
                registered,
                lid,
            ),
            Command::SendVoice {
                chat,
                samples,
                quoting,
            } => self.send_voice(chat, samples, quoting),
            Command::MarkPlayed {
                chat,
                message,
                sender,
                receipts,
            } => {
                if receipts {
                    self.mark_played(chat, message, sender);
                }
            }
            Command::Completed(Completion {
                done: Done::ReceiptsPrivacy { disabled },
                ..
            }) => self.emit(Event::ReceiptsPrivacy { disabled }),
            Command::RemoveSticker(path) => self.remove_sticker(path),
            Command::UnstarSticker(path) => self.unstar_sticker(path),
            Command::RecentStickers => {
                self.fetch_missing_stickers();
                self.emit_stickers();
            }
            Command::Completed(Completion {
                generation: _,
                done: Done::StickerFetched { hash, result },
            }) => {
                match result {
                    Ok(path) => {
                        self.sticker_fetches.remove(&hash);
                        if self.archive.set_sticker_path(&hash, &path).is_err() {
                            log::warn!("could not file a sticker");
                        }
                    }
                    // Expired phone stickers fail every time; keep the hash
                    // in flight so reopening the picker does not refetch it.
                    Err(_error) => log::warn!("could not fetch a sticker"),
                }
                self.stickers_dirty = true;
            }
            Command::EditProfile(edit) => self.edit_profile(edit),
            Command::Completed(Completion {
                generation: _,
                done: Done::ProfileSaved { edit, result },
            }) => self.profile_saved(edit, result).await,
            Command::ContactAbout { id } => {
                let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&id)) else {
                    return;
                };
                let commands = self.commands.clone();
                let session_generation = self.session_generation;
                tokio::spawn(async move {
                    let about = match client
                        .contacts()
                        .get_user_info(std::slice::from_ref(&jid))
                        .await
                    {
                        Ok(info) => info
                            .get(&jid)
                            .and_then(|info| info.status.clone())
                            .filter(|about| !about.is_empty()),
                        Err(error) => {
                            log::debug!("contact info not fetched: {error}");
                            None
                        }
                    };
                    let _ = Completion {
                        generation: session_generation,
                        done: Done::ContactAboutFetched { id, about },
                    }
                    .send(&commands);
                });
            }
            Command::Completed(Completion {
                generation: _,
                done: Done::ContactAboutFetched { id, about },
            }) => {
                self.emit(Event::ContactAbout { id, about });
            }
            Command::Completed(Completion {
                generation: _,
                done: Done::MeInfo { about },
            }) => {
                self.identity.me_about = about;
                match &self.identity.me_about {
                    Some(about) => {
                        let _ = self.archive.set_meta("me_about", about);
                    }
                    None => {
                        let _ = self.archive.set_meta("me_about", "");
                    }
                }
            }
            Command::React {
                chat,
                message,
                emoji,
            } => self.react(chat, message, emoji),
            Command::SendStatusText {
                text,
                background,
                audience,
            } => {
                self.send_status_text(text, background, audience);
            }
            Command::SendStatusImage {
                path,
                caption,
                audience,
            } => {
                self.post_status_media(path, caption, false, audience);
            }
            Command::SendStatusVideo {
                path,
                caption,
                audience,
            } => {
                self.post_status_media(path, caption, true, audience);
            }
            Command::ReactStatus { sender, id, emoji } => {
                self.react_status(sender, id, emoji);
            }
            Command::ReplyStatus { sender, id, text } => {
                self.reply_status(sender, id, text);
            }
            Command::RevokeStatus { id } => self.revoke_status(id),
            Command::MuteStatus { sender, muted } => self.mute_status(sender, muted),
            Command::MarkStatusViewed {
                sender,
                id,
                receipts,
            } => {
                self.mark_status_viewed(sender, id, receipts);
            }
            Command::SetStatusPrivacy(privacy) => self.set_status_privacy(privacy),
            Command::DownloadStatus { sender, id } => {
                self.download_status(sender, id);
            }
            Command::PreviewChannelInvite { invite, request } => {
                self.preview_channel_invite(invite, request);
            }
            Command::FollowChannel { chat } => {
                self.follow_channel(chat);
            }
            Command::UnfollowChannel { chat } => {
                self.unfollow_channel(chat);
            }
            Command::CreateChannel {
                name,
                description,
                picture,
            } => {
                self.create_channel(name, description, picture);
            }
            Command::UpdateChannel { chat, edit } => {
                self.update_channel(chat, edit);
            }
            Command::DeleteChannel { chat } => {
                self.delete_channel(chat);
            }
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::StatusDownloaded {
                        sender,
                        id,
                        raw_fingerprint,
                        destination,
                        mut result,
                    },
            }) => {
                self.finish_status_download(sender, id, raw_fingerprint, destination, &mut result)
            }
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::StatusPosted {
                        sender,
                        id,
                        raw,
                        content,
                        thumbnail,
                        background,
                        recipients,
                    },
            }) => {
                self.finish_status_post(super::status::PostedStatus {
                    sender,
                    id,
                    raw,
                    content,
                    thumbnail,
                    background,
                    recipients,
                });
                self.emit(Event::StatusFinished {
                    op: StatusOp::Posted,
                    sender: String::new(),
                    id: String::new(),
                    success: true,
                });
            }
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::StatusFinished {
                        op,
                        sender,
                        id,
                        error,
                    },
            }) => self.finish_status_op(op, sender, id, error),
            Command::AcknowledgeArchiveUncertainty { chat, token } => {
                if self.privacy.privacy_ready && !self.archive_cleanup_failed {
                    match self.archive.acknowledge_archive_uncertainty(&chat, &token) {
                        Ok(true) => self.emit_chat(&chat),
                        Ok(false) => {}
                        Err(_) => {
                            self.emit(Event::Error(crate::backend::ARCHIVE_LOCAL_FAILED.into()))
                        }
                    }
                }
            }
            Command::SetArchived(chat, archived) => {
                let chat = self.canonical_str(&chat);
                if crate::model::is_channel_id(&chat) {
                    return;
                }
                if !self.privacy.privacy_ready
                    || self.archive_cleanup_failed
                    || !matches!(
                        self.archive.observe_archived(&chat, archived, true),
                        Ok(true)
                    )
                {
                    self.emit(Event::Error(crate::backend::ARCHIVE_LOCAL_FAILED.into()));
                    return;
                }
                self.emit_chat(&chat);
                self.send_archived(chat, archived);
            }
            Command::Completed(Completion {
                done: Done::ArchivedFinished { chat, success },
                ..
            }) => {
                self.finish_archived(chat, success);
            }
            Command::SetPinned(chat, pinned) => {
                let _ = self.archive.set_pinned(&chat, pinned);
                self.emit_chat(&chat);
                if !crate::model::is_channel_id(&chat) {
                    self.tell_phone(&chat, move |client, jid| async move {
                        if pinned {
                            client.chat_actions().pin_chat(&jid).await
                        } else {
                            client.chat_actions().unpin_chat(&jid).await
                        }
                        .map_err(|error| error.to_string())
                    });
                }
            }
            Command::AddChatToList {
                chat,
                list,
                list_name,
            } => {
                self.change_list(
                    super::custom_lists::ListChangeTarget::Chat {
                        kind: crate::model::ListChangeKind::AddChat,
                        id: chat,
                    },
                    list,
                    list_name,
                )
                .await
            }
            Command::RemoveChatFromList {
                chat,
                list,
                list_name,
            } => {
                self.change_list(
                    super::custom_lists::ListChangeTarget::Chat {
                        kind: crate::model::ListChangeKind::RemoveChat,
                        id: chat,
                    },
                    list,
                    list_name,
                )
                .await
            }
            Command::EditListMembers {
                list,
                list_name,
                add,
                remove,
            } => {
                for (kind, chats) in [
                    (crate::model::ListChangeKind::AddChat, add),
                    (crate::model::ListChangeKind::RemoveChat, remove),
                ] {
                    for id in chats {
                        self.change_list(
                            super::custom_lists::ListChangeTarget::BatchChat { kind, id },
                            list.clone(),
                            list_name.clone(),
                        )
                        .await;
                    }
                }
            }
            Command::EditListMembersBatch {
                batch_id,
                list,
                list_name,
                add,
                remove,
                results,
            } => {
                let batch = super::custom_lists::BatchContext {
                    id: batch_id,
                    results,
                };
                for (kind, chats) in [
                    (crate::model::ListChangeKind::AddChat, add),
                    (crate::model::ListChangeKind::RemoveChat, remove),
                ] {
                    for (index, id) in chats.into_iter().enumerate() {
                        self.change_list(
                            super::custom_lists::ListChangeTarget::CorrelatedChat {
                                kind,
                                requested: id.clone(),
                                id,
                                index,
                                batch: batch.clone(),
                                definition: None,
                            },
                            list.clone(),
                            list_name.clone(),
                        )
                        .await;
                    }
                }
            }
            Command::CreateListBatch {
                batch_id,
                name,
                color,
                members,
                results,
            } => {
                let name = crate::model::list_name::normalized(&name).to_owned();
                self.change_list(
                    super::custom_lists::ListChangeTarget::BatchCreate {
                        name: name.clone(),
                        color,
                        members,
                        batch: super::custom_lists::BatchContext {
                            id: batch_id,
                            results,
                        },
                    },
                    String::new(),
                    name,
                )
                .await;
            }
            Command::DeleteList {
                list,
                list_name,
                confirmed_name,
            } => {
                self.change_list(
                    super::custom_lists::ListChangeTarget::Delete { confirmed_name },
                    list,
                    list_name,
                )
                .await;
            }
            Command::CreateList {
                name,
                color,
                then_add,
            } => {
                let name = crate::model::list_name::normalized(&name).to_owned();
                self.change_list(
                    super::custom_lists::ListChangeTarget::Create {
                        name: name.clone(),
                        color,
                        then_add,
                    },
                    String::new(),
                    name,
                )
                .await;
            }
            Command::RenameList {
                list,
                list_name,
                expected_name,
                name,
                color,
            } => {
                self.change_list(
                    super::custom_lists::ListChangeTarget::Rename {
                        expected_name,
                        name: crate::model::list_name::normalized(&name).to_owned(),
                        color,
                        batch: None,
                    },
                    list,
                    list_name,
                )
                .await;
            }
            Command::RenameListBatch {
                batch_id,
                list,
                list_name,
                expected_name,
                name,
                color,
                results,
            } => {
                self.change_list(
                    super::custom_lists::ListChangeTarget::Rename {
                        expected_name,
                        name: crate::model::list_name::normalized(&name).to_owned(),
                        color,
                        batch: Some(super::custom_lists::BatchContext {
                            id: batch_id,
                            results,
                        }),
                    },
                    list,
                    list_name,
                )
                .await;
            }
            Command::RefreshCustomLists { reply } => {
                let outcome = if self.status.is_connected() {
                    tokio::time::timeout(Duration::from_secs(4), self.read_custom_lists())
                        .await
                        .unwrap_or(ListRefreshOutcome::Failed)
                } else {
                    ListRefreshOutcome::Failed
                };
                let _ = reply.try_send(outcome);
            }
            Command::ForgetPendingListChanges => self.invalidate_list_changes(),
            Command::Completed(Completion {
                done: Done::ListChangeFinished { request, reconcile },
                ..
            }) => self.list_change_finished(request, reconcile).await,
            Command::Completed(Completion {
                done: Done::ListRecoveryFinished { token, verdict },
                ..
            }) => self.list_recovery_finished(token, verdict).await,
            Command::SetMuted(chat, until) => {
                let _ = self.archive.set_muted(&chat, until);
                self.emit_chat(&chat);
                self.tell_phone(&chat, move |client, jid| async move {
                    if jid.is_newsletter() {
                        return client
                            .newsletter()
                            .set_admin_mute(&jid, until.is_some())
                            .await
                            .map_err(|error| error.to_string());
                    }
                    match until {
                        None => client.chat_actions().unmute_chat(&jid).await,
                        Some(0) => client.chat_actions().mute_chat(&jid).await,
                        Some(seconds) => {
                            client
                                .chat_actions()
                                .mute_chat_until(&jid, seconds * 1000)
                                .await
                        }
                    }
                    .map_err(|error| error.to_string())
                });
            }
            Command::PairWithPhone(phone) => {
                let Some(client) = self.client.clone() else {
                    self.emit(Event::Error("Not connected to WhatsApp yet".to_owned()));
                    return;
                };
                self.pairing_phone = Some(phone.clone());
                self.pair_code = None;
                self.pair_request_id = self.pair_request_id.wrapping_add(1);
                let request_id = self.pair_request_id;
                let status = self.unlinked();
                self.set_status(status);
                let commands = self.commands.clone();
                tokio::spawn(async move {
                    let result = client
                        .pair_with_code(PairCodeOptions {
                            phone_number: phone,
                            ..Default::default()
                        })
                        .await
                        .map_err(|error| error.to_string());
                    let _ = commands.send(Command::PairCode { request_id, result });
                });
            }
            Command::CancelPhonePairing => {
                // A later answer to the abandoned request is ignored.
                self.pair_request_id = self.pair_request_id.wrapping_add(1);
                self.pairing_phone = None;
                self.pair_code = None;
                let status = self.unlinked();
                self.set_status(status);
            }
            Command::PairCode { request_id, result } => {
                if request_id != self.pair_request_id {
                    return;
                }
                match result {
                    Ok(code) => {
                        self.pair_code = Some(code);
                        let status = self.unlinked();
                        self.set_status(status);
                    }
                    Err(error) => {
                        self.pairing_phone = None;
                        self.emit(Event::Error(format!(
                            "Could not link by phone number: {error}"
                        )));
                        let status = self.unlinked();
                        self.set_status(status);
                    }
                }
            }
            Command::Unlink => {
                if let Some(client) = self.client.clone() {
                    let markers = archive_cleanup_markers(&self.dirs);
                    if !persist_archive_cleanup_marker(&markers) {
                        self.emit(Event::Error(
                            "Could not prepare safe conversation cleanup. This device remains linked."
                                .to_owned(),
                        ));
                        return;
                    }
                    // The LoggedOut event drives the cleanup; the report adds nothing.
                    let _ = client.logout().await;
                } else {
                    self.on_logged_out().await;
                }
            }
            Command::Reconnect => {
                if self.archive_cleanup_failed {
                    self.emit(Event::Error(
                        "Local conversations could not be cleared; restart is blocked to protect data."
                            .to_owned(),
                    ));
                    return;
                }
                if let Some(client) = self.client.clone() {
                    tokio::spawn(async move { client.reconnect_immediately().await });
                } else {
                    self.start_bot().await;
                }
            }
            Command::Shutdown => {}
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::OlderStarted {
                        request_id,
                        chat,
                        protocol_id,
                    },
            }) => {
                self.older_request_started(chat, request_id, protocol_id);
            }
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::OlderFailed {
                        request_id,
                        chat,
                        error,
                    },
            }) => {
                if !self
                    .older
                    .pending_older
                    .get(&chat)
                    .is_some_and(|request| request.request_id == request_id)
                {
                    return;
                }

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
                    self.retry_queued_older(chat, request, before);
                }

                self.emit(Event::Error(error));
            }
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::RevokeFinished {
                        attempt_id,
                        chat,
                        message,
                        success,
                    },
            }) => {
                let key = (chat.clone(), message.clone());
                if !self
                    .pending_revokes
                    .get(&key)
                    .is_some_and(|pending| pending.attempt_id == attempt_id)
                {
                    return;
                }
                let pending = self
                    .pending_revokes
                    .remove(&key)
                    .expect("matching revoke attempt");
                if success {
                    return;
                }
                let still_optimistically_revoked = self
                    .archive
                    .message(&chat, &message)
                    .ok()
                    .flatten()
                    .is_some_and(|row| matches!(row.content, Content::Revoked));
                if still_optimistically_revoked
                    && self
                        .archive
                        .set_content(&chat, &message, &pending.content, pending.edited)
                        .is_ok_and(|updated| updated)
                {
                    self.emit_message(&chat, &message);
                    self.emit_chat(&chat);
                }
                self.emit(Event::Error(
                    "Could not delete the message for everyone".to_owned(),
                ));
            }
            Command::Completed(Completion {
                generation: _,
                done: Done::GroupInfoFailed { chat, permanent },
            }) => {
                self.handle_failed_group(chat, permanent);
            }
            Command::Completed(Completion {
                generation: _,
                done: Done::NewsletterNames { names, requested },
            }) => {
                self.apply_newsletter_names(names, requested);
            }
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::NewsletterMetadata {
                        entries,
                        requested,
                        list_succeeded,
                    },
            }) => {
                self.apply_newsletter_metadata(entries, requested, list_succeeded);
            }
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::ChannelReacted {
                        subscription: _,
                        chat,
                        message,
                        emoji,
                        accepted,
                    },
            }) => self.finish_channel_reaction(chat, message, emoji, accepted),
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::ChannelHistoryFetched {
                        subscription: _,
                        chat,
                        posts,
                        addons,
                        has_more,
                        older,
                    },
            }) => {
                self.finish_channel_history(chat, posts, addons, has_more, older);
            }
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::ChannelHistoryFailed {
                        chat, older, error, ..
                    },
            }) => {
                self.fail_channel_history(chat, older, error);
            }
            Command::Completed(Completion {
                generation: _,
                done: Done::ChannelInvitePreviewed { request, result },
            }) => {
                self.finish_channel_invite_preview(request, result);
            }
            Command::Completed(Completion {
                generation: _,
                done: Done::ChannelFollowed { chat, result, .. },
            }) => {
                self.finish_channel_followed(chat, result);
            }
            Command::Completed(Completion {
                generation: _,
                done: Done::ChannelUnfollowed { chat, result, .. },
            }) => {
                self.finish_channel_unfollowed(chat, result);
            }
            Command::Completed(Completion {
                generation: _,
                done: Done::ChannelCreated { result },
            }) => {
                self.finish_channel_created(result);
            }
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::ChannelUpdated {
                        subscription: _,
                        chat,
                        picture_changed,
                        result,
                    },
            }) => {
                self.finish_channel_updated(chat, picture_changed, result)
                    .await;
            }
            Command::Completed(Completion {
                generation: _,
                done: Done::ChannelDeleted { chat, result, .. },
            }) => {
                self.finish_channel_deleted(chat, result).await;
            }
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::ChannelLiveSubscribed {
                        subscription: _,
                        chat,
                        duration_secs,
                    },
            }) => {
                if let Some(until) = self.newsletter_live_until.get_mut(&chat) {
                    *until = Instant::now()
                        + Duration::from_secs(duration_secs.saturating_sub(10).max(30));
                }
            }
            Command::Completed(Completion {
                generation: _,
                done: Done::GroupNames { names },
            }) => {
                self.apply_group_names(names);
            }
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::Edited {
                        subscription,
                        chat,
                        id,
                        success,
                        content,
                        mentions,
                    },
            }) => {
                if subscription.is_some() {
                    self.channel_edits_sending
                        .remove(&(chat.clone(), id.clone()));
                }
                let success = success
                    && (subscription.is_none()
                        || matches!(
                            self.archive.message(&chat, &id),
                            Ok(Some(row)) if !matches!(row.content, Content::Revoked)
                        ))
                    && self
                        .archive
                        .set_edited_text(&chat, &id, &content, &mentions)
                        .unwrap_or(false);
                if success {
                    if subscription.is_some() {
                        self.record_channel_edit(&chat, &id);
                    }
                    self.emit_message(&chat, &id);
                    self.emit_chat(&chat);
                }
                self.emit(Event::Edited { chat, id, success });
                if !success {
                    self.emit(Event::Error("Could not edit the message".to_owned()));
                }
            }
            Command::Completed(Completion {
                generation: _,
                done: Done::Sent { chat, id, error },
            })
            | Command::Completed(Completion {
                generation: _,
                done: Done::ContactSent { chat, id, error },
            }) => {
                if id.is_empty() {
                    // No message row can be updated, but native pending sends
                    // still need one sanitized terminal result.
                    if error.is_some() {
                        self.emit(Event::Error(sanitized_send_error().to_owned()));
                    }
                    if !contact_completion {
                        self.emit(Event::Sent {
                            chat,
                            success: false,
                        });
                    }
                    return;
                }
                // Server-confirmed echo wins over a late transport error.
                if error.is_some()
                    && self.answer_sends.contains_key(&id)
                    && self
                        .archive
                        .message(&chat, &id)
                        .ok()
                        .flatten()
                        .is_some_and(|row| {
                            matches!(
                                row.status,
                                Delivery::Sent
                                    | Delivery::Delivered
                                    | Delivery::Read
                                    | Delivery::Played
                            )
                        })
                {
                    self.answer_sends.remove(&id);
                    return;
                }
                let error = error.filter(|_| {
                    !self
                        .archive
                        .message(&chat, &id)
                        .ok()
                        .flatten()
                        .is_some_and(|row| {
                            matches!(
                                row.status,
                                Delivery::Sent
                                    | Delivery::Delivered
                                    | Delivery::Read
                                    | Delivery::Played
                            )
                        })
                });
                let status = match &error {
                    Some(_) => Delivery::Failed,
                    None => Delivery::Sent,
                };
                if let Some((chat, original)) = self.answer_sends.remove(&id) {
                    if error.is_some() {
                        let _ = self.archive.delete_message(&chat, &id);
                        self.emit(Event::MessageDeleted {
                            chat: chat.clone(),
                            id: id.clone(),
                        });
                    } else if let Ok(Some(parent)) = self.archive.message(&chat, &original)
                        && let Some(choice) = answer_choice_id(&self.archive, &chat, &id)
                        && parent.content.choice(&choice).is_some()
                        && let Some(marked) = parent.content.with_answer(Some(choice))
                        && let Ok(true) =
                            self.archive
                                .set_content(&chat, &original, &marked, parent.edited)
                    {
                        self.emit_message(&chat, &original);
                    }
                    let _ = self
                        .archive
                        .set_status(&chat, &id, status, crate::util::now());
                    if error.is_none() {
                        self.emit_message(&chat, &id);
                    }
                    self.emit_chat(&chat);
                } else {
                    let _ = self
                        .archive
                        .set_status(&chat, &id, status, crate::util::now());
                    self.emit_message(&chat, &id);
                    self.emit_chat(&chat);
                    // Contact sharing is independent of the text/attachment draft.
                    // Its completion must not clear a simultaneous composer send.
                    if contact_completion {
                        if error.is_none() {
                            self.emit(Event::Info("Contact sent".to_owned()));
                        }
                    } else {
                        self.emit(Event::Sent {
                            chat: chat.clone(),
                            success: error.is_none(),
                        });
                    }
                }
                if let Some(error) = error {
                    self.emit(Event::Error(format!("Message not sent: {error}")));
                }
            }
            Command::Completed(Completion {
                generation: session_generation,
                done:
                    Done::Downloaded {
                        chat,
                        id,
                        raw_fingerprint,
                        destination,
                        mut result,
                    },
            }) => {
                let current_raw = match self.archive.raw(&chat, &id) {
                    Ok(raw) => raw,
                    Err(_) => {
                        log::warn!(
                            "attachment validation deferred because the archive could not be read"
                        );
                        self.deferred_downloads.push(DeferredDownload {
                            retry_at: Instant::now() + DOWNLOAD_VALIDATION_RETRY,
                            completion: Some(Command::Completed(Completion {
                                generation: session_generation,
                                done: Done::Downloaded {
                                    chat,
                                    id,
                                    raw_fingerprint,
                                    destination,
                                    result,
                                },
                            })),
                        });
                        return;
                    }
                };
                let for_picker =
                    self.sticker_downloads
                        .remove(&(chat.clone(), id.clone(), raw_fingerprint));
                if !current_raw
                    .as_deref()
                    .is_some_and(|raw| super::message_raw_fingerprint(raw) == raw_fingerprint)
                {
                    if let Ok(path) = &result {
                        let _ = std::fs::remove_file(path);
                    }
                    // This completion belongs to an obsolete payload. Do not fail
                    // its replacement or release that payload's picker request.
                    return;
                }
                if let Ok(staged) = &result {
                    let recorded = self
                        .archive
                        .message(&chat, &id)
                        .ok()
                        .flatten()
                        .and_then(|message| message.content.media()?.path.clone());
                    match super::media_cache::promote_download(
                        staged,
                        &destination,
                        recorded.as_deref(),
                    ) {
                        Ok(promoted) => {
                            let _ = self.archive.set_media_path(&chat, &id, &promoted);
                            self.emit_hd_parent(&chat, &id);
                            result = Ok(promoted);
                        }
                        Err(_error) => {
                            let _ = std::fs::remove_file(staged);
                            result = Err(DownloadFailure::Other(
                                "The attachment could not be saved".to_owned(),
                            ));
                        }
                    }
                }
                self.emit(Event::Media {
                    chat,
                    message: id,
                    result,
                });
                if for_picker {
                    self.stickers_dirty = true;
                }
            }
            Command::Completed(Completion {
                generation: session_generation,
                done:
                    Done::StickerAudioDownloaded {
                        chat,
                        id,
                        raw_fingerprint,
                        destination,
                        mut result,
                    },
            }) => {
                let current_raw = match self.archive.raw(&chat, &id) {
                    Ok(raw) => raw,
                    Err(_) => {
                        log::warn!(
                            "sticker sound validation deferred because the archive could not be read"
                        );
                        self.deferred_downloads.push(DeferredDownload {
                            retry_at: Instant::now() + DOWNLOAD_VALIDATION_RETRY,
                            completion: Some(Command::Completed(Completion {
                                generation: session_generation,
                                done: Done::StickerAudioDownloaded {
                                    chat,
                                    id,
                                    raw_fingerprint,
                                    destination,
                                    result,
                                },
                            })),
                        });
                        return;
                    }
                };
                if !current_raw
                    .as_deref()
                    .is_some_and(|raw| super::message_raw_fingerprint(raw) == raw_fingerprint)
                {
                    if let Ok(path) = &result {
                        let _ = std::fs::remove_file(path);
                    }
                    return;
                }
                if let Ok(staged) = &result {
                    let recorded =
                        self.archive
                            .message(&chat, &id)
                            .ok()
                            .flatten()
                            .and_then(|message| {
                                message
                                    .content
                                    .sticker_audio()
                                    .and_then(|sound| sound.media.path.clone())
                            });
                    match super::media_cache::promote_download(
                        staged,
                        &destination,
                        recorded.as_deref(),
                    ) {
                        Ok(promoted) => {
                            let _ = self.archive.set_sticker_audio_path(&chat, &id, &promoted);
                            result = Ok(promoted);
                        }
                        Err(_error) => {
                            let _ = std::fs::remove_file(staged);
                            result = Err(DownloadFailure::Other(
                                "The sticker sound could not be saved".to_owned(),
                            ));
                        }
                    }
                }
                // Refresh the row in place so the mute button flips without
                // leaving the chat. A failed sound still leaves the picture.
                match (&result, self.archive.message(&chat, &id).ok().flatten()) {
                    (Ok(_), Some(message)) => {
                        self.emit(Event::MessageUpdated(Box::new(message)));
                    }
                    (Err(_), Some(mut message)) => {
                        if let Some(sound) = message.content.sticker_audio_mut() {
                            sound.media.state =
                                crate::model::MediaState::Failed("Download failed".to_owned());
                        }
                        self.emit(Event::MessageUpdated(Box::new(message)));
                    }
                    _ => {}
                }
            }
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::AvatarFetched {
                        id,
                        full,
                        request,
                        avatar_generation,
                        path,
                    },
            }) => {
                let current = self
                    .avatar_generations
                    .get(&(id.clone(), full))
                    .is_some_and(|generation| {
                        avatar_generation == generation.load(Ordering::Acquire)
                    });
                if current || request.is_some() {
                    self.avatar_result(id, full, request, path.filter(|_| current));
                }
            }
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::AvatarFailed {
                        id,
                        full,
                        request,
                        avatar_generation,
                    },
            }) => {
                if request.is_some() {
                    self.avatar_result(id, full, request, None);
                } else if self
                    .avatar_generations
                    .get(&(id.clone(), full))
                    .is_some_and(|generation| {
                        avatar_generation == generation.load(Ordering::Acquire)
                    })
                {
                    *self.pending_avatars.entry((id, full)).or_insert(0) += 1;
                }
            }
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::GroupRecipients {
                        chat,
                        id,
                        recipients,
                        lids,
                        stored,
                    },
            }) => {
                for (lid, pn) in lids {
                    self.learn_lid(&lid, &pn);
                }
                let saved = self.save_group_recipients(&chat, &id, &recipients);
                let _ = stored.send(saved);
            }
            Command::Completed(Completion {
                generation: _,
                done:
                    Done::GroupInfo {
                        admin,
                        chat,
                        name,
                        participants,
                        read_only,
                        ephemeral_expiration,
                        ephemeral_setting_timestamp,
                    },
            }) => {
                self.group_info.group_info_tries.remove(&chat);
                self.group_info.pending_names.remove(&chat);
                let _ =
                    self.archive
                        .set_group_info(&chat, name.as_deref(), &participants, read_only);
                let _ = self.archive.set_group_admin(&chat, admin);
                if let Some(expiration) = ephemeral_expiration {
                    let _ = self.archive.set_ephemeral(
                        &chat,
                        expiration,
                        ephemeral_setting_timestamp.unwrap_or_default(),
                    );
                }
                self.emit_chat(&chat);
            }
            Command::StartCall { chat, video } => self.start_call(chat, video),
            Command::AnswerCall => self.answer_call(),
            Command::DeclineCall => self.decline_call(),
            Command::DeclineWaitingCall => self.decline_waiting_call(),
            Command::EndAndAnswerWaiting => self.end_and_answer_waiting(),
            Command::HangUpCall => self.hang_up_call(),
            Command::SetCallMuted(muted) => self.set_call_muted(muted),
            Command::SetCallCamera(on) => self.set_call_camera(on),
            Command::AcceptCallVideo => self.accept_call_video(),
            Command::LoadCalls => {
                self.emit_calls();
                self.emit_active_call();
            }
            Command::MarkCallsSeen => self.mark_calls_seen(),
            Command::CallNotice { generation, notice } => self.on_call_notice(generation, notice),
        }
    }
}
