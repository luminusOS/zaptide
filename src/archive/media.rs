use super::*;

pub(super) const SCHEMA: &str = "
CREATE INDEX IF NOT EXISTS messages_media_path ON messages(media_path) WHERE media_path IS NOT NULL;
CREATE INDEX IF NOT EXISTS messages_sticker_path ON messages(kind, from_me, media_path, timestamp DESC)
    WHERE raw IS NOT NULL;
";

impl Archive {
    pub(crate) fn set_hd_image_parent(
        &self,
        chat: &str,
        id: &str,
        raw: &[u8],
        parent: Option<&str>,
    ) -> Result<bool> {
        let changed = self.connection.execute(
            "UPDATE messages SET hd_image_parent = ?4
             WHERE chat = ?1 AND id = ?2 AND raw = ?3
               AND hd_image_parent IS NOT ?4",
            params![chat, id, raw, parent],
        )?;
        Ok(changed > 0)
    }

    pub(crate) fn hd_image_child(&self, parent: &Message) -> Result<Option<String>> {
        self.connection
            .query_row(
                "SELECT child.id FROM messages child
                 WHERE child.chat = ?1 AND child.hd_image_parent = ?2
                   AND child.sender = ?3 AND child.from_me = ?4
                   AND child.kind = 'image'
                   AND (child.kept != 0 OR child.expires_at IS NULL OR child.expires_at > unixepoch())
                   AND ?5 IS NULL
                   AND ABS(child.timestamp - ?6) <= 120
                 ORDER BY child.rowid
                 LIMIT 1",
                params![
                    parent.chat,
                    parent.id,
                    parent.sender,
                    parent.from_me,
                    self.hd_image_claim(&parent.chat, &parent.id)?,
                    parent.timestamp
                ],
                |row| row.get(0),
            )
            .optional()
    }

    /// The photo a message says it is the HD copy of, whether or not that
    /// photo is archived yet.
    pub(crate) fn hd_image_claim(&self, chat: &str, id: &str) -> Result<Option<String>> {
        self.connection
            .query_row(
                "SELECT hd_image_parent FROM messages WHERE chat = ?1 AND id = ?2",
                params![chat, id],
                |row| row.get(0),
            )
            .optional()
            .map(Option::flatten)
    }

