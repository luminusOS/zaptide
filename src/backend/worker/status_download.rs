use super::downloads::spawn_media_fetch;
use super::*;

impl Worker {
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
}
