use super::*;

impl Worker {
    fn missing_phone_stickers(&self) -> crate::archive::Result<Vec<crate::archive::PhoneSticker>> {
        self.archive
            .matching_phone_stickers(STICKER_FETCH_LIMIT, |sticker| {
                !sticker.raw.is_empty()
                    && !self.sticker_fetches.contains(&sticker.hash)
                    && sticker.path.as_ref().is_none_or(|path| !path.is_file())
                    && wa::StickerMetadata::decode_from_slice(&sticker.raw)
                        .is_ok_and(|meta| downloadable_sticker(&meta))
            })
    }

    /// Downloads missing recent and archived stickers for the picker.
    pub(super) fn fetch_missing_stickers(&mut self) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let phone = match self.missing_phone_stickers() {
            Ok(list) => list,
            Err(error) => {
                log::warn!("could not list the phone's stickers: {error}");
                Vec::new()
            }
        };
        let dir = self.dirs.sticker_cache_dir();
        let session_generation = self.session_generation;
        let session_generation_shared = self.session_generation_shared.clone();
        let session_cache_lock = self.session_cache_lock.clone();
        let mut spawned = 0;
        for sticker in phone {
            let Ok(meta) = wa::StickerMetadata::decode_from_slice(&sticker.raw) else {
                continue;
            };
            self.sticker_fetches.insert(sticker.hash.clone());
            let client = client.clone();
            let commands = self.commands.clone();
            let dir = dir.clone();
            let hash = sticker.hash;
            let session_generation_shared = session_generation_shared.clone();
            let session_cache_lock = session_cache_lock.clone();
            spawned += 1;
            tokio::spawn(async move {
                let result = async {
                    if session_generation_shared.load(Ordering::Acquire) != session_generation {
                        return Err(
                            "The linked account changed during the sticker download".to_owned()
                        );
                    }
                    let bytes = client
                        .download(&PhoneSticker(meta), Default::default())
                        .await
                        .map_err(|error| error.to_string())?;
                    let path = dir.join(format!("{hash}.webp"));
                    write_session_cache_file(
                        &dir,
                        &path,
                        &bytes,
                        session_generation,
                        &session_generation_shared,
                        None,
                        &session_cache_lock,
                    )
                    .await
                }
                .await;
                let _ = Completion {
                    generation: session_generation,
                    done: Done::StickerFetched { hash, result },
                }
                .send(&commands);
            });
        }
        match self.archive.stickers_without_file(STICKER_FETCH_LIMIT * 5) {
            Ok(list) => {
                for (chat, id) in list {
                    if spawned >= STICKER_FETCH_LIMIT {
                        break;
                    }
                    let Some(raw) = self.archive.raw(&chat, &id).ok().flatten() else {
                        continue;
                    };
                    let fingerprint = message_raw_fingerprint(&raw);
                    if self
                        .sticker_downloads
                        .insert((chat.clone(), id.clone(), fingerprint))
                    {
                        spawned += 1;
                        self.download(chat, id);
                    }
                }
            }
            Err(error) => log::warn!("could not list unfetched stickers: {error}"),
        }
        // Starred stickers belong to the picker whoever sent them.
        match self
            .archive
            .starred_stickers_without_file(STICKER_FETCH_LIMIT * 5)
        {
            Ok(list) => {
                for (chat, id) in list {
                    if spawned >= STICKER_FETCH_LIMIT {
                        break;
                    }
                    let Some(raw) = self.archive.raw(&chat, &id).ok().flatten() else {
                        continue;
                    };
                    let fingerprint = message_raw_fingerprint(&raw);
                    if self
                        .sticker_downloads
                        .insert((chat.clone(), id.clone(), fingerprint))
                    {
                        spawned += 1;
                        self.download(chat, id);
                    }
                }
            }
            Err(error) => log::warn!("could not list unfetched starred stickers: {error}"),
        }
        // Sounds of stickers whose picture is already on disk. The picture
        // stays; only the nested audio downloads.
        match self.archive.stickers_without_audio(STICKER_FETCH_LIMIT * 5) {
            Ok(list) => {
                for (chat, id) in list {
                    if spawned >= STICKER_FETCH_LIMIT {
                        break;
                    }
                    let Some(raw) = self.archive.raw(&chat, &id).ok().flatten() else {
                        continue;
                    };
                    let fingerprint = message_raw_fingerprint(&raw);
                    if self
                        .sticker_downloads
                        .insert((chat.clone(), id.clone(), fingerprint))
                    {
                        spawned += 1;
                        self.download(chat, id);
                    }
                }
            }
            Err(error) => log::warn!("could not list stickers without sound: {error}"),
        }
    }

    /// Lists distinct recent and saved stickers for the picker, newest first.
    /// Files with the same content count once, so a sticker from multiple
    /// sources appears only once while retaining each collection membership.
    pub(super) fn emit_stickers(&mut self) {
        self.stickers_dirty = false;
        let list = |result: crate::archive::Result<Vec<crate::archive::ArchivedSticker>>| {
            result.unwrap_or_else(|error| {
                log::warn!("could not list stickers: {error}");
                Vec::new()
            })
        };
        let mut recent = list(
            self.archive
                .cached_phone_stickers(false, PHONE_STICKER_LIMIT),
        );
        recent.extend(list(self.archive.recent_stickers(RECENT_STICKER_LIMIT)));
        let favorites = list(
            self.archive
                .cached_phone_stickers(true, PHONE_STICKER_LIMIT),
        );
        let mut saved = list(self.archive.starred_stickers(STARRED_STICKER_LIMIT));
        let mut paths = HashMap::new();
        for (last_used, path) in self.folder_stickers() {
            if let Some(key) = sticker_content_key(&path) {
                paths.insert(key, path.clone());
            }
            saved.push(crate::archive::ArchivedSticker { last_used, path });
        }
        // Prefer removable saved copies across pages, but sort each page by its own clock.
        let mut distinct = |mut rows: Vec<crate::archive::ArchivedSticker>| {
            rows.sort_by_key(|row| std::cmp::Reverse(row.last_used));
            let mut seen = HashSet::new();
            rows.into_iter()
                .filter_map(|row| {
                    let key = sticker_content_key(&row.path)?;
                    seen.insert(key.clone())
                        .then(|| paths.entry(key).or_insert(row.path).clone())
                })
                .collect()
        };
        self.emit(Event::Stickers {
            saved: distinct(saved),
            packs: self.sticker_packs(),
            recent: distinct(recent),
            favorites: distinct(favorites),
        });
    }

    /// Deletes matching saved-folder copies without changing message stars.
    pub(super) fn remove_sticker(&mut self, path: PathBuf) {
        let Some(key) = sticker_content_key(&path) else {
            return;
        };
        for (_, file) in self.folder_stickers() {
            if sticker_content_key(&file).as_deref() == Some(key.as_str()) {
                if let Err(error) = std::fs::remove_file(&file) {
                    log::warn!("could not remove a saved sticker: {error}");
                }
                // Keep no orphan sound next to a removed image.
                if let Some((audio, _)) = sticker_audio_sidecar(&file)
                    && let Err(error) = std::fs::remove_file(&audio)
                {
                    log::warn!("could not remove a saved sticker sound: {error}");
                }
            }
        }
        self.emit_stickers();
    }

    /// Unstars matching messages in unlocked chats without deleting files.
    pub(super) fn unstar_sticker(&mut self, path: PathBuf) {
        let Some(key) = sticker_content_key(&path) else {
            return;
        };
        match self.archive.starred_sticker_keys() {
            Ok(rows) => {
                for (chat, id, file) in rows {
                    if sticker_content_key(&file).as_deref() == Some(key.as_str()) {
                        self.set_starred(chat, id, false);
                    }
                }
            }
            Err(error) => log::warn!("could not list starred stickers: {error}"),
        }
        self.emit_stickers();
    }

    /// Applies a favorite or unfavorite mutation synced from a linked
    /// device. The action carries everything needed to download the
    /// sticker, so it is stored through the same path as history favorites.
    pub(super) fn apply_favorite_sticker(&mut self, update: &wa_events::FavoriteStickerUpdate) {
        let (Some(hash), Some(favorite)) = (
            sticker_filehash(&update.filehash),
            update.action.is_favorite,
        ) else {
            return;
        };
        let mut meta = wa::StickerMetadata::default();
        meta.file_sha256 = Some(hash.to_vec());
        meta.url = update.action.url.clone();
        meta.file_enc_sha256 = update.action.file_enc_sha256.clone();
        meta.media_key = update.action.media_key.clone();
        meta.mimetype = update.action.mimetype.clone();
        meta.height = update.action.height;
        meta.width = update.action.width;
        meta.direct_path = update.action.direct_path.clone();
        meta.file_length = update.action.file_length;
        meta.is_lottie = update.action.is_lottie;
        meta.image_hash = update.action.image_hash.clone();
        meta.is_avatar_sticker = update.action.is_avatar_sticker;
        let millis = update
            .action_timestamp
            .unwrap_or(update.timestamp)
            .as_millis();
        if self
            .archive
            .set_phone_sticker_favorite(
                &hex::encode(hash),
                &sticker_download_metadata(&meta),
                (millis / 1000).max(0),
                favorite,
            )
            .is_ok()
        {
            self.stickers_dirty = true;
        }
    }

    /// Applies a recent-list removal synced from a linked device. The
    /// phone drops its recent entry only when the local one is not newer
    /// than the removal, and always when the removal carries no time.
    pub(super) fn apply_remove_recent_sticker(
        &mut self,
        update: &wa_events::RemoveRecentStickerUpdate,
    ) {
        let Some(hash) = sticker_filehash(&update.filehash) else {
            return;
        };
        let before = update.action.last_sticker_sent_ts.map(seconds);
        if self
            .archive
            .remove_recent_phone_sticker(&hex::encode(hash), before)
            .is_ok()
        {
            self.stickers_dirty = true;
        }
    }

    pub(super) fn flush_stickers(&mut self) {
        if self.stickers_dirty {
            // One download pass per flush, not one per star or favorite
            // event that marked the list dirty since the last tick.
            self.fetch_missing_stickers();
            self.emit_stickers();
        }
    }

    /// Root directory for imported sticker packs.
    pub(super) fn packs_dir(&self) -> PathBuf {
        self.dirs.saved_sticker_dir().join("packs")
    }

    /// Returns imported packs, newest first, with files in name order.
    pub(super) fn sticker_packs(&self) -> Vec<crate::model::StickerPack> {
        let Ok(entries) = std::fs::read_dir(self.packs_dir()) else {
            return Vec::new();
        };
        let mut packs: Vec<(std::time::SystemTime, crate::model::StickerPack)> = entries
            .flatten()
            .filter_map(|entry| {
                let dir = entry.path();
                if !dir.is_dir() {
                    return None;
                }
                let mut stickers: Vec<PathBuf> = std::fs::read_dir(&dir)
                    .ok()?
                    .flatten()
                    .map(|file| file.path())
                    .filter(|path| {
                        path.is_file()
                            && path
                                .extension()
                                .is_some_and(|extension| extension == "webp")
                    })
                    .collect();
                if stickers.is_empty() {
                    return None;
                }
                stickers.sort();
                let when = entry
                    .metadata()
                    .and_then(|metadata| metadata.modified())
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                Some((
                    when,
                    crate::model::StickerPack {
                        name: entry.file_name().to_string_lossy().into_owned(),
                        dir,
                        stickers,
                        local: true,
                    },
                ))
            })
            .collect();
        packs.sort_by_key(|(when, _)| std::cmp::Reverse(*when));
        packs.into_iter().map(|(_, pack)| pack).collect()
    }

    /// Stickers the person copied into the account's stickers folder
    /// (`<state>/stickers`), as (modified time in seconds, file), newest first.
    /// The folder is created so it can be found and filled.
    pub(super) fn folder_stickers(&self) -> Vec<(i64, PathBuf)> {
        let dir = self.dirs.saved_sticker_dir();
        let _ = std::fs::create_dir_all(&dir);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut saved: Vec<(i64, PathBuf)> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                let is_webp = path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("webp"));
                (is_webp && path.is_file()).then(|| {
                    let when = entry
                        .metadata()
                        .and_then(|metadata| metadata.modified())
                        .ok()
                        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                        .map_or(0, |elapsed| elapsed.as_secs() as i64);
                    (when, path)
                })
            })
            .collect();
        saved.sort_by_key(|(when, _)| std::cmp::Reverse(*when));
        saved
    }
}