    /// The standard photo an HD copy belongs to, once both are archived.
    pub(crate) fn hd_image_parent_of(&self, child: &Message) -> Result<Option<String>> {
        self.connection
            .query_row(
                "SELECT parent.id FROM messages child
                 JOIN messages parent
                   ON parent.chat = child.chat AND parent.id = child.hd_image_parent
                  AND parent.sender = child.sender AND parent.from_me = child.from_me
                  AND parent.kind IN ('image', 'revoked')
                  AND parent.hd_image_parent IS NULL
                  AND ABS(parent.timestamp - child.timestamp) <= 120
                 WHERE child.chat = ?1 AND child.id = ?2",
                params![child.chat, child.id],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn set_media_path(&self, chat: &str, id: &str, path: &Path) -> Result<Option<Message>> {
        self.put_media_path(chat, id, Some(path))
    }

    pub fn clear_media_path(&self, chat: &str, id: &str) -> Result<Option<Message>> {
        self.put_media_path(chat, id, None)
    }

    fn put_media_path(&self, chat: &str, id: &str, path: Option<&Path>) -> Result<Option<Message>> {
        let Some(mut message) = self.message(chat, id)? else {
            return Ok(None);
        };
        let Some(media) = message.content.media_mut() else {
            return Ok(None);
        };
        media.path = path.map(Path::to_path_buf);
        self.set_content(chat, id, &message.content, message.edited)?;
        Ok(Some(message))
    }

    /// Stores the downloaded sound of a sticker without touching its image.
    /// A sticker without sound keeps its content unchanged.
    pub fn set_sticker_audio_path(
        &self,
        chat: &str,
        id: &str,
        path: &Path,
    ) -> Result<Option<Message>> {
        let Some(mut message) = self.message(chat, id)? else {
            return Ok(None);
        };
        let Content::Sticker {
            audio: Some(sound), ..
        } = &mut message.content
        else {
            return Ok(None);
        };
        sound.media.path = Some(path.to_path_buf());
        self.set_content(chat, id, &message.content, message.edited)?;
        Ok(Some(message))
    }

    /// Forgets the downloaded sound of a sticker, keeping the image so the
    /// sticker itself still renders and the sound can download again.
    pub fn clear_sticker_audio_path(
        &self,
        chat: &str,
        id: &str,
        path: &Path,
    ) -> Result<Option<Message>> {
        let Some(mut message) = self.message(chat, id)? else {
            return Ok(None);
        };
        let Content::Sticker {
            audio: Some(sound), ..
        } = &mut message.content
        else {
            return Ok(None);
        };
        if sound.media.path.as_deref() != Some(path) {
            return Ok(Some(message));
        }
        sound.media.path = None;
        self.set_content(chat, id, &message.content, message.edited)?;
        Ok(Some(message))
    }

    #[cfg(test)]
    pub fn media_paths(&self) -> Result<Vec<(String, String, std::path::PathBuf)>> {
        let mut statement = self
            .connection
            .prepare("SELECT chat, id, media_path FROM messages WHERE media_path IS NOT NULL")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                std::path::PathBuf::from(row.get::<_, String>(2)?),
            ))
        })?;
        rows.collect()
    }

    /// The next `limit` rows after `rowid` with their attachment path, if
    /// any, so a relocation pass can resume where it stopped.
    pub fn media_paths_after(&self, after: i64, limit: usize) -> Result<Vec<MediaPathRow>> {
        let mut statement = self.connection.prepare(
            "SELECT rowid, chat, id, json_extract(content, '$.media.path'),
                    json_extract(content, '$.audio.media.path') FROM messages
             WHERE rowid > ?1 ORDER BY rowid LIMIT ?2",
        )?;
        let rows = statement.query_map(params![after, limit as i64], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get::<_, Option<String>>(3)?
                    .map(std::path::PathBuf::from),
                row.get::<_, Option<String>>(4)?
                    .map(std::path::PathBuf::from),
            ))
        })?;
        rows.collect()
    }

    /// Downloaded files that may be deleted to free space: not stickers, which
    /// the picker reuses, and only messages that can fetch the file again. A
    /// pending or failed send has no raw message, and its file is the only copy.
    pub fn expirable_media(&self) -> Result<Vec<(String, String, std::path::PathBuf)>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, id, media_path
             FROM messages
             WHERE media_path IS NOT NULL
               AND raw IS NOT NULL
               AND status NOT IN (?1, ?2)
               AND kind <> 'sticker'",
        )?;
        let rows = statement.query_map(
            params![
                status_rank(Delivery::Pending),
                status_rank(Delivery::Failed)
            ],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    std::path::PathBuf::from(row.get::<_, String>(2)?),
                ))
            },
        )?;
        rows.collect()
    }

    pub fn recent_stickers(&self, limit: usize) -> Result<Vec<ArchivedSticker>> {
        // No SQL LIMIT: missing files are filtered out below, and the limit
        // applies to stickers that can actually be shown.
        let mut statement = self.connection.prepare(
            "SELECT media_path, MAX(timestamp)
             FROM messages
             WHERE kind = 'sticker' AND media_path IS NOT NULL
               AND from_me = 1
               -- A pending or failed send has no raw message to resend.
               AND raw IS NOT NULL
               AND NOT COALESCE((SELECT locked FROM chats WHERE chats.id = messages.chat), 0)
             GROUP BY media_path
             ORDER BY 2 DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(ArchivedSticker {
                last_used: row.get(1)?,
                path: std::path::PathBuf::from(row.get::<_, String>(0)?),
            })
        })?;
        Ok(rows
            .flatten()
            .filter(|sticker| sticker.path.is_file())
            .take(limit)
            .collect())
    }

    pub fn stickers_without_file(&self, limit: usize) -> Result<Vec<(String, String)>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, id FROM messages
             WHERE kind = 'sticker'
               AND from_me = 1
               AND media_path IS NULL
               AND raw IS NOT NULL
             ORDER BY timestamp DESC
             LIMIT ?1",
        )?;
        let rows = statement.query_map(params![limit as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect()
    }

    /// Stickers whose picture is on disk but whose nested sound is not yet.
    /// The sound lives only in the JSON content (`$.audio.media.path`), so
    /// this lists candidates with sound metadata and no sound path.
    pub fn stickers_without_audio(&self, limit: usize) -> Result<Vec<(String, String)>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, id FROM messages
             WHERE kind = 'sticker'
               AND media_path IS NOT NULL
               AND raw IS NOT NULL
               AND json_extract(content, '$.audio') IS NOT NULL
               AND json_extract(content, '$.audio.media.path') IS NULL
             ORDER BY timestamp DESC
             LIMIT ?1",
        )?;
        let rows = statement.query_map(params![limit as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect()
    }

    /// Downloaded stickers the person starred, whoever sent them, newest
    /// first. Locked chats contribute none, as they show nothing elsewhere.
    pub fn starred_stickers(&self, limit: usize) -> Result<Vec<ArchivedSticker>> {
        // As recent_stickers: filter missing files before applying the limit.
        let mut statement = self.connection.prepare(
            "SELECT media_path, MAX(timestamp)
             FROM messages
             WHERE kind = 'sticker' AND media_path IS NOT NULL
               AND EXISTS (SELECT 1 FROM stars
                           WHERE stars.chat = messages.chat AND stars.id = messages.id
                             AND stars.starred = 1)
               AND NOT COALESCE((SELECT locked FROM chats WHERE chats.id = messages.chat), 0)
             GROUP BY media_path
             ORDER BY 2 DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(ArchivedSticker {
                last_used: row.get(1)?,
                path: std::path::PathBuf::from(row.get::<_, String>(0)?),
            })
        })?;
        Ok(rows
            .flatten()
            .filter(|sticker| sticker.path.is_file())
            .take(limit)
            .collect())
    }

    /// Starred sticker messages in unlocked chats, for unstarring by content.
    pub fn starred_sticker_keys(&self) -> Result<Vec<(String, String, std::path::PathBuf)>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, id, media_path FROM messages
             WHERE kind = 'sticker' AND media_path IS NOT NULL
               AND EXISTS (SELECT 1 FROM stars
                           WHERE stars.chat = messages.chat AND stars.id = messages.id
                              AND stars.starred = 1)
               AND NOT COALESCE((SELECT locked FROM chats WHERE chats.id = messages.chat), 0)",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                std::path::PathBuf::from(row.get::<_, String>(2)?),
            ))
        })?;
        rows.collect()
    }

    /// Starred stickers whose file is not on disk yet, so the picker can
    /// download them.
    pub fn starred_stickers_without_file(&self, limit: usize) -> Result<Vec<(String, String)>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, id FROM messages
             WHERE kind = 'sticker'
               AND media_path IS NULL
               AND raw IS NOT NULL
               AND EXISTS (SELECT 1 FROM stars
                           WHERE stars.chat = messages.chat AND stars.id = messages.id
                             AND stars.starred = 1)
               AND NOT COALESCE((SELECT locked FROM chats WHERE chats.id = messages.chat), 0)
             ORDER BY timestamp DESC
             LIMIT ?1",
        )?;
        let rows = statement.query_map(params![limit as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect()
    }

    pub fn sticker_audio_for_image(
        &self,
        image: &Path,
    ) -> Result<Option<crate::model::StickerSound>> {
        let image = image.to_string_lossy().into_owned();
        let mut statement = self.connection.prepare(
            "SELECT content, COALESCE((SELECT locked FROM chats WHERE chats.id = messages.chat), 0)
             FROM messages
             WHERE kind = 'sticker'
               AND media_path = ?1",
        )?;
        let rows = statement.query_map(params![image], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
        })?;
        let mut selected: Option<crate::model::StickerSound> = None;
        for row in rows {
            let (content, locked) = row?;
            if locked {
                return Ok(None);
            }
            let Ok(crate::model::Content::Sticker {
                audio: Some(sound), ..
            }) = serde_json::from_str::<crate::model::Content>(&content)
            else {
                return Ok(None);
            };
            if sound.media.path.as_ref().is_none_or(|path| !path.is_file()) {
                return Ok(None);
            }
            if selected
                .as_ref()
                .is_some_and(|previous| previous.media.path != sound.media.path)
            {
                return Ok(None);
            }
            selected = Some(sound);
        }
        Ok(selected)
    }

    /// Upserts a recent phone sticker, preserving the latest use time and
    /// any favorite mark it already carries.
    pub fn upsert_phone_sticker(
        &self,
        hash: &str,
        raw: &[u8],
        last_used: i64,
        weight: f32,
    ) -> Result<()> {
        self.connection.execute(
            "INSERT INTO stickers (hash, raw, last_used, weight, recent, favorite)
             VALUES (?1, ?2, ?3, ?4, 1, 0)
             ON CONFLICT(hash) DO UPDATE SET
                 raw = CASE WHEN length(excluded.raw) > 0 THEN excluded.raw ELSE stickers.raw END,
                 last_used = MAX(stickers.last_used, excluded.last_used),
                 weight = excluded.weight,
                 recent = 1",
            params![hash, raw, last_used, weight as f64],
        )?;
        Ok(())
    }

    /// Marks a phone sticker as favorite or not, storing its metadata so it
    /// can be downloaded like a recent one. Favorite state does not touch
    /// recency: a sticker can be either, both, or neither.
    pub fn set_phone_sticker_favorite(
        &self,
        hash: &str,
        raw: &[u8],
        favorite_at: i64,
        favorite: bool,
    ) -> Result<()> {
        self.connection.execute(
            "INSERT INTO stickers (hash, raw, last_used, weight, recent, favorite, favorite_at)
             VALUES (?1, ?2, 0, 0, 0, ?4, ?3)
             ON CONFLICT(hash) DO UPDATE SET
                 raw = CASE WHEN excluded.favorite AND length(excluded.raw) > 0
                            THEN excluded.raw ELSE stickers.raw END,
                 favorite_at = excluded.favorite_at,
                 favorite = excluded.favorite",
            params![hash, raw, favorite_at, favorite],
        )?;
        Ok(())
    }

    /// Drops a sticker from the phone recents. With a timestamp, a newer
    /// local entry survives, matching the phone's own rule; a favorite
    /// sticker stays listed through its favorite mark.
    pub fn remove_recent_phone_sticker(&self, hash: &str, before: Option<i64>) -> Result<()> {
        self.connection.execute(
            "UPDATE stickers SET recent = 0
             WHERE hash = ?1 AND (?2 IS NULL OR last_used <= ?2)",
            params![hash, before],
        )?;
        Ok(())
    }

    pub(crate) fn cached_phone_stickers(
        &self,
        favorites: bool,
        limit: usize,
    ) -> Result<Vec<ArchivedSticker>> {
        let mut statement = self.connection.prepare(if favorites {
            "SELECT path, favorite_at FROM stickers WHERE favorite = 1 AND path IS NOT NULL
             ORDER BY favorite_at DESC, hash"
        } else {
            "SELECT path, last_used FROM stickers WHERE recent = 1 AND path IS NOT NULL
             ORDER BY last_used DESC, weight DESC, hash"
        })?;
        let rows = statement.query_map([], |row| {
            Ok(ArchivedSticker {
                path: row.get::<_, String>(0)?.into(),
                last_used: row.get(1)?,
            })
        })?;
        rows.filter(|row| row.as_ref().is_ok_and(|s| s.path.is_file()) || row.is_err())
            .take(limit)
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn phone_stickers(&self, limit: usize) -> Result<Vec<PhoneSticker>> {
        self.matching_phone_stickers(limit, |_| true)
    }

    pub(crate) fn matching_phone_stickers(
        &self,
        limit: usize,
        accept: impl Fn(&PhoneSticker) -> bool,
    ) -> Result<Vec<PhoneSticker>> {
        let mut statement = self.connection.prepare(
            "SELECT hash, raw, last_used, path, favorite, recent FROM stickers
             WHERE recent = 1 OR favorite = 1
             ORDER BY MAX(last_used, CASE WHEN favorite THEN favorite_at ELSE 0 END) DESC, weight DESC, hash",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(PhoneSticker {
                hash: row.get(0)?,
                raw: row.get(1)?,
                #[cfg(test)]
                last_used: row.get(2)?,
                path: row
                    .get::<_, Option<String>>(3)?
                    .map(std::path::PathBuf::from),
                #[cfg(test)]
                favorite: row.get(4)?,
                #[cfg(test)]
                recent: row.get(5)?,
            })
        })?;
        rows.filter(|row| row.as_ref().is_ok_and(&accept) || row.is_err())
            .take(limit)
            .collect()
    }

    pub fn set_sticker_path(&self, hash: &str, path: &Path) -> Result<()> {
        self.connection.execute(
            "UPDATE stickers SET path = ?2 WHERE hash = ?1",
            params![hash, path.to_string_lossy()],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_media_queries_match_legacy_json_expressions() {
        let archive = Archive::in_memory().unwrap();
        let rows = [
            (
                "image",
                r#"{"kind":"image","media":{"path":"/fixture/image"}}"#,
                0,
                2,
                Some(vec![1u8]),
            ),
            (
                "sticker",
                r#"{"kind":"sticker","media":{"path":"/fixture/sticker"}}"#,
                1,
                2,
                Some(vec![2]),
            ),
            (
                "missing",
                r#"{"kind":"sticker","media":{"path":null}}"#,
                1,
                2,
                Some(vec![3]),
            ),
            (
                "absent",
                r#"{"kind":"sticker","media":{}}"#,
                1,
                2,
                Some(vec![4]),
            ),
            ("text", r#"{"kind":"text","text":"fixture"}"#, 0, 2, None),
            (
                "pending",
                r#"{"kind":"video","media":{"path":"/fixture/video"}}"#,
                1,
                1,
                Some(vec![5]),
            ),
            (
                "failed",
                r#"{"kind":"audio","media":{"path":"/fixture/audio"}}"#,
                1,
                6,
                Some(vec![6]),
            ),
            (
                "no_raw",
                r#"{"kind":"document","media":{"path":"/fixture/doc"}}"#,
                1,
                2,
                None,
            ),
        ];
        for (i, (id, content, from_me, status, raw)) in rows.into_iter().enumerate() {
            archive.connection.execute("INSERT INTO messages(chat,id,sender,from_me,timestamp,content,status,raw) VALUES ('fixture',?1,'fixture',?2,?3,?4,?5,?6)", params![id, from_me, i as i64, content, status, raw]).unwrap();
        }
        for (old, new) in [
            (
                "SELECT id FROM messages WHERE json_extract(content, '$.media.path') IS NOT NULL",
                "SELECT id FROM messages WHERE media_path IS NOT NULL",
            ),
            (
                "SELECT id FROM messages WHERE json_extract(content, '$.media.path') IS NOT NULL AND raw IS NOT NULL AND status NOT IN (1,6) AND json_extract(content, '$.kind') <> 'sticker'",
                "SELECT id FROM messages WHERE media_path IS NOT NULL AND raw IS NOT NULL AND status NOT IN (1,6) AND kind <> 'sticker'",
            ),
            (
                "SELECT id FROM messages WHERE json_extract(content, '$.kind') = 'sticker' AND json_extract(content, '$.media.path') IS NOT NULL AND from_me = 1 AND raw IS NOT NULL",
                "SELECT id FROM messages WHERE kind = 'sticker' AND media_path IS NOT NULL AND from_me = 1 AND raw IS NOT NULL",
            ),
            (
                "SELECT id FROM messages WHERE json_extract(content, '$.kind') = 'sticker' AND json_extract(content, '$.media.path') IS NULL AND from_me = 1 AND raw IS NOT NULL",
                "SELECT id FROM messages WHERE kind = 'sticker' AND media_path IS NULL AND from_me = 1 AND raw IS NOT NULL",
            ),
        ] {
            let ids = |sql: &str| {
                let mut statement = archive.connection.prepare(sql).unwrap();
                let mut ids = statement
                    .query_map([], |r| r.get::<_, String>(0))
                    .unwrap()
                    .collect::<Result<Vec<_>>>()
                    .unwrap();
                ids.sort();
                ids
            };
            assert_eq!(ids(old), ids(new));
        }
    }

    #[test]
    fn media_columns_migrate_idempotently_and_index_queries() {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch(SCHEMA_FOR_LEGACY).unwrap();
        connection
            .execute_batch("PRAGMA user_version = 42;")
            .unwrap();
        let archive = Archive::prepare(connection).unwrap();
        let version: i64 = archive
            .connection
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 42);
        let archive = Archive::prepare(archive.connection).unwrap();
        assert_eq!(archive.media_paths().unwrap().len(), 1);
        assert_eq!(
            archive.stickers_without_file(10).unwrap(),
            vec![("chat".into(), "missing".into())]
        );
        assert_eq!(archive.expirable_media().unwrap().len(), 1);
        for (query, index) in [
            (
                "SELECT chat, id, media_path FROM messages WHERE media_path IS NOT NULL",
                "messages_media_path",
            ),
            (
                "SELECT chat, id, media_path FROM messages WHERE media_path IS NOT NULL AND raw IS NOT NULL AND status NOT IN (1, 6) AND kind <> 'sticker'",
                "messages_media_path",
            ),
            (
                "SELECT media_path, MAX(timestamp), raw FROM messages WHERE kind = 'sticker' AND media_path IS NOT NULL AND from_me = 1 AND raw IS NOT NULL GROUP BY media_path ORDER BY 2 DESC LIMIT 80",
                "messages_sticker_path",
            ),
            (
                "SELECT chat, id FROM messages WHERE kind = 'sticker' AND from_me = 1 AND media_path IS NULL AND raw IS NOT NULL ORDER BY timestamp DESC LIMIT 80",
                "messages_sticker_path",
            ),
        ] {
            let mut statement = archive
                .connection
                .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
                .unwrap();
            let plan = statement
                .query_map([], |row| row.get::<_, String>(3))
                .unwrap()
                .collect::<Result<Vec<_>>>()
                .unwrap();
            println!("{query}: {plan:?}");
            assert!(plan.iter().any(|line| line.contains(index)), "{plan:?}");
        }
    }

    #[test]
    fn sticker_audio_resolves_through_its_image_path() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("chat", "Fixture").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("saved.webp");
        let sound = dir.path().join("saved.ogg");
        std::fs::write(&image, b"synthetic image").unwrap();
        std::fs::write(&sound, b"synthetic sound").unwrap();
        let mut message = crate::archive::tests::message("chat", "s1", 10, false);
        message.content = crate::model::Content::Sticker {
            media: crate::model::Media {
                mime: "image/webp".into(),
                size: 10,
                width: Some(2),
                height: Some(2),
                path: Some(image.clone()),
                state: crate::model::MediaState::Idle,
                view_once: false,
            },
            animated: false,
            audio: Some(crate::model::StickerSound {
                media: crate::model::Media {
                    mime: "audio/ogg".into(),
                    size: 100,
                    width: None,
                    height: None,
                    path: Some(sound.clone()),
                    state: crate::model::MediaState::Idle,
                    view_once: false,
                },
                seconds: Some(2),
            }),
        };
        archive.insert_message(&message, Some(b"raw")).unwrap();
        let found = archive
            .sticker_audio_for_image(&image)
            .expect("queries")
            .expect("finds sound");
        assert_eq!(found.media.path.as_ref(), Some(&sound));
        assert_eq!(found.seconds, Some(2));
        archive.set_locked("chat", true).unwrap();
        assert!(archive.sticker_audio_for_image(&image).unwrap().is_none());
        archive.set_locked("chat", false).unwrap();
        let other_sound = dir.path().join("other.ogg");
        std::fs::write(&other_sound, b"other sound").unwrap();
        let mut other = message.clone();
        other.id = "s-other".into();
        if let crate::model::Content::Sticker {
            audio: Some(audio), ..
        } = &mut other.content
        {
            audio.media.path = Some(other_sound);
        }
        archive.insert_message(&other, Some(b"raw")).unwrap();
        assert!(archive.sticker_audio_for_image(&image).unwrap().is_none());
        archive
            .connection
            .execute(
                "DELETE FROM messages WHERE chat = ?1 AND id = ?2",
                ["chat", "s-other"],
            )
            .unwrap();
        // Missing sound files do not resolve, so sends fall back to mute.
        std::fs::remove_file(&sound).unwrap();
        assert!(archive.sticker_audio_for_image(&image).unwrap().is_none());
        // Stickers without sound metadata do not resolve either.
        let mut mute = crate::archive::tests::message("chat", "s2", 20, false);
        let image2 = dir.path().join("mute.webp");
        std::fs::write(&image2, b"synthetic image").unwrap();
        mute.content = crate::model::Content::Sticker {
            media: crate::model::Media {
                mime: "image/webp".into(),
                size: 10,
                width: None,
                height: None,
                path: Some(image2.clone()),
                state: crate::model::MediaState::Idle,
                view_once: false,
            },
            animated: false,
            audio: None,
        };
        archive.insert_message(&mute, Some(b"raw")).unwrap();
        assert!(archive.sticker_audio_for_image(&image2).unwrap().is_none());
    }

    const SCHEMA_FOR_LEGACY: &str = r#"
        CREATE TABLE messages (chat TEXT NOT NULL, id TEXT NOT NULL, sender TEXT NOT NULL,
            sender_name TEXT, from_me INTEGER NOT NULL, timestamp INTEGER NOT NULL,
            content TEXT NOT NULL, status INTEGER NOT NULL DEFAULT 0, quoted TEXT,
            reactions TEXT NOT NULL DEFAULT '[]', edited INTEGER NOT NULL DEFAULT 0,
            raw BLOB, PRIMARY KEY(chat, id));
        INSERT INTO messages(chat,id,sender,from_me,timestamp,content,status,raw) VALUES
            ('chat','image','fixture',0,1,'{"kind":"image","media":{"path":"/synthetic/image"}}',2,x'01'),
            ('chat','missing','fixture',1,2,'{"kind":"sticker","media":{"path":null}}',2,x'02'),
            ('chat','text','fixture',0,3,'{"kind":"text","text":"fixture"}',2,x'03');
    "#;
}
