use super::*;

/// A stored row as a re-derive pass read it.
#[derive(Clone, Debug)]
pub struct DerivedSource {
    pub rowid: i64,
    pub chat: String,
    pub id: String,
    pub raw: Vec<u8>,
    content_json: String,
    pub content: Content,
    pub edited: bool,
    mentions_json: String,
    pub mentions: Vec<crate::model::MentionRef>,
    thumbnail: Option<Vec<u8>>,
    forwarded: bool,
}

impl Archive {
    /// Up to `limit` rows with a raw protobuf after `rowid`, in rowid order, so
    /// a re-derive pass can resume where it stopped.
    pub fn derived_sources(&self, after: i64, limit: usize) -> Result<Vec<DerivedSource>> {
        let mut statement = self.connection.prepare_cached(
            "SELECT rowid, chat, id, raw, content, edited, mentions, thumbnail, forwarded FROM messages
             WHERE raw IS NOT NULL AND rowid > ?1 ORDER BY rowid LIMIT ?2",
        )?;
        let rows = statement.query_map(params![after, limit as i64], |row| {
            let content_json: String = row.get(4)?;
            let mentions_json: String = row.get(6)?;
            Ok(DerivedSource {
                rowid: row.get(0)?,
                chat: row.get(1)?,
                id: row.get(2)?,
                raw: row.get(3)?,
                content: row::content_from_json(&content_json),
                content_json,
                edited: row.get(5)?,
                mentions: serde_json::from_str(&mentions_json).unwrap_or_default(),
                mentions_json,
                thumbnail: row.get(7)?,
                forwarded: row.get(8)?,
            })
        })?;
        rows.collect()
    }

    pub(crate) fn backfill_expiry(&self, source: &DerivedSource, seconds: u32) -> Result<bool> {
        Ok(self.connection.execute(
            "UPDATE messages SET expires_at = timestamp + ?3, kept = COALESCE(
                 (SELECT kept FROM message_keeps WHERE chat = messages.chat AND id = messages.id),
                 kept
             )
             WHERE rowid = ?1 AND raw = ?2 AND expires_at IS NULL",
            params![source.rowid, source.raw, seconds],
        )? != 0)
    }

    /// Replaces protobuf-derived fields while preserving local file state.
    #[cfg(test)]
    pub fn set_derived(
        &self,
        chat: &str,
        id: &str,
        content: &Content,
        mentions: &[crate::model::MentionRef],
        thumbnail: Option<&[u8]>,
        forwarded: bool,
    ) -> Result<()> {
        self.write_derived((chat, id), None, content, mentions, thumbnail, forwarded)?;
        Ok(())
    }

    /// Replaces the fields derived from `source.raw` only if the row still
    /// holds the raw body, content and edit flag read into `source`. Returns
    /// false when a newer write changed the row since, which then stands.
    /// The worker reads and writes a row without yielding in between, so this
    /// is defence in depth: it keeps holding if that ever stops being true.
    pub fn set_derived_if_unchanged(
        &self,
        source: &DerivedSource,
        content: &Content,
        mentions: &[crate::model::MentionRef],
        thumbnail: Option<&[u8]>,
        forwarded: bool,
    ) -> Result<bool> {
        self.write_derived(
            (&source.chat, &source.id),
            Some(source),
            content,
            mentions,
            thumbnail,
            forwarded,
        )
    }

    fn write_derived(
        &self,
        (chat, id): (&str, &str),
        source: Option<&DerivedSource>,
        content: &Content,
        mentions: &[crate::model::MentionRef],
        thumbnail: Option<&[u8]>,
        forwarded: bool,
    ) -> Result<bool> {
        let stored = if needs_stored_answer(content) {
            match source {
                Some(source) => Some(source.content_json.clone()),
                None => self
                    .connection
                    .prepare_cached("SELECT content FROM messages WHERE chat = ?1 AND id = ?2")?
                    .query_row(params![chat, id], |row| row.get::<_, String>(0))
                    .optional()?,
            }
        } else {
            None
        };
        let content = keep_answer(stored.as_deref(), content);
        let changed = self.connection.prepare_cached(
            "UPDATE messages SET content = ?3, mentions = ?4, thumbnail = COALESCE(?5, thumbnail), forwarded = ?6
             WHERE chat = ?1 AND id = ?2
                AND (?7 = 0 OR (rowid = ?11 AND raw IS ?8 AND content IS ?9 AND edited IS ?10
                    AND mentions IS ?12 AND thumbnail IS ?13 AND forwarded IS ?14))
                AND (content IS NOT ?3 OR mentions IS NOT ?4 OR thumbnail IS NOT COALESCE(?5, thumbnail) OR forwarded IS NOT ?6)")?
            .execute(params![
                chat,
                id,
                serde_json::to_string(&content).unwrap_or_default(),
                serde_json::to_string(mentions).unwrap_or_default(),
                thumbnail,
                forwarded,
                source.is_some(),
                source.map(|source| source.raw.as_slice()),
                source.map(|source| source.content_json.as_str()),
                source.map(|source| source.edited),
                source.map(|source| source.rowid),
                source.map(|source| source.mentions_json.as_str()),
                source.and_then(|source| source.thumbnail.as_deref()),
                source.map(|source| source.forwarded),
            ])?;
        Ok(changed > 0)
    }
}