/// Audio sidecar next to a saved `.webp` sticker, if any. The picker sends
/// image paths, so a user-copied sticker keeps its sound in a sibling file
/// with the same stem: `.ogg` first, then `.opus`, `.m4a`, `.mp3`, `.wav`.
pub(crate) fn sticker_audio_sidecar(image: &Path) -> Option<(PathBuf, String)> {
    let stem = image.file_stem()?.to_str()?;
    let dir = image.parent()?;
    for (extension, mime) in [
        ("ogg", "audio/ogg"),
        ("opus", "audio/ogg; codecs=opus"),
        ("m4a", "audio/mp4"),
        ("mp3", "audio/mpeg"),
        ("wav", "audio/wav"),
    ] {
        let candidate = dir.join(format!("{stem}.{extension}"));
        if candidate.is_file() {
            return Some((candidate, mime.to_owned()));
        }
    }
    None
}

fn downloadable_sticker(meta: &wa::StickerMetadata) -> bool {
    meta.direct_path
        .as_ref()
        .is_some_and(|path| !path.is_empty())
        && meta.media_key.as_ref().is_some_and(|key| key.len() == 32)
        && meta
            .file_enc_sha256
            .as_ref()
            .is_some_and(|hash| hash.len() == 32)
}

pub(super) fn sticker_download_metadata(meta: &wa::StickerMetadata) -> Vec<u8> {
    if downloadable_sticker(meta) {
        meta.encode_to_vec()
    } else {
        Vec::new()
    }
}

/// The syncd sticker index is the base64 SHA-256 of the decrypted file;
/// archived phone stickers key on the same bytes in hex.
fn sticker_filehash(filehash: &str) -> Option<[u8; 32]> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    STANDARD.decode(filehash.trim()).ok()?.try_into().ok()
}

/// Hash of a sticker file's bytes, cached by size and modification time.
pub(super) fn sticker_content_key(path: &Path) -> Option<String> {
    use sha2::{Digest, Sha256};
    use std::sync::{Mutex, OnceLock};
    type Entry = (u64, Option<std::time::SystemTime>, String);
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Entry>>> = OnceLock::new();
    let metadata = std::fs::metadata(path).ok()?;
    let stamp = (metadata.len(), metadata.modified().ok());
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(cache) = cache.lock()
        && let Some((len, modified, key)) = cache.get(path)
        && (*len, *modified) == stamp
    {
        return Some(key.clone());
    }
    let key = hex::encode(Sha256::digest(std::fs::read(path).ok()?));
    if let Ok(mut cache) = cache.lock() {
        cache.insert(path.to_path_buf(), (stamp.0, stamp.1, key.clone()));
    }
    Some(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::worker::tests::worker;

    #[test]
    fn audio_sidecar_prefers_ogg_next_to_saved_webp() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("saved.webp");
        std::fs::write(&image, b"synthetic image").unwrap();
        assert!(sticker_audio_sidecar(&image).is_none());
        let mp3 = dir.path().join("saved.mp3");
        std::fs::write(&mp3, b"synthetic sound").unwrap();
        assert_eq!(
            sticker_audio_sidecar(&image),
            Some((mp3.clone(), "audio/mpeg".to_owned()))
        );
        let ogg = dir.path().join("saved.ogg");
        std::fs::write(&ogg, b"synthetic sound").unwrap();
        assert_eq!(
            sticker_audio_sidecar(&image),
            Some((ogg, "audio/ogg".to_owned()))
        );
    }

    #[test]
    fn saved_copy_remains_removable_when_a_recent_duplicate_is_newer() {
        let (mut worker, events, _, _) = worker();
        let root = tempfile::tempdir().unwrap();
        worker.dirs = AppDirs::under(root.path());
        let saved = worker.dirs.saved_sticker_dir().join("saved.webp");
        let cached = worker.dirs.sticker_cache_dir().join("recent.webp");
        std::fs::create_dir_all(worker.dirs.saved_sticker_dir()).unwrap();
        std::fs::create_dir_all(worker.dirs.sticker_cache_dir()).unwrap();
        std::fs::write(&saved, b"synthetic sticker").unwrap();
        std::fs::write(&cached, b"synthetic sticker").unwrap();
        worker
            .archive
            .upsert_phone_sticker("recent", b"metadata", i64::MAX, 1.0)
            .unwrap();
        worker.archive.set_sticker_path("recent", &cached).unwrap();

        worker.emit_stickers();
        let Event::Stickers {
            saved: favorites,
            recent,
            ..
        } = events.try_recv().unwrap()
        else {
            panic!("expected stickers");
        };
        assert_eq!(favorites, vec![saved.clone()]);
        assert_eq!(recent, vec![saved.clone()]);
        worker.remove_sticker(saved.clone());
        assert!(!saved.exists());
        assert!(cached.exists());
        let Event::Stickers {
            saved: favorites,
            recent,
            ..
        } = events.try_recv().unwrap()
        else {
            panic!("expected refreshed stickers");
        };
        assert!(favorites.is_empty());
        assert_eq!(recent, vec![cached]);
    }

    #[test]
    fn phone_sticker_limits_count_only_existing_files_in_each_collection() {
        let (mut worker, events, _, _) = worker();
        let root = tempfile::tempdir().unwrap();
        worker.dirs = AppDirs::under(root.path());
        let path = root.path().join("favorite.webp");
        std::fs::write(&path, b"favorite").unwrap();
        worker
            .archive
            .set_phone_sticker_favorite("fav", b"meta", 1, true)
            .unwrap();
        worker.archive.set_sticker_path("fav", &path).unwrap();
        for i in 0..=PHONE_STICKER_LIMIT {
            let hash = i.to_string();
            let file = root.path().join(format!("{i}.webp"));
            if i != PHONE_STICKER_LIMIT {
                std::fs::write(&file, hash.as_bytes()).unwrap();
            }
            worker
                .archive
                .upsert_phone_sticker(&hash, b"meta", i as i64 + 2, 1.0)
                .unwrap();
            worker.archive.set_sticker_path(&hash, &file).unwrap();
        }
        worker.emit_stickers();
        let Event::Stickers {
            favorites, recent, ..
        } = events.try_recv().unwrap()
        else {
            panic!("expected stickers");
        };
        assert_eq!(recent.len(), PHONE_STICKER_LIMIT);
        assert_eq!(favorites, [path]);
    }

    #[test]
    fn missing_phone_stickers_skip_unusable_entries_and_drain_across_openings() {
        let (mut worker, _, _, _) = worker();
        let root = tempfile::tempdir().unwrap();
        let cached = root.path().join("sticker.webp");
        std::fs::write(&cached, b"synthetic").unwrap();
        let raw = from_default!(wa::StickerMetadata {
            direct_path: Some("/synthetic".into()),
            media_key: Some(vec![1; 32]),
            file_enc_sha256: Some(vec![2; 32]),
        })
        .encode_to_vec();
        for i in 0..=STICKER_FETCH_LIMIT {
            worker
                .archive
                .upsert_phone_sticker(&i.to_string(), &raw, i as i64, 1.0)
                .unwrap();
        }
        worker.archive.set_sticker_path("0", &cached).unwrap();
        worker
            .archive
            .set_phone_sticker_favorite("broken", b"invalid", 500, true)
            .unwrap();
        let first = worker.missing_phone_stickers().unwrap();
        assert_eq!(first.len(), STICKER_FETCH_LIMIT);
        worker
            .sticker_fetches
            .extend(first.into_iter().map(|s| s.hash));
        assert!(worker.missing_phone_stickers().unwrap().is_empty());
        std::fs::remove_file(cached).unwrap();
        let next = worker.missing_phone_stickers().unwrap();
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].hash, "0");
    }

    #[test]
    fn favorite_sync_event_stores_and_unstores_a_phone_favorite() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let (mut worker, events, _, _) = worker();
        let root = tempfile::tempdir().unwrap();
        worker.dirs = AppDirs::under(root.path());
        let cached = worker.dirs.sticker_cache_dir().join("favorite.webp");
        std::fs::create_dir_all(worker.dirs.sticker_cache_dir()).unwrap();
        std::fs::write(&cached, b"synthetic sticker").unwrap();
        let hash_bytes = [3; 32];
        let filehash = STANDARD.encode(hash_bytes);
        let hash = hex::encode(hash_bytes);
        let favorite = |value: bool| {
            wa_events::FavoriteStickerUpdate::builder()
                .filehash(filehash.clone())
                .timestamp(whatsapp_rust::wacore::time::from_millis(1_700_000_000_000).unwrap())
                .from_full_sync(true)
                .action(Box::new(from_default!(
                    wa::sync_action_value::StickerAction {
                        is_favorite: Some(value),
                        direct_path: Some("/synthetic/favorite.webp".into()),
                        media_key: Some(vec![7; 32]),
                        file_enc_sha256: Some(vec![9; 32]),
                        mimetype: Some("image/webp".into()),
                    }
                )))
                .build()
        };

        let mut malformed = favorite(true);
        malformed.filehash = STANDARD.encode([1]);
        worker.apply_favorite_sticker(&malformed);
        assert!(worker.archive.phone_stickers(10).unwrap().is_empty());
        worker.apply_favorite_sticker(&favorite(true));
        let mut partial = favorite(false);
        partial.action.is_favorite = None;
        worker.apply_favorite_sticker(&partial);
        let listed = worker.archive.phone_stickers(10).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].hash, hash);
        assert!(listed[0].favorite);
        assert!(!listed[0].recent);
        let meta = wa::StickerMetadata::decode_from_slice(&listed[0].raw).unwrap();
        assert_eq!(meta.file_sha256.as_deref(), Some(hash_bytes.as_slice()));
        worker.archive.set_sticker_path(&hash, &cached).unwrap();
        worker.emit_stickers();
        let Event::Stickers {
            favorites, recent, ..
        } = events.try_recv().unwrap()
        else {
            panic!("expected stickers");
        };
        assert_eq!(favorites, vec![cached.clone()]);
        assert!(recent.is_empty());

        worker
            .archive
            .upsert_phone_sticker(&hash, &listed[0].raw, 90, 1.0)
            .unwrap();
        let mut unset = favorite(false);
        unset.action.direct_path = None;
        unset.action.media_key = None;
        worker.apply_favorite_sticker(&unset);
        let recent = worker.archive.phone_stickers(10).unwrap();
        assert_eq!(recent[0].raw, listed[0].raw);
        worker.emit_stickers();
        let Event::Stickers { favorites, .. } = events.try_recv().unwrap() else {
            panic!("expected refreshed stickers");
        };
        assert!(favorites.is_empty());
    }

    #[test]
    fn removing_saved_duplicate_leaves_starred_message_available() {
        let (mut worker, events, _, _) = worker();
        let root = tempfile::tempdir().unwrap();
        worker.dirs = AppDirs::under(root.path());
        let saved = worker.dirs.saved_sticker_dir().join("saved.webp");
        let cached = worker.dirs.sticker_cache_dir().join("starred.webp");
        std::fs::create_dir_all(worker.dirs.saved_sticker_dir()).unwrap();
        std::fs::create_dir_all(worker.dirs.sticker_cache_dir()).unwrap();
        std::fs::write(&saved, b"synthetic sticker").unwrap();
        std::fs::write(&cached, b"synthetic sticker").unwrap();
        star_sticker(&worker, "visible@s.whatsapp.net", &cached, false);
        worker.emit_stickers();
        let Event::Stickers {
            saved: favorites, ..
        } = events.try_recv().unwrap()
        else {
            panic!("expected stickers");
        };
        assert_eq!(favorites, vec![saved.clone()]);
        worker.remove_sticker(saved);
        let Event::Stickers {
            saved: favorites, ..
        } = events.try_recv().unwrap()
        else {
            panic!("expected refreshed stickers");
        };
        assert_eq!(favorites, vec![cached]);
        assert_eq!(
            worker
                .archive
                .starred_ids("visible@s.whatsapp.net")
                .unwrap(),
            ["sticker"]
        );
    }

    fn star_sticker(worker: &Worker, chat: &str, path: &Path, locked: bool) {
        let mut message = crate::archive::tests::message(chat, "sticker", 100, false);
        message.content = Content::Sticker {
            media: crate::model::Media {
                mime: "image/webp".into(),
                size: 10,
                width: Some(2),
                height: Some(2),
                path: Some(path.to_path_buf()),
                state: Default::default(),
                view_once: false,
            },
            animated: false,
            audio: None,
        };
        worker.archive.ensure_chat(chat, "Fixture").unwrap();
        worker.archive.insert_message(&message, None).unwrap();
        worker.archive.set_locked(chat, locked).unwrap();
        worker
            .archive
            .set_starred(chat, "sticker", true, 1)
            .unwrap();
    }

    #[test]
    fn removing_saved_stickers_preserves_message_stars_and_cached_files() {
        let (mut worker, _events, _, _) = worker();
        let root = tempfile::tempdir().unwrap();
        worker.dirs = AppDirs::under(root.path());
        let saved = worker.dirs.saved_sticker_dir().join("saved.webp");
        let duplicate = worker.dirs.saved_sticker_dir().join("duplicate.webp");
        let unrelated = worker.dirs.saved_sticker_dir().join("unrelated.webp");
        let cached = worker.dirs.sticker_cache_dir().join("cached.webp");
        std::fs::create_dir_all(worker.dirs.saved_sticker_dir()).unwrap();
        std::fs::create_dir_all(worker.dirs.sticker_cache_dir()).unwrap();
        for path in [&saved, &duplicate, &cached] {
            std::fs::write(path, b"synthetic sticker").unwrap();
        }
        std::fs::write(&unrelated, b"another sticker").unwrap();
        star_sticker(&worker, "visible@s.whatsapp.net", &cached, false);

        worker.remove_sticker(saved.clone());

        assert!(!saved.exists());
        assert!(!duplicate.exists());
        assert!(unrelated.exists());
        assert!(cached.exists());
        assert_eq!(
            worker
                .archive
                .starred_ids("visible@s.whatsapp.net")
                .unwrap(),
            ["sticker"]
        );
    }

    #[test]
    fn sticker_unstar_candidates_exclude_locked_chats() {
        let (worker, _events, _, _) = worker();
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sticker.webp");
        std::fs::write(&path, b"synthetic sticker").unwrap();
        star_sticker(&worker, "visible@s.whatsapp.net", &path, false);
        star_sticker(&worker, "locked@s.whatsapp.net", &path, true);

        assert_eq!(
            worker.archive.starred_sticker_keys().unwrap(),
            vec![("visible@s.whatsapp.net".into(), "sticker".into(), path)]
        );
    }

    #[tokio::test]
    async fn unstarring_stickers_preserves_saved_files_and_locked_stars() {
        let (mut worker, _events, _, _) = worker();
        let root = tempfile::tempdir().unwrap();
        worker.dirs = AppDirs::under(root.path());
        let saved = worker.dirs.saved_sticker_dir().join("saved.webp");
        let cached = worker.dirs.sticker_cache_dir().join("cached.webp");
        let other = worker.dirs.sticker_cache_dir().join("other.webp");
        std::fs::create_dir_all(worker.dirs.saved_sticker_dir()).unwrap();
        std::fs::create_dir_all(worker.dirs.sticker_cache_dir()).unwrap();
        for path in [&saved, &cached] {
            std::fs::write(path, b"synthetic sticker").unwrap();
        }
        std::fs::write(&other, b"another sticker").unwrap();
        star_sticker(&worker, "visible@s.whatsapp.net", &cached, false);
        star_sticker(&worker, "duplicate@s.whatsapp.net", &cached, false);
        star_sticker(&worker, "locked@s.whatsapp.net", &cached, true);
        star_sticker(&worker, "unrelated@s.whatsapp.net", &other, false);

        worker
            .handle_command(Command::UnstarSticker(cached.clone()))
            .await;

        assert!(saved.exists());
        assert!(cached.exists());
        assert!(other.exists());
        for chat in ["visible@s.whatsapp.net", "duplicate@s.whatsapp.net"] {
            assert!(worker.archive.starred_ids(chat).unwrap().is_empty());
        }
        for chat in ["locked@s.whatsapp.net", "unrelated@s.whatsapp.net"] {
            assert_eq!(worker.archive.starred_ids(chat).unwrap(), ["sticker"]);
        }
    }
}
